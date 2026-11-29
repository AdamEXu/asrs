use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::frame::Frame;
use super::gpu::{RenderError, Renderer, Timings};

/// One finished frame: tightly packed BGRA rows, top row first.
pub struct RenderedFrame {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    pub render_ms: f64,
    pub timings: Timings,
}

#[derive(Default)]
struct State {
    #[cfg(feature = "parity")]
    lose_device: bool,
    pending: Option<Frame>,
    latest: Option<RenderedFrame>,
    pool: Vec<Vec<u8>>,
    release_at: Option<Instant>,
    close_device_at: Option<Instant>,
    reopen: bool,
    holds_device: bool,
    holds_targets: bool,
    holds_models: bool,
    shutdown: bool,
    failure: Option<String>,
}

/// Devices opened for one frame before the thread gives up on it.
const DEVICE_ATTEMPTS: u32 = 3;

struct Shared {
    state: Mutex<State>,
    wake_thread: Condvar,
}

/// The dedicated thread that owns the wgpu device. The foreground submits immutable frames into
/// a queue of depth one where a newer frame replaces one not yet started, and is woken through
/// `waker` (in the app, a channel whose receiver calls `cx.notify`) when a frame is ready.
/// A lost device is reported on stderr and replaced, as a lost WebGL context is restored.
/// Pixel buffers circulate through a pool: give each presented buffer back with `recycle`.
pub struct RenderThread {
    shared: Arc<Shared>,
    handle: Option<JoinHandle<()>>,
    adapter: String,
}

impl RenderThread {
    pub fn spawn(waker: impl Fn() + Send + 'static) -> Result<Self, RenderError> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            wake_thread: Condvar::new(),
        });
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread_shared = shared.clone();
        let handle = std::thread::Builder::new()
            .name("field3d-render".into())
            .spawn(move || {
                let renderer = match Renderer::new() {
                    Ok(r) => {
                        thread_shared
                            .state
                            .lock()
                            .expect("render state")
                            .holds_device = true;
                        let info = r.adapter_info();
                        let _ = ready_tx.send(Ok(format!("{} ({:?})", info.name, info.backend)));
                        r
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                run(&thread_shared, Some(renderer), &waker);
            })
            .map_err(|e| RenderError::Device(e.to_string()))?;
        let adapter = ready_rx
            .recv()
            .map_err(|e| RenderError::Device(e.to_string()))??;
        Ok(RenderThread {
            shared,
            handle: Some(handle),
            adapter,
        })
    }

    pub fn adapter(&self) -> &str {
        &self.adapter
    }

    /// Latest wins: a frame still waiting is dropped in favour of this one. It also cancels the
    /// releases the thread has not done yet.
    pub fn submit(&self, frame: Frame) {
        let mut state = self.shared.state.lock().expect("render state");
        state.pending = Some(frame);
        state.release_at = None;
        state.close_device_at = None;
        self.shared.wake_thread.notify_one();
    }

    /// The newest finished frame, if one arrived since the last call. An older finished frame
    /// that was never taken has already gone back to the pool.
    pub fn take(&self) -> Option<RenderedFrame> {
        self.shared
            .state
            .lock()
            .expect("render state")
            .latest
            .take()
    }

    /// Loses the device before the next frame, as a driver reset would.
    #[cfg(feature = "parity")]
    pub fn lose_device(&self) {
        self.shared.state.lock().expect("render state").lose_device = true;
    }

    /// Why the thread ended, if it did: the device was lost and no other could be opened.
    pub fn failure(&self) -> Option<String> {
        self.shared
            .state
            .lock()
            .expect("render state")
            .failure
            .clone()
    }

    /// Once no frame came for `delay`, frees the render targets, the shadow maps, the pooled
    /// pixel buffers and the models' and textures' GPU copies. The next frame makes them again.
    pub fn release_after(&self, delay: Duration) {
        let mut state = self.shared.state.lock().expect("render state");
        state.release_at = Some(Instant::now() + delay);
        self.shared.wake_thread.notify_one();
    }

    /// Once no frame came for `delay`, closes the device with everything it holds; the thread
    /// stays, and the next frame opens a device again.
    pub fn close_device_after(&self, delay: Duration) {
        let mut state = self.shared.state.lock().expect("render state");
        state.close_device_at = Some(Instant::now() + delay);
        self.shared.wake_thread.notify_one();
    }

    /// Cancels the releases not done yet, and opens a device again if it was closed, so that
    /// the next frame does not wait for one.
    pub fn cancel_release(&self) {
        let mut state = self.shared.state.lock().expect("render state");
        state.release_at = None;
        state.close_device_at = None;
        state.reopen = true;
        self.shared.wake_thread.notify_one();
    }

    /// Whether the thread has a device open.
    pub fn holds_device(&self) -> bool {
        self.shared.state.lock().expect("render state").holds_device
    }

    /// Whether the GPU still holds models or textures.
    pub fn holds_models(&self) -> bool {
        self.shared.state.lock().expect("render state").holds_models
    }

    /// Whether the last frame's targets are still there.
    pub fn holds_targets(&self) -> bool {
        self.shared
            .state
            .lock()
            .expect("render state")
            .holds_targets
    }

    pub fn recycle(&self, buffer: Vec<u8>) {
        let mut state = self.shared.state.lock().expect("render state");
        if state.pool.len() < 4 {
            state.pool.push(buffer);
        }
    }
}

impl Drop for RenderThread {
    fn drop(&mut self) {
        if let Ok(mut state) = self.shared.state.lock() {
            state.shutdown = true;
        }
        self.shared.wake_thread.notify_one();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn run(shared: &Shared, mut slot: Option<Renderer>, waker: &dyn Fn()) {
    let mut seq = 0;
    loop {
        let (frame, mut buffer) = {
            let mut state = shared.state.lock().expect("render state");
            loop {
                if state.shutdown {
                    return;
                }
                if let Some(frame) = state.pending.take() {
                    #[cfg(feature = "parity")]
                    if std::mem::take(&mut state.lose_device)
                        && let Some(renderer) = &slot
                    {
                        renderer.lose_device();
                    }
                    let buffer = state.pool.pop().unwrap_or_default();
                    state.holds_targets = true;
                    state.holds_models = true;
                    break (frame, buffer);
                }
                if std::mem::take(&mut state.reopen) && slot.is_none() {
                    drop(state);
                    slot = Renderer::new().ok();
                    state = shared.state.lock().expect("render state");
                    state.holds_device = slot.is_some();
                    continue;
                }
                let now = Instant::now();
                if state.close_device_at.is_some_and(|at| at <= now) {
                    state.close_device_at = None;
                    state.release_at = None;
                    state.pool = Vec::new();
                    drop(state);
                    drop(slot.take());
                    state = shared.state.lock().expect("render state");
                    state.holds_device = false;
                    state.holds_targets = false;
                    state.holds_models = false;
                    continue;
                }
                if state.release_at.is_some_and(|at| at <= now) {
                    state.release_at = None;
                    state.pool = Vec::new();
                    drop(state);
                    if let Some(renderer) = &mut slot {
                        renderer.release_targets();
                        renderer.release_models();
                    }
                    state = shared.state.lock().expect("render state");
                    state.holds_targets = slot.as_ref().is_some_and(Renderer::holds_targets);
                    state.holds_models = false;
                    continue;
                }
                state = match state
                    .release_at
                    .into_iter()
                    .chain(state.close_device_at)
                    .min()
                {
                    Some(at) => {
                        let wait = at.saturating_duration_since(now);
                        shared
                            .wake_thread
                            .wait_timeout(state, wait)
                            .expect("render state")
                            .0
                    }
                    None => shared.wake_thread.wait(state).expect("render state"),
                };
            }
        };
        let start = Instant::now();
        let mut attempts = 1;
        let rendered = loop {
            let renderer = match &mut slot {
                Some(renderer) => renderer,
                None => match Renderer::new() {
                    Ok(renderer) => slot.insert(renderer),
                    Err(e) => break Err(e),
                },
            };
            match renderer.render(&frame, &mut buffer) {
                Ok(timings) => break Ok(timings),
                Err(e) if attempts == DEVICE_ATTEMPTS => break Err(e),
                Err(e) => {
                    eprintln!("asrs: 3D renderer: {e}; opening another device");
                    attempts += 1;
                    slot = None;
                }
            }
        };
        let timings = match rendered {
            Ok(timings) => timings,
            Err(error) => {
                eprintln!("asrs: 3D renderer stopped: {error}");
                let mut state = shared.state.lock().expect("render state");
                state.failure = Some(error.to_string());
                state.holds_device = false;
                drop(state);
                waker();
                return;
            }
        };
        let render_ms = start.elapsed().as_secs_f64() * 1e3;
        seq += 1;
        {
            let mut state = shared.state.lock().expect("render state");
            state.holds_device = true;
            let previous = state.latest.replace(RenderedFrame {
                seq,
                width: frame.options.width.max(1),
                height: frame.options.height.max(1),
                bgra: buffer,
                render_ms,
                timings,
            });
            if let Some(previous) = previous
                && state.pool.len() < 4
            {
                state.pool.push(previous.bgra);
            }
        }
        waker();
    }
}
