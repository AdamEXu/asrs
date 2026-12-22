use std::fs;

use asrs_parity::cve1::Value;
use asrs_parity::json::Json;
use asrs_parity::vectors::{self, Record, check_local_records};
use asrs_parity::{diff, record_vectors};

#[path = "../../asrs-cli/src/wpilog.rs"]
#[allow(dead_code)]
mod harness;

fn hex_bytes(json: &Json) -> Result<Vec<u8>, String> {
    let text = json
        .get("b")
        .and_then(Json::as_str)
        .map(|s| s.to_string_lossy())
        .ok_or_else(|| "expected {\"b\": hex}".to_owned())?;
    if text.len() % 2 != 0 {
        return Err("odd hex length".to_owned());
    }
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).map_err(|e| format!("hex: {e}")))
        .collect()
}

fn compare(actual: &Json, expected: &Json, at: &str) -> Result<(), String> {
    if actual.to_compact() == expected.to_compact() {
        return Ok(());
    }
    Err(format!(
        "{at}: {}",
        diff::report(
            &Value::from_json_lenient(expected),
            &Value::from_json_lenient(actual)
        )
        .unwrap_or_else(|| "values differ".to_owned())
    ))
}

fn compare_fields(actual: &Json, record: &Record, keys: &[&str], case: &str) -> Result<(), String> {
    for &key in keys {
        let Some(expected) = record.field(key) else {
            continue;
        };
        let Some(actual_value) = actual.get(key) else {
            return Err(format!("{case}.{key}: missing in port output"));
        };
        compare(actual_value, expected, &format!("{case}.{key}"))?;
    }
    Ok(())
}

/// The corpus is recorded at the pin, whose index range counts schema records. For each case that
/// upstream 6849fe15 (#591) changes: the recorded `index.min`, then the one `wpilogIndexer.c`
/// returns with that commit, as bits. A pin that includes it makes this table obsolete.
const SCHEMA_RANGE_FIX: &[(&str, u64, u64)] = &[
    (
        "payload/photon/optional-vla",
        0x3f50624dd2f1a9fc,
        0x3f95810624dd2f1a,
    ),
    (
        "payload/photon/pipeline-result",
        0x0000000000000000,
        0x3f95810624dd2f1a,
    ),
    (
        "payload/photon/random-0",
        0x3f50624dd2f1a9fc,
        0x3f95810624dd2f1a,
    ),
    (
        "payload/photon/random-1",
        0x3f50624dd2f1a9fc,
        0x3f95810624dd2f1a,
    ),
    (
        "payload/proto/control-data",
        0x3f95810624dd2f1a,
        0x3faf3b645a1cac08,
    ),
    (
        "payload/proto/descriptors",
        0x3f95810624dd2f1a,
        0x3faf3b645a1cac08,
    ),
    (
        "payload/proto/dup-descriptor",
        0x3f95810624dd2f1a,
        0x3faf3b645a1cac08,
    ),
    (
        "payload/proto/everything",
        0x3f95810624dd2f1a,
        0x3fa4fdf3b645a1ca,
    ),
    (
        "payload/proto/malformed",
        0x3f95810624dd2f1a,
        0x3fa4fdf3b645a1ca,
    ),
    (
        "payload/proto/proto2",
        0x3f95810624dd2f1a,
        0x3fa4fdf3b645a1ca,
    ),
    (
        "payload/proto/wpilib",
        0x3f95810624dd2f1a,
        0x3fc72b020c49ba5e,
    ),
    (
        "payload/struct/arrays",
        0x3f50624dd2f1a9fc,
        0x3f95810624dd2f1a,
    ),
    (
        "payload/struct/bitfields",
        0x3f50624dd2f1a9fc,
        0x3f95810624dd2f1a,
    ),
    (
        "payload/struct/enums",
        0x3f50624dd2f1a9fc,
        0x3f95810624dd2f1a,
    ),
    (
        "payload/struct/integer-names",
        0x3f50624dd2f1a9fc,
        0x3f95810624dd2f1a,
    ),
    (
        "payload/struct/odd-length",
        0x3f50624dd2f1a9fc,
        0x3f95810624dd2f1a,
    ),
    (
        "payload/struct/primitives",
        0x3f50624dd2f1a9fc,
        0x3f95810624dd2f1a,
    ),
    (
        "payload/struct/random-0",
        0x3f50624dd2f1a9fc,
        0x3f95810624dd2f1a,
    ),
    (
        "payload/struct/random-1",
        0x3f50624dd2f1a9fc,
        0x3f95810624dd2f1a,
    ),
    (
        "payload/struct/random-2",
        0x3f50624dd2f1a9fc,
        0x3f95810624dd2f1a,
    ),
    (
        "payload/struct/schema-variants",
        0x3f50624dd2f1a9fc,
        0x3f95810624dd2f1a,
    ),
    (
        "payload/struct/wpilib",
        0x3f50624dd2f1a9fc,
        0x3f95810624dd2f1a,
    ),
];

fn with_schema_range_fix(record: &Record, case: &str) -> Result<Record, String> {
    let mut record = record.clone();
    let Some(&(_, recorded, fixed)) = SCHEMA_RANGE_FIX.iter().find(|(name, ..)| *name == case)
    else {
        return Ok(record);
    };
    let bits = |bits: u64| Json::object([("n", Json::string(&format!("{bits:016x}")))]);
    let min = json_field_mut(&mut record.json, "index")
        .and_then(|index| json_field_mut(index, "min"))
        .ok_or_else(|| format!("{case}: no index.min"))?;
    compare(
        min,
        &bits(recorded),
        &format!("{case}: superseded index.min"),
    )?;
    *min = bits(fixed);
    Ok(record)
}

fn json_field_mut<'a>(json: &'a mut Json, key: &str) -> Option<&'a mut Json> {
    let Json::Object(fields) = json else {
        return None;
    };
    let (_, value) = fields.iter_mut().find(|(name, _)| name.eq_str(key))?;
    Some(value)
}

#[test]
fn schema_range_fix_cases_are_in_the_corpus() {
    let records = vectors::load("wpilog/corpus").unwrap_or_else(|e| panic!("{e}"));
    let found = records
        .iter()
        .filter_map(|record| record.string("case"))
        .filter(|case| SCHEMA_RANGE_FIX.iter().any(|(name, ..)| name == case))
        .count();
    assert_eq!(found, SCHEMA_RANGE_FIX.len());
}

record_vectors!(corpus, "wpilog/corpus", |record: &Record| {
    let case = record.string("case").unwrap_or_default();
    let record = &with_schema_range_fix(record, &case)?;
    let bytes = hex_bytes(
        record
            .field("bytes")
            .ok_or_else(|| format!("{case}: no bytes"))?,
    )?;
    compare_fields(
        &harness::summary(&bytes),
        record,
        &["header", "iter", "index", "records"],
        &case,
    )
});

fn compare_blocks(actual: &Json, expected: &Json, case: &str) -> Result<(), String> {
    let digests = |json: Option<&Json>| -> Vec<Vec<u8>> {
        json.and_then(Json::as_str)
            .map(|s| {
                s.to_string_lossy()
                    .as_bytes()
                    .chunks(16)
                    .map(<[u8]>::to_vec)
                    .collect()
            })
            .unwrap_or_default()
    };
    let (expected, actual) = (digests(Some(expected)), digests(actual.get("blocks")));
    let Some(i) = (0..expected.len().max(actual.len())).find(|&i| expected.get(i) != actual.get(i))
    else {
        return Ok(());
    };
    let show = |d: Option<&Vec<u8>>| {
        d.map_or("<none>".into(), |d| String::from_utf8_lossy(d).into_owned())
    };
    Err(format!(
        "{case}.blocks: block {i} (records {}..) differs: oracle {}, port {}",
        i * 512,
        show(expected.get(i)),
        show(actual.get(i))
    ))
}

#[test]
fn public() {
    check_local_records("wpilog/public", public_record);
}

fn public_record(record: &Record) -> Result<(), String> {
    let case = record.string("case").unwrap_or_default();
    let info = record
        .field("in")
        .ok_or_else(|| format!("{case}: no input info"))?;
    let file = info
        .get("file")
        .and_then(Json::as_str)
        .map(|s| s.to_string_lossy())
        .ok_or_else(|| format!("{case}: no file"))?;
    let path = asrs_parity::cache::public_log(&file).map_err(|e| format!("{case}: {e}"))?;
    let data = fs::read(&path).map_err(|e| format!("{case}: {}: {e}", path.display()))?;
    let size = info.get("size").and_then(Json::as_f64).unwrap_or(-1.0);
    if data.len() as f64 != size {
        return Err(format!(
            "{case}: {}: size {} differs from manifest {size}",
            path.display(),
            data.len()
        ));
    }
    let actual = harness::summary_public(&data);
    compare_fields(&actual, record, &["header", "index", "sample"], &case)?;
    if let Some(expected_blocks) = record.field("blocks") {
        compare_blocks(&actual, expected_blocks, &case)?;
    }
    Ok(())
}

#[test]
fn search_key_sets() {
    check_local_records("log/search-public", search_key_set);
}

fn search_key_set(record: &Record) -> Result<(), String> {
    let case = record.string("case").unwrap_or_default();
    let Some(file) = record
        .field("source")
        .and_then(|s| s.get("file"))
        .and_then(Json::as_str)
        .map(|s| s.to_string_lossy())
    else {
        return Ok(());
    };
    let path = asrs_parity::cache::public_log(&file).map_err(|e| format!("{case}: {e}"))?;
    let data = fs::read(&path).map_err(|e| format!("{case}: {}: {e}", path.display()))?;
    let mut names = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut error = None;
    asrs_formats::wpilog::WpilogDecoder::new(&data)
        .for_each(|r, _| {
            if !r.is_start() || error.is_some() {
                return;
            }
            match r.start_data() {
                Ok(start) => {
                    if seen.insert(start.name.clone()) {
                        names.push(start.name);
                    }
                }
                Err(e) => error = Some(e),
            }
        })
        .map_err(|e| format!("{case}: {e:?}"))?;
    if let Some(e) = error {
        return Err(format!("{case}: start record: {e:?}"));
    }
    let expected: Vec<Vec<u16>> = record
        .field("in")
        .and_then(Json::as_array)
        .ok_or_else(|| format!("{case}: no key list"))?
        .iter()
        .map(|k| k.as_str().map(|s| s.units().to_vec()).unwrap_or_default())
        .collect();
    let actual: Vec<Vec<u16>> = names.iter().map(|n| n.units().to_vec()).collect();
    if actual != expected {
        return Err(format!(
            "{case}: entry names differ ({} port, {} oracle)",
            actual.len(),
            expected.len()
        ));
    }
    Ok(())
}
