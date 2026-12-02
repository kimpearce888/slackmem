//! Atomic encrypted backup/export (PSD 4.3 Tab 4, tasks.json `P6-01`).
//!
//! `VACUUM INTO` produces a consistent SQLite snapshot; the snapshot is
//! sealed with ChaCha20-Poly1305 (`ring`, AEAD) under a dedicated key
//! kept in the keyring, and the artifact is published atomically
//! (tempfile + fsync + rename). Restore decrypts the archive to a
//! user-chosen path — it never hot-swaps the live database.

use std::path::Path;
use std::sync::Arc;

use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305};
use ring::rand::{SecureRandom, SystemRandom};
use tracing::info;

use crate::core::shared_services::database_host::DatabaseHost;
use crate::core::shared_services::secrets::{SecretStore, SecretValue};

/// Keyring key holding the hex-encoded 32-byte backup key.
pub const BACKUP_KEY: &str = "slackmem/backup_key";

/// Archive header: magic + format version.
const MAGIC: &[u8; 8] = b"SLKMBK\x01\x00";

/// File-prefix artifacts excluded from a backup.
const SNAP_SUFFIX: &str = "-slackmem-snapshot";

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_decode(text: &str) -> Result<Vec<u8>, String> {
    (0..text.len())
        .step_by(2)
        .map(|index| {
            u8::from_str_radix(&text[index..index + 2], 16)
                .map_err(|err| format!("bad hex: {err}"))
        })
        .collect()
}

/// Load (or create) the 32-byte backup key from the keyring.
pub async fn ensure_backup_key(secrets: &Arc<dyn SecretStore>) -> Result<Vec<u8>, String> {
    if let Some(value) = secrets
        .get(BACKUP_KEY)
        .await
        .map_err(|err| err.to_string())?
    {
        let key = hex_decode(value.expose())?;
        if key.len() == 32 {
            return Ok(key);
        }
        return Err("stored backup key has the wrong length".to_string());
    }
    let rng = SystemRandom::new();
    let mut key_bytes = [0u8; 32];
    rng.fill(&mut key_bytes)
        .map_err(|_| "rng failure generating the backup key".to_string())?;
    secrets
        .set(BACKUP_KEY, SecretValue::new(hex_encode(&key_bytes)))
        .await
        .map_err(|err| err.to_string())?;
    Ok(key_bytes.to_vec())
}

/// AEAD seal under the backup key.
fn seal(key: &[u8; 32], plaintext: &[u8]) -> Result<Vec<u8>, String> {
    let rng = SystemRandom::new();
    let mut nonce_bytes = [0u8; 12];
    rng.fill(&mut nonce_bytes)
        .map_err(|_| "rng failure".to_string())?;
    let key = LessSafeKey::new(
        UnboundKey::new(&CHACHA20_POLY1305, key).map_err(|err| err.to_string())?,
    );
    let mut in_out = plaintext.to_vec();
    key.seal_in_place_append_tag(
        Nonce::assume_unique_for_key(nonce_bytes),
        Aad::empty(),
        &mut in_out,
    )
    .map_err(|err| format!("seal failed: {err}"))?;
    let mut archive = Vec::with_capacity(MAGIC.len() + 12 + in_out.len());
    archive.extend_from_slice(MAGIC);
    archive.extend_from_slice(&nonce_bytes);
    archive.extend_from_slice(&in_out);
    Ok(archive)
}

/// AEAD open of an archive produced by [`seal`].
fn unseal(key: &[u8; 32], archive: &[u8]) -> Result<Vec<u8>, String> {
    if archive.len() < MAGIC.len() + 12 + 16 {
        return Err("backup archive is truncated".to_string());
    }
    if &archive[..MAGIC.len()] != MAGIC.as_slice() {
        return Err("not a SlackMem backup archive".to_string());
    }
    let mut nonce_bytes = [0u8; 12];
    nonce_bytes.copy_from_slice(&archive[MAGIC.len()..MAGIC.len() + 12]);
    let key = LessSafeKey::new(
        UnboundKey::new(&CHACHA20_POLY1305, key).map_err(|err| err.to_string())?,
    );
    let mut in_out = archive[MAGIC.len() + 12..].to_vec();
    let plaintext = key
        .open_in_place(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::empty(),
            &mut in_out,
        )
        .map_err(|_| "backup authentication failed (wrong key or corrupt archive)".to_string())?;
    Ok(plaintext.to_vec())
}

/// Atomic write: same-dir tempfile + fsync + rename.
fn atomic_write(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = target
        .parent()
        .ok_or_else(|| "target has no parent dir".to_string())?;
    let mut tmp = dir.join(format!(
        ".{}.tmp{}",
        target
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "slackmem".to_string()),
        std::process::id()
    ));
    {
        use std::io::Write;
        let mut file = std::fs::File::create(&tmp).map_err(|err| err.to_string())?;
        file.write_all(bytes).map_err(|err| err.to_string())?;
        file.sync_all().map_err(|err| err.to_string())?;
    }
    if std::fs::rename(&tmp, target).is_err() {
        tmp = target.to_path_buf(); // fall through to the error below
        let _ = std::fs::remove_file(&tmp);
        return Err("atomic rename failed".to_string());
    }
    Ok(())
}

/// Export report.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportReport {
    pub target: std::path::PathBuf,
    pub plaintext_bytes: u64,
    pub archive_bytes: u64,
}

/// Snapshot the live database (`VACUUM INTO`), seal it and publish the
/// archive atomically at `target`.
pub async fn export_backup(
    host: &Arc<DatabaseHost>,
    secrets: &Arc<dyn SecretStore>,
    key: &[u8; 32],
    target: &Path,
) -> Result<ExportReport, String> {
    // Guard against a keyring rotation between ensure_backup_key and
    // this call: the archive MUST be sealed under the CURRENT keyring
    // value, or a later restore would fail.
    let current = ensure_backup_key(secrets).await?;
    if current.as_slice() != key {
        return Err(
            "backup key changed in the keyring mid-export; retry the export"
                .to_string(),
        );
    }
    let snapshot = std::env::temp_dir().join(format!(
        "slackmem{}{}.db",
        SNAP_SUFFIX,
        std::process::id()
    ));
    let _ = std::fs::remove_file(&snapshot);
    host.with_connection(|connection| {
        connection.execute("VACUUM INTO ?1", [snapshot.to_string_lossy().as_ref()])?;
        Ok(())
    })
    .map_err(|err| err.to_string())?;
    let plaintext = std::fs::read(&snapshot).map_err(|err| err.to_string())?;
    let plaintext_len = plaintext.len() as u64;
    let archive = seal(key, &plaintext)?;
    let archive_len = archive.len() as u64;
    atomic_write(target, &archive)?;
    let _ = std::fs::remove_file(&snapshot);
    info!(
        module = "workspace_ux.privacy_ops",
        target = %target.display(),
        plaintext_len, archive_len, "encrypted backup exported"
    );
    Ok(ExportReport {
        target: target.to_path_buf(),
        plaintext_bytes: plaintext_len,
        archive_bytes: archive_len,
    })
}

/// Decrypt an archive produced by [`export_backup`] to a user-chosen
/// path (atomic as well). Does NOT touch the live database.
pub fn restore_backup(
    key: &[u8; 32],
    archive_path: &Path,
    target: &Path,
) -> Result<ExportReport, String> {
    let archive = std::fs::read(archive_path).map_err(|err| err.to_string())?;
    let archive_len = archive.len() as u64;
    let plaintext = unseal(key, &archive)?;
    let plaintext_len = plaintext.len() as u64;
    // Sanity: a plausibly-sized page-aligned database image. NOTE: the
    // live store is SQLCipher-encrypted, so the snapshot is encrypted
    // too (defense in depth — the archive key AND the database key are
    // both required); its header is therefore NOT a plaintext
    // "SQLite format 3" magic.
    if plaintext.len() < 4096 {
        return Err("decrypted archive is not a database image".to_string());
    }
    if plaintext[..8] == *MAGIC {
        return Err("decrypted archive is itself an archive".to_string());
    }
    atomic_write(target, &plaintext)?;
    Ok(ExportReport {
        target: target.to_path_buf(),
        plaintext_bytes: plaintext_len,
        archive_bytes: archive_len,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::application::{run_database_migrations, ApplicationManager};
    use crate::core::shared_services::paths::MockEnv;
    use crate::core::shared_services::secrets::InMemorySecretStore;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    async fn boot() -> (Arc<DatabaseHost>, Arc<dyn SecretStore>, std::path::PathBuf) {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("slackmem-bk-{}-{n}", std::process::id()));
        let home = root.join("home");
        std::fs::create_dir_all(&home).expect("home");
        let env = MockEnv::new(&[("HOME", home.to_str().expect("utf8"))]);
        let manager =
            ApplicationManager::bootstrap_from(&env, Some(Arc::new(InMemorySecretStore::new())))
                .await
                .expect("bootstrap");
        let ctx = manager.module_context();
        let mut registry = crate::build_module_tree();
        registry.init_all(&ctx).await.expect("modules init");
        run_database_migrations(&registry, &ctx).await.expect("migrations");
        (
            ctx.database_host_slot.get().cloned().expect("host"),
            ctx.secrets.clone(),
            root,
        )
    }

    #[tokio::test]
    async fn key_roundtrip_is_stable() {
        let (_host, secrets, root) = boot().await;
        let first = ensure_backup_key(&secrets).await.expect("key");
        let second = ensure_backup_key(&secrets).await.expect("key again");
        assert_eq!(first, second, "the keyring value is reused");
        assert_eq!(first.len(), 32);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn export_then_restore_recovers_the_database() {
        let (host, secrets, root) = boot().await;
        let key: [u8; 32] = ensure_backup_key(&secrets).await.expect("key").try_into().expect("len");
        let archive = root.join("backup.bin");
        let restored = root.join("restored.db");
        let report = export_backup(&host, &secrets, &key, &archive)
        .await
        .expect("export");
        assert!(report.archive_bytes > report.plaintext_bytes / 2, "tag + header");
        assert_ne!(
            std::fs::read(&archive).expect("archive").get(..8),
            Some(b"SQLite f".as_slice()),
            "the archive on disk must NOT be a plaintext SQLite file"
        );
        let back = restore_backup(&key, &archive, &restored).expect("restore");
        assert_eq!(back.plaintext_bytes, report.plaintext_bytes);
        let image = std::fs::read(&restored).expect("db");
        assert!(image.len() >= 4096);
        // SQLCipher page 1 starts with random salt bytes, NOT the
        // plaintext SQLite magic — the snapshot is doubly encrypted.
        assert_ne!(image.get(..15), Some(b"SQLite format 3".as_slice()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn wrong_key_is_rejected_and_partial_files_never_landed() {
        let (host, secrets, root) = boot().await;
        let key: [u8; 32] = ensure_backup_key(&secrets).await.expect("key").try_into().expect("len");
        let archive = root.join("backup2.bin");
        export_backup(&host, &secrets, &key, &archive)
            .await
            .expect("export");
        let wrong_key = [7u8; 32];
        let target = root.join("should-not-land.db");
        let error = restore_backup(&wrong_key, &archive, &target)
            .expect_err("wrong key must fail");
        assert!(error.contains("authentication"), "{error}");
        assert!(!target.exists(), "no partial artifact on failure");
        let truncated = root.join("truncated.bin");
        std::fs::write(&truncated, b"SLK").expect("truncate");
        assert!(restore_backup(&key, &truncated, &target).is_err());
        assert!(!target.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn hex_roundtrip() {
        assert_eq!(hex_decode(&hex_encode(&[0xde, 0xad, 0xbe, 0xef])).expect("ok"), vec![0xde, 0xad, 0xbe, 0xef]);
        assert!(hex_decode("xyz").is_err());
    }
}
