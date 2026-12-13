use std::fmt::Write;

const FILTER_COLS: [&str; 8] = [
    "wing",
    "room",
    "memory_kind",
    "domain",
    "field",
    "tier",
    "status",
    "anchor_kind",
];

pub fn build_filter_clause(alias: &str, start_param: usize) -> String {
    let prefix = if alias.is_empty() {
        String::new()
    } else {
        format!("{alias}.")
    };
    let mut clause = format!("WHERE {prefix}deleted_at IS NULL");
    for (offset, col) in FILTER_COLS.iter().enumerate() {
        let p = start_param + offset;
        let _ = write!(clause, " AND (?{p} IS NULL OR {prefix}{col} = ?{p})");
    }
    clause
}
