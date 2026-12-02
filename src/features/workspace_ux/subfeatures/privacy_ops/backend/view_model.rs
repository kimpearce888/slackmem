//! Pure backend logic of the Storage & Privacy tab (PSD 4.3 Tab 4,
//! tasks.json `P6-01`) — formatting helpers for the live rows; all
//! state-changing operations live in the services and are headless-
//! testable there.

use crate::features::workspace_ux::subfeatures::privacy_ops::module::services::disk_usage::UsageBreakdown;

/// Human-readable byte size (`1.2 MB`, `856 B`, `3.4 GB`).
pub fn human_bytes(bytes: i64) -> String {
    let value = bytes.max(0) as f64;
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut size = value;
    let mut unit = 0usize;
    while size >= 1024.0 && unit + 1 < UNITS.len() {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} {}", size as i64, UNITS[unit])
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

/// One rendered usage line: `messages — 42 rows (1.5 MB)`.
pub fn usage_row_labels(breakdown: &UsageBreakdown) -> Vec<String> {
    breakdown
        .rows
        .iter()
        .map(|row| {
            let rows = if row.rows == 1 { "row" } else { "rows" };
            format!("{} — {} {} ({})", row.table, row.rows, rows, human_bytes(row.approx_bytes))
        })
        .collect()
}

/// The three summary lines at the top of the tab.
pub fn summary_labels(breakdown: &UsageBreakdown) -> Vec<String> {
    vec![
        format!("Database: {}", human_bytes(breakdown.db_bytes)),
        format!("Vector index: {}", human_bytes(breakdown.vectors_bytes)),
        format!("Model cache: {}", human_bytes(breakdown.models_bytes)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::workspace_ux::subfeatures::privacy_ops::module::services::disk_usage::UsageRow;

    fn breakdown() -> UsageBreakdown {
        UsageBreakdown {
            db_bytes: 1_632 * 1024,
            vectors_bytes: 856,
            models_bytes: 2 * 1024 * 1024 * 1024,
            rows: vec![
                UsageRow { table: "messages".to_string(), rows: 42, approx_bytes: 1_632 * 1024 },
                UsageRow { table: "topics".to_string(), rows: 1, approx_bytes: 4096 },
            ],
        }
    }

    #[test]
    fn human_bytes_uses_the_right_unit() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(856), "856 B");
        assert_eq!(human_bytes(1_632 * 1024), "1.6 MB");
        assert_eq!(human_bytes(2 * 1024 * 1024 * 1024), "2.0 GB");
        assert_eq!(human_bytes(-5), "0 B", "negative clamps to zero");
    }

    #[test]
    fn usage_rows_are_stable_and_singular_aware() {
        let labels = usage_row_labels(&breakdown());
        assert_eq!(labels.len(), 2);
        assert_eq!(labels[0], "messages — 42 rows (1.6 MB)");
        assert_eq!(labels[1], "topics — 1 row (4.0 KB)");
    }

    #[test]
    fn summary_lines_cover_the_three_artifacts() {
        let lines = summary_labels(&breakdown());
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("Database:"));
        assert!(lines[1].starts_with("Vector index:"));
        assert!(lines[2].starts_with("Model cache:"));
    }
}
