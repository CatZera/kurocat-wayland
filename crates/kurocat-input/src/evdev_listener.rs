//! Read-only Linux `evdev` scanner and background hotplug listener (`/dev/input/event*`).
//!
//! Opens keyboard, mouse, and touchpad event nodes strictly read-only and non-exclusively
//! (`O_RDONLY | O_NONBLOCK | O_CLOEXEC`, **never** calling `grab()`), multiplexes them on a
//! single background thread via `poll(2)`, rescans periodically (default every 3s) for newly
//! connected USB/Bluetooth peripherals, and degrades gracefully to
//! [`InputAccessStatus::PermissionDenied`] with actionable `input` group / ACL instructions
//! when `/dev/input/event*` is unreadable (ADR 0005).

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use evdev::{
    AbsInfo, AbsoluteAxisCode, Device, EventSummary, EventType, InputEvent, KeyCode, PropType,
    RelativeAxisCode, SynchronizationCode,
};

use crate::events::{GlobalInputEvent, InputAccessStatus, MouseBtn};
use crate::hotkey::{HotkeyMatcher, HotkeyParseError, DEFAULT_PAUSE_HOTKEY};
use crate::xkb::{XkbConfig, XkbTranslator};

/// Default Linux input device directory.
pub const DEFAULT_INPUT_DIR: &str = "/dev/input";

/// Default interval between hotplug rescans for newly attached USB/Bluetooth input devices.
pub const DEFAULT_HOTPLUG_RESCAN_INTERVAL: Duration = Duration::from_secs(3);

/// Maximum `poll(2)` wait slice so external `Arc<AtomicBool>` stop flips always exit promptly
/// even if the caller flips the atomic directly without calling [`EvdevListenerHandle::stop`].
const MAX_POLL_SLICE_MS: i32 = 100;

/// Linux `input-event-codes.h` button range (`BTN_MISC..BTN_DIGI_END`) excluded from XKB keymap translation.
const EVDEV_BTN_RANGE_START: u16 = 0x0100;
const EVDEV_BTN_RANGE_END: u16 = 0x0160;

/// Capabilities detected on an `evdev` character device.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeviceCapabilities {
    pub is_keyboard: bool,
    pub is_mouse: bool,
    pub is_touchpad: bool,
}

impl DeviceCapabilities {
    /// Returns `true` for mice, trackballs, pointing sticks, and touchpads.
    #[inline]
    pub fn is_pointer(self) -> bool {
        self.is_mouse || self.is_touchpad
    }

    /// Returns `true` when the device should be monitored by `kurocat-input`.
    #[inline]
    pub fn is_relevant(self) -> bool {
        self.is_keyboard || self.is_pointer()
    }
}

/// Classify an opened `evdev::Device` into genuine keyboard, relative mouse, and/or touchpad.
pub fn classify_device(device: &Device) -> DeviceCapabilities {
    let events = device.supported_events();
    let keys = device.supported_keys();
    let rel = device.supported_relative_axes();
    let abs = device.supported_absolute_axes();
    let props = device.properties();

    let is_keyboard = events.contains(EventType::KEY)
        && keys.is_some_and(|k| k.contains(KeyCode::KEY_A) || k.contains(KeyCode::KEY_SPACE));

    let is_mouse = events.contains(EventType::RELATIVE)
        && rel.is_some_and(|r| {
            r.contains(RelativeAxisCode::REL_X) && r.contains(RelativeAxisCode::REL_Y)
        });

    let has_abs_xy = events.contains(EventType::ABSOLUTE)
        && abs.is_some_and(|a| {
            (a.contains(AbsoluteAxisCode::ABS_MT_POSITION_X)
                && a.contains(AbsoluteAxisCode::ABS_MT_POSITION_Y))
                || (a.contains(AbsoluteAxisCode::ABS_X) && a.contains(AbsoluteAxisCode::ABS_Y))
        });

    let is_stylus = keys.is_some_and(|k| {
        k.contains(KeyCode::BTN_TOOL_PEN)
            || k.contains(KeyCode::BTN_TOOL_RUBBER)
            || k.contains(KeyCode::BTN_STYLUS)
    });
    let is_gamepad =
        keys.is_some_and(|k| k.contains(KeyCode::BTN_SOUTH) || k.contains(KeyCode::BTN_EAST));
    let has_touchpad_tool = keys.is_some_and(|k| {
        k.contains(KeyCode::BTN_TOOL_FINGER)
            || (k.contains(KeyCode::BTN_TOUCH)
                && props.contains(PropType::POINTER)
                && !props.contains(PropType::DIRECT))
    });

    let is_touchpad = has_abs_xy && !is_stylus && !is_gamepad && has_touchpad_tool;

    DeviceCapabilities {
        is_keyboard,
        is_mouse,
        is_touchpad,
    }
}

/// Probe `dir` (typically `/dev/input`) read-only and report whether global keyboard/pointer
/// devices are accessible, inaccessible due to permissions, or absent.
///
/// Never panics on nonexistent, empty, non-device, or unreadable directories.
pub fn scan_input_dir(dir: &Path) -> InputAccessStatus {
    let existing = HashMap::new();
    let step = scan_dir_step(dir, &existing);
    compute_access_status(dir, step.newly_opened.values(), step.permission_denied)
}

/// Probe `/dev/input` read-only and return [`InputAccessStatus`].
pub fn scan_default_input_dir() -> InputAccessStatus {
    scan_input_dir(Path::new(DEFAULT_INPUT_DIR))
}

/// Runtime configuration for the background `evdev` global input listener.
#[derive(Debug, Clone)]
pub struct EvdevListenerConfig {
    /// Directory containing `event*` nodes (defaults to `/dev/input`).
    pub input_dir: PathBuf,
    /// Interval for periodic hotplug rescans (defaults to 3s).
    pub rescan_interval: Duration,
    /// Optional explicit XKB configuration override (merged onto environment + compositor config).
    pub xkb_override: Option<XkbConfig>,
    /// Initial pause hotkey chord specification (`"Alt+Shift+P"` by default; `""` disables).
    pub pause_hotkey: String,
    /// Enable global expression hotkeys (`Alt+Shift+0..=6`, `true` by default).
    pub expression_hotkeys_enabled: bool,
}

impl Default for EvdevListenerConfig {
    fn default() -> Self {
        Self {
            input_dir: PathBuf::from(DEFAULT_INPUT_DIR),
            rescan_interval: DEFAULT_HOTPLUG_RESCAN_INTERVAL,
            xkb_override: None,
            pause_hotkey: DEFAULT_PAUSE_HOTKEY.to_string(),
            expression_hotkeys_enabled: true,
        }
    }
}

/// Bundle returned by [`spawn_evdev_listener`].
pub struct StartedEvdevListener {
    pub initial_status: InputAccessStatus,
    pub events: mpsc::Receiver<GlobalInputEvent>,
    pub handle: EvdevListenerHandle,
}

/// Control handle for a running background `evdev` listener thread.
///
/// Dropping this handle automatically signals the stop flag, wakes the poller, and joins
/// the background thread cleanly.
pub struct EvdevListenerHandle {
    stop: Arc<AtomicBool>,
    wake_fd: Option<OwnedFd>,
    status: Arc<Mutex<InputAccessStatus>>,
    hotkeys: Arc<Mutex<HotkeyMatcher>>,
    join_handle: Option<JoinHandle<()>>,
}

impl EvdevListenerHandle {
    /// Shared stop flag observed by the background listener loop.
    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stop)
    }

    /// Signal the background listener thread to stop immediately.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.wake_poller();
    }

    /// Read the most recent [`InputAccessStatus`] (updated on every hotplug rescan).
    pub fn status(&self) -> InputAccessStatus {
        self.status
            .lock()
            .map(|g| g.clone())
            .unwrap_or(InputAccessStatus::NoDevices)
    }

    /// Update the live `pauseHotkey` chord without restarting the listener (`""` disables).
    pub fn set_pause_hotkey(&self, spec: &str) -> Result<(), HotkeyParseError> {
        if let Ok(mut guard) = self.hotkeys.lock() {
            guard.set_pause_hotkey(spec)?;
        }
        Ok(())
    }

    /// Enable or disable global expression hotkeys (`0..=6`) on the fly.
    pub fn set_expression_hotkeys_enabled(&self, enabled: bool) {
        if let Ok(mut guard) = self.hotkeys.lock() {
            guard.set_expression_hotkeys_enabled(enabled);
        }
    }

    /// Stop the listener thread and block until it has exited cleanly.
    pub fn shutdown(mut self) {
        self.stop_and_join();
    }

    fn wake_poller(&self) {
        if let Some(fd) = &self.wake_fd {
            let one: u64 = 1;
            let _ = unsafe {
                libc::write(
                    fd.as_raw_fd(),
                    (&raw const one).cast(),
                    std::mem::size_of::<u64>(),
                )
            };
        }
    }

    fn stop_and_join(&mut self) {
        self.stop();
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for EvdevListenerHandle {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

/// Spawn the background `evdev` + `xkbcommon` global input listener returning an
/// `mpsc::Receiver<GlobalInputEvent>` stream.
pub fn spawn_evdev_listener(config: EvdevListenerConfig) -> StartedEvdevListener {
    let (tx, rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let (initial_status, handle) = spawn_evdev_listener_with_callback(config, stop, move |event| {
        let _ = tx.send(event);
    });
    StartedEvdevListener {
        initial_status,
        events: rx,
        handle,
    }
}

/// Spawn the background `evdev` + `xkbcommon` listener invoking `on_event` for each
/// [`GlobalInputEvent`] until `stop` becomes `true`.
pub fn spawn_evdev_listener_with_callback<F>(
    config: EvdevListenerConfig,
    stop: Arc<AtomicBool>,
    mut on_event: F,
) -> (InputAccessStatus, EvdevListenerHandle)
where
    F: FnMut(GlobalInputEvent) + Send + 'static,
{
    let mut initial_devices: HashMap<PathBuf, MonitoredDevice> = HashMap::new();
    let first_scan = scan_dir_step(&config.input_dir, &initial_devices);
    initial_devices.extend(first_scan.newly_opened);
    let initial_status = compute_access_status(
        &config.input_dir,
        initial_devices.values(),
        first_scan.permission_denied,
    );

    if let InputAccessStatus::PermissionDenied { hint } = &initial_status {
        tracing::warn!("{hint}");
    }

    let status_shared = Arc::new(Mutex::new(initial_status.clone()));
    let mut matcher = HotkeyMatcher::new(None, config.expression_hotkeys_enabled);
    if let Err(err) = matcher.set_pause_hotkey(&config.pause_hotkey) {
        tracing::warn!(
            "ignoring invalid pauseHotkey {:?}, falling back to disabled: {err}",
            config.pause_hotkey
        );
    }
    let hotkeys_shared = Arc::new(Mutex::new(matcher));

    let wake_fd = create_wake_eventfd();
    let thread_wake_raw: Option<RawFd> = wake_fd.as_ref().map(AsRawFd::as_raw_fd);

    let thread_stop = Arc::clone(&stop);
    let thread_status = Arc::clone(&status_shared);
    let thread_hotkeys = Arc::clone(&hotkeys_shared);

    let spawn_res = thread::Builder::new()
        .name("kurocat-evdev".to_string())
        .spawn(move || {
            run_listener_loop(
                config,
                initial_devices,
                thread_stop,
                thread_wake_raw,
                thread_status,
                thread_hotkeys,
                &mut on_event,
            );
        });

    let join_handle = match spawn_res {
        Ok(handle) => Some(handle),
        Err(err) => {
            tracing::error!("failed to spawn kurocat-evdev listener thread: {err}");
            None
        }
    };

    let handle = EvdevListenerHandle {
        stop,
        wake_fd,
        status: status_shared,
        hotkeys: hotkeys_shared,
        join_handle,
    };

    (initial_status, handle)
}

fn create_wake_eventfd() -> Option<OwnedFd> {
    let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
    if fd < 0 {
        None
    } else {
        // SAFETY: `eventfd` returned a fresh valid file descriptor owned exclusively here.
        Some(unsafe { std::os::fd::FromRawFd::from_raw_fd(fd) })
    }
}

fn drain_eventfd(fd: RawFd) {
    let mut scratch: u64 = 0;
    loop {
        let n = unsafe { libc::read(fd, (&raw mut scratch).cast(), std::mem::size_of::<u64>()) };
        if n <= 0 {
            break;
        }
    }
}

struct MonitoredDevice {
    device: Device,
    caps: DeviceCapabilities,
    state: PerDeviceStreamState,
}

#[derive(Debug, Default)]
struct PerDeviceStreamState {
    held_evdev_keys: HashSet<u16>,
    pending_rel_dx: f32,
    pending_rel_dy: f32,
    touchpad: TouchpadMotionTracker,
}

/// Converts laptop touchpad `EV_ABS` events into smooth relative `(dx, dy)` deltas
/// while suppressing cursor jumps across finger lifts and multi-finger scroll gestures.
#[derive(Debug, Clone)]
struct TouchpadMotionTracker {
    scale_x: f32,
    scale_y: f32,
    mt_slot: i32,
    seen_mt: bool,
    two_or_more_fingers: bool,
    active_fingers: [bool; 3],
    last_x: Option<i32>,
    last_y: Option<i32>,
    pending_dx: f32,
    pending_dy: f32,
}

impl Default for TouchpadMotionTracker {
    fn default() -> Self {
        Self {
            scale_x: 0.35,
            scale_y: 0.35,
            mt_slot: 0,
            seen_mt: false,
            two_or_more_fingers: false,
            active_fingers: [false; 3],
            last_x: None,
            last_y: None,
            pending_dx: 0.0,
            pending_dy: 0.0,
        }
    }
}

impl TouchpadMotionTracker {
    fn from_device(device: &Device) -> Self {
        let mut tracker = Self::default();
        if let Ok(iter) = device.get_absinfo() {
            let mut x_info: Option<AbsInfo> = None;
            let mut y_info: Option<AbsInfo> = None;
            for (axis, info) in iter {
                if axis == AbsoluteAxisCode::ABS_MT_POSITION_X {
                    x_info = Some(info);
                } else if axis == AbsoluteAxisCode::ABS_MT_POSITION_Y {
                    y_info = Some(info);
                } else if axis == AbsoluteAxisCode::ABS_X && x_info.is_none() {
                    x_info = Some(info);
                } else if axis == AbsoluteAxisCode::ABS_Y && y_info.is_none() {
                    y_info = Some(info);
                }
            }
            if let Some(ix) = x_info {
                tracker.scale_x = compute_touchpad_axis_scale(ix);
            }
            if let Some(iy) = y_info {
                tracker.scale_y = compute_touchpad_axis_scale(iy);
            }
        }
        tracker
    }

    fn on_tool_key(&mut self, key: KeyCode, val: i32) {
        let down = val != 0;
        match key {
            KeyCode::BTN_TOOL_DOUBLETAP => {
                self.active_fingers[0] = down;
                self.update_multi_finger_flag();
            }
            KeyCode::BTN_TOOL_TRIPLETAP => {
                self.active_fingers[1] = down;
                self.update_multi_finger_flag();
            }
            KeyCode::BTN_TOOL_QUADTAP => {
                self.active_fingers[2] = down;
                self.update_multi_finger_flag();
            }
            KeyCode::BTN_TOUCH if !down => {
                self.active_fingers = [false; 3];
                self.two_or_more_fingers = false;
                self.reset_anchor();
            }
            KeyCode::BTN_TOOL_FINGER if !down => {
                self.reset_anchor();
            }
            _ => {}
        }
    }

    fn on_abs(&mut self, axis: AbsoluteAxisCode, val: i32) {
        match axis {
            AbsoluteAxisCode::ABS_MT_SLOT => {
                self.mt_slot = val;
            }
            AbsoluteAxisCode::ABS_MT_TRACKING_ID => {
                self.seen_mt = true;
                if self.mt_slot == 0 && val < 0 {
                    self.reset_anchor();
                }
            }
            AbsoluteAxisCode::ABS_MT_POSITION_X => {
                self.seen_mt = true;
                if self.mt_slot == 0 {
                    self.record_x(val);
                }
            }
            AbsoluteAxisCode::ABS_MT_POSITION_Y => {
                self.seen_mt = true;
                if self.mt_slot == 0 {
                    self.record_y(val);
                }
            }
            AbsoluteAxisCode::ABS_X if !self.seen_mt => {
                self.record_x(val);
            }
            AbsoluteAxisCode::ABS_Y if !self.seen_mt => {
                self.record_y(val);
            }
            _ => {}
        }
    }

    fn take_motion_delta(&mut self) -> Option<(f32, f32)> {
        let dx = self.pending_dx;
        let dy = self.pending_dy;
        self.pending_dx = 0.0;
        self.pending_dy = 0.0;
        if dx.abs() > f32::EPSILON || dy.abs() > f32::EPSILON {
            Some((dx, dy))
        } else {
            None
        }
    }

    fn update_multi_finger_flag(&mut self) {
        let next = self.active_fingers.iter().any(|&f| f);
        if next != self.two_or_more_fingers {
            self.two_or_more_fingers = next;
            self.reset_anchor();
        }
    }

    fn reset_anchor(&mut self) {
        self.last_x = None;
        self.last_y = None;
    }

    fn record_x(&mut self, x: i32) {
        if self.two_or_more_fingers {
            self.last_x = None;
            return;
        }
        if let Some(prev) = self.last_x {
            self.pending_dx += (x.saturating_sub(prev) as f32) * self.scale_x;
        }
        self.last_x = Some(x);
    }

    fn record_y(&mut self, y: i32) {
        if self.two_or_more_fingers {
            self.last_y = None;
            return;
        }
        if let Some(prev) = self.last_y {
            self.pending_dy += (y.saturating_sub(prev) as f32) * self.scale_y;
        }
        self.last_y = Some(y);
    }
}

fn compute_touchpad_axis_scale(info: AbsInfo) -> f32 {
    if info.resolution() > 0 {
        (12.0 / (info.resolution() as f32)).clamp(0.05, 2.0)
    } else {
        let span = info.maximum().saturating_sub(info.minimum());
        if span > 0 {
            (900.0 / (span as f32)).clamp(0.05, 2.0)
        } else {
            0.35
        }
    }
}

struct ScanStepResult {
    newly_opened: HashMap<PathBuf, MonitoredDevice>,
    permission_denied: usize,
}

fn is_event_node_name(name: &str) -> bool {
    name.strip_prefix("event")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

/// Open an `evdev` device node strictly read-only (`O_RDONLY | O_NONBLOCK | O_CLOEXEC`),
/// never requesting write access and never calling `grab()`.
fn open_evdev_readonly(path: &Path) -> io::Result<Device> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)?;
    Device::from_fd(OwnedFd::from(file))
}

fn scan_dir_step(dir: &Path, already_open: &HashMap<PathBuf, MonitoredDevice>) -> ScanStepResult {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            return ScanStepResult {
                newly_opened: HashMap::new(),
                permission_denied: 1,
            };
        }
        Err(_) => {
            return ScanStepResult {
                newly_opened: HashMap::new(),
                permission_denied: 0,
            };
        }
    };

    let mut newly_opened = HashMap::new();
    let mut permission_denied = 0usize;

    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            continue;
        };
        if !is_event_node_name(name_str) {
            continue;
        }

        let path = entry.path();
        if already_open.contains_key(&path) || newly_opened.contains_key(&path) {
            continue;
        }

        match open_evdev_readonly(&path) {
            Ok(device) => {
                let caps = classify_device(&device);
                if caps.is_relevant() {
                    let mut state = PerDeviceStreamState::default();
                    if caps.is_touchpad {
                        state.touchpad = TouchpadMotionTracker::from_device(&device);
                    }
                    tracing::debug!(
                        "monitoring evdev device {} ({:?}, keyboard={}, mouse={}, touchpad={})",
                        path.display(),
                        device.name().unwrap_or("unknown"),
                        caps.is_keyboard,
                        caps.is_mouse,
                        caps.is_touchpad,
                    );
                    newly_opened.insert(
                        path,
                        MonitoredDevice {
                            device,
                            caps,
                            state,
                        },
                    );
                }
            }
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                permission_denied += 1;
            }
            Err(_) => {
                // Non-evdev regular file, disconnected node, or unsupported character device.
            }
        }
    }

    ScanStepResult {
        newly_opened,
        permission_denied,
    }
}

fn compute_access_status<'a>(
    dir: &Path,
    devices: impl Iterator<Item = &'a MonitoredDevice>,
    permission_denied: usize,
) -> InputAccessStatus {
    let mut keyboards = 0usize;
    let mut pointers = 0usize;
    for dev in devices {
        if dev.caps.is_keyboard {
            keyboards += 1;
        }
        if dev.caps.is_pointer() {
            pointers += 1;
        }
    }

    if keyboards > 0 || pointers > 0 {
        InputAccessStatus::Active {
            keyboards,
            pointers,
        }
    } else if permission_denied > 0 {
        InputAccessStatus::PermissionDenied {
            hint: InputAccessStatus::permission_denied_hint(dir),
        }
    } else {
        InputAccessStatus::NoDevices
    }
}

/// Pure event-stream translator coordinating `XkbTranslator`, `HotkeyMatcher`,
/// multi-keyboard keycode refcounting, and mouse/touchpad motion coalescing.
struct EvdevEventProcessor {
    xkb: XkbTranslator,
    /// Number of currently open devices holding a raw `evdev` keycode down.
    physical_key_holders: HashMap<u16, usize>,
    /// Number of depressed physical keycodes mapping to a logical `key_id` (e.g. `Control_L` + `ctrl:nocaps`).
    logical_key_holders: HashMap<String, usize>,
}

impl EvdevEventProcessor {
    fn new(xkb: XkbTranslator) -> Self {
        Self {
            xkb,
            physical_key_holders: HashMap::new(),
            logical_key_holders: HashMap::new(),
        }
    }

    fn handle_raw_event<F>(
        &mut self,
        caps: DeviceCapabilities,
        dev_state: &mut PerDeviceStreamState,
        hotkeys: &HotkeyMatcher,
        event: InputEvent,
        emit: &mut F,
    ) where
        F: FnMut(GlobalInputEvent),
    {
        match event.destructure() {
            EventSummary::Key(_, key_code, value) => {
                // 1. Touchpad multi-touch tool flags
                if caps.is_touchpad && is_touchpad_tool_key(key_code) {
                    dev_state.touchpad.on_tool_key(key_code, value);
                    return;
                }

                // 2. Mouse & clickpad buttons (ignore auto-repeat value == 2)
                if let Some(button) = map_mouse_button(key_code) {
                    if value == 0 || value == 1 {
                        emit(GlobalInputEvent::MouseButton {
                            button,
                            pressed: value == 1,
                        });
                    }
                    return;
                }

                // 3. Exclude non-keyboard BTN_* codes (0x100..0x160) from XKB translation
                let raw_code = key_code.code();
                if !caps.is_keyboard
                    || (EVDEV_BTN_RANGE_START..EVDEV_BTN_RANGE_END).contains(&raw_code)
                {
                    return;
                }

                match value {
                    1 => self.on_keyboard_press(raw_code, dev_state, hotkeys, emit),
                    0 => self.on_keyboard_release(raw_code, dev_state, emit),
                    // value == 2 is kernel autorepeat; never re-feed into xkb::State or hotkeys.
                    _ => {}
                }
            }
            EventSummary::RelativeAxis(_, axis, value) if caps.is_mouse => match axis {
                RelativeAxisCode::REL_X => dev_state.pending_rel_dx += value as f32,
                RelativeAxisCode::REL_Y => dev_state.pending_rel_dy += value as f32,
                _ => {}
            },
            EventSummary::AbsoluteAxis(_, axis, value) if caps.is_touchpad => {
                dev_state.touchpad.on_abs(axis, value);
            }
            EventSummary::Synchronization(_, SynchronizationCode::SYN_REPORT, _) => {
                let mut dx = dev_state.pending_rel_dx;
                let mut dy = dev_state.pending_rel_dy;
                dev_state.pending_rel_dx = 0.0;
                dev_state.pending_rel_dy = 0.0;

                if let Some((tdx, tdy)) = dev_state.touchpad.take_motion_delta() {
                    dx += tdx;
                    dy += tdy;
                }

                if dx.abs() > f32::EPSILON || dy.abs() > f32::EPSILON {
                    emit(GlobalInputEvent::MouseMove { dx, dy });
                }
            }
            _ => {}
        }
    }

    /// Release any keys still marked down when a USB/Bluetooth keyboard disconnects mid-press.
    fn release_disconnected_device_keys<F>(
        &mut self,
        dev_state: &mut PerDeviceStreamState,
        emit: &mut F,
    ) where
        F: FnMut(GlobalInputEvent),
    {
        let held: Vec<u16> = dev_state.held_evdev_keys.drain().collect();
        for raw_code in held {
            self.decrement_physical_key(raw_code, emit);
        }
    }

    fn on_keyboard_press<F>(
        &mut self,
        raw_code: u16,
        dev_state: &mut PerDeviceStreamState,
        hotkeys: &HotkeyMatcher,
        emit: &mut F,
    ) where
        F: FnMut(GlobalInputEvent),
    {
        if !dev_state.held_evdev_keys.insert(raw_code) {
            return;
        }
        let phys_count = self.physical_key_holders.entry(raw_code).or_insert(0);
        *phys_count += 1;
        if *phys_count != 1 {
            return;
        }

        if let Some(translated) = self.xkb.key_down(raw_code) {
            let logical_count = self
                .logical_key_holders
                .entry(translated.key_id.clone())
                .or_insert(0);
            *logical_count += 1;
            if *logical_count == 1 {
                emit(GlobalInputEvent::KeyDown {
                    key_id: translated.key_id.clone(),
                    is_left_hand: translated.is_left_hand,
                });
            }

            if let Some(hotkey_event) =
                hotkeys.match_key_down(translated.modifiers, &translated.key_id)
            {
                emit(hotkey_event);
            }
        }
    }

    fn on_keyboard_release<F>(
        &mut self,
        raw_code: u16,
        dev_state: &mut PerDeviceStreamState,
        emit: &mut F,
    ) where
        F: FnMut(GlobalInputEvent),
    {
        if !dev_state.held_evdev_keys.remove(&raw_code) {
            return;
        }
        self.decrement_physical_key(raw_code, emit);
    }

    fn decrement_physical_key<F>(&mut self, raw_code: u16, emit: &mut F)
    where
        F: FnMut(GlobalInputEvent),
    {
        let reached_zero = match self.physical_key_holders.get_mut(&raw_code) {
            Some(count) if *count > 1 => {
                *count -= 1;
                false
            }
            Some(_) => {
                self.physical_key_holders.remove(&raw_code);
                true
            }
            None => false,
        };

        if reached_zero {
            if let Some(translated) = self.xkb.key_up(raw_code) {
                let emit_up = match self.logical_key_holders.get_mut(&translated.key_id) {
                    Some(count) if *count > 1 => {
                        *count -= 1;
                        false
                    }
                    Some(_) => {
                        self.logical_key_holders.remove(&translated.key_id);
                        true
                    }
                    None => true,
                };
                if emit_up {
                    emit(GlobalInputEvent::KeyUp {
                        key_id: translated.key_id,
                    });
                }
            }
        }
    }
}

fn map_mouse_button(key: KeyCode) -> Option<MouseBtn> {
    match key {
        KeyCode::BTN_LEFT => Some(MouseBtn::Left),
        KeyCode::BTN_RIGHT => Some(MouseBtn::Right),
        KeyCode::BTN_MIDDLE => Some(MouseBtn::Middle),
        KeyCode::BTN_SIDE | KeyCode::BTN_BACK => Some(MouseBtn::Back),
        KeyCode::BTN_EXTRA | KeyCode::BTN_FORWARD => Some(MouseBtn::Forward),
        KeyCode::BTN_TASK => Some(MouseBtn::Other(key.code())),
        _ => None,
    }
}

fn is_touchpad_tool_key(key: KeyCode) -> bool {
    matches!(
        key,
        KeyCode::BTN_TOUCH
            | KeyCode::BTN_TOOL_FINGER
            | KeyCode::BTN_TOOL_DOUBLETAP
            | KeyCode::BTN_TOOL_TRIPLETAP
            | KeyCode::BTN_TOOL_QUADTAP
            | KeyCode::BTN_TOOL_QUINTTAP
    )
}

fn run_listener_loop<F>(
    config: EvdevListenerConfig,
    mut devices: HashMap<PathBuf, MonitoredDevice>,
    stop: Arc<AtomicBool>,
    wake_fd: Option<RawFd>,
    status_shared: Arc<Mutex<InputAccessStatus>>,
    hotkeys_shared: Arc<Mutex<HotkeyMatcher>>,
    on_event: &mut F,
) where
    F: FnMut(GlobalInputEvent),
{
    let xkb = match XkbTranslator::from_env_with_overrides(config.xkb_override.as_ref()) {
        Ok(translator) => translator,
        Err(err) => {
            tracing::error!("cannot initialize xkbcommon translator, stopping evdev loop: {err}");
            return;
        }
    };

    let mut processor = EvdevEventProcessor::new(xkb);
    let rescan_interval = if config.rescan_interval.is_zero() {
        Duration::from_millis(250)
    } else {
        config.rescan_interval
    };
    let mut next_rescan = Instant::now() + rescan_interval;

    let mut poll_fds: Vec<libc::pollfd> = Vec::new();
    let mut device_paths: Vec<PathBuf> = Vec::new();

    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now >= next_rescan {
            let step = scan_dir_step(&config.input_dir, &devices);
            if !step.newly_opened.is_empty() {
                devices.extend(step.newly_opened);
            }
            let updated_status =
                compute_access_status(&config.input_dir, devices.values(), step.permission_denied);
            if let Ok(mut guard) = status_shared.lock() {
                *guard = updated_status;
            }
            next_rescan = Instant::now() + rescan_interval;
        }

        poll_fds.clear();
        device_paths.clear();

        if let Some(wfd) = wake_fd {
            poll_fds.push(libc::pollfd {
                fd: wfd,
                events: libc::POLLIN,
                revents: 0,
            });
        }

        for (path, monitored) in &devices {
            poll_fds.push(libc::pollfd {
                fd: monitored.device.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
            device_paths.push(path.clone());
        }

        let until_rescan_ms = next_rescan
            .saturating_duration_since(Instant::now())
            .as_millis()
            .min(MAX_POLL_SLICE_MS as u128) as i32;

        if poll_fds.is_empty() {
            thread::sleep(Duration::from_millis(until_rescan_ms.max(10) as u64));
            continue;
        }

        let ready = unsafe {
            libc::poll(
                poll_fds.as_mut_ptr(),
                poll_fds.len() as libc::nfds_t,
                until_rescan_ms,
            )
        };
        if ready <= 0 {
            continue;
        }

        let mut dev_offset = 0usize;
        if let Some(wfd) = wake_fd {
            if (poll_fds[0].revents & libc::POLLIN) != 0 {
                drain_eventfd(wfd);
            }
            dev_offset = 1;
        }

        if stop.load(Ordering::Relaxed) {
            break;
        }

        let hotkeys_snapshot = hotkeys_shared.lock().map(|g| g.clone()).unwrap_or_default();

        let mut disconnected: Vec<PathBuf> = Vec::new();
        for (idx, path) in device_paths.iter().enumerate() {
            let revents = poll_fds[dev_offset + idx].revents;
            if revents == 0 {
                continue;
            }

            let Some(monitored) = devices.get_mut(path) else {
                continue;
            };

            let mut should_drop = false;
            match monitored.device.fetch_events() {
                Ok(events_iter) => {
                    let raw_events: Vec<InputEvent> = events_iter.collect();
                    for ev in raw_events {
                        processor.handle_raw_event(
                            monitored.caps,
                            &mut monitored.state,
                            &hotkeys_snapshot,
                            ev,
                            on_event,
                        );
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
                Err(err) => {
                    tracing::debug!(
                        "closing disconnected or unreadable evdev device {}: {err}",
                        path.display()
                    );
                    should_drop = true;
                }
            }

            if (revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
                should_drop = true;
            }

            if should_drop {
                disconnected.push(path.clone());
            }
        }

        if !disconnected.is_empty() {
            for path in disconnected {
                if let Some(mut removed) = devices.remove(&path) {
                    processor.release_disconnected_device_keys(&mut removed.state, on_event);
                }
            }
            let updated_status = compute_access_status(&config.input_dir, devices.values(), 0);
            if let Ok(mut guard) = status_shared.lock() {
                *guard = updated_status;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use tempfile::tempdir;

    #[test]
    fn scan_input_dir_handles_nonexistent_empty_and_unreadable_dirs_gracefully() {
        // 1. Nonexistent directory -> NoDevices, zero panic
        let missing = Path::new("/tmp/kurocat-nonexistent-evdev-dir-ticket-17-999999");
        assert_eq!(scan_input_dir(missing), InputAccessStatus::NoDevices);

        // 2. Empty temp directory -> NoDevices
        let temp = tempdir().expect("create temp dir");
        assert_eq!(scan_input_dir(temp.path()), InputAccessStatus::NoDevices);

        // 3. Regular non-evdev file named `event0` -> gracefully ignored -> NoDevices
        let fake_event = temp.path().join("event0");
        fs::write(&fake_event, b"not-a-character-device").unwrap();
        assert_eq!(scan_input_dir(temp.path()), InputAccessStatus::NoDevices);

        // 4. Unreadable `event0` (chmod 000) -> PermissionDenied with actionable `input` group hint
        // (Only enforceable when the test runner is not uid 0 with CAP_DAC_OVERRIDE.)
        if unsafe { libc::geteuid() } != 0 {
            fs::set_permissions(&fake_event, fs::Permissions::from_mode(0o000)).unwrap();
            let status = scan_input_dir(temp.path());
            fs::set_permissions(&fake_event, fs::Permissions::from_mode(0o644)).unwrap();

            match status {
                InputAccessStatus::PermissionDenied { hint } => {
                    assert!(
                        hint.contains("sudo usermod -aG input $USER"),
                        "permission hint missing input group command: {hint}"
                    );
                    assert!(
                        hint.contains("setfacl"),
                        "permission hint missing ACL guidance: {hint}"
                    );
                }
                other => panic!("expected PermissionDenied on chmod 000 event0, got {other:?}"),
            }

            // Unreadable directory itself (chmod 000) -> PermissionDenied without panic
            let unreadable_dir = tempdir().expect("create unreadable temp dir");
            fs::set_permissions(unreadable_dir.path(), fs::Permissions::from_mode(0o000)).unwrap();
            let dir_status = scan_input_dir(unreadable_dir.path());
            fs::set_permissions(unreadable_dir.path(), fs::Permissions::from_mode(0o755)).unwrap();

            assert!(
                matches!(dir_status, InputAccessStatus::PermissionDenied { .. }),
                "expected PermissionDenied on unreadable dir, got {dir_status:?}"
            );
        }
    }

    #[test]
    fn listener_spawns_and_stops_cleanly_via_atomic_bool() {
        let temp = tempdir().expect("create temp dir");
        let cfg = EvdevListenerConfig {
            input_dir: temp.path().to_path_buf(),
            rescan_interval: Duration::from_millis(50),
            xkb_override: Some(XkbConfig::with_options("ctrl:nocaps")),
            ..EvdevListenerConfig::default()
        };

        let started = spawn_evdev_listener(cfg);
        assert_eq!(started.initial_status, InputAccessStatus::NoDevices);
        assert_eq!(started.handle.status(), InputAccessStatus::NoDevices);

        started
            .handle
            .set_pause_hotkey("Ctrl+Alt+P")
            .expect("live pause hotkey update");
        started.handle.set_expression_hotkeys_enabled(false);

        let flag = started.handle.stop_flag();
        started.handle.shutdown();
        assert!(flag.load(Ordering::SeqCst));
    }

    #[test]
    fn processor_translates_evdev_keys_hotkeys_mouse_and_touchpad_frames() {
        let xkb = XkbTranslator::with_options("ctrl:nocaps").unwrap();
        let mut processor = EvdevEventProcessor::new(xkb);
        let hotkeys = HotkeyMatcher::new(Some("Ctrl+Alt+P"), true);

        let combo_caps = DeviceCapabilities {
            is_keyboard: true,
            is_mouse: true,
            is_touchpad: false,
        };
        let mut state = PerDeviceStreamState::default();
        let mut emitted = Vec::new();

        // Press CapsLock (58 -> remapped to Ctrl), LeftAlt (56), and P (25)
        for (code, val) in [
            (KeyCode::KEY_CAPSLOCK.code(), 1),
            (KeyCode::KEY_LEFTALT.code(), 1),
            (KeyCode::KEY_P.code(), 1),
            // Kernel repeat (value = 2) must NOT re-emit KeyDown or PauseHotkeyTriggered!
            (KeyCode::KEY_P.code(), 2),
            (KeyCode::KEY_P.code(), 0),
            (KeyCode::KEY_LEFTALT.code(), 0),
            (KeyCode::KEY_CAPSLOCK.code(), 0),
        ] {
            processor.handle_raw_event(
                combo_caps,
                &mut state,
                &hotkeys,
                InputEvent::new(EventType::KEY.0, code, val),
                &mut |ev| emitted.push(ev),
            );
        }

        assert_eq!(
            emitted,
            vec![
                GlobalInputEvent::KeyDown {
                    key_id: "ctrl".to_string(),
                    is_left_hand: true,
                },
                GlobalInputEvent::KeyDown {
                    key_id: "alt".to_string(),
                    is_left_hand: true,
                },
                GlobalInputEvent::KeyDown {
                    key_id: "p".to_string(),
                    is_left_hand: false,
                },
                GlobalInputEvent::PauseHotkeyTriggered,
                GlobalInputEvent::KeyUp {
                    key_id: "p".to_string(),
                },
                GlobalInputEvent::KeyUp {
                    key_id: "alt".to_string(),
                },
                GlobalInputEvent::KeyUp {
                    key_id: "ctrl".to_string(),
                },
            ]
        );

        // Mouse relative motion coalesced per SYN_REPORT + BTN_LEFT click
        emitted.clear();
        for ev in [
            InputEvent::new(EventType::RELATIVE.0, RelativeAxisCode::REL_X.0, 6),
            InputEvent::new(EventType::RELATIVE.0, RelativeAxisCode::REL_Y.0, -4),
            InputEvent::new(
                EventType::SYNCHRONIZATION.0,
                SynchronizationCode::SYN_REPORT.0,
                0,
            ),
            InputEvent::new(EventType::KEY.0, KeyCode::BTN_LEFT.code(), 1),
            InputEvent::new(EventType::KEY.0, KeyCode::BTN_LEFT.code(), 0),
        ] {
            processor.handle_raw_event(combo_caps, &mut state, &hotkeys, ev, &mut |e| {
                emitted.push(e)
            });
        }

        assert_eq!(
            emitted,
            vec![
                GlobalInputEvent::MouseMove { dx: 6.0, dy: -4.0 },
                GlobalInputEvent::MouseButton {
                    button: MouseBtn::Left,
                    pressed: true,
                },
                GlobalInputEvent::MouseButton {
                    button: MouseBtn::Left,
                    pressed: false,
                },
            ]
        );

        // Touchpad single-finger swipe + lift + re-touch (no jump across lift!)
        emitted.clear();
        let tp_caps = DeviceCapabilities {
            is_keyboard: false,
            is_mouse: false,
            is_touchpad: true,
        };
        let mut tp_state = PerDeviceStreamState::default();
        for ev in [
            // Touch 1 anchor at (100, 200) -> zero delta on first anchor frame
            InputEvent::new(EventType::KEY.0, KeyCode::BTN_TOUCH.code(), 1),
            InputEvent::new(EventType::KEY.0, KeyCode::BTN_TOOL_FINGER.code(), 1),
            InputEvent::new(EventType::ABSOLUTE.0, AbsoluteAxisCode::ABS_MT_SLOT.0, 0),
            InputEvent::new(
                EventType::ABSOLUTE.0,
                AbsoluteAxisCode::ABS_MT_TRACKING_ID.0,
                1,
            ),
            InputEvent::new(
                EventType::ABSOLUTE.0,
                AbsoluteAxisCode::ABS_MT_POSITION_X.0,
                100,
            ),
            InputEvent::new(
                EventType::ABSOLUTE.0,
                AbsoluteAxisCode::ABS_MT_POSITION_Y.0,
                200,
            ),
            InputEvent::new(
                EventType::SYNCHRONIZATION.0,
                SynchronizationCode::SYN_REPORT.0,
                0,
            ),
            // Move to (120, 190) -> smooth relative delta
            InputEvent::new(
                EventType::ABSOLUTE.0,
                AbsoluteAxisCode::ABS_MT_POSITION_X.0,
                120,
            ),
            InputEvent::new(
                EventType::ABSOLUTE.0,
                AbsoluteAxisCode::ABS_MT_POSITION_Y.0,
                190,
            ),
            InputEvent::new(
                EventType::SYNCHRONIZATION.0,
                SynchronizationCode::SYN_REPORT.0,
                0,
            ),
            // Lift finger
            InputEvent::new(
                EventType::ABSOLUTE.0,
                AbsoluteAxisCode::ABS_MT_TRACKING_ID.0,
                -1,
            ),
            InputEvent::new(EventType::KEY.0, KeyCode::BTN_TOUCH.code(), 0),
            InputEvent::new(EventType::KEY.0, KeyCode::BTN_TOOL_FINGER.code(), 0),
            InputEvent::new(
                EventType::SYNCHRONIZATION.0,
                SynchronizationCode::SYN_REPORT.0,
                0,
            ),
            // Re-touch far away at (900, 800) -> must NOT emit jump delta!
            InputEvent::new(EventType::KEY.0, KeyCode::BTN_TOUCH.code(), 1),
            InputEvent::new(EventType::KEY.0, KeyCode::BTN_TOOL_FINGER.code(), 1),
            InputEvent::new(
                EventType::ABSOLUTE.0,
                AbsoluteAxisCode::ABS_MT_TRACKING_ID.0,
                2,
            ),
            InputEvent::new(
                EventType::ABSOLUTE.0,
                AbsoluteAxisCode::ABS_MT_POSITION_X.0,
                900,
            ),
            InputEvent::new(
                EventType::ABSOLUTE.0,
                AbsoluteAxisCode::ABS_MT_POSITION_Y.0,
                800,
            ),
            InputEvent::new(
                EventType::SYNCHRONIZATION.0,
                SynchronizationCode::SYN_REPORT.0,
                0,
            ),
        ] {
            processor.handle_raw_event(tp_caps, &mut tp_state, &hotkeys, ev, &mut |e| {
                emitted.push(e)
            });
        }

        assert_eq!(emitted.len(), 1);
        match emitted[0] {
            GlobalInputEvent::MouseMove { dx, dy } => {
                assert!(dx > 0.0, "expected positive dx, got {dx}");
                assert!(dy < 0.0, "expected negative dy, got {dy}");
            }
            ref other => panic!("expected MouseMove, got {other:?}"),
        }
    }

    #[test]
    fn processor_refcounts_dual_ctrl_keys_and_releases_on_keyboard_unplug() {
        let xkb = XkbTranslator::with_options("ctrl:nocaps").unwrap();
        let mut processor = EvdevEventProcessor::new(xkb);
        let hotkeys = HotkeyMatcher::default();
        let kb_caps = DeviceCapabilities {
            is_keyboard: true,
            is_mouse: false,
            is_touchpad: false,
        };
        let mut laptop_kb = PerDeviceStreamState::default();
        let mut usb_kb = PerDeviceStreamState::default();
        let mut emitted = Vec::new();

        // Hold CapsLock (58 -> "ctrl") on laptop_kb AND LeftCtrl (29 -> "ctrl") on usb_kb
        processor.handle_raw_event(
            kb_caps,
            &mut laptop_kb,
            &hotkeys,
            InputEvent::new(EventType::KEY.0, KeyCode::KEY_CAPSLOCK.code(), 1),
            &mut |e| emitted.push(e),
        );
        processor.handle_raw_event(
            kb_caps,
            &mut usb_kb,
            &hotkeys,
            InputEvent::new(EventType::KEY.0, KeyCode::KEY_LEFTCTRL.code(), 1),
            &mut |e| emitted.push(e),
        );
        // Only a single logical KeyDown("ctrl") should be emitted while count went 0 -> 1 -> 2
        assert_eq!(
            emitted,
            vec![GlobalInputEvent::KeyDown {
                key_id: "ctrl".to_string(),
                is_left_hand: true,
            }]
        );

        // Release CapsLock on laptop_kb -> LeftCtrl is still held on usb_kb, so NO KeyUp yet!
        emitted.clear();
        processor.handle_raw_event(
            kb_caps,
            &mut laptop_kb,
            &hotkeys,
            InputEvent::new(EventType::KEY.0, KeyCode::KEY_CAPSLOCK.code(), 0),
            &mut |e| emitted.push(e),
        );
        assert!(emitted.is_empty());

        // Now unplug usb_kb while LeftCtrl is still held -> automatically emits KeyUp("ctrl")!
        processor.release_disconnected_device_keys(&mut usb_kb, &mut |e| emitted.push(e));
        assert_eq!(
            emitted,
            vec![GlobalInputEvent::KeyUp {
                key_id: "ctrl".to_string(),
            }]
        );
    }
}
