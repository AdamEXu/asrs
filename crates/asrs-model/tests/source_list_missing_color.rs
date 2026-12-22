//! AdvantageScope 771f298d (#471), ported ahead of the pin: an item without its type's colour
//! option gets the fallback colour, where the pinned `updateItem` throws.

use asrs_js::json;
use asrs_js::value::{JsObject, JsValue, ToJs};
use asrs_log::log::Log;
use asrs_model::source_list::{Env, SourceList, Undisplayed, configs};

struct Restored {
    result: Result<(), String>,
    list: SourceList,
    memory: String,
}

impl Restored {
    fn colors(&self) -> Vec<Option<&str>> {
        self.list
            .items()
            .map(|item| item.rendered.as_ref().map(|r| r.color.as_str()))
            .collect()
    }
}

fn restore(state: &str, dark: bool) -> Restored {
    let log = Log::new(true);
    let mut memory = JsValue::Object(JsObject::new());
    let mut list = SourceList::new(configs::field_2d(), "list".to_owned(), false);
    let mut env = Env {
        log: &log,
        type_memory: &mut memory,
        dark,
        dom: &mut Undisplayed,
    };
    let result = list
        .restore(&mut env, &json::parse_str(state).unwrap())
        .map_err(|e| format!("{e}"));
    let memory = json::stringify(&memory).unwrap().unwrap();
    Restored {
        result,
        list,
        memory,
    }
}

fn robot(options: &str) -> String {
    format!(
        r#"{{"type":"robot","logKey":"/Robot","logType":"Pose2d","visible":true,"options":{options}}}"#
    )
}

#[test]
fn layout_with_a_missing_color_option_restores_every_item() {
    let missing = robot(r##"{"oldColor":"#ff0000"}"##);
    let state = format!(
        r##"[{missing},{{"type":"ghost","logKey":"/Ghost","logType":"Pose2d","visible":true,"options":{{"color":"#00ff00"}}}}]"##
    );
    for (dark, fallback) in [(false, "#000000"), (true, "#FFFFFF")] {
        let restored = restore(&state, dark);
        assert_eq!(restored.result, Ok(()));
        assert_eq!(restored.list.state().len(), 2);
        assert_eq!(restored.colors()[0], Some(fallback));
        assert!(restored.colors()[1].is_some());
        assert_eq!(
            json::stringify(&restored.list.state().to_js())
                .unwrap()
                .unwrap(),
            state
        );
        assert_eq!(
            restored.memory,
            r##"{"field2d":{"/Robot":{"type":"robot","options":{"oldColor":"#ff0000"}},"/Ghost":{"type":"ghost","options":{"color":"#00ff00"}}}}"##
        );
    }
}

#[test]
fn only_an_undefined_color_option_falls_back() {
    for (options, error) in [
        (
            r#"{"bumpers":null}"#,
            "TypeError: Cannot read properties of null (reading 'startsWith')",
        ),
        (
            r#"{"bumpers":5}"#,
            "TypeError: optionColor.startsWith is not a function",
        ),
        (
            "null",
            "TypeError: Cannot read properties of null (reading 'bumpers')",
        ),
    ] {
        let restored = restore(&format!("[{}]", robot(options)), false);
        assert_eq!(restored.result, Err(error.to_owned()), "{options}");
        assert_eq!(restored.colors(), [None], "{options}");
    }
}
