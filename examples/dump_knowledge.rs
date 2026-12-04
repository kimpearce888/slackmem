//! QA helper (not packaged): dump the knowledge_items table + replicate
//! the Inbox read path against the SQLCipher memory DB, to separate
//! write-path truth from read-path behavior (P3-2 diagnosis).
//! Usage: dump_knowledge [workspace_id]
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

    let total: i64 = conn
        .query_row("SELECT COUNT(*) FROM knowledge_items", [], |r| r.get(0))
        .unwrap_or(-1);
    println!("KNOWLEDGE_TOTAL {total}");

    let mut stmt = conn
        .prepare(
            "SELECT workspace_id, kind, status, round(confidence,2), valid_from_ms,
                    valid_until_ms, superseded_by
             FROM knowledge_items ORDER BY id DESC LIMIT 12",
        )
        .expect("prepare");
    let rows: Vec<String> = stmt
        .query_map([], |r| {
            Ok(format!(
                "ws={} kind={} status={} conf={} vfrom={} vuntil={:?} sup={:?}",
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?.unwrap_or_else(|| "?".into()),
                r.get::<_, f64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, Option<i64>>(5)?,
                r.get::<_, Option<i64>>(6)?,
            ))
        })
        .expect("query")
        .filter_map(Result::ok)
        .collect();
    for row in rows {
        println!("ROW {row}");
    }

    // The Inbox read path as the frontend runs it.
    let inbox: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM knowledge_items
             WHERE workspace_id = ?1 AND status IN ('open')",
            rusqlite::params![ws],
            |r| r.get(0),
        )
        .unwrap_or(-1);
    println!("INBOX_QUERY_OPEN({ws}) {inbox}");

    let mut stmt = conn
        .prepare("SELECT id, name FROM workspaces")
        .expect("prepare workspaces");
    let mut workspaces = Vec::new();
    let mut rows_ws = stmt.query([]).expect("query workspaces");
    while let Some(row) = rows_ws.next().expect("row workspaces") {
        let id: String = row.get(0).unwrap_or_default();
        let name: String = row.get(1).unwrap_or_default();
        workspaces.push(format!("{id} ({name})"));
    }
    println!("WORKSPACES {:?}", workspaces);
}
