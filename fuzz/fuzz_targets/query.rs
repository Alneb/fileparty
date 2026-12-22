//! The search language: any text either is refused, or compiles to SQL that carries no query
//! text and that SQLite prepares against the real schema with exactly the values it bound.
//! (The same property as `query::prop_tests`, driven by coverage instead of a grammar.)
#![no_main]

use std::sync::OnceLock;

use fp_db::Query;
use libfuzzer_sys::fuzz_target;

/// The real schema, opened once per process; the directory lives as long as the process.
fn db() -> &'static std::sync::Mutex<rusqlite::Connection> {
    static DB: OnceLock<(tempfile::TempDir, std::sync::Mutex<rusqlite::Connection>)> = OnceLock::new();
    &DB.get_or_init(|| {
        let d = tempfile::tempdir().unwrap();
        let c = fp_db::open_rw(&d.path().join("q.db")).unwrap();
        (d, std::sync::Mutex::new(c))
    })
    .1
}

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else { return };
    let Ok(q) = Query::parse(text) else { return };
    let (sql, params) = q.to_sql();
    let fixed = sql.replace("'\\'", "").replace("'/'", "");
    assert!(!fixed.contains(['\'', '"', ';']), "literal leaked into {sql}");
    assert!(!fixed.contains("--") && !fixed.contains("/*"), "{sql}");
    let full = format!("SELECT f.id FROM files f WHERE ?1 IS NOT NULL AND {sql}");
    let c = db().lock().unwrap();
    let st = c.prepare(&full).unwrap_or_else(|e| panic!("{e}: {full}"));
    assert_eq!(st.parameter_count(), params.len() + 1, "{full}");
});
