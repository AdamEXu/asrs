//! The decode-worker protocol of `HistoricalDataSource.ts` (`HistoricalDataSource_WorkerRequest`,
//! `HistoricalDataSource_WorkerResponse`) and the thread each worker runs on.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs::File;
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

use asrs_js::string::JsString;
use asrs_log::log::{SerializedLog, SerializedLogField};

/// One file main read. `file` is the open file `bytes` were read from, kept only where main read
/// a file the user chose, so a worker can drop `bytes` and read them back from disk.
#[derive(Clone)]
pub struct FileData {
    bytes: Arc<[u8]>,
    file: Option<Arc<File>>,
}

impl FileData {
    pub fn from_file(bytes: Vec<u8>, file: File) -> Self {
        FileData {
            bytes: bytes.into(),
            file: Some(Arc::new(file)),
        }
    }

    pub fn bytes(&self) -> &Arc<[u8]> {
        &self.bytes
    }

    pub fn into_parts(self) -> (Arc<[u8]>, Option<Arc<File>>) {
        (self.bytes, self.file)
    }
}

impl Deref for FileData {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.bytes
    }
}

impl From<Arc<[u8]>> for FileData {
    fn from(bytes: Arc<[u8]>) -> Self {
        FileData { bytes, file: None }
    }
}

impl From<Vec<u8>> for FileData {
    fn from(bytes: Vec<u8>) -> Self {
        FileData {
            bytes: bytes.into(),
            file: None,
        }
    }
}

impl From<&[u8]> for FileData {
    fn from(bytes: &[u8]) -> Self {
        FileData {
            bytes: bytes.into(),
            file: None,
        }
    }
}

pub enum Request {
    /// `request.data`: one slot per file main read; `None` is a file that could not be read.
    Start(Vec<Option<FileData>>),
    ParseField(JsString),
}

/// `HistoricalDataSource_WorkerFieldResponse`.
pub struct FieldResponse {
    pub key: JsString,
    pub data: SerializedLogField,
    pub generated_parent: bool,
}

pub enum Response {
    Progress(f64),
    Initial {
        log: Box<SerializedLog>,
        is_partial: bool,
    },
    Failed,
    Fields(Vec<FieldResponse>),
}

/// How a worker's `onmessage` ends without returning normally.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Abort {
    /// Any JS throw out of the handler: a DataView RangeError, a thrown string, a TypeError on
    /// an `undefined` slot. The worker stays alive and handles later requests.
    Threw,
    /// Upstream loops forever or its realm dies. The port detects it and stops instead; the
    /// worker never handles another request.
    NeverReturns,
    /// Upstream continues in a way the port does not model yet; see the text. The worker's state
    /// is then neither upstream's nor modeled, so it never handles another request.
    Unmodeled(&'static str),
}

/// One upstream worker realm: its module state lives in the implementing struct, and
/// `handle` is one `onmessage` call. Responses go to `post` in the order upstream posts them.
pub trait DecodeWorker: Send {
    fn handle(&mut self, request: Request, post: &mut dyn FnMut(Response)) -> Result<(), Abort>;

    /// Before a request on a [`WorkerThread`]: how many more requests are already queued behind
    /// it.
    fn backlog(&mut self, _waiting: usize) {}

    /// On a [`WorkerThread`], when no request is waiting.
    fn idle(&mut self) {}
}

/// What a decode thread sends back: each posted response, then `Done` when the request's
/// handler has finished (the oracle's `__oracleDone`).
pub enum WorkerMessage {
    Response(Response),
    Done(Result<(), Abort>),
}

thread_local! {
    static STOP: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// Whether the [`WorkerThread`] running this code was terminated. Decode loops poll it so a
/// terminated worker's thread ends promptly instead of finishing a request nobody will read;
/// it is always false outside a worker thread.
pub fn stop_requested() -> bool {
    STOP.with(|stop| {
        stop.borrow()
            .as_ref()
            .is_some_and(|s| s.load(Ordering::Relaxed))
    })
}

/// A worker on its own OS thread, named `decode-<id>`. Requests are handled in order. After a
/// `NeverReturns` or `Unmodeled` abort the thread drops every later request without answering,
/// as the stuck upstream worker would.
pub struct WorkerThread {
    requests: Option<Sender<Request>>,
    messages: Receiver<WorkerMessage>,
    terminated: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl WorkerThread {
    pub fn spawn(id: &str, worker: Box<dyn DecodeWorker>) -> std::io::Result<Self> {
        Self::spawn_notifying(id, worker, || {})
    }

    /// [`Self::spawn`], calling `notify` on the decode thread after each message it sends, so
    /// an event loop can wait for messages without blocking in [`Self::recv`].
    pub fn spawn_notifying(
        id: &str,
        mut worker: Box<dyn DecodeWorker>,
        notify: impl Fn() + Send + 'static,
    ) -> std::io::Result<Self> {
        let (request_tx, request_rx) = channel::<Request>();
        let (message_tx, message_rx) = channel();
        let terminated = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&terminated);
        let thread = std::thread::Builder::new()
            .name(format!("decode-{id}"))
            .spawn(move || {
                STOP.with(|s| *s.borrow_mut() = Some(Arc::clone(&stop)));
                let send = |message| {
                    if !stop.load(Ordering::Acquire) && message_tx.send(message).is_ok() {
                        notify();
                    }
                };
                let mut stuck = false;
                let mut queue = VecDeque::new();
                loop {
                    queue.extend(request_rx.try_iter());
                    let request = match queue.pop_front() {
                        Some(request) => request,
                        None => {
                            if !stuck {
                                worker.idle();
                            }
                            match request_rx.recv() {
                                Ok(request) => request,
                                Err(_) => break,
                            }
                        }
                    };
                    if stuck || stop.load(Ordering::Acquire) {
                        continue;
                    }
                    queue.extend(request_rx.try_iter());
                    worker.backlog(queue.len());
                    let end = worker.handle(request, &mut |response| {
                        send(WorkerMessage::Response(response));
                    });
                    stuck = matches!(end, Err(Abort::NeverReturns | Abort::Unmodeled(_)));
                    send(WorkerMessage::Done(end));
                }
            })?;
        Ok(WorkerThread {
            requests: Some(request_tx),
            messages: message_rx,
            terminated,
            thread: Some(thread),
        })
    }

    pub fn post(&self, request: Request) {
        if let Some(requests) = &self.requests {
            let _ = requests.send(request);
        }
    }

    /// The next message, or `None` once the worker is terminated or its thread has ended.
    pub fn recv(&self) -> Option<WorkerMessage> {
        if self.terminated.load(Ordering::Acquire) {
            return None;
        }
        self.messages.recv().ok()
    }

    pub fn try_recv(&self) -> Option<WorkerMessage> {
        if self.terminated.load(Ordering::Acquire) {
            return None;
        }
        self.messages.try_recv().ok()
    }

    /// `terminate()`: nothing more is delivered and no further request is handled. A request
    /// already running stops at the next [`stop_requested`] check in its decode loop, with
    /// its messages discarded.
    pub fn terminate(&mut self) {
        self.terminated.store(true, Ordering::Release);
        self.requests = None;
    }

    /// Whether the OS thread has exited.
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }
}

impl Drop for WorkerThread {
    fn drop(&mut self) {
        self.terminate();
    }
}

pub fn run_request(
    worker: &mut dyn DecodeWorker,
    request: Request,
) -> (Vec<Response>, Result<(), Abort>) {
    let mut responses = Vec::new();
    let end = worker.handle(request, &mut |response| responses.push(response));
    (responses, end)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo;

    impl DecodeWorker for Echo {
        fn handle(
            &mut self,
            request: Request,
            post: &mut dyn FnMut(Response),
        ) -> Result<(), Abort> {
            match request {
                Request::Start(_) => {
                    post(Response::Progress(0.5));
                    Err(Abort::NeverReturns)
                }
                Request::ParseField(_) => {
                    post(Response::Failed);
                    Ok(())
                }
            }
        }
    }

    #[test]
    fn a_thread_answers_in_order_and_goes_silent_after_never_returns() {
        let mut worker = WorkerThread::spawn("test", Box::new(Echo)).unwrap();
        worker.post(Request::ParseField(JsString::from("a")));
        worker.post(Request::Start(vec![]));
        worker.post(Request::ParseField(JsString::from("b")));
        let mut seen = Vec::new();
        for _ in 0..4 {
            seen.push(match worker.recv().unwrap() {
                WorkerMessage::Response(Response::Progress(_)) => "progress",
                WorkerMessage::Response(Response::Failed) => "failed",
                WorkerMessage::Response(_) => "other",
                WorkerMessage::Done(Ok(())) => "done",
                WorkerMessage::Done(Err(_)) => "aborted",
            });
        }
        assert_eq!(seen, ["failed", "done", "progress", "aborted"]);
        assert!(
            worker
                .messages
                .recv_timeout(std::time::Duration::from_millis(100))
                .is_err()
        );
        worker.terminate();
        assert!(worker.recv().is_none());
    }

    struct Hints {
        gate: Option<Receiver<()>>,
        seen: Sender<String>,
    }

    impl DecodeWorker for Hints {
        fn handle(&mut self, _: Request, _: &mut dyn FnMut(Response)) -> Result<(), Abort> {
            if let Some(gate) = self.gate.take() {
                gate.recv().unwrap();
            }
            Ok(())
        }

        fn backlog(&mut self, waiting: usize) {
            self.seen.send(format!("backlog {waiting}")).unwrap();
        }

        fn idle(&mut self) {
            self.seen.send("idle".to_owned()).unwrap();
        }
    }

    #[test]
    fn a_thread_tells_its_worker_how_many_requests_wait_and_when_none_do() {
        let (open, gate) = channel();
        let (seen, hints) = channel();
        let gate = Some(gate);
        let worker = WorkerThread::spawn("test", Box::new(Hints { gate, seen })).unwrap();
        assert_eq!(hints.recv().unwrap(), "idle");
        worker.post(Request::ParseField(JsString::from("a")));
        assert_eq!(hints.recv().unwrap(), "backlog 0");
        for key in ["b", "c"] {
            worker.post(Request::ParseField(JsString::from(key)));
        }
        open.send(()).unwrap();
        let rest: Vec<String> = (0..3).map(|_| hints.recv().unwrap()).collect();
        assert_eq!(rest, ["backlog 1", "backlog 0", "idle"]);
    }
}
