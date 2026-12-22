use std::path::Path;

use asrs_parity::Json;
use asrs_parity::vectors::{self, Record};

/// `export/runs`, with the bytes of each run that upstream 6849fe15 (#591) changes replaced by
/// what upstream's decode and export workers write at that commit: fixed sampling starts at the
/// log's first timestamp, which at the pin is a schema record's. A pin that includes the commit
/// makes the replacements obsolete.
pub fn load() -> Vec<Record> {
    let mut records = vectors::load("export/runs").unwrap_or_else(|e| panic!("{e}"));
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/superseded-6849fe15.jsonl.zst");
    let superseded = vectors::parse_records(&vectors::read_text(&path).expect("superseded runs"))
        .expect("superseded runs");
    let mut replaced = 0;
    for run in &superseded {
        let line = run.field("line").and_then(Json::as_f64).expect("line");
        let fixed = run.field("bytes").expect("bytes");
        let record = records
            .iter_mut()
            .find(|record| record.line == line as usize)
            .unwrap_or_else(|| panic!("no line {line} in export/runs"));
        let Json::Object(fields) = &mut record.json else {
            panic!("line {line} is not an object");
        };
        let (_, bytes) = fields
            .iter_mut()
            .find(|(key, _)| key.eq_str("bytes"))
            .unwrap_or_else(|| panic!("line {line} has no bytes"));
        assert_ne!(bytes, fixed, "line {line} is not superseded");
        *bytes = fixed.clone();
        replaced += 1;
    }
    assert_eq!(replaced, superseded.len());
    records
}
