#![allow(clippy::disallowed_methods)]

//! AdvantageKit timestamps in merged and child logs, which upstream fixed in 5cedf1fa (#498),
//! after the pinned commit. No vector records the fixed behaviour.

use std::rc::Rc;

use asrs_formats::historical::{MainRequest, WorkerName};
use asrs_formats::worker::{DecodeWorker, Request};
use asrs_hub::hub::{HubFrame, HubHost, HubInterval, HubModel, HubPage, HubTimeout, HubView};
use asrs_hub::live::{LiveNet, LiveRole};
use asrs_hub::sidebar::{NoLayout, SidebarGeometry};
use asrs_js::ops;
use asrs_js::string::JsString;
use asrs_js::time::{Clock, Rng, SetClock, SetRng};
use asrs_js::value::JsValue;
use asrs_log::log::{Log, LoggableType, SerializedLog};
use asrs_log::realm::JsRealm;
use asrs_model::messages::{HubToMain, MainToHub, NamedMessage};
use asrs_model::selection::Selection;
use asrs_model::source_list::SourceListDom;
use asrs_model::tab_controller::TabController;
use asrs_tabs::line_graph::LineGraphController;
use asrs_tabs::statistics::{StatisticsCommand, StatisticsController};

struct View(NoLayout);

impl HubView for View {
    fn inner_height(&self) -> f64 {
        650.0
    }
    fn renderer_top(&self, _: bool) -> f64 {
        92.0
    }
    fn dark(&self) -> bool {
        false
    }
    fn sidebar_geometry(&mut self) -> &mut dyn SidebarGeometry {
        &mut self.0
    }
    fn source_list_dom(&mut self) -> &mut dyn SourceListDom {
        asrs_model::source_list::Undisplayed::dom()
    }
}

#[derive(Default)]
struct Host {
    messages: Vec<NamedMessage<HubToMain>>,
}

impl HubHost for Host {
    fn now(&self) -> f64 {
        0.0
    }
    fn send_main_message(&mut self, message: NamedMessage<HubToMain>) {
        self.messages.push(message);
    }
    fn send_historical_request(&mut self, _: MainRequest) {}
    fn set_timeout(&mut self, _: HubTimeout) {}
    fn set_interval(&mut self, _: HubInterval, _: f64) {}
    fn clear_interval(&mut self, _: &HubInterval) {}
    fn request_animation_frame(&mut self, _: HubFrame) {}
    fn worker_realm(&mut self) -> (Box<dyn Rng + Send>, Box<dyn Clock + Send>) {
        (Box::new(SetRng::new(vec![0.5])), Box::new(SetClock(0.0)))
    }
    fn spawn_worker(&mut self, _: &str, _: WorkerName, _: Box<dyn DecodeWorker>) {}
    fn post_worker(&mut self, _: &str, _: Request) {}
    fn terminate_worker(&mut self, _: &str) {}
    fn request_export(&mut self, _: u64, _: SerializedLog, _: JsValue) {}
    fn console(&mut self, _: bool, _: String) {}
    fn exception(&mut self, task: &'static str, error: String) {
        panic!("exception in {task}: {error}");
    }
    fn live_net(&mut self, _: LiveRole) -> Result<LiveNet, String> {
        Err("no network".into())
    }
    fn timer_clock(&self) -> Rc<dyn Clock> {
        Rc::new(SetClock(0.0))
    }
    fn idle_period(&self) -> Option<f64> {
        None
    }
}

fn hub(host: &mut Host) -> HubModel {
    HubModel::new(
        JsRealm::new(Box::new(SetRng::new(vec![0.5]))),
        Rc::new(SetClock(1000.0)),
        Box::new(View(NoLayout)),
        host,
    )
}

fn put(log: &mut Log, key: &str, timestamps: &[f64]) {
    for &t in timestamps {
        log.put_number(&JsString::from(key), t, t).unwrap();
    }
}

fn sources(kind: &str, keys: &[&str]) -> JsValue {
    let item = |key: &&str| {
        ops::object([
            ("type", JsValue::string(kind)),
            ("logKey", JsValue::string(key)),
            ("logType", JsValue::string("Number")),
            ("visible", JsValue::Bool(true)),
            (
                "options",
                ops::object([
                    ("color", JsValue::string("#2b66a2")),
                    ("size", JsValue::string("normal")),
                ]),
            ),
        ])
    };
    JsValue::Array(keys.iter().map(item).collect())
}

/// The timestamps the line graph draws for each of `keys` on its left axis, in order.
fn drawn(page: &mut HubPage, kind: &str, keys: &[&str]) -> Vec<Vec<f64>> {
    let mut controller = LineGraphController::new(&mut SetRng::new(vec![0.5]));
    let state = ops::object([("leftSources", sources(kind, keys))]);
    controller.restore_state(page, &state).unwrap();
    let mut fields = controller.get_command(page).unwrap().left_fields;
    fields.reverse();
    assert_eq!(fields.len(), keys.len());
    fields.into_iter().map(|f| f.timestamps).collect()
}

#[test]
fn line_graph_resamples_each_field_at_its_own_logs_timestamps() {
    let mut hub = hub(&mut Host::default());
    let page = hub.page_mut();
    {
        let mut log = page.shared_log().borrow_mut();
        let log = &mut *log;
        put(log, "/Log0/Timestamp", &[0.0, 1.0, 2.0, 3.0, 4.0]);
        put(log, "/Log0/V", &[0.0, 4.0]);
        put(log, "/Log1/NT:/AdvantageKit/Timestamp", &[0.5, 2.5]);
        put(log, "/Log1/NT:/AdvantageKit/V", &[0.0, 4.0]);
        put(log, "/Log1/NT:/V", &[0.0, 4.0]);
        put(log, "/Log1/V", &[0.0, 4.0]);
        let child = JsString::from("/Log0/Cam");
        log.create_blank_field(&child, LoggableType::Raw);
        log.set_wpilib_type(&child, JsString::from("log:wpilog"));
        put(log, "/Log0/Cam/Timestamp", &[1.5, 3.5]);
        put(log, "/Log0/Cam/V", &[0.0, 4.0]);
        put(log, "/Log0/Camera", &[0.0, 4.0]);
    }
    let keys = [
        "/Log0/V",
        "/Log1/NT:/AdvantageKit/V",
        "/Log1/NT:/V",
        "/Log1/V",
        "/Log0/Cam/V",
        "/Log0/Camera",
    ];
    assert_eq!(
        drawn(page, "points", &keys),
        [
            vec![0.0, 1.0, 2.0, 3.0, 4.0],
            vec![0.5, 2.5],
            vec![0.0, 4.0],
            vec![0.0, 4.0],
            vec![1.5, 3.5],
            vec![0.0, 1.0, 2.0, 3.0, 4.0],
        ]
    );
    assert_eq!(drawn(page, "stepped", &["/Log0/V"]), [[0.0, 4.0]]);
}

#[test]
fn line_graph_keeps_the_samples_when_the_timestamp_field_is_empty() {
    let mut hub = hub(&mut Host::default());
    let page = hub.page_mut();
    {
        let mut log = page.shared_log().borrow_mut();
        log.create_blank_field(&JsString::from("/Timestamp"), LoggableType::Number);
        put(&mut log, "/V", &[0.0, 4.0]);
    }
    assert_eq!(drawn(page, "points", &["/V"]), [[0.0, 4.0]]);
}

#[test]
fn statistics_sample_at_a_merged_logs_timestamps() {
    let mut hub = hub(&mut Host::default());
    let page = hub.page_mut();
    {
        let mut log = page.shared_log().borrow_mut();
        put(&mut log, "/Log0/Timestamp", &[0.0, 1.0, 2.0]);
        put(&mut log, "/Log0/V", &[0.0, 2.0]);
    }
    let mut controller = StatisticsController::new(page);
    let state = ops::object([
        ("sources", sources("independent", &["/Log0/V"])),
        ("timeRange", JsValue::string("full")),
    ]);
    controller.restore_state(page, &state).unwrap();
    let command = controller.command(page, &JsValue::Null).unwrap();
    let command: &StatisticsCommand = (*command).as_any().downcast_ref().unwrap();
    assert_eq!(
        command.fields[0].stats.get("count"),
        Some(&JsValue::Number(3.0))
    );
}

#[test]
fn step_cycle_follows_a_merged_logs_timestamps() {
    let mut hub = hub(&mut Host::default());
    let page = hub.page_mut();
    put(
        &mut page.shared_log().borrow_mut(),
        "/Log0/Timestamp",
        &[0.0, 1.0, 5.0],
    );
    let selection = page.selection_mut();
    selection.set_selected_time(1.0);
    selection.step_cycle(true);
    assert_eq!(selection.get_selected_time(), Some(5.0));
    selection.step_cycle(false);
    assert_eq!(selection.get_selected_time(), Some(1.0));
}

#[test]
fn a_merged_logs_timestamps_offer_akit_export() {
    let mut host = Host::default();
    let mut hub = hub(&mut host);
    let open = ops::object([
        ("files", JsValue::Array(vec![JsValue::string("/a.wpilog")])),
        ("merge", JsValue::Bool(false)),
    ]);
    hub.handle_main_message(&NamedMessage::new(MainToHub::OpenFiles, open), &mut host);
    put(
        &mut hub.page().shared_log().borrow_mut(),
        "/Log0/Timestamp",
        &[0.0, 1.0],
    );
    hub.handle_main_message(
        &NamedMessage::new(MainToHub::StartExport, JsValue::Undefined),
        &mut host,
    );
    let prompt = host
        .messages
        .iter()
        .find(|m| m.name == HubToMain::PromptExport)
        .expect("an export prompt");
    assert_eq!(prompt.data.get("supportsAkit"), Some(&JsValue::Bool(true)));
}
