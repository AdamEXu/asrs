//! Replays every NT4 live session against the port and compares the trace with the oracle's,
//! line for line. `nt4-client` sessions drive `NT4_Client` directly; `nt4` and
//! `nt4-publisher` sessions drive it the way `NT4Source`/`NT4Tuner` and `NT4Publisher` do,
//! through the drivers in `nt4_drivers` over the real ports.

#![allow(clippy::disallowed_methods)]

mod nt4_drivers;
mod support;

use asrs_js::string::JsString;
use asrs_js::value::JsValue;
use asrs_live::Thrown;
use asrs_live::TimerId;
use asrs_live::nt4::{NT4_PORTS_DEFAULT, Nt4Client, Nt4Context, Nt4Handler, Nt4Topic};
use asrs_log::log::Log;
use asrs_parity::Value;
use asrs_parity::json::Json;
use asrs_parity::live::{self, Session};

use support::{Driver, Env, js_arg, js_value};

struct Recorder<'a> {
    trace: &'a support::Trace,
    now: f64,
}

impl Recorder<'_> {
    fn event(&self, v: Vec<Value>) {
        self.trace.app(self.now, "nt4", Some(&Value::Array(v)));
    }

    fn topic(&self, kind: &str, topic: &Nt4Topic) {
        self.event(vec![
            Value::string(kind),
            js_value(&topic.uid),
            js_value(&topic.name),
            js_value(&topic.ty),
            js_value(&topic.properties),
        ]);
    }
}

impl Nt4Handler for Recorder<'_> {
    fn on_topic_announce(
        &mut self,
        topic: &Nt4Topic,
        _cx: &mut Nt4Context<'_>,
    ) -> Result<(), Thrown> {
        self.topic("announce", topic);
        Ok(())
    }

    fn on_topic_unannounce(
        &mut self,
        topic: &Nt4Topic,
        _cx: &mut Nt4Context<'_>,
    ) -> Result<(), Thrown> {
        self.topic("unannounce", topic);
        Ok(())
    }

    fn on_topic_properties_update(
        &mut self,
        topic: &Nt4Topic,
        _cx: &mut Nt4Context<'_>,
    ) -> Result<(), Thrown> {
        self.topic("properties", topic);
        Ok(())
    }

    fn on_new_topic_data(
        &mut self,
        topic: &Nt4Topic,
        timestamp_us: f64,
        value: JsValue,
        _cx: &mut Nt4Context<'_>,
    ) -> Result<(), Thrown> {
        self.event(vec![
            Value::string("data"),
            js_value(&topic.uid),
            js_value(&topic.name),
            Value::number(timestamp_us),
            js_value(&value),
        ]);
        Ok(())
    }

    fn on_connect(&mut self, _cx: &mut Nt4Context<'_>) -> Result<(), Thrown> {
        self.event(vec![Value::string("connect")]);
        Ok(())
    }

    fn on_disconnect(&mut self, _cx: &mut Nt4Context<'_>) -> Result<(), Thrown> {
        self.event(vec![Value::string("disconnect")]);
        Ok(())
    }
}

/// Calls each client entry point with a recording handler, as the oracle's `nt4-client`
/// source does.
pub fn with_handler<R>(
    env: &mut Env,
    f: impl FnOnce(&mut dyn Nt4Handler, &mut Nt4Context<'_>) -> R,
) -> R {
    let trace = env.trace.clone();
    let mut recorder = Recorder {
        trace: &trace,
        now: env.now(),
    };
    f(&mut recorder, &mut env.cx())
}

struct ClientDriver {
    address: String,
    ports: Vec<u16>,
    app_name: String,
    client: Option<Nt4Client>,
    uids: Vec<f64>,
    log: Log,
}

fn str_arg(v: &JsValue) -> Result<JsString, Thrown> {
    v.as_str()
        .cloned()
        .ok_or_else(|| Thrown::new("expected a string"))
}

fn bool_arg(v: Option<&JsValue>, default: bool) -> bool {
    match v {
        None | Some(JsValue::Undefined) => default,
        Some(JsValue::Bool(b)) => *b,
        Some(other) => panic!("expected a boolean, got {other:?}"),
    }
}

fn num_arg(v: Option<&JsValue>, default: f64) -> f64 {
    match v {
        None | Some(JsValue::Undefined) => default,
        Some(JsValue::Number(n)) => *n,
        Some(other) => panic!("expected a number, got {other:?}"),
    }
}

fn strings(v: &JsValue) -> Vec<JsString> {
    v.as_array()
        .expect("a list of patterns")
        .iter()
        .map(|p| p.as_str().cloned().expect("string patterns"))
        .collect()
}

impl ClientDriver {
    fn nt4_op(&mut self, args: &[Json], env: &mut Env) -> Result<(), Thrown> {
        let Some(client) = self.client.as_mut() else {
            return Err(Thrown::new("no nt4 client"));
        };
        let name = args[0].as_str().expect("op name").to_string_lossy();
        let v: Vec<JsValue> = args[1..].iter().map(js_arg).collect::<Result<_, _>>()?;
        let uids = &mut self.uids;
        let uid = |k: f64| {
            if k.fract() == 0.0 && k >= 0.0 && (k as usize) < uids.len() {
                uids[k as usize]
            } else {
                k
            }
        };
        match name.as_str() {
            "subscribe" => {
                let id = client.subscribe(
                    &strings(&v[0]),
                    bool_arg(v.get(1), false),
                    bool_arg(v.get(2), false),
                    num_arg(v.get(3), 0.1),
                    &mut env.cx(),
                )?;
                self.uids.push(id);
            }
            "subscribeTopicsOnly" => {
                let id = client.subscribe_topics_only(
                    &strings(&v[0]),
                    bool_arg(v.get(1), false),
                    &mut env.cx(),
                )?;
                self.uids.push(id);
            }
            "unsubscribe" => {
                let id = uid(num_arg(v.first(), f64::NAN));
                client.unsubscribe(id, &mut env.cx())?;
            }
            "clearAllSubscriptions" => client.clear_all_subscriptions(&mut env.cx())?,
            "publish" => client.publish_topic(&str_arg(&v[0])?, &str_arg(&v[1])?, &mut env.cx())?,
            "unpublish" => client.unpublish_topic(&str_arg(&v[0])?, &mut env.cx())?,
            "setProperties" => {
                let properties = v[1].as_object().cloned().expect("an object");
                client.set_properties(&str_arg(&v[0])?, &properties, &mut env.cx())?;
            }
            "setPersistent" => {
                client.set_persistent(&str_arg(&v[0])?, bool_arg(v.get(1), false), &mut env.cx())?
            }
            "setRetained" => {
                client.set_retained(&str_arg(&v[0])?, bool_arg(v.get(1), false), &mut env.cx())?
            }
            "sample" => client.add_sample(&str_arg(&v[0])?, v[1].clone(), &mut env.cx())?,
            "sampleAt" => client.add_timestamped_sample(
                &str_arg(&v[0])?,
                num_arg(v.get(1), f64::NAN),
                v[2].clone(),
                &mut env.cx(),
            )?,
            "time" => {
                let client_time = Nt4Client::client_time_us(&env.wall);
                let server_time = client.server_time_us(&env.wall, None);
                env.app(
                    "nt4",
                    Some(&Value::Array(vec![
                        Value::string("time"),
                        Value::number(client_time),
                        server_time.map_or(Value::Null, Value::number),
                        Value::number(client.network_latency_us()),
                    ])),
                );
            }
            "connect" => client.connect(&mut env.cx()),
            "disconnect" => with_handler(env, |h, cx| client.disconnect(h, cx))?,
            other => panic!("unknown nt4 op {other}"),
        }
        Ok(())
    }
}

impl Driver for ClientDriver {
    fn op(&mut self, op: &[Json], env: &mut Env) -> Result<(), Thrown> {
        let name = op[0].as_str().expect("op name").to_string_lossy();
        match name.as_str() {
            "connect" => {
                let client = self.client.get_or_insert_with(|| {
                    Nt4Client::new(&self.address, &self.ports, &self.app_name, &mut env.timers)
                });
                client.connect(&mut env.cx());
                Ok(())
            }
            "stop" => match self.client.as_mut() {
                Some(client) => with_handler(env, |h, cx| client.disconnect(h, cx)),
                None => Ok(()),
            },
            "nt4" => self.nt4_op(&op[1..], env),
            "log" => support::log_op(&mut self.log, &mut env.realm, op),
            "dump" => {
                env.app(
                    "dump",
                    Some(&Value::Array(vec![
                        Value::number(0.0),
                        support::log_dump::dump(&self.log),
                    ])),
                );
                Ok(())
            }
            other => panic!("nt4-client sessions do not use {other}"),
        }
    }

    fn notify(&mut self, event: support::SessionEvent, env: &mut Env) {
        let support::SessionEvent::Net(event) = event else {
            panic!("unexpected {event:?}");
        };
        let Some(client) = self.client.as_mut() else {
            return;
        };
        with_handler(env, |h, cx| support::dispatch(client, &event, h, cx));
    }

    fn timer(&mut self, id: TimerId, env: &mut Env) {
        if let Some(client) = self.client.as_mut() {
            let _ = with_handler(env, |h, cx| client.handle_timer(id, h, cx));
        }
    }

    fn finish(&mut self, env: &mut Env) {
        env.app(
            "dump",
            Some(&Value::Array(vec![
                Value::number(0.0),
                support::log_dump::dump(&self.log),
            ])),
        );
    }
}

fn client_driver(session: &Session) -> ClientDriver {
    let c = &session.client;
    let text = |key: &str, default: &str| {
        c.get(key)
            .and_then(Json::as_str)
            .map_or_else(|| default.to_owned(), |s| s.to_string_lossy())
    };
    let ports = match c.get("ports").and_then(Json::as_array) {
        Some(ports) => ports
            .iter()
            .map(|p| p.as_f64().expect("numeric port") as u16)
            .collect(),
        None => NT4_PORTS_DEFAULT.to_vec(),
    };
    ClientDriver {
        address: text("address", "127.0.0.1"),
        ports,
        app_name: text("appName", "AdvantageScope"),
        client: None,
        uids: Vec::new(),
        log: Log::new(true),
    }
}

pub fn replay(id: &str, session: &Session) -> Result<usize, String> {
    let source = session
        .client
        .get("source")
        .and_then(Json::as_str)
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();
    let produced = support::run(session, |env| -> Box<dyn Driver> {
        match source.as_str() {
            "nt4-client" => Box::new(client_driver(session)),
            "nt4" => Box::new(nt4_drivers::SourceDriver::new(session, env)),
            "nt4-publisher" => Box::new(nt4_drivers::PublisherDriver::new(session)),
            other => panic!("{other} is not an NT4 source"),
        }
    })?;
    support::check_trace(id, produced)
}

fn nt4_sessions() -> Vec<(String, Session)> {
    live::session_files()
        .into_iter()
        .filter_map(|path| {
            let session = Session::load(&path).unwrap_or_else(|e| panic!("{e}"));
            (session.protocol == "nt4").then(|| (live::vector_id(&path), session))
        })
        .collect()
}

#[test]
fn every_nt4_session_matches_the_oracle_trace() {
    let sessions = nt4_sessions();
    assert!(sessions.len() >= 3);
    let mut failures = Vec::new();
    for (id, session) in &sessions {
        match replay(id, session) {
            Ok(lines) => {
                assert!(lines > 10, "{id}: only {lines} lines");
                eprintln!("{id}: {lines} lines equal");
            }
            Err(e) => failures.push(e),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn a_one_millisecond_clock_skew_is_caught() {
    let (id, mut session) = nt4_sessions()
        .into_iter()
        .find(|(id, _)| id == "live/nt4/client-v41-api")
        .expect("session");
    session.epoch_ms += 1.0;
    let error = replay(&id, &session).unwrap_err();
    assert!(error.contains("differs"), "{error}");
}

#[test]
fn a_wrong_published_sample_is_caught() {
    let (id, mut session) = nt4_sessions()
        .into_iter()
        .find(|(id, _)| id == "live/nt4/publisher-sim")
        .expect("session");
    let step = session
        .client_steps
        .iter_mut()
        .find(|s| s.op[0].as_str().is_some_and(|op| op.eq_str("select")))
        .expect("select step");
    step.op[1] = Json::Number(1.9);
    let error = replay(&id, &session).unwrap_err();
    assert!(error.contains("differs"), "{error}");
}

fn akit_tunables_session(mode: &str) -> Vec<Json> {
    let session = Session::parse(&format!(
        r#"{{
            "protocol": "nt4", "seed": 1, "endMs": 2000,
            "client": {{
                "source": "nt4", "mode": "akit", "address": "10.0.0.2",
                "prefs": {{ "liveSubscribeMode": "{mode}" }},
                "tabs": ["/Arm", "/TuningX"], "sidebar": ["/Tunables/kP", "/Tuning/kI"]
            }},
            "server": {{ "topics": [
                {{ "name": "/AdvantageKit/Timestamp", "type": "int", "value": 0 }},
                {{ "name": "/AdvantageKit/Arm/Pair", "type": "struct:Pair", "value": "000000000000f03f00000000000004c0" }},
                {{ "name": "/AdvantageKit/TuningX/y", "type": "double", "value": 1 }},
                {{ "name": "/.schema/struct:Pair", "type": "structschema", "value": "646f75626c6520613b646f75626c652062" }},
                {{ "name": "/Tunables/kP", "type": "double", "value": 0.1 }},
                {{ "name": "/Tuning/kI", "type": "double", "value": 0.2 }},
                {{ "name": "/Other/ignored", "type": "double", "value": 8 }}
            ] }},
            "steps": [
                {{ "t": 0, "client": ["connect"] }},
                {{ "t": 1500, "client": ["tune", "/Tunables/kP", 3.25] }}
            ]
        }}"#
    ))
    .expect("session");
    support::run(&session, |env| {
        Box::new(nt4_drivers::SourceDriver::new(&session, env))
    })
    .expect("a trace")
    .iter()
    .map(|line| asrs_parity::json::parse(line).expect("a trace line"))
    .collect()
}

/// The `key` parameter of every `method` message the client sent.
fn sent_params(trace: &[Json], method: &str, key: &str) -> Vec<String> {
    trace
        .iter()
        .filter(|line| {
            line.get("ev")
                .and_then(Json::as_str)
                .is_some_and(|ev| ev.eq_str("ws-send"))
        })
        .filter_map(|line| line.get("v").and_then(Json::as_str))
        .flat_map(|text| {
            let messages = asrs_parity::json::parse(&text.to_string_lossy()).expect("messages");
            messages.as_array().expect("a list").to_vec()
        })
        .filter(|message| {
            message
                .get("method")
                .and_then(Json::as_str)
                .is_some_and(|m| m.eq_str(method))
        })
        .map(|message| {
            let params = message.get("params").expect("params");
            params.get(key).expect("the parameter").to_compact()
        })
        .collect()
}

fn final_keys(trace: &[Json]) -> String {
    let log = trace.last().and_then(|line| line.get("v")).expect("a dump");
    log.to_compact()
}

#[test]
fn akit_logging_reads_the_tunables_table_and_the_root_schemas() {
    let trace = akit_tunables_session("logging");
    assert_eq!(
        sent_params(&trace, "subscribe", "topics"),
        [r#"["/AdvantageKit/","/Tunables/","/Tuning/","/.schema/"]"#]
    );
    assert_eq!(
        sent_params(&trace, "publish", "name"),
        [r#""/Tunables/kP""#]
    );
    let keys = final_keys(&trace);
    assert!(
        keys.contains(
            r#"["keys",["/Timestamp","/Arm/Pair","/TuningX/y","/.schema/struct:Pair","/Tunables/kP","/Tuning/kI","/Arm/Pair/a","/Arm/Pair/b"]]"#
        ),
        "{}",
        &keys[..keys.len().min(400)]
    );
}

#[test]
fn akit_low_bandwidth_subscribes_to_tunables_and_both_schema_tables() {
    let trace = akit_tunables_session("low-bandwidth");
    assert_eq!(
        sent_params(&trace, "subscribe", "topics"),
        [
            r#"["/AdvantageKit/","/Tunables/","/Tuning/","/.schema/"]"#,
            r#"["/.schema"]"#,
            r#"["/AdvantageKit/.schema"]"#,
            r#"["/AdvantageKit/Timestamp"]"#,
            r#"["/AdvantageKit/Arm"]"#,
            r#"["/AdvantageKit/TuningX"]"#,
            r#"["/Tunables/kP"]"#,
            r#"["/Tuning/kI"]"#,
        ]
    );
    assert_eq!(
        sent_params(&trace, "publish", "name"),
        [r#""/Tunables/kP""#]
    );
    let keys = final_keys(&trace);
    assert!(
        keys.contains(r#""/Arm/Pair/a","/Arm/Pair/b""#),
        "{}",
        &keys[..keys.len().min(400)]
    );
}
