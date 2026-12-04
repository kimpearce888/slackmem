//! QA helper (not packaged): ensure the workspaces row exists in the
//! SQLCipher memory DB. The import path never calls upsert_workspace
//! (found during QA), which leaves Ask permanently gated; scenarios
//! seed the row directly to exercise the rest of the chain.
//! Usage: seed_workspace [workspace_id] [name]
use rusqlite::Connection;

fn main() {
    let mut args = std::env::args().skip(1);
    let ws_id = args.next().unwrap_or_else(|| "T08ACME99".into());
    let name = args.next().unwrap_or_else(|| "Acme".into());
    let data_dir = std::env::var("SLACKMEM_DATA_DIR")
        .unwrap_or_else(|_| "qa_artifacts/sandbox/data/slackmem".into());
    let db_path = format!("{data_dir}/memory.db");
    let key_path = format!("{data_dir}/db_master_key.hex");
    let key = match std::fs::read_to_string(&key_path) {
        Ok(existing) => existing.trim().to_string(),
        Err(_) => {
            // Fresh sandbox: the app hasn't booted yet, so no keyfile
            // exists. Mint one exactly like the app would (32 bytes of
            // /dev/urandom, 0600) and the app adopts it at boot — the
            // seed used to panic here, which let the import bootstrap
            // WLOCAL01 again (P1-12 follow-up).
            use std::io::Read;
            use std::os::unix::fs::PermissionsExt;
            let mut buf = [0u8; 32];
            std::fs::File::open("/dev/urandom")
                .expect("open /dev/urandom")
                .read_exact(&mut buf)
                .expect("read urandom");
            let minted: String = buf.iter().map(|b| format!("{b:02x}")).collect();
            std::fs::write(&key_path, &minted).expect("write keyfile");
            std::fs::set_permissions(
                &key_path,
                std::fs::Permissions::from_mode(0o600),
            )
            .expect("keyfile perms");
            minted
        }
    };

    let mut conn = Connection::open(&db_path).expect("open memory.db");
    conn.execute_batch(&format!("PRAGMA key = \"x'{key}'\";"))
        .expect("PRAGMA key");
    conn.execute_batch("SELECT count(*) FROM sqlite_master;") // force decrypt
        .expect("decrypt check");
    // The seed runs BEFORE the app on fresh sandboxes, where memory.db may
    // not exist yet; create the (migration-identical) table so the seed
    // cannot panic and leave the import to bootstrap WLOCAL01 (P1-12).
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS workspaces (
            id       TEXT PRIMARY KEY,
            name     TEXT NOT NULL,
            team_url TEXT
        );",
    )
    .expect("create workspaces");
    let existing: i64 = conn
        .query_row("SELECT COUNT(*) FROM workspaces", [], |r| r.get(0))
        .expect("count workspaces");
    let counts = conn
        .query_row(
            "SELECT workspace_id, COUNT(*) FROM messages GROUP BY workspace_id",
            [],
            |r| r.get::<_, String>(0),
        )
        .map(|s| s)
        .unwrap_or_else(|_| "(no rows)".into());
    let mut stmt = conn.prepare("SELECT workspace_id, COUNT(*) FROM messages GROUP BY workspace_id").unwrap();
    let rows: Vec<String> = stmt
        .query_map([], |r| {
            let ws: String = r.get(0)?;
            let n: i64 = r.get(1)?;
            Ok(format!("{ws}={n}"))
        })
        .unwrap()
        .filter_map(Result::ok)
        .collect();
    println!("MESSAGES {}", rows.join(", "));
    // Seed unconditionally (insert-or-ignore): once the offline import has
    // bootstrapped its own workspace, existing > 0 and the gated seed
    // silently skipped the real workspace — stranding every
    // workspace-scoped pick on WLOCAL01 (QA-found P1-12).
    conn.execute(
        "INSERT INTO workspaces (id, name, team_url) VALUES (?1, ?2, NULL)
         ON CONFLICT(id) DO NOTHING",
        rusqlite::params![ws_id, name],
    )
    .expect("insert workspace");
    println!("SEEDED workspace {ws_id}");
    if existing > 0 {
        println!("workspaces already populated ({existing})");
    }
}
