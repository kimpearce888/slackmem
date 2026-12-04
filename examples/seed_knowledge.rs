//! QA helper (not packaged): seed a deterministic supersede chain and a
//! Valkey knowledge item so the Timelines page can render its supersede
//! trail and a non-Postgres milestone. The mock LLM only emits Postgres
//! items, and the extraction watermark fix means a quiet workspace never
//! produces a second generation — so s19 seeds both explicitly.
//! Run AFTER the app has booted (the DB + keyfile exist).
//! Usage: seed_knowledge [workspace_id]
use rusqlite::Connection;

fn main() {
    let ws = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "T08ACME99".into());
    let data_dir = std::env::var("SLACKMEM_DATA_DIR")
        .unwrap_or_else(|_| "qa_artifacts/sandbox/data/slackmem".into());
    let key = std::fs::read_to_string(format!("{data_dir}/db_master_key.hex"))
        .expect("keyfile")
        .trim()
        .to_string();
    let conn = Connection::open(format!("{data_dir}/memory.db")).expect("open memory.db");
    conn.execute_batch(&format!("PRAGMA key = \"x'{key}'\";"))
        .expect("PRAGMA key");
    conn.execute_batch("SELECT count(*) FROM sqlite_master;")
        .expect("decrypt check");

    let now_ms: i64 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(1_797_000_000_000);

    // Generation 1: superseded by generation 2 (valid_until + successor).
    conn.execute(
        "INSERT INTO knowledge_items
            (workspace_id, channel_id, thread_ts, kind, statement, confidence,
             evidence_message_ts, quote_snippet, valid_from_ms, recorded_at_ms,
             status, owner_user_id)
         VALUES (?1, 'C01PGTHRD', '1760438400.000100', 'decision',
                 'Billing cluster stays on Postgres 16 for the Q4 freeze.', 0.95,
                 '[\"1760440500.000130\"]', 'stay on Postgres 16', ?2, ?2,
                 'open', NULL)",
        rusqlite::params![ws, now_ms - 3_600_000],
    )
    .expect("insert gen1");
    let gen1 = conn.last_insert_rowid();

    // Generation 2: the live successor the trail points at.
    conn.execute(
        "INSERT INTO knowledge_items
            (workspace_id, channel_id, thread_ts, kind, statement, confidence,
             evidence_message_ts, quote_snippet, valid_from_ms, recorded_at_ms,
             status, owner_user_id)
         VALUES (?1, 'C01PGTHRD', '1760438400.000100', 'decision',
                 'Postgres 17 upgrade window opens January 18 after ledger-sync v2.4.', 0.96,
                 '[\"1760441400.000140\"]', 'schedule the PG 17 upgrade', ?2, ?2,
                 'open', NULL)",
        rusqlite::params![ws, now_ms],
    )
    .expect("insert gen2");
    let gen2 = conn.last_insert_rowid();

    conn.execute(
        "UPDATE knowledge_items
         SET valid_until_ms = ?2, superseded_by = ?3
         WHERE id = ?1",
        rusqlite::params![gen1, now_ms, gen2],
    )
    .expect("link supersede chain");

    // A Valkey-themed risk (its own vocabulary → its own topic/milestone).
    conn.execute(
        "INSERT INTO knowledge_items
            (workspace_id, channel_id, thread_ts, kind, statement, confidence,
             evidence_message_ts, quote_snippet, valid_from_ms, recorded_at_ms,
             status, owner_user_id)
         VALUES (?1, 'C01CACHE02', '1760443000.000210', 'risk',
                 'Valkey 8 replication lag during the cache-tier migration can double queue depth.', 0.92,
                 '[\"1760443000.000211\"]', 'Valkey 8 replication lag', ?2, ?2,
                 'open', NULL)",
        rusqlite::params![ws, now_ms],
    )
    .expect("insert valkey");

    println!(
        "SEEDED knowledge: gen1={gen1} (superseded) gen2={gen2} valkey={} ws={ws}",
        gen2 + 1
    );
}
