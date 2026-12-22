use asrs_js::string::JsString;
use asrs_log::log::Log;

fn key(s: &str) -> JsString {
    JsString::from(s)
}

fn number_unit(metadata: &str) -> Option<&'static str> {
    let mut log = Log::default();
    log.put_number(&key("/Value"), 0.0, 1.0).unwrap();
    log.set_metadata_string(&key("/Value"), key(metadata));
    log.get_unit(&key("/Value"))
}

fn array_log(array: &str, metadata: &str) -> Log {
    let mut log = Log::default();
    log.put_number_array(&key(array), 0.0, vec![1.0, 2.0])
        .unwrap();
    log.set_metadata_string(&key(array), key(metadata));
    log
}

#[test]
fn numeric_array_and_children_read_metadata() {
    for metadata in [
        r#"{"unit":"meters"}"#,
        r#"{"properties":{"unit":"meters"}}"#,
        "unit: meters",
    ] {
        let log = array_log("/Values", metadata);
        assert_eq!(log.get_unit(&key("/Values/0")), Some("meters"));
        assert_eq!(log.get_unit(&key("/Values/1")), Some("meters"));
        assert_eq!(log.get_unit(&key("/Values/length")), None);
        assert_eq!(log.get_unit(&key("/Values")), Some("meters"));
    }
}

#[test]
fn numeric_array_metadata_precedes_its_key() {
    let log = array_log("/ValuesInches", r#"{"unit":"meters"}"#);
    assert_eq!(log.get_unit(&key("/ValuesInches")), Some("meters"));
    assert_eq!(log.get_unit(&key("/ValuesInches/0")), Some("meters"));

    let log = array_log("/ValuesInches", "");
    assert_eq!(log.get_unit(&key("/ValuesInches")), Some("inches"));
    assert_eq!(log.get_unit(&key("/ValuesInches/0")), Some("inches"));
}

#[test]
fn child_unit_stays_cached_when_array_metadata_changes() {
    let mut log = array_log("/Values", r#"{"unit":"meters"}"#);
    assert_eq!(log.get_unit(&key("/Values/0")), Some("meters"));
    log.set_metadata_string(&key("/Values"), key(r#"{"unit":"inches"}"#));
    assert_eq!(log.get_unit(&key("/Values")), Some("inches"));
    assert_eq!(log.get_unit(&key("/Values/0")), Some("meters"));
    assert_eq!(log.get_unit(&key("/Values/1")), Some("inches"));
}

#[test]
fn other_types_have_no_unit() {
    let mut log = Log::default();
    log.put_string(&key("/TextInches"), 0.0, key("1")).unwrap();
    log.put_string_array(&key("/TextsInches"), 0.0, vec![key("1")])
        .unwrap();
    log.put_boolean_array(&key("/FlagsInches"), 0.0, vec![true])
        .unwrap();
    for name in ["/TextInches", "/TextsInches", "/FlagsInches", "/Missing"] {
        assert_eq!(log.get_unit(&key(name)), None, "{name}");
    }
}

#[test]
fn unit_nested_under_properties() {
    for (metadata, unit) in [
        (r#"{"properties":{"unit":"Meters"}}"#, Some("meters")),
        (
            r#"{"properties":{"unit":"meters","Units":"seconds"}}"#,
            Some("seconds"),
        ),
        (
            r#"{"unit":"inches","properties":{"unit":"meters"}}"#,
            Some("inches"),
        ),
        (
            r#"{"unit":"","properties":{"unit":"meters"}}"#,
            Some("meters"),
        ),
        (
            r#"{"unit":5,"properties":{"unit":"meters"}}"#,
            Some("meters"),
        ),
        (
            r#"{"unit":"furlongs","properties":{"unit":"meters"}}"#,
            None,
        ),
        (r#"{"properties":{"properties":{"unit":"meters"}}}"#, None),
        (r#"{"properties":[{"unit":"meters"}]}"#, None),
        (r#"{"properties":"meters"}"#, None),
        (r#"{"properties":null}"#, None),
        (r#"[{"unit":"meters"}]"#, None),
    ] {
        assert_eq!(number_unit(metadata), unit, "{metadata}");
    }
}

#[test]
fn non_string_unit_does_not_hide_a_string_one() {
    for metadata in [
        r#"{"unit":"meters","Units":5}"#,
        r#"{"unit":"meters","Units":null}"#,
        r#"{"Units":"meters","unit":[]}"#,
    ] {
        assert_eq!(number_unit(metadata), Some("meters"), "{metadata}");
    }
}
