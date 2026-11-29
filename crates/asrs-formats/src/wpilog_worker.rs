//! Port of `src/hub/dataSources/wpilog/wpilogWorker.ts`: indexes the file on `start`, decodes
//! schemas and the robot-state fields eagerly, and every other field on `parseField`.

use std::collections::HashMap;
use std::fs::File;
use std::sync::Arc;

use asrs_js::ops;
use asrs_js::string::JsString;
use asrs_js::value::KeyState;
use asrs_log::log::log_key_utils::{
    PHOTON_PREFIX, PROTO_PREFIX, STRUCT_PREFIX, get_structured_type_from_raw, is_schema,
};
use asrs_log::log::robot_state::{
    AUTONOMOUS_KEYS, ENABLED_KEYS, PROGRAM_START_TIME_KEYS, UTILITY_KEYS, get_enabled_key,
    get_program_start_time,
};
use asrs_log::log::{Log, LogError, LoggableType};
use asrs_log::realm::JsRealm;

use crate::custom_schemas::{self, SchemaError};
use crate::worker::{Abort, DecodeWorker, FieldResponse, FileData, Request, Response};
use crate::wpilog::{self, CONTROL_ENTRY, WpilogDecoder, WpilogRecord};

/// A throw inside `start`'s `try`: the indexer's trap or a malformed control record.
struct Failed;

/// The `try` around a single record's write. A JS throw is caught and the record skipped;
/// everything else ends the request.
fn caught(result: Result<(), LogError>) -> Result<(), Abort> {
    match result {
        Ok(()) | Err(LogError::Proto(_) | LogError::Thrown(_) | LogError::StackOverflow) => Ok(()),
        Err(LogError::NeverCompletes) => Err(Abort::NeverReturns),
        Err(LogError::Unmodeled(what)) => Err(Abort::Unmodeled(what)),
    }
}

/// `type.split(prefix)[1]` for a type that starts with `prefix`.
fn schema_type(type_: &JsString, prefix: &str) -> JsString {
    type_.split(Some(&JsString::from(prefix)), None)[1].clone()
}

fn js(text: &str) -> JsString {
    JsString::from(text)
}

/// Where `parseField` reads records from. Upstream keeps the whole file in the worker; a file
/// main read from disk is read back from its still-open handle instead once `start` is done.
#[derive(Clone)]
enum Bytes {
    Memory(Arc<[u8]>),
    Disk { file: Arc<File>, len: usize },
}

pub struct WpilogWorker {
    realm: JsRealm,
    bytes: Bytes,
    /// The whole file, read back for a run of queued `parseField` requests and dropped once
    /// none is waiting: one read beats a read per record when many fields load at once.
    burst: Option<Vec<u8>>,
    waiting: usize,
    log: Log,
    entry_ids: HashMap<u32, JsString, KeyState>,
    entry_types: HashMap<JsString, JsString, KeyState>,
    entry_start_times: HashMap<u32, f64, KeyState>,
    data_record_positions: HashMap<JsString, Vec<u32>, KeyState>,
    clear_time: Option<f64>,
}

impl WpilogWorker {
    pub fn new(realm: JsRealm) -> Self {
        WpilogWorker {
            realm,
            bytes: Bytes::Memory(Arc::from(Vec::new())),
            burst: None,
            waiting: 0,
            log: Log::new(false),
            entry_ids: HashMap::default(),
            entry_types: HashMap::default(),
            entry_start_times: HashMap::default(),
            data_record_positions: HashMap::default(),
            clear_time: None,
        }
    }

    fn start(
        &mut self,
        data: Option<FileData>,
        post: &mut dyn FnMut(Response),
    ) -> Result<(), Abort> {
        self.clear_time = None;
        let Some(data) = data else {
            return Err(Abort::Threw);
        };
        let (data, file) = data.into_parts();
        self.bytes = Bytes::Memory(Arc::clone(&data));
        if self.index(&data, post).is_err() {
            post(Response::Failed);
            return Ok(());
        }

        for key in self.log.get_field_keys() {
            if is_schema(&key) {
                self.parse_field(key, true, post)?;
            }
        }
        let eager_keys = [
            ENABLED_KEYS,
            AUTONOMOUS_KEYS,
            UTILITY_KEYS,
            PROGRAM_START_TIME_KEYS,
        ]
        .concat();
        for key in self.log.get_field_keys() {
            let mut child_prefix = key.clone();
            child_prefix.push_str(&js("/"));
            let is_eager = eager_keys.iter().any(|eager| {
                let eager = js(eager);
                eager.starts_with(&child_prefix, None) || eager == key
            });
            if is_eager {
                self.parse_field(key, true, post)?;
            }
        }

        if let Some(enabled_key) = get_enabled_key(&self.log) {
            self.parse_field(enabled_key, true, post)?;
        }

        self.clear_time = get_program_start_time(&self.log);
        if let Some(clear_time) = self.clear_time {
            self.log.clear_before_time(clear_time, true);
        }

        self.log.get_changed_fields();
        post(Response::Initial {
            log: Box::new(self.log.to_serialized()),
            is_partial: true,
        });
        if let Some(file) = file {
            self.bytes = Bytes::Disk {
                file,
                len: data.len(),
            };
        }
        self.release_when_parsed();
        Ok(())
    }

    /// Every record position is consumed once all fields are parsed, so nothing reads the file
    /// again.
    fn release_when_parsed(&mut self) {
        if self.data_record_positions.is_empty() {
            self.bytes = Bytes::Memory(Arc::from(Vec::new()));
            self.burst = None;
        }
    }

    fn index(&mut self, data: &[u8], post: &mut dyn FnMut(Response)) -> Result<(), Failed> {
        let index = wpilog::index(data).map_err(|_| Failed)?;
        self.log.update_range_with_timestamp(index.min_timestamp);
        self.log.update_range_with_timestamp(index.max_timestamp);

        let decoder = WpilogDecoder::new(data);
        let mut last_progress = 0.0;
        for (i, &(entry, position)) in index.records.iter().enumerate() {
            if i.is_multiple_of(4096) && crate::worker::stop_requested() {
                return Err(Failed);
            }
            if entry == CONTROL_ENTRY {
                if let Some((record, _)) = decoder.record_at(position as usize) {
                    self.control_record(&record)?;
                }
            } else if let Some(key) = self.entry_ids.get(&entry)
                && let Some(positions) = self.data_record_positions.get_mut(key)
            {
                positions.push(position);
            }

            let progress = f64::from(position) / data.len() as f64;
            if progress - last_progress > 0.01 {
                last_progress = progress;
                post(Response::Progress(progress));
            }
        }
        Ok(())
    }

    fn control_record(&mut self, record: &WpilogRecord<'_>) -> Result<(), Failed> {
        if record.is_start() {
            let start = record.start_data().map_err(|_| Failed)?;
            if !self.data_record_positions.contains_key(&start.name)
                || self.entry_types.get(&start.name) != Some(&start.type_)
            {
                self.data_record_positions
                    .insert(start.name.clone(), Vec::new());
            }
            self.entry_ids.insert(start.entry, start.name.clone());
            self.entry_types
                .insert(start.name.clone(), start.type_.clone());
            self.entry_start_times
                .insert(start.entry, record.timestamp());
            let loggable_type = match start.type_.as_string().as_deref() {
                Some("boolean") => LoggableType::Boolean,
                Some("int" | "int64" | "float" | "double") => LoggableType::Number,
                Some("string" | "json") => LoggableType::String,
                Some("boolean[]") => LoggableType::BooleanArray,
                Some("int[]" | "int64[]" | "float[]" | "double[]") => LoggableType::NumberArray,
                Some("string[]") => LoggableType::StringArray,
                _ => LoggableType::Raw,
            };
            self.log.create_blank_field(&start.name, loggable_type);
            if loggable_type == LoggableType::Raw
                && let Some(schema_type) = get_structured_type_from_raw(&start.type_)
            {
                self.log.set_structured_type(&start.name, Some(schema_type));
            }
            self.log.set_wpilib_type(&start.name, start.type_);
            self.log.set_metadata_string(&start.name, start.metadata);
        } else if record.is_finish() {
            let entry = record.finish_entry().map_err(|_| Failed)?;
            let lifetime = match self.entry_start_times.get(&entry) {
                Some(start) => record.timestamp() - start,
                None => f64::NAN,
            };
            if lifetime < 1e6
                && let Some(name) = self.entry_ids.remove(&entry)
            {
                self.log.delete_field(&name);
                self.entry_start_times.remove(&entry);
            }
        } else if record.is_set_metadata() {
            let metadata = record.set_metadata_data().map_err(|_| Failed)?;
            if let Some(key) = self.entry_ids.get(&metadata.entry) {
                let key = key.clone();
                self.log.set_metadata_string(&key, metadata.metadata);
            }
        }
        Ok(())
    }

    fn put_record(
        &mut self,
        key: &JsString,
        type_: &JsString,
        type_name: Option<&str>,
        record: &WpilogRecord<'_>,
    ) -> Result<(), LogError> {
        let timestamp = record.timestamp() / 1000000.0;
        let log = &mut self.log;
        match type_name {
            Some("boolean") => {
                if let Ok(value) = record.boolean() {
                    log.put_boolean(key, timestamp, value)?;
                }
            }
            Some("int" | "int64") => {
                if let Ok(value) = record.integer() {
                    log.put_number(key, timestamp, value)?;
                }
            }
            Some("float") => {
                if let Ok(value) = record.float() {
                    log.put_number(key, timestamp, value)?;
                }
            }
            Some("double") => {
                if let Ok(value) = record.double() {
                    log.put_number(key, timestamp, value)?;
                }
            }
            Some("string") => log.put_string(key, timestamp, record.string())?,
            Some("boolean[]") => log.put_boolean_array(key, timestamp, record.boolean_array())?,
            Some("int[]" | "int64[]") => {
                if let Ok(value) = record.integer_array() {
                    log.put_number_array(key, timestamp, value)?;
                }
            }
            Some("float[]") => {
                if let Ok(value) = record.float_array() {
                    log.put_number_array(key, timestamp, value)?;
                }
            }
            Some("double[]") => {
                if let Ok(value) = record.double_array() {
                    log.put_number_array(key, timestamp, value)?;
                }
            }
            Some("string[]") => {
                if let Ok(value) = record.string_array() {
                    log.put_string_array(key, timestamp, value)?;
                }
            }
            Some("json") => log.put_json(key, timestamp, record.string())?,
            Some("msgpack") => {
                return log.put_msgpack(&mut self.realm, key, timestamp, record.raw().into());
            }
            _ => {
                let raw = record.raw();
                if type_.starts_with(&js(STRUCT_PREFIX), None) {
                    let schema = schema_type(type_, STRUCT_PREFIX);
                    let array = schema.ends_with(&js("[]"), None);
                    let schema = if array {
                        schema.slice(0.0, Some(-2.0))
                    } else {
                        schema
                    };
                    return log.put_struct(key, timestamp, raw.into(), &schema, array);
                }
                if type_.starts_with(&js(PHOTON_PREFIX), None) {
                    let schema = schema_type(type_, PHOTON_PREFIX);
                    return log.put_photon_struct(key, timestamp, raw.into(), &schema);
                }
                if type_.starts_with(&js(PROTO_PREFIX), None) {
                    let schema = schema_type(type_, PROTO_PREFIX);
                    return log.put_proto(&mut self.realm, key, timestamp, raw.into(), &schema);
                }
                log.put_raw(key, timestamp, raw.clone())?;
                if let Some(parser) = custom_schemas::get(type_) {
                    match parser(log, key, timestamp, &raw) {
                        Ok(()) | Err(SchemaError::Threw) => {}
                        Err(SchemaError::Log(error)) if error.is_throw() => {}
                        Err(SchemaError::Log(error)) => return Err(error),
                    }
                    log.set_generated_parent(key);
                }
            }
        }
        Ok(())
    }

    fn take_burst(&mut self) -> Option<Vec<u8>> {
        let Bytes::Disk { file, len } = &self.bytes else {
            return None;
        };
        if self.burst.is_none() && self.waiting > 0 {
            let mut whole = Vec::new();
            read_at(file, 0, *len, &mut whole);
            if whole.len() == *len {
                self.burst = Some(whole);
            }
        }
        self.burst.take()
    }

    /// `key in entryTypes`.
    fn has_entry(&self, key: &JsString) -> bool {
        self.entry_types.contains_key(key) || ops::is_object_prototype_member(key)
    }

    fn parse_field(
        &mut self,
        mut key: JsString,
        skip_message: bool,
        post: &mut dyn FnMut(Response),
    ) -> Result<(), Abort> {
        if !self.has_entry(&key) {
            if key.starts_with(&js("/"), None) {
                key = key.slice(1.0, None);
            }
            if !self.has_entry(&key) {
                return Ok(());
            }
        }
        if let Some(positions) = self.data_record_positions.remove(&key) {
            let type_ = self.entry_types[&key].clone();
            let type_name = type_.as_string();
            let bytes = self.bytes.clone();
            let burst = self.take_burst();
            let mut put = |record: &WpilogRecord<'_>| {
                caught(self.put_record(&key, &type_, type_name.as_deref(), record))
            };
            let result = match &burst {
                Some(whole) => each_in_memory(whole, &positions, &mut put),
                None => bytes.each(&positions, &mut put),
            };
            self.burst = burst;
            result?;
            self.release_when_parsed();
        } else if ops::is_object_prototype_member(&key) {
            // `dataRecordPositions[key].forEach` on the inherited member.
            return Err(Abort::Threw);
        }

        if let Some(clear_time) = self.clear_time {
            self.log.clear_before_time(clear_time, true);
        }

        let mut fields = Vec::new();
        let mut has_root = false;
        for child_key in self.log.get_changed_fields() {
            let data = self
                .log
                .get_field(&child_key)
                .ok_or(Abort::Threw)?
                .to_serialized();
            if child_key == key {
                has_root = true;
            }
            fields.push(FieldResponse {
                generated_parent: self.log.is_generated_parent(&child_key),
                key: child_key,
                data,
            });
        }
        if !has_root && ops::is_object_prototype_member(&key) {
            // `getField` returns the inherited member, which has no `toSerialized`.
            return Err(Abort::Threw);
        }
        if !has_root && let Some(field) = self.log.get_field(&key) {
            fields.push(FieldResponse {
                data: field.to_serialized(),
                generated_parent: self.log.is_generated_parent(&key),
                key,
            });
        }

        if !skip_message {
            post(Response::Fields(fields));
        }
        Ok(())
    }
}

/// Positions closer than this are read in one go, and a run's read reaches this far past its
/// last position, which covers most records whole.
const RUN_GAP: usize = 256;
const RUN_MAX: usize = 1 << 20;
/// The longest record header: bitfield, 4-byte entry, 4-byte size, 8-byte timestamp.
const MAX_HEADER: usize = 17;

impl Bytes {
    /// Calls `f` with the record `record_at` finds at each position, skipping positions where it
    /// finds none, in order.
    fn each(
        &self,
        positions: &[u32],
        f: impl FnMut(&WpilogRecord<'_>) -> Result<(), Abort>,
    ) -> Result<(), Abort> {
        match self {
            Bytes::Memory(data) => each_in_memory(data, positions, f),
            Bytes::Disk { file, len } => each_on_disk(file, *len, positions, f),
        }
    }
}

fn each_in_memory(
    data: &[u8],
    positions: &[u32],
    mut f: impl FnMut(&WpilogRecord<'_>) -> Result<(), Abort>,
) -> Result<(), Abort> {
    let decoder = WpilogDecoder::new(data);
    for (i, &position) in positions.iter().enumerate() {
        if i.is_multiple_of(4096) && crate::worker::stop_requested() {
            return Err(Abort::Threw);
        }
        if let Some((record, _)) = decoder.record_at(position as usize) {
            f(&record)?;
        }
    }
    Ok(())
}

fn each_on_disk(
    file: &File,
    len: usize,
    positions: &[u32],
    mut f: impl FnMut(&WpilogRecord<'_>) -> Result<(), Abort>,
) -> Result<(), Abort> {
    let mut run = Vec::new();
    let mut single = Vec::new();
    let mut i = 0;
    while i < positions.len() {
        let start = positions[i] as usize;
        let mut j = i + 1;
        while j < positions.len() {
            let position = positions[j] as usize;
            let gap = position.checked_sub(positions[j - 1] as usize);
            if gap.is_none_or(|gap| gap > RUN_GAP) || position - start > RUN_MAX {
                break;
            }
            j += 1;
        }
        let end = (positions[j - 1] as usize + RUN_GAP).min(len);
        read_at(file, start, end.saturating_sub(start), &mut run);
        for (k, &position) in positions.iter().enumerate().take(j).skip(i) {
            if k.is_multiple_of(4096) && crate::worker::stop_requested() {
                return Err(Abort::Threw);
            }
            let position = position as usize;
            let Some(remaining) = len.checked_sub(position) else {
                continue;
            };
            let in_run = run.get(position - start..).unwrap_or_default();
            let head = if in_run.len() >= MAX_HEADER.min(remaining) {
                in_run
            } else {
                read_at(file, position, MAX_HEADER.min(remaining), &mut single);
                &single
            };
            let Some(size) = record_size(head, remaining) else {
                continue;
            };
            let bytes = if in_run.len() >= size {
                &in_run[..size]
            } else {
                read_at(file, position, size, &mut single);
                &single
            };
            if bytes.len() < size {
                continue;
            }
            if let Some((record, _)) = WpilogDecoder::new(bytes).record_at(0) {
                f(&record)?;
            }
        }
        i = j;
    }
    Ok(())
}

/// The size [`WpilogDecoder::record_at`] gives the record that starts `head`, where `remaining`
/// bytes of the file start at the record and `head` holds at least the first
/// `min(MAX_HEADER, remaining)` of them; `None` where it finds no record.
fn record_size(head: &[u8], remaining: usize) -> Option<usize> {
    if remaining < 4 {
        return None;
    }
    let bitfield = *head.first()?;
    let entry_length = usize::from(bitfield & 0x3) + 1;
    let size_length = usize::from((bitfield >> 2) & 0x3) + 1;
    let timestamp_length = usize::from((bitfield >> 4) & 0x7) + 1;
    let header_length = 1 + entry_length + size_length + timestamp_length;
    if remaining < header_length {
        return None;
    }
    let size_bytes = head.get(1 + entry_length..1 + entry_length + size_length)?;
    let size = size_bytes
        .iter()
        .rev()
        .fold(0usize, |size, &byte| (size << 8) | usize::from(byte));
    (remaining - header_length >= size).then_some(header_length + size)
}

/// `buf` becomes the `length` bytes of `file` at `offset`, or as many as could be read.
fn read_at(file: &File, offset: usize, length: usize, buf: &mut Vec<u8>) {
    buf.resize(length, 0);
    let mut filled = 0;
    while filled < length {
        match read_some(file, &mut buf[filled..], (offset + filled) as u64) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    buf.truncate(filled);
}

#[cfg(unix)]
fn read_some(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buf, offset)
}

#[cfg(windows)]
fn read_some(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buf, offset)
}

impl DecodeWorker for WpilogWorker {
    fn handle(&mut self, request: Request, post: &mut dyn FnMut(Response)) -> Result<(), Abort> {
        match request {
            Request::Start(files) => self.start(files.into_iter().next().flatten(), post),
            Request::ParseField(key) => self.parse_field(key, false, post),
        }
    }

    fn backlog(&mut self, waiting: usize) {
        self.waiting = waiting;
    }

    fn idle(&mut self) {
        self.waiting = 0;
        self.burst = None;
    }
}

#[cfg(test)]
mod tests {
    use asrs_js::time::V8MathRandom;
    use asrs_log::log::SerializedLogField;

    use super::*;
    use crate::worker::run_request;

    fn record(out: &mut Vec<u8>, entry: u32, timestamp: u64, payload: &[u8]) {
        out.push(0x7f);
        out.extend(entry.to_le_bytes());
        out.extend((payload.len() as u32).to_le_bytes());
        out.extend(timestamp.to_le_bytes());
        out.extend(payload);
    }

    fn string(out: &mut Vec<u8>, text: &str) {
        out.extend((text.len() as u32).to_le_bytes());
        out.extend(text.as_bytes());
    }

    fn start(out: &mut Vec<u8>, entry: u32, timestamp: u64, name: &str, type_: &str) {
        let mut payload = vec![0];
        payload.extend(entry.to_le_bytes());
        string(&mut payload, name);
        string(&mut payload, type_);
        string(&mut payload, "");
        record(out, 0, timestamp, &payload);
    }

    fn finish(out: &mut Vec<u8>, entry: u32, timestamp: u64) {
        let mut payload = vec![1];
        payload.extend(entry.to_le_bytes());
        record(out, 0, timestamp, &payload);
    }

    fn header(extra_header_size: i32) -> Vec<u8> {
        let mut out = b"WPILOG".to_vec();
        out.extend(0x0100u16.to_le_bytes());
        out.extend(extra_header_size.to_le_bytes());
        out
    }

    fn worker() -> WpilogWorker {
        WpilogWorker::new(JsRealm::new(Box::new(V8MathRandom::from_entropy())))
    }

    fn run_start(worker: &mut WpilogWorker, file: Vec<u8>) -> Vec<Response> {
        let (responses, end) = run_request(worker, Request::Start(vec![Some(file.into())]));
        assert_eq!(end, Ok(()));
        responses
    }

    fn parse(worker: &mut WpilogWorker, key: &str) -> Option<Vec<(String, Vec<f64>)>> {
        let (responses, end) = run_request(worker, Request::ParseField(js(key)));
        assert_eq!(end, Ok(()));
        match responses.as_slice() {
            [] => None,
            [Response::Fields(fields)] => Some(
                fields
                    .iter()
                    .map(|f| {
                        (
                            f.key.as_string().unwrap(),
                            f.data.timestamps.as_slice().to_vec(),
                        )
                    })
                    .collect(),
            ),
            _ => panic!("parseField posts at most one fields message"),
        }
    }

    fn initial_keys(responses: &[Response]) -> Vec<String> {
        match responses.last() {
            Some(Response::Initial { log, is_partial }) => {
                assert!(*is_partial);
                log.fields
                    .iter()
                    .map(|(k, _)| k.as_string().unwrap())
                    .collect()
            }
            _ => panic!("start ends with an initial message"),
        }
    }

    fn fields(worker: &mut WpilogWorker, key: &str) -> Vec<(JsString, SerializedLogField)> {
        let (responses, end) = run_request(worker, Request::ParseField(js(key)));
        assert_eq!(end, Ok(()));
        match responses.as_slice() {
            [Response::Fields(fields)] => fields
                .iter()
                .map(|f| (f.key.clone(), f.data.clone()))
                .collect(),
            _ => panic!("{key}: expected one fields message"),
        }
    }

    fn on_disk(bytes: &[u8]) -> (FileData, std::path::PathBuf) {
        let path =
            std::env::temp_dir().join(format!("asrs-wpilog-worker-{}.wpilog", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let mut file = File::open(&path).unwrap();
        let mut read = Vec::new();
        std::io::Read::read_to_end(&mut file, &mut read).unwrap();
        (FileData::from_file(read, file), path)
    }

    #[test]
    fn fields_read_back_from_disk_match_the_file_in_memory() {
        let mut file = header(0);
        start(&mut file, 1, 0, "Dense", "double");
        start(&mut file, 2, 0, "Long", "string");
        start(&mut file, 3, 0, "Sparse", "int64");
        start(&mut file, 4, 0, "Tail", "raw");
        for i in 0..3000u64 {
            record(&mut file, 1, 1_000_000 + i, &(i as f64 * 0.5).to_le_bytes());
            if i % 7 == 0 {
                let text = "x".repeat(300 + i as usize % 600);
                record(&mut file, 2, 1_000_000 + i, text.as_bytes());
            }
            if i % 500 == 0 {
                for _ in 0..40 {
                    record(&mut file, 1, 1_000_000 + i, &1f64.to_le_bytes());
                }
                record(&mut file, 3, 1_000_000 + i, &(i as i64).to_le_bytes());
            }
        }
        record(&mut file, 4, 9_000_000, &[1, 2, 3]);
        file.extend([0x7f, 4, 0, 0, 0, 200, 0, 0, 0]);

        let keys = ["Dense", "Long", "Sparse", "Tail"];
        let mut memory = worker();
        run_start(&mut memory, file.clone());
        let expected: Vec<_> = keys.iter().map(|k| fields(&mut memory, k)).collect();

        let (data, path) = on_disk(&file);
        let held = Arc::clone(data.bytes());
        let mut disk = worker();
        let (_, end) = run_request(&mut disk, Request::Start(vec![Some(data)]));
        assert_eq!(end, Ok(()));
        assert_eq!(Arc::strong_count(&held), 1);
        let actual: Vec<_> = keys.iter().map(|k| fields(&mut disk, k)).collect();
        assert_eq!(actual, expected);
        assert!(matches!(&disk.bytes, Bytes::Memory(data) if data.is_empty()));

        let (data, _) = on_disk(&file);
        let mut burst = worker();
        assert_eq!(
            run_request(&mut burst, Request::Start(vec![Some(data)])).1,
            Ok(())
        );
        let mut actual = Vec::new();
        for (i, key) in keys.iter().enumerate() {
            burst.backlog(keys.len() - 1 - i);
            actual.push(fields(&mut burst, key));
            assert_eq!(burst.burst.is_some(), i + 1 < keys.len());
        }
        assert_eq!(actual, expected);

        let (data, _) = on_disk(&file);
        let mut idle = worker();
        assert_eq!(
            run_request(&mut idle, Request::Start(vec![Some(data)])).1,
            Ok(())
        );
        idle.backlog(2);
        fields(&mut idle, "Dense");
        assert!(idle.burst.is_some());
        idle.idle();
        assert!(idle.burst.is_none());
        assert_eq!(fields(&mut idle, "Long"), expected[1]);
        drop(idle);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_short_lived_entry_is_dropped_but_a_request_brings_it_back() {
        let mut file = header(0);
        start(&mut file, 1, 0, "Short", "double");
        record(&mut file, 1, 10, &1.5f64.to_le_bytes());
        finish(&mut file, 1, 999_999);
        start(&mut file, 2, 0, "Kept", "int64");
        record(&mut file, 2, 2_500_000, &7i64.to_le_bytes());
        let mut worker = worker();
        let responses = run_start(&mut worker, file);
        assert_eq!(initial_keys(&responses), ["Kept"]);
        assert_eq!(
            parse(&mut worker, "/Kept"),
            Some(vec![("Kept".to_owned(), vec![2.5])])
        );
        assert_eq!(
            parse(&mut worker, "Short"),
            Some(vec![("Short".to_owned(), vec![0.00001])])
        );
        assert_eq!(parse(&mut worker, "Missing"), None);
    }

    #[test]
    fn progress_is_posted_each_time_it_grows_by_more_than_one_percent() {
        let mut file = header(0);
        start(&mut file, 1, 0, "Value", "boolean");
        for i in 0..400 {
            record(&mut file, 1, i, &[1]);
        }
        let length = file.len() as f64;
        let mut worker = worker();
        let progress: Vec<f64> = run_start(&mut worker, file)
            .iter()
            .filter_map(|r| match r {
                Response::Progress(value) => Some(*value),
                _ => None,
            })
            .collect();
        assert!(progress.len() > 70 && progress.len() < 100);
        assert!(progress.windows(2).all(|w| w[1] - w[0] > 0.01));
        assert_eq!(progress[0], 76.0 / length);
    }

    #[test]
    fn an_indexer_trap_fails_and_a_missing_file_throws() {
        let mut worker = worker();
        let responses = run_start(&mut worker, header(-70_000));
        assert!(matches!(responses.as_slice(), [Response::Failed]));
        let (responses, end) = run_request(&mut self::worker(), Request::Start(vec![None]));
        assert!(responses.is_empty());
        assert_eq!(end, Err(Abort::Threw));
    }
}
