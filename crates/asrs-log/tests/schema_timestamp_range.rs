use asrs_js::string::JsString;
use asrs_log::log::Log;

fn key(s: &str) -> JsString {
    JsString::from(s)
}

#[test]
fn schema_records_do_not_count_toward_the_timestamps() {
    let schemas = [
        ".schema/other",
        "/.schema/struct:A",
        "NT:/.schema/photonstruct:B",
        "NT:/.schema/proto:c.proto",
    ];
    let mut log = Log::new(true);
    let all = |log: &Log| log.get_timestamps(&log.get_field_keys(), Some("all"));
    log.put_raw(&key("/raw"), 10.0, vec![0]).unwrap();
    assert_eq!(all(&log), [10.0]);
    for (i, schema) in schemas.iter().enumerate() {
        log.put_raw(&key(schema), i as f64, b"double x".to_vec())
            .unwrap();
        log.put_raw(&key(schema), 100.0 + i as f64, b"double y".to_vec())
            .unwrap();
        assert_eq!(log.get_field(&key(schema)).unwrap().len(), 2);
    }
    assert_eq!(log.get_timestamp_range(), [10.0, 10.0]);
    assert_eq!(log.get_timestamp_zero(), Some(10.0));

    log.put_raw(&key("/schema/raw"), 20.0, vec![0]).unwrap();
    log.put_raw(&key("/x.schema/raw"), 30.0, vec![0]).unwrap();
    assert_eq!(log.get_timestamp_range(), [10.0, 30.0]);
}

#[test]
fn only_schema_records_leave_the_default_range() {
    let mut log = Log::default();
    log.put_raw(&key("/.schema/struct:A"), 50.0, b"double x".to_vec())
        .unwrap();
    assert_eq!(log.get_timestamp_range(), [0.0, 10.0]);
    assert_eq!(log.get_timestamp_zero(), None);
}
