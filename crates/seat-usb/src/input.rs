use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use seat_core::hid::Layout;
use seat_core::keymap::{apply_actions, diff_report, key_code, scan_of, InputAction, InputSink};
use seat_core::log::{LogStyle, Logger};
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
};

use crate::driver;
use crate::presence;
use crate::winusb::{HidEndpoint, WinUsbDevice};

const REPEAT_AFTER: Duration = Duration::from_millis(500);
const REPEAT_EVERY: Duration = Duration::from_millis(33);
const READER_JOIN_TIMEOUT: Duration = Duration::from_millis(1000);
const RETRY_DELAY: Duration = Duration::from_millis(1000);

const MODIFIER_KEY_CODES: [u32; 8] = [0x1d, 0x2a, 0x38, 0x15b, 0x11d, 0x36, 0x138, 0x15c];

fn is_modifier_key_code(code: u32) -> bool {
    MODIFIER_KEY_CODES.contains(&code)
}

#[derive(Default)]
struct SendingState {
    sent: u64,
    refused: u64,
    seen: u64,
    held: u32,
}

impl SendingState {
    fn record(&mut self, ok: i32) {
        if ok != 0 {
            self.sent += 1;
        } else {
            self.refused += 1;
        }
    }
}

struct RepeatWake {
    next_fire: Option<Instant>,
    stopped: bool,
}

struct ActiveHold {
    device: Arc<WinUsbDevice>,
    endpoints: Vec<HidEndpoint>,
    over: Arc<(Mutex<bool>, Condvar)>,
}

struct InputContext {
    vid_pid: String,
    logger: Option<Logger>,
    sink: Arc<dyn InputSink>,
    stop: AtomicBool,
    stop_signal: (Mutex<bool>, Condvar),
    sending: Mutex<SendingState>,
    repeat_wake: (Mutex<RepeatWake>, Condvar),
    active: Mutex<Option<ActiveHold>>,
}

impl InputContext {
    fn note(&self, text: &str) {
        if let Some(logger) = &self.logger {
            let _ = logger.log(text);
        }
    }

    fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn set_repeat(&self, held: u32) {
        let (lock, cv) = &self.repeat_wake;
        let mut wake = lock.lock().unwrap_or_else(|e| e.into_inner());
        wake.next_fire = if held != 0 && !wake.stopped {
            Some(Instant::now() + REPEAT_AFTER)
        } else {
            None
        };
        cv.notify_all();
    }
}

struct ActionTracker<'a> {
    sink: &'a dyn InputSink,
    sent: AtomicU64,
    refused: AtomicU64,
    held: Mutex<u32>,
    changed: AtomicBool,
}

impl<'a> ActionTracker<'a> {
    fn new(sink: &'a dyn InputSink, initial_held: u32) -> Self {
        Self {
            sink,
            sent: AtomicU64::new(0),
            refused: AtomicU64::new(0),
            held: Mutex::new(initial_held),
            changed: AtomicBool::new(false),
        }
    }

    fn record(&self, ok: i32) {
        if ok != 0 {
            self.sent.fetch_add(1, Ordering::Relaxed);
        } else {
            self.refused.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl InputSink for ActionTracker<'_> {
    fn send_mouse(&self, flags: u16, x: i16, y: i16) -> i32 {
        let ok = self.sink.send_mouse(flags, x, y);
        self.record(ok);
        ok
    }

    fn send_wheel(&self, flags: u16) -> i32 {
        let ok = self.sink.send_wheel(flags);
        self.record(ok);
        ok
    }

    fn send_key(&self, scan: u32, down: bool, repeat: bool) -> i32 {
        let ok = self.sink.send_key(scan, down, repeat);
        self.record(ok);
        if !repeat && !is_modifier_key_code(scan) {
            let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
            if down {
                *held = scan;
                self.changed.store(true, Ordering::Relaxed);
            } else if *held == scan {
                *held = 0;
                self.changed.store(true, Ordering::Relaxed);
            }
        }
        ok
    }

    fn set_lights_callback(&self, cb: Box<dyn Fn(u16) + Send + Sync>) {
        self.sink.set_lights_callback(cb);
    }
}

/// Manages WinUSB HID capture and RDP input forwarding for a single `VID:PID` device.
pub struct SeatInput {
    ctx: Arc<InputContext>,
    run_thread: Option<JoinHandle<()>>,
    repeat_thread: Option<JoinHandle<()>>,
}

impl SeatInput {
    pub fn start(vid_pid: impl Into<String>, log_dir: &Path, sink: Arc<dyn InputSink>) -> Self {
        let vid_pid = vid_pid.into();
        let log_path = Self::log_path(log_dir, &vid_pid);
        let logger = Logger::open_append(&log_path, LogStyle::WorkerCrLf).ok();

        let ctx = Arc::new(InputContext {
            vid_pid,
            logger,
            sink,
            stop: AtomicBool::new(false),
            stop_signal: (Mutex::new(false), Condvar::new()),
            sending: Mutex::new(SendingState::default()),
            repeat_wake: (
                Mutex::new(RepeatWake {
                    next_fire: None,
                    stopped: false,
                }),
                Condvar::new(),
            ),
            active: Mutex::new(None),
        });

        let repeat_ctx = Arc::clone(&ctx);
        let repeat_thread = thread::spawn(move || repeat_loop(&repeat_ctx));

        let run_ctx = Arc::clone(&ctx);
        let run_thread = thread::spawn(move || run_loop(&run_ctx));

        Self {
            ctx,
            run_thread: Some(run_thread),
            repeat_thread: Some(repeat_thread),
        }
    }

    pub fn log_path(log_dir: &Path, vid_pid: &str) -> PathBuf {
        log_dir.join(format!("input-{}.log", vid_pid.replace(':', '-')))
    }

    pub fn stop(&mut self) {
        self.ctx.stop.store(true, Ordering::Release);
        {
            let (lock, cv) = &self.ctx.stop_signal;
            let mut stopped = lock.lock().unwrap_or_else(|e| e.into_inner());
            *stopped = true;
            cv.notify_all();
        }
        {
            let (lock, cv) = &self.ctx.repeat_wake;
            let mut wake = lock.lock().unwrap_or_else(|e| e.into_inner());
            wake.stopped = true;
            wake.next_fire = None;
            cv.notify_all();
        }
        if let Some(active) = self
            .ctx
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            for ep in &active.endpoints {
                active.device.abort_pipe(ep);
            }
            let (lock, cv) = &*active.over;
            let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
            *done = true;
            cv.notify_all();
        }
        if let Some(t) = self.run_thread.take() {
            let _ = t.join();
        }
        if let Some(t) = self.repeat_thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for SeatInput {
    fn drop(&mut self) {
        self.stop();
    }
}

fn elevate_current_thread() {
    // SAFETY: `GetCurrentThread` returns a valid pseudo-handle for the calling thread.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
}

fn repeat_loop(ctx: &InputContext) {
    loop {
        let wait_result = {
            let (lock, cv) = &ctx.repeat_wake;
            let mut wake = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if wake.stopped || ctx.is_stopped() {
                    return;
                }
                match wake.next_fire {
                    None => {
                        wake = cv.wait(wake).unwrap_or_else(|e| e.into_inner());
                    }
                    Some(deadline) => {
                        let now = Instant::now();
                        if now >= deadline {
                            wake.next_fire = Some(now + REPEAT_EVERY);
                            break true;
                        }
                        let (next_wake, _) = cv
                            .wait_timeout(wake, deadline - now)
                            .unwrap_or_else(|e| e.into_inner());
                        wake = next_wake;
                    }
                }
            }
        };

        if !wait_result || ctx.is_stopped() {
            return;
        }
        let mut sending = ctx.sending.lock().unwrap_or_else(|e| e.into_inner());
        if sending.held != 0 && !ctx.is_stopped() {
            let ok = ctx.sink.send_key(sending.held, true, true);
            sending.record(ok);
        }
    }
}

fn run_loop(ctx: &Arc<InputContext>) {
    elevate_current_thread();
    while !ctx.is_stopped() {
        if let Err(err) = hold(ctx) {
            let (sent, refused) = {
                let s = ctx.sending.lock().unwrap_or_else(|e| e.into_inner());
                (s.sent, s.refused)
            };
            ctx.note(&format!("{err}; sent {sent} refused {refused}"));
        }
        if ctx.is_stopped() {
            break;
        }
        let (lock, cv) = &ctx.stop_signal;
        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if *guard {
            break;
        }
        let _ = cv.wait_timeout(guard, RETRY_DELAY);
    }
}

fn apply_report(
    ctx: &InputContext,
    layout: &Layout,
    pressed: &mut HashSet<u32>,
    report: &[u8],
) {
    let mut now = pressed.clone();
    let mut axes = HashMap::new();
    if !layout.decode(report, &mut now, &mut axes) {
        return;
    }

    let actions = diff_report(pressed, &now, &axes);
    {
        let mut sending = ctx.sending.lock().unwrap_or_else(|e| e.into_inner());
        let tracker = ActionTracker::new(&*ctx.sink, sending.held);
        let _ = apply_actions(&tracker, &actions);
        sending.sent += tracker.sent.load(Ordering::Relaxed);
        sending.refused += tracker.refused.load(Ordering::Relaxed);
        if tracker.changed.load(Ordering::Relaxed) {
            let next_held = *tracker.held.lock().unwrap_or_else(|e| e.into_inner());
            sending.held = next_held;
            ctx.set_repeat(next_held);
        }
    }
    *pressed = now;
    presence::seen();
}

fn release_pressed_usages(ctx: &InputContext, usages: &[u32]) {
    let mut sorted = usages.to_vec();
    sorted.sort_unstable();
    let mut actions = Vec::new();
    for u in sorted {
        if let Some(flag) = seat_core::keymap::mouse_button_flag(u) {
            actions.push(InputAction::MouseButton { flags: flag });
        } else {
            let scan = scan_of(u);
            if scan != 0 {
                actions.push(InputAction::Key {
                    code: key_code(scan),
                    down: false,
                });
            }
        }
    }
    if actions.is_empty() {
        return;
    }
    let mut sending = ctx.sending.lock().unwrap_or_else(|e| e.into_inner());
    let tracker = ActionTracker::new(&*ctx.sink, sending.held);
    let _ = apply_actions(&tracker, &actions);
    sending.sent += tracker.sent.load(Ordering::Relaxed);
    sending.refused += tracker.refused.load(Ordering::Relaxed);
    if tracker.changed.load(Ordering::Relaxed) {
        let next_held = *tracker.held.lock().unwrap_or_else(|e| e.into_inner());
        sending.held = next_held;
        ctx.set_repeat(next_held);
    }
}

fn hold(ctx: &Arc<InputContext>) -> Result<(), String> {
    let interface_path = driver::device_interface_path(&ctx.vid_pid)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "device is not here".to_string())?;
    let dev = Arc::new(WinUsbDevice::open(&interface_path).map_err(|e| e.to_string())?);
    let discovery = dev.discover_hid_endpoints().map_err(|e| e.to_string())?;

    for note in &discovery.notes {
        ctx.note(note);
    }
    ctx.note(&format!(
        "holding {}, {} interfaces",
        ctx.vid_pid,
        discovery.endpoints.len()
    ));

    let endpoints = discovery.endpoints;
    if endpoints.is_empty() {
        return Err("no keyboard or mouse inside".to_string());
    }

    if let Some(lamps_cfg) = discovery.lamps {
        let weak_dev = Arc::downgrade(&dev);
        let weak_ctx = Arc::downgrade(ctx);
        ctx.sink.set_lights_callback(Box::new(move |flags| {
            if let Some(live_dev) = weak_dev.upgrade() {
                let msg = match live_dev.set_leds(&lamps_cfg, flags) {
                    Ok(()) => format!("lights {flags}"),
                    Err(err) => format!("lights {flags} refused {err}"),
                };
                if let Some(log_ctx) = weak_ctx.upgrade() {
                    log_ctx.note(&msg);
                }
            }
        }));
    }

    let over = Arc::new((Mutex::new(false), Condvar::new()));
    *ctx.active.lock().unwrap_or_else(|e| e.into_inner()) = Some(ActiveHold {
        device: Arc::clone(&dev),
        endpoints: endpoints.clone(),
        over: Arc::clone(&over),
    });

    let why = Arc::new(Mutex::new(None::<String>));
    let active_readers = Arc::new((Mutex::new(endpoints.len()), Condvar::new()));
    let mut pressed_sets = Vec::with_capacity(endpoints.len());

    for ep in &endpoints {
        let pressed = Arc::new(Mutex::new(HashSet::new()));
        pressed_sets.push(Arc::clone(&pressed));

        let r_ctx = Arc::clone(ctx);
        let r_dev = Arc::clone(&dev);
        let r_ep = ep.clone();
        let r_why = Arc::clone(&why);
        let r_over = Arc::clone(&over);
        let r_readers = Arc::clone(&active_readers);

        thread::spawn(move || {
            elevate_current_thread();
            let mut buf = vec![0u8; r_ep.max_packet_size.max(1)];
            let err_msg = loop {
                if r_ctx.is_stopped() {
                    break "stopped".to_string();
                }
                match r_dev.read_pipe(&r_ep, &mut buf) {
                    Ok(n) => {
                        let mut p = pressed.lock().unwrap_or_else(|e| e.into_inner());
                        apply_report(&r_ctx, &r_ep.layout, &mut p, &buf[..n]);
                        let mut s = r_ctx.sending.lock().unwrap_or_else(|e| e.into_inner());
                        s.seen += 1;
                        if s.seen % 500 == 1 {
                            r_ctx.note(&format!(
                                "reports {} sent {} refused {}",
                                s.seen, s.sent, s.refused
                            ));
                        }
                    }
                    Err(code) => {
                        break format!("endpoint {} error {code}", r_ep.endpoint & 15);
                    }
                }
            };

            {
                let mut w = r_why.lock().unwrap_or_else(|e| e.into_inner());
                if w.is_none() {
                    *w = Some(err_msg);
                }
            }
            {
                let (lock, cv) = &*r_over;
                let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
                *done = true;
                cv.notify_all();
            }
            {
                let (lock, cv) = &*r_readers;
                let mut count = lock.lock().unwrap_or_else(|e| e.into_inner());
                *count = count.saturating_sub(1);
                cv.notify_all();
            }
        });
    }

    {
        let (lock, cv) = &*over;
        let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
        while !*done && !ctx.is_stopped() {
            done = cv.wait(done).unwrap_or_else(|e| e.into_inner());
        }
    }

    for ep in &endpoints {
        dev.abort_pipe(ep);
    }

    let join_deadline = Instant::now() + READER_JOIN_TIMEOUT;
    {
        let (lock, cv) = &*active_readers;
        let mut count = lock.lock().unwrap_or_else(|e| e.into_inner());
        while *count > 0 {
            let now = Instant::now();
            if now >= join_deadline {
                break;
            }
            let (next, _) = cv
                .wait_timeout(count, join_deadline - now)
                .unwrap_or_else(|e| e.into_inner());
            count = next;
        }
    }

    *ctx.active.lock().unwrap_or_else(|e| e.into_inner()) = None;

    for pressed in pressed_sets {
        let usages: Vec<u32> = pressed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .collect();
        release_pressed_usages(ctx, &usages);
    }
    {
        let mut s = ctx.sending.lock().unwrap_or_else(|e| e.into_inner());
        s.held = 0;
        ctx.set_repeat(0);
    }

    let err = why
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .unwrap_or_else(|| "no keyboard or mouse inside".to_string());
    Err(err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use seat_core::keymap::{is_modifier_usage, key_code, scan_of};

    #[test]
    fn modifier_key_codes_match_keymap_exactly() {
        for usage in 0x07_0004_u32..=0x07_00ff {
            let scan = scan_of(usage);
            if scan == 0 {
                continue;
            }
            let code = key_code(scan);
            assert_eq!(
                is_modifier_key_code(code),
                is_modifier_usage(usage),
                "mismatch for usage {usage:#x}, code {code:#x}"
            );
        }
    }
}
