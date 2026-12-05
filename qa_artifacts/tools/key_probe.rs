//! QA probe (not packaged): run the production ensure_master_key against
//! $SLACKMEM_DATA_DIR (or the sandbox default) and print which key it
//! returns — whether it adopted the keyfile or minted a new one.
use rusqlite::Connection;

#[tokio::main]
async fn main() {
    let data_dir = std::env::var("SLACKMEM_DATA_DIR")
        .unwrap_or_else(|_| "qa_artifacts/sandbox/data/slackmem".into());
    let keyfile = format!("{data_dir}/db_master_key.hex");
    let on_disk = std::fs::read_to_string(&keyfile)
        .ok()
        .map(|s| s.trim().to_string());
    println!(
        "KEYFILE on disk: {}",
        on_disk.as_deref().unwrap_or("(none)")
    );

    let store = slackmem::core::shared_services::secrets::InMemorySecretStore::new();
    let key = slackmem::core::shared_services::database_host::ensure_master_key(
        &store,
        std::path::Path::new(&data_dir),
    )
    .await
    .expect("ensure_master_key");
    println!("ENSURED key:     {key}");
    println!("ADOPTED: {}", on_disk.as_deref() == Some(key.as_str()));
    let after = std::fs::read_to_string(&keyfile)
        .ok()
        .map(|s| s.trim().to_string());
    println!("KEYFILE after:   {}", after.as_deref().unwrap_or("(none)"));

    // Prove decrypt with the ensured key.
    let conn = Connection::open(format!("{data_dir}/memory.db")).expect("open db");
    conn.execute_batch(&format!("PRAGMA key = \"x'{key}'\";"))
        .expect("pragma key");
    match conn.query_row("SELECT COUNT(*) FROM workspaces", [], |r| {
        r.get::<_, i64>(0)
    }) {
        Ok(n) => println!("DECRYPT OK, workspaces={n}"),
        Err(err) => println!("DECRYPT FAIL: {err}"),
    }
}
