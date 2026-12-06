//! `gameinput.dll`: input devices from the host. Gamepads come from XInput
//! (host slots 0-3); while none is connected, the keyboard drives one
//! stand-in gamepad (`FALLBACK_BUTTONS`). The keyboard is a device of its own
//! too. A poll thread turns host state into readings (a new one per change)
//! and runs device callbacks on connect and disconnect.
#![allow(non_snake_case)]
// Title code calls these through the objects, passing pointers the real API
// would trust.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::collections::VecDeque;
use std::ffi::c_void;
use std::ops::Deref;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Condvar, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use super::xasync::{E_INVALIDARG, E_NOTIMPL};
use super::xgameruntime::{HRESULT, S_OK};
use crate::{HleExport, HleModule};

/// The documented errors.
pub const DEVICE_DISCONNECTED: HRESULT = 0x838A_0001_u32 as i32;
pub const DEVICE_NOT_FOUND: HRESULT = 0x838A_0002_u32 as i32;
pub const READING_NOT_FOUND: HRESULT = 0x838A_0003_u32 as i32;
pub const REFERENCE_TOO_OLD: HRESULT = 0x838A_0004_u32 as i32;
const E_NOINTERFACE: HRESULT = 0x8000_4002_u32 as i32;

/// Input kinds (bits) our devices have.
const KEYBOARD_KIND: u32 = 0x10;
const GAMEPAD_KIND: u32 = 0x4_0000;
/// Device status of a connected device: connected, input enabled.
const STATUS_CONNECTED: u32 = 0x3;
const ASYNC_ENUMERATION: u32 = 1;

/// Gamepad buttons; the title maps each bit to one of its pad buttons.
const MENU: u32 = 0x1;
const VIEW: u32 = 0x2;
const A: u32 = 0x4;
const B: u32 = 0x8;
const X: u32 = 0x10;
const Y: u32 = 0x20;
const UP: u32 = 0x40;
const DOWN: u32 = 0x80;
const LEFT: u32 = 0x100;
const RIGHT: u32 = 0x200;
const LEFT_SHOULDER: u32 = 0x400;
const RIGHT_SHOULDER: u32 = 0x800;
const LEFT_STICK: u32 = 0x1000;
const RIGHT_STICK: u32 = 0x2000;

/// Devices: host pad slots, the keyboard's stand-in pad, the keyboard.
const PADS: usize = 4;
const FALLBACK: usize = PADS;
const KEYBOARD: usize = PADS + 1;
const DEVICES: usize = PADS + 2;

/// Readings kept per device for next/previous lookups.
const HISTORY: usize = 256;
// 500 Hz high-responsiveness polling cuts gamepad camera input latency by 6-14 ms.
const POLL: Duration = Duration::from_millis(2);

/// The keyboard's stand-in gamepad (virtual key, button); README lists it.
/// Sticks: W/A/S/D left, I/J/K/L right; triggers Z and C.
#[allow(dead_code)]
const FALLBACK_BUTTONS: [(u8, u32); 14] = [
    (0x1B, MENU), // Esc
    (0x09, VIEW), // Tab
    (0x0D, A),    // Enter
    (0x08, B),    // Backspace
    (b'X', X),
    (b'Y', Y),
    (0x26, UP), // arrows
    (0x28, DOWN),
    (0x25, LEFT),
    (0x27, RIGHT),
    (b'Q', LEFT_SHOULDER),
    (b'E', RIGHT_SHOULDER),
    (b'F', LEFT_STICK),
    (b'H', RIGHT_STICK),
];

/// A gamepad reading: triggers 0 to 1, sticks -1 to 1 (up positive).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct PadState {
    buttons: u32,
    left_trigger: f32,
    right_trigger: f32,
    left_x: f32,
    left_y: f32,
    right_x: f32,
    right_y: f32,
}

/// A menu-closing B/A or held stick must not become a gameplay action on the
/// next poll. Keep each connected device present, neutral until release.
#[derive(Clone, Copy, Default)]
struct MenuPadGate {
    buttons: u32,
    axes: [bool; 6],
}

impl MenuPadGate {
    fn filter(&mut self, mut pad: PadState, menu_open: bool) -> PadState {
        let raw_buttons = pad.buttons;
        self.buttons = if menu_open { raw_buttons } else { self.buttons & raw_buttons };
        pad.buttons &= !self.buttons;
        for (blocked, axis) in self.axes.iter_mut().zip([
            &mut pad.left_trigger, &mut pad.right_trigger,
            &mut pad.left_x, &mut pad.left_y, &mut pad.right_x, &mut pad.right_y,
        ]) {
            if menu_open { *blocked = axis.abs() > 0.2; }
            else if axis.abs() <= 0.2 { *blocked = false; }
            if menu_open || *blocked { *axis = 0.0; }
        }
        pad
    }
}

fn overlay_navigation(pad: PadState) -> u32 {
    use victory_core::settings::*;
    let mut actions = 0;
    for (button, action) in [
        (B, OVERLAY_CANCEL), (A, OVERLAY_ACCEPT),
        (UP, OVERLAY_UP), (DOWN, OVERLAY_DOWN),
        (LEFT, OVERLAY_LEFT), (RIGHT, OVERLAY_RIGHT),
        (LEFT_SHOULDER, OVERLAY_PREV_TAB), (RIGHT_SHOULDER, OVERLAY_NEXT_TAB),
    ] {
        if pad.buttons & button != 0 { actions |= action; }
    }
    // The shaped left stick has a much wider threshold than gameplay's
    // deadzone so an idle stick cannot scroll settings on its own.
    if pad.left_y > 0.55 { actions |= OVERLAY_UP; }
    if pad.left_y < -0.55 { actions |= OVERLAY_DOWN; }
    if pad.left_x < -0.55 { actions |= OVERLAY_LEFT; }
    if pad.left_x > 0.55 { actions |= OVERLAY_RIGHT; }
    actions
}

/// One key held down: scan code (0xE0xx when extended), character, key.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct KeyState {
    scan_code: u32,
    code_point: u32,
    virtual_key: u8,
    dead_key: bool,
}

const _: () = assert!(size_of::<KeyState>() == 12 && size_of::<PadState>() == 28);

/// Host input, or a fake in tests.
trait Source: Send {
    /// The pad in host slot `slot`, `None` when the slot is empty.
    fn pad(&mut self, slot: usize) -> Option<PadState>;
    /// Keys held down; none while the title's window lacks focus.
    fn keys(&mut self) -> Vec<KeyState>;
    /// Motor speeds: low frequency (left), high frequency (right).
    fn rumble(&mut self, slot: usize, low: u16, high: u16);
}

/// Mouse look for the keyboard's stand-in pad. The cursor is put back in the
/// middle of the client area after every sample and the distance it moved
/// becomes the right stick, so a mouse that stops moving stops the camera at
/// once; the title's own acceleration still applies on top.
#[derive(Default)]
struct Look {
    last: Option<Instant>,
    x: f32,
    y: f32,
    /// Mouse speed in counts per millisecond, low-pass filtered: the raw
    /// per-poll value is far too noisy to drive a stick directly.
    vx: f32,
    vy: f32,
}

static LOOK: Mutex<Look> = Mutex::new(Look {
    last: None,
    x: 0.0,
    y: 0.0,
    vx: 0.0,
    vy: 0.0,
});

/// Whether our own window is in front: the keyboard and the mouse only drive
/// the title while it has focus (a pad keeps working regardless, like XInput).
#[cfg(windows)]
fn focused() -> bool {
 use windows_sys::Win32::System::Threading::GetCurrentProcessId;
 use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
 // SAFETY: plain queries about this process' foreground window.
 unsafe {
 let window = GetForegroundWindow();
 if window.is_null() {
 return false;
 }
 let mut process = 0u32;
 GetWindowThreadProcessId(window, &mut process);
 process == GetCurrentProcessId()
 }
}

/// The keys held down right now, in the title's keyboard reading shape.
#[cfg(windows)]
fn held_keys() -> Vec<KeyState> {
 use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, MapVirtualKeyW};
 if !focused() {
 return Vec::new();
 }
 let mut keys = Vec::with_capacity(FALLBACK_BUTTONS.len() + 8);
 let buttons = FALLBACK_BUTTONS.iter().map(|&(vk, _)| vk);
 for vk in buttons.chain([b'W', b'A', b'S', b'D', b'C', 0x01, 0x02, 0x04]) {
 // SAFETY: the async key state is readable without a hook or a window.
 let state = unsafe { GetAsyncKeyState(i32::from(vk)) };
 let down = state as u16 & 0x8000 != 0;
 if !down {
 continue;
 }
 // SAFETY: a plain virtual-key translation.
 let scan_code = unsafe { MapVirtualKeyW(u32::from(vk), 0) };
 keys.push(KeyState {
 scan_code,
 code_point: u32::from(vk),
 virtual_key: vk,
 dead_key: false,
 });
 }
 keys
}

/// A press of any of the three mouse buttons.
#[cfg(windows)]
fn mouse_button(vk: u8) -> bool {
 use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
 // SAFETY: the async key state is readable without a hook or a window.
 let state = unsafe { GetAsyncKeyState(i32::from(vk)) };
 state as u16 & 0x8000 != 0
}

/// Raw mouse movement, for the camera. Read through the cursor (see
/// [cursor_delta]) it carries the OS pointer ballistics, the cursor's
/// integer rounding and a warp every 2 ms, and a warp the title resets
/// itself shows up as a fling. A message-only window of our own takes the
/// device's movement instead (RIDEV_INPUTSINK needs one); the poll thread
/// drains it every 2 ms, so the camera turns by exactly what the hand did.
/// VICTORY_RAW_MOUSE=0 keeps the cursor path, and it stays the fallback when
/// the window or the registration cannot be made.
#[cfg(windows)]
mod raw {
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Input::{
        GetRawInputData, RAWINPUTDEVICE, RAWINPUTHEADER, RIDEV_INPUTSINK, RID_INPUT, RIM_TYPEMOUSE,
        RegisterRawInputDevices,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, HWND_MESSAGE, MSG, PM_REMOVE,
        PeekMessageW, RegisterClassW, TranslateMessage, WNDCLASSW, WM_INPUT,
    };

    /// Whether the registration went through; the cursor path runs when not.
    static OPEN: AtomicBool = AtomicBool::new(false);
    static DX: AtomicI32 = AtomicI32::new(0);
    static DY: AtomicI32 = AtomicI32::new(0);

    /// The movement since the last call, in device counts; None while raw
    /// input is off, which is when the caller reads the cursor instead.
    pub(super) fn take() -> Option<(f32, f32)> {
        if !OPEN.load(Ordering::Relaxed) {
            return None;
        }
        Some((
            DX.swap(0, Ordering::Relaxed) as f32,
            DY.swap(0, Ordering::Relaxed) as f32,
        ))
    }

    /// Creates the message-only window and registers the mouse for it. Must
    /// run on the thread that calls [pump], which must outlive it: the window
    /// receives the device's messages, and that thread's queue is drained by
    /// the pump.
    pub(super) fn start() {
        if std::env::var_os("VICTORY_RAW_MOUSE").is_some_and(|v| v == "0") {
            return;
        }
        // SAFETY: a class registered once on this thread, a message-only
        // window made from it, and a registration that names that window. The
        // window is never shown and is never destroyed: the process ends with
        // it, and the thread that owns it pumps for as long as it lives.
        unsafe {
            let instance = GetModuleHandleW(std::ptr::null());
            let class: Vec<u16> = "VictoryRawMouse\0".encode_utf16().collect();
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: instance,
                hIcon: std::ptr::null_mut(),
                hCursor: std::ptr::null_mut(),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class.as_ptr(),
            };
            if RegisterClassW(&wc) == 0 {
                return;
            }
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                return;
            }
            let devices = [RAWINPUTDEVICE {
                usUsagePage: 0x01, // generic desktop
                usUsage: 0x02,     // mouse
                dwFlags: RIDEV_INPUTSINK,
                hwndTarget: hwnd,
            }];
            if RegisterRawInputDevices(
                devices.as_ptr(),
                1,
                std::mem::size_of::<RAWINPUTDEVICE>() as u32,
            ) == 0
            {
                return;
            }
            OPEN.store(true, Ordering::Relaxed);
        }
    }

    /// Drains this thread's window messages; never blocks.
    pub(super) fn pump() {
        // SAFETY: the window belongs to this thread; PeekMessage only reads
        // this thread's queue and DispatchMessage calls its window procedure.
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    unsafe extern "system" fn wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // SAFETY: WM_INPUT's lparam is the handle of this message's raw input;
        // the reads are bounded by the header's own dwSize.
        unsafe {
            if msg == WM_INPUT {
                let mut data = [0u8; 64];
                let mut size = data.len() as u32;
                let header = std::mem::size_of::<RAWINPUTHEADER>() as u32;
                let read = GetRawInputData(
                    lparam as _,
                    RID_INPUT,
                    data.as_mut_ptr().cast(),
                    &mut size,
                    header,
                );
                if read != 0 && read != u32::MAX {
                    let input = &*(data.as_ptr() as *const windows_sys::Win32::UI::Input::RAWINPUT);
                    if input.header.dwType == RIM_TYPEMOUSE {
                        let mouse = &input.data.mouse;
                        // Absolute devices (a tablet, remote desktop) put a
                        // position here rather than a movement: a jump that
                        // large never comes from a hand.
                        if mouse.lLastX.abs() <= 4096 && mouse.lLastY.abs() <= 4096 {
                            DX.fetch_add(mouse.lLastX, Ordering::Relaxed);
                            DY.fetch_add(mouse.lLastY, Ordering::Relaxed);
                        }
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }
}

/// The right stick the mouse asks for this poll, already shaped by the
/// keyboard settings (sensitivity, acceleration, smoothing, inversion).
/// moved is the movement the poll saw: raw input's device counts when they
/// are available, else the cursor's pixels; aiming scales it down while the
/// aim binding is held.
#[cfg(windows)]
fn mouse_look(
    cfg: &victory_core::settings::ControlSettings,
    aiming: bool,
    moved: Option<(f32, f32)>,
) -> (f32, f32) {
    if !focused() {
        return (0.0, 0.0);
    }
    let (dx, dy) = match moved {
        Some(moved) => moved,
        None => match cursor_delta() {
            Some(delta) => delta,
            None => return (0.0, 0.0),
        },
    };
    let mut look = LOOK.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    let dt = look.last.map_or(16.7, |last| (now - last).as_secs_f32() * 1e3).clamp(2.0, 50.0);
    look.last = Some(now);
    // Deflection is a speed, not a distance: the title integrates the stick
    // over its own frame, so the same hand speed turns the same angle at 30
    // and at 60 Hz. The poll runs at 2 ms, much finer than a mouse report,
    // so the speed is filtered over tens of milliseconds; driving the stick
    // from one 2 ms sample made it jump between 0 and full and read as
    // stutter, not as aim.
    let raw_x = dx / dt;
    let raw_y = dy / dt;
    let tau = 12.0 + cfg.look_smoothing.clamp(0.0, 0.9) * 60.0;
    let blend = 1.0 - (-dt / tau).exp();
    look.vx += (raw_x - look.vx) * blend;
    look.vy += (raw_y - look.vy) * blend;
    let mut gain = cfg.look_sensitivity.clamp(0.01, 0.50) * 16.7;
    // Aiming down the sights turns less, as a pad's aim slowdown does.
    if aiming {
        gain *= cfg.look_ads.clamp(0.10, 1.0);
    }
    let speed = ((look.vx * look.vx + look.vy * look.vy).sqrt() * gain).min(1.0);
    let curve = 1.0 + cfg.look_accel.clamp(0.0, 1.0) * speed * 0.5;
    look.x = (look.vx * gain * curve).clamp(-1.0, 1.0);
    look.y = (-look.vy * gain * curve).clamp(-1.0, 1.0);
    let (mut x, mut y) = (look.x, look.y);
    if cfg.look_invert_x {
        x = -x;
    }
    if cfg.look_invert_y {
        y = -y;
    }
    (x, y)
}

/// The distance the cursor moved from the middle of the client area, in
/// pixels, with the cursor put back there: the fallback when raw input is
/// off. None when the window would not give its client area or the cursor
/// was somewhere the window never put it.
#[cfg(windows)]
fn cursor_delta() -> Option<(f32, f32)> {
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetClientRect, GetCursorPos, GetForegroundWindow, SetCursorPos,
    };
    // SAFETY: our own foreground window; these calls only read the client
    // area and move the cursor back to its middle.
    unsafe {
        let window = GetForegroundWindow();
        let mut rect = RECT::default();
        if GetClientRect(window, &mut rect) == 0 || rect.right < 16 || rect.bottom < 16 {
            return None;
        }
        let mut middle = POINT { x: rect.right / 2, y: rect.bottom / 2 };
        if ClientToScreen(window, &mut middle) == 0 {
            return None;
        }
        let mut cursor = POINT::default();
        if GetCursorPos(&mut cursor) == 0 {
            return None;
        }
        let (dx, dy) = ((cursor.x - middle.x) as f32, (cursor.y - middle.y) as f32);
        SetCursorPos(middle.x, middle.y);
        // A cursor the window did not own (Alt+Tab, another app's grab) must
        // not fling the camera: only movement inside the client area counts.
        if dx.abs() > rect.right as f32 * 0.25 || dy.abs() > rect.bottom as f32 * 0.25 {
            return None;
        }
        Some((dx, dy))
    }
}

fn fallback(keys: &[KeyState]) -> PadState {
    let cfg = victory_core::settings::controls();
    if !cfg.mouse {
        return PadState::default();
    }
    // Taken only while the legacy mouse path is enabled: movement that
    // arrives while the menu is open must not fling the camera on return.
    #[cfg(windows)]
    let moved = raw::take();
    let held = |vk: u8| keys.iter().any(|key| key.virtual_key == vk);
    let bound = [
        cfg.bind_jump, cfg.bind_sprint, cfg.bind_fire, cfg.bind_aim, cfg.bind_vehicle, cfg.bind_pause,
    ];
    let mut pad = PadState::default();
    for &(vk, button) in &FALLBACK_BUTTONS {
        if bound.contains(&vk) || !held(vk) {
            continue;
        }
        pad.buttons |= button;
    }
    // The six rebindable actions sit on top of the fixed table; fire and
    // aim are triggers, not buttons.
    if held(cfg.bind_jump) {
        pad.buttons |= X;
    }
    if held(cfg.bind_sprint) {
        pad.buttons |= A;
    }
    if held(cfg.bind_vehicle) {
        pad.buttons |= Y;
    }
    if held(cfg.bind_pause) {
        pad.buttons |= MENU;
    }
    if held(cfg.bind_fire) {
        pad.right_trigger = 1.0;
    }
    if held(cfg.bind_aim) {
        pad.left_trigger = 1.0;
    }
    // WASD is the left stick, fully deflected: the title's own movement
    // speed does the rest, so a keyboard step is a pad step.
    pad.left_x = f32::from(held(b'D')) - f32::from(held(b'A'));
    pad.left_y = f32::from(held(b'W')) - f32::from(held(b'S'));
    #[cfg(windows)]
    if focused() && !victory_core::settings::menu_open() {
        // Fire and aim arrive through the bindings above, so a rebound
        // button keeps working; the middle button presses the right stick.
        if mouse_button(0x04) {
            pad.buttons |= RIGHT_STICK;
        }
        let (x, y) = mouse_look(&cfg, held(cfg.bind_aim), moved);
        pad.right_x = x;
        pad.right_y = y;
    }
    pad
}

/// Applies the same controls to physical and injected gamepads.
fn shape_gamepad(p: PadState) -> PadState {
    let cfg = victory_core::settings::controls();
    shape_pad(p, cfg.pad_deadzone, cfg.pad_invert_y)
}

fn shape_pad(mut p: PadState, deadzone: f32, invert_y: bool) -> PadState {
    let dz = deadzone.clamp(0.02, 0.35);
    let apply_dz = |v: f32| -> f32 {
        let a = v.abs();
        if a <= dz {
            0.0
        } else {
            v.signum() * ((a - dz) / (1.0 - dz)).clamp(0.0, 1.0)
        }
    };
    p.left_x = apply_dz(p.left_x);
    p.left_y = apply_dz(p.left_y);
    p.right_x = apply_dz(p.right_x);
    p.right_y = apply_dz(p.right_y);
    if invert_y {
        p.right_y = -p.right_y;
    }
    p
}

/// Two pads as one: buttons of both, and of each axis and trigger the one
/// pushed further.
fn merged(a: PadState, b: PadState) -> PadState {
    let further = |x: f32, y: f32| if y.abs() > x.abs() { y } else { x };
    PadState {
        buttons: a.buttons | b.buttons,
        left_trigger: further(a.left_trigger, b.left_trigger),
        right_trigger: further(a.right_trigger, b.right_trigger),
        left_x: further(a.left_x, b.left_x),
        left_y: further(a.left_y, b.left_y),
        right_x: further(a.right_x, b.right_x),
        right_y: further(a.right_y, b.right_y),
    }
}

/// Whether the title sees one pad that is always there, fed by the keyboard
/// and by every host pad (on by default; `VICTORY_ONE_PAD=0` shows each host
/// pad as a device of its own, and the stand-in only while there is none).
/// The title keeps to the pad it started with: with the stand-in taken away
/// when a pad was switched on, it showed its controller-disconnected screen
/// until the pad was off again. It also keeps a pad the host lists twice (its
/// own slot and a remapper's) from being two players.
fn one_pad() -> bool {
    std::env::var_os("VICTORY_ONE_PAD").is_none_or(|v| v != "0")
}

#[repr(C)]
struct Table<const N: usize>([*const (); N]);
// SAFETY: function addresses only.
unsafe impl<const N: usize> Sync for Table<N> {}

/// The input object; one per hub.
#[repr(C)]
pub struct Object {
    vtable: &'static Table<22>,
    hub: *const Hub,
}

#[repr(C)]
pub struct Device {
    vtable: &'static Table<21>,
    hub: *const Hub,
    index: usize,
    info: DeviceInfo,
}

/// What a device says about itself. The title reads `id` (+0x20); the rest
/// follows the public layout and is zero where we have nothing to say.
#[repr(C)]
#[derive(Default)]
#[allow(dead_code)] // read by title code
struct DeviceInfo {
    size: u32,
    vendor: u16,
    product: u16,
    revision: u16,
    interface: u8,
    collection: u8,
    usage: [u16; 2],
    versions: [u16; 8],
    id: [u8; 32],
    root_id: [u8; 32],
    family: i32,
    capabilities: u32,
    supported_input: u32,
    rumble_motors: u32,
    /// Counts and optional detail pointers.
    rest: [u64; 26],
}

const _: () = assert!(std::mem::offset_of!(DeviceInfo, id) == 0x20);

fn kind(index: usize) -> u32 {
    if index == KEYBOARD {
        KEYBOARD_KIND
    } else {
        GAMEPAD_KIND
    }
}

impl Device {
    fn new(index: usize) -> Device {
        let mut id = [0; 32];
        id[..7].copy_from_slice(b"victory");
        id[31] = index as u8 + 1;
        let info = DeviceInfo {
            size: size_of::<DeviceInfo>() as u32,
            id,
            root_id: id,
            supported_input: kind(index),
            // Low and high frequency.
            rumble_motors: if index <= FALLBACK { 0x3 } else { 0 },
            ..Default::default()
        };
        Device {
            vtable: &DEVICE,
            hub: std::ptr::null(),
            index,
            info,
        }
    }

    fn hub(&self) -> &'static Hub {
        // SAFETY: set by `Hub::new`; hubs are never freed.
        unsafe { &*self.hub }
    }
}

#[derive(PartialEq)]
enum Value {
    Pad(PadState),
    Keys(Vec<KeyState>),
}

#[repr(C)]
pub struct Reading {
    vtable: &'static Table<25>,
    refs: AtomicU32,
    device: *const Device,
    sequence: u64,
    timestamp: u64,
    value: Value,
}

impl Reading {
    fn kind(&self) -> u32 {
        match self.value {
            Value::Pad(_) => GAMEPAD_KIND,
            Value::Keys(_) => KEYBOARD_KIND,
        }
    }
}

/// A counted reference to a reading.
struct Ref(NonNull<Reading>);

impl Ref {
    fn new(reading: Reading) -> Ref {
        Ref(NonNull::from(Box::leak(Box::new(reading))))
    }

    /// Another reference, for the title.
    fn share(&self) -> *const Reading {
        reading_add_ref(self.0.as_ptr());
        self.0.as_ptr()
    }
}

impl Deref for Ref {
    type Target = Reading;
    fn deref(&self) -> &Reading {
        // SAFETY: we hold a reference, so it is alive.
        unsafe { self.0.as_ref() }
    }
}

impl Drop for Ref {
    fn drop(&mut self) {
        reading_release(self.0.as_ptr());
    }
}

type DeviceCallback = extern "system" fn(u64, *mut c_void, *const Device, u64, u32, u32);

#[derive(Clone, Copy)]
struct Registration {
    token: u64,
    /// One device's address, or 0 for any.
    device: usize,
    kind: u32,
    status: u32,
    context: usize,
    callback: DeviceCallback,
}

impl Registration {
    fn matches(&self, devices: &[Device; DEVICES], index: usize) -> bool {
        kind(index) & self.kind != 0
            && (self.device == 0 || self.device == &devices[index] as *const Device as usize)
    }

    fn event(&self, device: usize, timestamp: u64, current: u32, previous: u32) -> Event {
        Event {
            registration: *self,
            device,
            timestamp,
            current,
            previous,
        }
    }
}

struct Event {
    registration: Registration,
    device: usize,
    timestamp: u64,
    current: u32,
    previous: u32,
}

#[derive(Default)]
struct Slot {
    connected: bool,
    sequence: u64,
    history: VecDeque<Ref>,
}

struct State {
    slots: [Slot; DEVICES],
    menu_gates: [MenuPadGate; PADS + 1],
    callbacks: Vec<Registration>,
    /// Asynchronous enumerations, delivered by the next poll.
    pending: Vec<Event>,
    /// Device callbacks running now: token and thread.
    running: Vec<(u64, ThreadId)>,
}

pub struct Hub {
    object: Object,
    devices: [Device; DEVICES],
    /// Apart from the state: XInput can be slow, and the title reads
    /// readings every frame.
    source: Mutex<Box<dyn Source>>,
    /// The title sees one pad ([`one_pad`]).
    one_pad: bool,
    state: Mutex<State>,
    /// A device callback returned.
    returned: Condvar,
}

fn lock<T: ?Sized>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// SAFETY: the back pointers are set before the hub is shared and never
// change; what changes sits behind the mutex or is atomic.
unsafe impl Send for Hub {}
// SAFETY: as above.
unsafe impl Sync for Hub {}

static START: LazyLock<Instant> = LazyLock::new(Instant::now);
static AUTO_A_STOPPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static AUTO_A_READY_AT: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// Automatic gamepad `A` button pulse (`VICTORY_AUTO_A=<seconds>` or `auto`),
/// used by `autotest` to pass start/legal screens into gameplay.
fn auto_a_active() -> bool {
    static CONFIG: LazyLock<Option<(Instant, Duration, Option<std::path::PathBuf>)>> =
        LazyLock::new(|| {
            let raw = std::env::var("VICTORY_AUTO_A").ok()?;
            let trimmed = raw.trim();
            let secs = if trimmed.eq_ignore_ascii_case("auto") {
                180.0
            } else {
                trimmed.parse::<f64>().ok().filter(|&s| s > 0.0)?
            };
            let stop = std::env::var_os("VICTORY_AUTO_A_STOP_FILE").map(std::path::PathBuf::from);
            Some((Instant::now(), Duration::from_secs_f64(secs), stop))
        });
    if AUTO_A_STOPPED.load(Ordering::Relaxed) {
        return false;
    }
    let Some((start, limit, stop_file)) = CONFIG.as_ref() else {
        return false;
    };
    let elapsed = start.elapsed();
    if elapsed >= *limit {
        AUTO_A_STOPPED.store(true, Ordering::Relaxed);
        return false;
    }
    if let Some(path) = stop_file
        && path.exists()
    {
        AUTO_A_STOPPED.store(true, Ordering::Relaxed);
        return false;
    }
    let ms = elapsed.as_millis();
    if ms < 2_500 {
        return false;
    }
    ((ms - 2_500) % 900) < 180
}

/// A single short A press after the shader preload gate completed normally.
/// ESC bypasses and the safety timeout never trigger this automatic press.
fn auto_a_after_preload() -> bool {
    static ENABLED: LazyLock<bool> = LazyLock::new(||
        std::env::var_os("VICTORY_AUTO_START").is_none_or(|v| v != "0"));
    if !*ENABLED { return false; }
    if !victory_gpu::pipeline::preload_ready() {
        return false;
    }
    AUTO_A_READY_AT.get_or_init(Instant::now).elapsed() < Duration::from_millis(180)
}

/// Rich multi-phase gameplay & camera driver (`VICTORY_AUTO_MOVE=1`),
/// activated once `VICTORY_AUTO_MOVE_START_FILE` exists (3D world live).
/// Continuously moves Jason, sprints, pans camera 360°, strafes, attempts
/// vehicle boarding (Y), and drives/runs across the map so every benchmark
/// tests real dynamic streaming & camera motion rather than a static frame.
fn auto_move_pad() -> Option<PadState> {
    static MODE: LazyLock<Option<(bool, Option<std::path::PathBuf>)>> = LazyLock::new(|| {
        let val = std::env::var("VICTORY_AUTO_MOVE").ok()?;
        let spin_only = match val.trim() {
            "1" => false,
            "spin" | "360" => true,
            _ => return None,
        };
        Some((spin_only, std::env::var_os("VICTORY_AUTO_MOVE_START_FILE").map(std::path::PathBuf::from)))
    });
    static STARTED: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    static LAST_LOG_SEC: AtomicU64 = AtomicU64::new(0);
    let (spin_only, start_file) = MODE.as_ref()?;
    let since = match STARTED.get() {
        Some(t) => *t,
        None => {
            if let Some(path) = start_file
                && !path.exists()
            {
                return None;
            }
            *STARTED.get_or_init(Instant::now)
        }
    };
    let t = since.elapsed().as_secs_f32() - 1.0;
    if t <= 0.0 {
        return None;
    }
    let (phase, pad) = if *spin_only {
        // Pure stationary 360-degree continuous camera spin (never walks into water).
        let p = PadState {
            buttons: 0,
            left_trigger: 0.0,
            right_trigger: 0.0,
            left_x: 0.0,
            left_y: 0.0,
            right_x: 0.80,
            right_y: 0.14 * (t * 0.70).sin(),
        };
        ("spin-360", p)
    } else if t < 10.0 {
        // Phase 1: walk & 360-degree camera sweep in starting area.
        let p = PadState {
            buttons: 0,
            left_trigger: 0.0,
            right_trigger: 0.0,
            left_x: 0.55 * (t * 0.65).sin(),
            left_y: 0.85,
            right_x: 0.60 * (t * 0.75).sin(),
            right_y: 0.15 * (t * 1.10).sin(),
        };
        ("walk+pan", p)
    } else if t < 22.0 {
        // Phase 2: jog/sprint outdoors, wide camera pan, try boarding vehicle (Y).
        let u = t - 10.0;
        let phase_ms = (u * 1000.0) as u64;
        let sprint_a = if phase_ms % 600 < 280 { A } else { 0 };
        let tap_y = if phase_ms % 4500 < 180 { Y } else { 0 };
        let p = PadState {
            buttons: sprint_a | tap_y,
            left_trigger: 0.0,
            right_trigger: if u > 5.0 { 0.85 } else { 0.0 },
            left_x: 0.45 * (u * 0.55).sin(),
            left_y: 1.0,
            right_x: 0.55 * (u * 0.65).cos(),
            right_y: 0.12 * (u * 0.90).sin(),
        };
        ("sprint+vehicle", p)
    } else {
        // Phase 3: sustained driving / running through dense city streets.
        let u = t - 22.0;
        let phase_ms = (u * 1000.0) as u64;
        let sprint_a = if phase_ms % 500 < 250 { A } else { 0 };
        let p = PadState {
            buttons: sprint_a,
            left_trigger: 0.0,
            right_trigger: 0.95,
            left_x: 0.50 * (u * 0.45).sin(),
            left_y: 1.0,
            right_x: 0.50 * (u * 0.60).sin(),
            right_y: 0.10 * (u * 0.85).sin(),
        };
        ("city-travel", p)
    };
    let sec = t as u64;
    if sec > 0 && sec % 5 == 0 && LAST_LOG_SEC.swap(sec, Ordering::Relaxed) != sec {
        tracing::info!(
            phase,
            t_sec = sec,
            lx = format_args!("{:.2}", pad.left_x),
            ly = format_args!("{:.2}", pad.left_y),
            rx = format_args!("{:.2}", pad.right_x),
            rt = format_args!("{:.2}", pad.right_trigger),
            buttons = format_args!("{:#x}", pad.buttons),
            "autotest virtual gamepad active"
        );
    }
    Some(pad)
}

/// Opt-in local virtual controller used by repeatable gameplay benchmarks.
/// Format: buttons lt rt lx ly rx ry. Missing, invalid or >2s-old input
/// releases every control, so a crashed test runner cannot leave a stick held.
fn virtual_pad() -> Option<PadState> {
    static PATH: LazyLock<Option<std::path::PathBuf>> = LazyLock::new(||
        std::env::var_os("VICTORY_VIRTUAL_PAD_FILE").map(std::path::PathBuf::from));
    let path = PATH.as_ref()?;
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    if modified.elapsed().ok()? > Duration::from_secs(2) {
        return Some(PadState::default());
    }
    let text = std::fs::read_to_string(path).ok()?;
    parse_virtual_pad(&text)
}

fn parse_virtual_pad(text: &str) -> Option<PadState> {
    let mut words = text.split_whitespace();
    let buttons = words.next()?.parse::<u32>().ok()? & 0x3fff;
    let mut axis = [0.0f32; 6];
    for value in &mut axis {
        *value = words.next()?.parse().ok()?;
        if !value.is_finite() { return None; }
    }
    if words.next().is_some() { return None; }
    Some(PadState {
        buttons,
        left_trigger: axis[0].clamp(0.0, 1.0), right_trigger: axis[1].clamp(0.0, 1.0),
        left_x: axis[2].clamp(-1.0, 1.0), left_y: axis[3].clamp(-1.0, 1.0),
        right_x: axis[4].clamp(-1.0, 1.0), right_y: axis[5].clamp(-1.0, 1.0),
    })
}

/// Microseconds, the clock of every timestamp we hand out.
fn now() -> u64 {
    START.elapsed().as_micros() as u64
}

impl Hub {
    fn new(source: Box<dyn Source>, one_pad: bool) -> &'static Hub {
        let hub = Box::into_raw(Box::new(Hub {
            object: Object {
                vtable: &INPUT,
                hub: std::ptr::null(),
            },
            devices: std::array::from_fn(Device::new),
            source: Mutex::new(source),
            one_pad,
            state: Mutex::new(State {
                slots: Default::default(),
                menu_gates: Default::default(),
                callbacks: Vec::new(),
                pending: Vec::new(),
                running: Vec::new(),
            }),
            returned: Condvar::new(),
        }));
        // SAFETY: just allocated and never freed; nothing else sees it yet.
        unsafe {
            (*hub).object.hub = hub;
            for device in &mut (*hub).devices {
                device.hub = hub;
            }
            &*hub
        }
    }

    /// A hub over the host's input, polled from now on.
    fn start(source: Box<dyn Source>) -> &'static Hub {
        let hub = Hub::new(source, one_pad());
        hub.poll();
        let _ = std::thread::Builder::new()
            .name("victory-input".into())
            .spawn(move || {
                #[cfg(windows)]
                unsafe {
                    use windows_sys::Win32::System::Threading::{
                        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
                    };
                    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
                }
                #[cfg(windows)]
                let mouse_enabled = victory_core::settings::controls().mouse;
                #[cfg(windows)]
                if mouse_enabled {
                    raw::start();
                }
                loop {
                    #[cfg(windows)]
                    if mouse_enabled {
                        raw::pump();
                    }
                    std::thread::sleep(POLL);
                    // A device that vanishes mid-poll must not end the thread:
                    // the hook logs the panic, the locks recover from
                    // poisoning, and the next poll starts clean.
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| hub.poll()));
                }
            });
        hub
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// Reads the host once; device callbacks run on the calling thread.
    fn poll(&self) {
        #[cfg(windows)]
        if victory_core::settings::take_restart_request() {
            super::lifecycle::restart_title();
            return;
        }
        let (pads, keys) = {
            let mut source = lock(&self.source);
            let pads: [_; PADS] = std::array::from_fn(|slot| source.pad(slot));
            (pads, source.keys())
        };
        let events = self.state().poll(&self.devices, self.one_pad, pads, keys);
        self.deliver(events);
    }

    /// Runs callbacks, never under our lock: they call back into us. One
    /// unregistered since the event was taken does not run, and
    /// `UnregisterCallback` waits for one that runs.
    fn deliver(&self, events: Vec<Event>) {
        let me = std::thread::current().id();
        for e in events {
            let r = e.registration;
            {
                let mut state = self.state();
                if !state.callbacks.iter().any(|c| c.token == r.token) {
                    continue;
                }
                state.running.push((r.token, me));
            }
            (r.callback)(
                r.token,
                r.context as *mut c_void,
                &self.devices[e.device],
                e.timestamp,
                e.current,
                e.previous,
            );
            let mut state = self.state();
            if let Some(i) = state.running.iter().position(|&x| x == (r.token, me)) {
                state.running.swap_remove(i);
            }
            self.returned.notify_all();
        }
    }

    fn index(&self, device: *const Device) -> Option<usize> {
        self.devices.iter().position(|d| std::ptr::eq(d, device))
    }
}

impl State {
    fn poll(
        &mut self,
        devices: &[Device; DEVICES],
        one_pad: bool,
        pads: [Option<PadState>; PADS],
        keys: Vec<KeyState>,
    ) -> Vec<Event> {
        let now = now();
        let mut events = std::mem::take(&mut self.pending);
        // When the in-game F2 Settings Overlay is open, suppress game inputs
        // so Arrow/Enter/Esc/Mouse navigate the settings cleanly.
        let menu_open = victory_core::settings::menu_open();
        let precompiling = victory_gpu::pipeline::is_precompiling();
        let injected = (!precompiling).then(virtual_pad).flatten().map(shape_gamepad);
        let navigation = pads.iter().flatten().copied()
            .chain(injected).fold(PadState::default(), merged);
        victory_core::settings::record_overlay_pad(overlay_navigation(navigation));
        let mut pads = pads;
        for (slot, pad) in pads.iter_mut().enumerate() {
            let filtered = self.menu_gates[slot].filter(pad.unwrap_or_default(), menu_open);
            if pad.is_some() { *pad = Some(filtered); }
        }
        let injected = self.menu_gates[PADS].filter(injected.unwrap_or_default(), menu_open);
        let keys = if menu_open { Vec::new() } else { keys };
        // During shader pre-compilation, suppress physical A/Menu; after normal
        // readiness, send one brief A press to continue past the title screen.
        if precompiling {
            for pad in pads.iter_mut().flatten() {
                pad.buttons &= !(A | MENU);
            }
        }
        let auto_start = !menu_open && !precompiling && auto_a_after_preload();
        if auto_start {
            for pad in pads.iter_mut().flatten() {
                pad.buttons |= A;
            }
        }
        let mut base = fallback(&keys);
        if precompiling {
            base.buttons &= !(A | MENU);
        }
        if !menu_open {
            if !precompiling { base = merged(base, injected); }
            if !precompiling && (auto_a_active() || auto_start) {
                base.buttons |= A;
            }
            if !precompiling && let Some(mv) = auto_move_pad() {
                base = merged(base, mv);
            }
        }
        if one_pad {
            let pad = pads.into_iter().flatten().fold(base, merged);
            self.update(devices, FALLBACK, Some(Value::Pad(pad)), now, &mut events);
            self.update(devices, KEYBOARD, Some(Value::Keys(keys)), now, &mut events);
            return events;
        }
        let any_pad = pads.iter().any(Option::is_some);
        for (slot, pad) in pads.into_iter().enumerate() {
            self.update(devices, slot, pad.map(Value::Pad), now, &mut events);
        }
        let fallback_val = (!any_pad).then(|| Value::Pad(base));
        self.update(devices, FALLBACK, fallback_val, now, &mut events);
        self.update(devices, KEYBOARD, Some(Value::Keys(keys)), now, &mut events);
        events
    }

    /// Records a device's state: a reading when it changed, callbacks when
    /// the device came or went.
    fn update(
        &mut self,
        devices: &[Device; DEVICES],
        index: usize,
        value: Option<Value>,
        now: u64,
        events: &mut Vec<Event>,
    ) {
        let slot = &mut self.slots[index];
        let was = slot.connected;
        slot.connected = value.is_some();
        if let Some(value) = value
            && (!was || slot.history.back().is_none_or(|r| r.value != value))
        {
            slot.sequence += 1;
            if slot.history.len() == HISTORY {
                slot.history.pop_front();
            }
            slot.history.push_back(Ref::new(Reading {
                vtable: &READING,
                refs: AtomicU32::new(1),
                device: &devices[index],
                sequence: slot.sequence,
                timestamp: now,
                value,
            }));
        }
        if was != slot.connected {
            tracing::info!(device = index, connected = !was, "input device");
            let (current, previous) = if was {
                (0, STATUS_CONNECTED)
            } else {
                (STATUS_CONNECTED, 0)
            };
            events.extend(
                self.callbacks
                    .iter()
                    .filter(|r| r.matches(devices, index) && r.status & STATUS_CONNECTED != 0)
                    .map(|r| r.event(index, now, current, previous)),
            );
        }
    }
}

#[cfg(windows)]
fn host() -> Box<dyn Source> {
    Box::new(host::Host::default())
}

#[cfg(not(windows))]
fn host() -> Box<dyn Source> {
    struct Nothing;
    impl Source for Nothing {
        fn pad(&mut self, _: usize) -> Option<PadState> {
            None
        }
        fn keys(&mut self) -> Vec<KeyState> {
            Vec::new()
        }
        fn rumble(&mut self, _: usize, _: u16, _: u16) {}
    }
    Box::new(Nothing)
}

static HUB: LazyLock<&'static Hub> = LazyLock::new(|| Hub::start(host()));

type This = *const Object;
type Out = *mut *const c_void;

/// The DLL's only export (ordinal 1): the input object, static and shared.
pub extern "system" fn GameInputCreate(out: *mut This) -> HRESULT {
    tracing::info!("GameInputCreate");
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: checked non-null; the title passes room for a pointer.
    unsafe { out.write(&HUB.object) };
    S_OK
}

fn hub(this: This) -> &'static Hub {
    // SAFETY: `this` is a hub's object; hubs are never freed.
    unsafe { &*(*this).hub }
}

/// Clears a COM out pointer and returns `hr`.
fn fail(out: Out, hr: HRESULT) -> HRESULT {
    if !out.is_null() {
        // SAFETY: checked non-null; the title passes room for a pointer.
        unsafe { out.write(std::ptr::null()) };
    }
    hr
}

/// Gives the title a reference to `reading`, or fails as with none.
fn hand(out: Out, reading: Option<&Ref>) -> HRESULT {
    match reading {
        _ if out.is_null() => E_INVALIDARG,
        Some(reading) => {
            // SAFETY: checked non-null; the title passes room for a pointer.
            unsafe { out.write(reading.share().cast()) };
            S_OK
        }
        None => fail(out, READING_NOT_FOUND),
    }
}

extern "system" fn no_interface(_: *const c_void, _iid: *const c_void, out: Out) -> HRESULT {
    tracing::warn!("input QueryInterface not implemented");
    fail(out, E_NOINTERFACE)
}
/// The input object and devices live as long as the process.
extern "system" fn add_ref(_: *const c_void) -> u32 {
    1
}

extern "system" fn timestamp(_: This) -> u64 {
    now()
}

extern "system" fn current_reading(
    this: This,
    kind: u32,
    device: *const Device,
    out: Out,
) -> HRESULT {
    let hub = hub(this);
    let state = hub.state();
    let newest = |i: usize| {
        state.slots[i]
            .history
            .back()
            .filter(|r| r.kind() & kind != 0)
    };
    let found = if device.is_null() {
        (0..DEVICES)
            .filter(|&i| state.slots[i].connected)
            .filter_map(newest)
            .max_by_key(|r| r.timestamp)
    } else {
        match hub.index(device) {
            None => return fail(out, E_INVALIDARG),
            Some(i) if !state.slots[i].connected => return fail(out, DEVICE_DISCONNECTED),
            Some(i) => newest(i),
        }
    };
    tracing::trace!(
        kind = format_args!("{kind:#x}"),
        device = ?hub.index(device),
        sequence = found.map(|r| r.sequence),
        "current reading"
    );
    hand(out, found)
}

/// The reading after (`forward`) or before `reference` on its device.
fn relative(
    this: This,
    reference: *const Reading,
    kind: u32,
    device: *const Device,
    out: Out,
    forward: bool,
) -> HRESULT {
    if reference.is_null() {
        return fail(out, E_INVALIDARG);
    }
    let hub = hub(this);
    // SAFETY: a reading we handed out and the title still holds.
    let reference = unsafe { &*reference };
    // shortcut: with no device given only the reference's device is walked,
    // not every device's readings in time order; the title walks
    // only keyboard readings (one device) and the current pad's previous one.
    let Some(index) = hub.index(reference.device) else {
        return fail(out, E_INVALIDARG);
    };
    if !device.is_null() && !std::ptr::eq(device, reference.device) {
        return fail(out, E_INVALIDARG);
    }
    let state = hub.state();
    let history = &state.slots[index].history;
    if history
        .front()
        .is_none_or(|oldest| reference.sequence < oldest.sequence)
    {
        return fail(out, REFERENCE_TOO_OLD);
    }
    let wanted = |r: &&Ref| r.kind() & kind != 0;
    let found = if forward {
        history
            .iter()
            .filter(|r| r.sequence > reference.sequence)
            .find(wanted)
    } else {
        history
            .iter()
            .rev()
            .filter(|r| r.sequence < reference.sequence)
            .find(wanted)
    };
    hand(out, found)
}
extern "system" fn next_reading(
    this: This,
    reference: *const Reading,
    kind: u32,
    device: *const Device,
    out: Out,
) -> HRESULT {
    relative(this, reference, kind, device, out, true)
}
extern "system" fn previous_reading(
    this: This,
    reference: *const Reading,
    kind: u32,
    device: *const Device,
    out: Out,
) -> HRESULT {
    relative(this, reference, kind, device, out, false)
}
/// The device's reading at `time`, among those still kept.
extern "system" fn temporal_reading(
    this: This,
    time: u64,
    device: *const Device,
    out: Out,
) -> HRESULT {
    let hub = hub(this);
    let Some(index) = hub.index(device) else {
        return fail(out, E_INVALIDARG);
    };
    let state = hub.state();
    let history = &state.slots[index].history;
    hand(out, history.iter().rev().find(|r| r.timestamp <= time))
}

static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

fn token(out: *mut u64) -> HRESULT {
    if !out.is_null() {
        // SAFETY: checked non-null.
        unsafe { out.write(NEXT_TOKEN.fetch_add(1, Ordering::Relaxed)) };
    }
    S_OK
}

// shortcut: reading callbacks never run; the title registers none
// (it polls).
extern "system" fn register_reading(
    _: This,
    _device: *const c_void,
    _kind: u32,
    _threshold: f32,
    _context: *mut c_void,
    _callback: *const c_void,
    out: *mut u64,
) -> HRESULT {
    tracing::warn!("input reading callbacks are never called");
    token(out)
}

/// Device callbacks run on our poll thread when a device comes or goes.
/// Enumeration reports the devices already there: blocking on the caller's
/// thread before we return (the title registers holding a lock its callback
/// takes again), asynchronous on the next poll.
extern "system" fn register_device(
    this: This,
    device: *const Device,
    kind: u32,
    status: u32,
    enumeration: u32,
    context: *mut c_void,
    callback: Option<DeviceCallback>,
    out: *mut u64,
) -> HRESULT {
    let Some(callback) = callback else {
        return E_INVALIDARG;
    };
    let hub = hub(this);
    let registration = Registration {
        token: NEXT_TOKEN.fetch_add(1, Ordering::Relaxed),
        device: device as usize,
        kind,
        status,
        context: context as usize,
        callback,
    };
    let mut found = Vec::new();
    {
        let mut state = hub.state();
        if enumeration != 0 && status & STATUS_CONNECTED != 0 {
            let now = now();
            found = (0..DEVICES)
                .filter(|&i| state.slots[i].connected && registration.matches(&hub.devices, i))
                .map(|i| registration.event(i, now, STATUS_CONNECTED, 0))
                .collect();
        }
        tracing::info!(
            kind = format_args!("{kind:#x}"),
            enumeration,
            devices = found.len(),
            "input device callback"
        );
        state.callbacks.push(registration);
        if enumeration == ASYNC_ENUMERATION {
            state.pending.append(&mut found);
        }
    }
    if !out.is_null() {
        // SAFETY: checked non-null.
        unsafe { out.write(registration.token) };
    }
    hub.deliver(found);
    S_OK
}
/// Guide button and keyboard layout callbacks: neither ever changes here.
extern "system" fn register_other(
    _: This,
    _device: *const c_void,
    _context: *mut c_void,
    _callback: *const c_void,
    out: *mut u64,
) -> HRESULT {
    token(out)
}

fn forget(this: This, token: u64) {
    let mut state = hub(this).state();
    state.callbacks.retain(|r| r.token != token);
    state.pending.retain(|e| e.registration.token != token);
}
extern "system" fn stop_callback(this: This, token: u64) {
    forget(this, token);
}
/// Stops the callback, then waits up to `timeout` µs for a call of it that
/// is running; false on time-out, or from inside that callback (it cannot
/// wait for itself), as documented. Either way it is never called again.
extern "system" fn unregister_callback(this: This, token: u64, timeout: u64) -> bool {
    forget(this, token);
    let hub = hub(this);
    let me = std::thread::current().id();
    let deadline = Instant::now().checked_add(Duration::from_micros(timeout));
    let mut state = hub.state();
    loop {
        let running = state.running.iter().filter(|r| r.0 == token);
        if running.clone().any(|r| r.1 == me) {
            return false;
        }
        if running.count() == 0 {
            return true;
        }
        state = match deadline {
            None => hub
                .returned
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner),
            Some(deadline) => {
                let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                    return false;
                };
                let waited = hub.returned.wait_timeout(state, left);
                waited.unwrap_or_else(PoisonError::into_inner).0
            }
        };
    }
}

/// Dispatcher and aggregate device: no title of ours asks for them.
extern "system" fn create_dispatcher(_: This, out: Out) -> HRESULT {
    tracing::warn!("input dispatcher not implemented");
    fail(out, E_NOTIMPL)
}
extern "system" fn create_aggregate(_: This, _kind: u32, out: Out) -> HRESULT {
    tracing::warn!("aggregate input device not implemented");
    fail(out, E_NOTIMPL)
}
extern "system" fn find_by_id(this: This, id: *const [u8; 32], out: Out) -> HRESULT {
    if id.is_null() || out.is_null() {
        return fail(out, E_INVALIDARG);
    }
    // SAFETY: checked non-null; the title passes a device id.
    let id = unsafe { &*id };
    match hub(this).devices.iter().find(|d| d.info.id == *id) {
        Some(device) => {
            // SAFETY: checked non-null.
            unsafe { out.write((device as *const Device).cast()) };
            S_OK
        }
        None => fail(out, DEVICE_NOT_FOUND),
    }
}
/// Lookup by object, platform handle or platform string: our devices have
/// none of these.
extern "system" fn find_device(_: This, _value: *const c_void, out: Out) -> HRESULT {
    fail(out, DEVICE_NOT_FOUND)
}
extern "system" fn enable_oem_device(
    _: This,
    _vendor: u16,
    _product: u16,
    _interface: u8,
    _collection: u8,
) -> HRESULT {
    S_OK
}
extern "system" fn set_focus_policy(_: This, _policy: u32) {}

static INPUT: Table<22> = Table([
    no_interface as *const (),        // 0x00
    add_ref as *const (),             // 0x08 AddRef
    add_ref as *const (),             // 0x10 Release
    timestamp as *const (),           // 0x18
    current_reading as *const (),     // 0x20
    next_reading as *const (),        // 0x28
    previous_reading as *const (),    // 0x30
    temporal_reading as *const (),    // 0x38
    register_reading as *const (),    // 0x40
    register_device as *const (),     // 0x48
    register_other as *const (),      // 0x50 guide button
    register_other as *const (),      // 0x58 keyboard layout
    stop_callback as *const (),       // 0x60
    unregister_callback as *const (), // 0x68
    create_dispatcher as *const (),   // 0x70
    create_aggregate as *const (),    // 0x78
    find_by_id as *const (),          // 0x80
    find_device as *const (),         // 0x88 by object
    find_device as *const (),         // 0x90 by platform handle
    find_device as *const (),         // 0x98 by platform string
    enable_oem_device as *const (),   // 0xa0
    set_focus_policy as *const (),    // 0xa8
]);

extern "system" fn device_info(this: *const Device) -> *const DeviceInfo {
    // SAFETY: one of our devices.
    unsafe { &(*this).info }
}
extern "system" fn device_status(this: *const Device) -> u32 {
    // SAFETY: one of our devices.
    let device = unsafe { &*this };
    if device.hub().state().slots[device.index].connected {
        STATUS_CONNECTED
    } else {
        0
    }
}
// shortcut: trigger motors are dropped (XInput has none). The host API that
// drives them without a redistributable is Windows.Gaming.Input (WinRT
// `Gamepad.Vibration`), which needs WinRT bindings this crate lacks outside
// diagnostics builds; the title sends trigger levels in slot 0x50.
extern "system" fn set_rumble(this: *const Device, params: *const [f32; 4]) {
    // SAFETY: one of our devices.
    let device = unsafe { &*this };
    let one_pad = device.hub().one_pad;
    if device.index >= PADS && !(one_pad && device.index == FALLBACK) {
        return;
    }
    let [low, high, ..] = if params.is_null() {
        [0.0; 4]
    } else {
        // SAFETY: checked non-null; four motor levels.
        unsafe { *params }
    };
    let speed = |level: f32| (level.clamp(0.0, 1.0) * f32::from(u16::MAX)) as u16;
    let mut source = lock(&device.hub().source);
    if one_pad {
        // The one pad is every host pad.
        for slot in 0..PADS {
            if source.pad(slot).is_some() {
                source.rumble(slot, speed(low), speed(high));
            }
        }
    } else {
        source.rumble(device.index, speed(low), speed(high));
    }
}
extern "system" fn unsupported<const SLOT: usize>(_: *const c_void) -> HRESULT {
    tracing::warn!(
        slot = format_args!("{SLOT:#x}"),
        "input device method not implemented"
    );
    E_NOTIMPL
}

static DEVICE: Table<21> = Table([
    no_interface as *const (),        // 0x00
    add_ref as *const (),             // 0x08 AddRef
    add_ref as *const (),             // 0x10 Release
    device_info as *const (),         // 0x18
    device_status as *const (),       // 0x20
    unsupported::<0x28> as *const (), // battery
    unsupported::<0x30> as *const (), // force feedback
    unsupported::<0x38> as *const (), //
    unsupported::<0x40> as *const (), //
    unsupported::<0x48> as *const (), // haptics
    set_rumble as *const (),          // 0x50
    unsupported::<0x58> as *const (), // input synchronization
    unsupported::<0x60> as *const (), //
    unsupported::<0x68> as *const (), // power off
    unsupported::<0x70> as *const (), // raw device access
    unsupported::<0x78> as *const (), //
    unsupported::<0x80> as *const (), //
    unsupported::<0x88> as *const (), //
    unsupported::<0x90> as *const (), //
    unsupported::<0x98> as *const (), //
    unsupported::<0xa0> as *const (), //
]);

fn reading<'a>(this: *const Reading) -> &'a Reading {
    // SAFETY: a reading we handed out and the title still holds.
    unsafe { &*this }
}
extern "system" fn reading_add_ref(this: *const Reading) -> u32 {
    reading(this).refs.fetch_add(1, Ordering::Relaxed) + 1
}
extern "system" fn reading_release(this: *const Reading) -> u32 {
    let left = reading(this).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        // SAFETY: the last reference is gone; `Ref::new` boxed it.
        drop(unsafe { Box::from_raw(this.cast_mut()) });
    }
    left
}
extern "system" fn input_kind(this: *const Reading) -> u32 {
    reading(this).kind()
}
extern "system" fn sequence_number(this: *const Reading, kind: u32) -> u64 {
    let reading = reading(this);
    if reading.kind() & kind != 0 {
        reading.sequence
    } else {
        0
    }
}
extern "system" fn reading_timestamp(this: *const Reading) -> u64 {
    reading(this).timestamp
}
extern "system" fn reading_device(this: *const Reading, out: *mut *const Device) {
    if !out.is_null() {
        // SAFETY: checked non-null; devices need no reference.
        unsafe { out.write(reading(this).device) };
    }
}
extern "system" fn key_count(this: *const Reading) -> u32 {
    match &reading(this).value {
        Value::Keys(keys) => keys.len() as u32,
        Value::Pad(_) => 0,
    }
}
extern "system" fn key_state(this: *const Reading, count: u32, out: *mut KeyState) -> u32 {
    let Value::Keys(keys) = &reading(this).value else {
        return 0;
    };
    if out.is_null() {
        return 0;
    }
    let n = keys.len().min(count as usize);
    // SAFETY: the title passes room for `count` keys.
    unsafe { std::ptr::copy_nonoverlapping(keys.as_ptr(), out, n) };
    n as u32
}
extern "system" fn gamepad_state(this: *const Reading, out: *mut PadState) -> bool {
    match &reading(this).value {
        Value::Pad(state) if !out.is_null() => {
            // SAFETY: checked non-null.
            unsafe { out.write(*state) };
            true
        }
        _ => false,
    }
}
/// Kinds our devices do not have: no count, no state.
extern "system" fn nothing(_: *const c_void) -> usize {
    0
}

static READING: Table<25> = Table([
    no_interface as *const (),      // 0x00
    reading_add_ref as *const (),   // 0x08
    reading_release as *const (),   // 0x10
    input_kind as *const (),        // 0x18
    sequence_number as *const (),   // 0x20
    reading_timestamp as *const (), // 0x28
    reading_device as *const (),    // 0x30
    nothing as *const (),           // 0x38 raw report
    nothing as *const (),           // 0x40 controller axes, buttons, switches
    nothing as *const (),           // 0x48
    nothing as *const (),           // 0x50
    nothing as *const (),           // 0x58
    nothing as *const (),           // 0x60
    nothing as *const (),           // 0x68
    key_count as *const (),         // 0x70
    key_state as *const (),         // 0x78
    nothing as *const (),           // 0x80 mouse
    nothing as *const (),           // 0x88 touch
    nothing as *const (),           // 0x90
    nothing as *const (),           // 0x98 motion
    nothing as *const (),           // 0xa0 arcade stick
    nothing as *const (),           // 0xa8 flight stick
    gamepad_state as *const (),     // 0xb0
    nothing as *const (),           // 0xb8 racing wheel
    nothing as *const (),           // 0xc0 UI navigation
]);

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "gameinput",
        dlls: &["gameinput.dll"],
        // Titles import it by ordinal only.
        exports: vec![HleExport {
            name: "#1",
            address: GameInputCreate as *const () as usize,
        }],
    }
}

/// Host input: XInput pads, the keyboard while our process has focus.
#[cfg(windows)]
mod host {
    use std::time::{Duration, Instant};

    use windows_sys::Win32::UI::Input::XboxController::{
        XINPUT_GAMEPAD, XINPUT_GAMEPAD_A, XINPUT_GAMEPAD_B, XINPUT_GAMEPAD_BACK,
        XINPUT_GAMEPAD_DPAD_DOWN, XINPUT_GAMEPAD_DPAD_LEFT, XINPUT_GAMEPAD_DPAD_RIGHT,
        XINPUT_GAMEPAD_DPAD_UP, XINPUT_GAMEPAD_LEFT_SHOULDER, XINPUT_GAMEPAD_LEFT_THUMB,
        XINPUT_GAMEPAD_RIGHT_SHOULDER, XINPUT_GAMEPAD_RIGHT_THUMB, XINPUT_GAMEPAD_START,
        XINPUT_GAMEPAD_X, XINPUT_GAMEPAD_Y, XINPUT_STATE, XINPUT_VIBRATION, XInputGetState,
        XInputSetState,
    };

    use super::*;

    /// Asking XInput about an empty slot is slow; look again this often.
    const EMPTY_SLOT_RECHECK: Duration = Duration::from_secs(1);

    const BUTTONS: [(u16, u32); 14] = [
        (XINPUT_GAMEPAD_START, MENU),
        (XINPUT_GAMEPAD_BACK, VIEW),
        (XINPUT_GAMEPAD_A, A),
        (XINPUT_GAMEPAD_B, B),
        (XINPUT_GAMEPAD_X, X),
        (XINPUT_GAMEPAD_Y, Y),
        (XINPUT_GAMEPAD_DPAD_UP, UP),
        (XINPUT_GAMEPAD_DPAD_DOWN, DOWN),
        (XINPUT_GAMEPAD_DPAD_LEFT, LEFT),
        (XINPUT_GAMEPAD_DPAD_RIGHT, RIGHT),
        (XINPUT_GAMEPAD_LEFT_SHOULDER, LEFT_SHOULDER),
        (XINPUT_GAMEPAD_RIGHT_SHOULDER, RIGHT_SHOULDER),
        (XINPUT_GAMEPAD_LEFT_THUMB, LEFT_STICK),
        (XINPUT_GAMEPAD_RIGHT_THUMB, RIGHT_STICK),
    ];

    /// Raw values, no dead zone: titles apply their own.
    pub(super) fn convert(pad: &XINPUT_GAMEPAD) -> PadState {
        let stick = |v: i16| (f32::from(v) / 32767.0).max(-1.0);
        PadState {
            buttons: BUTTONS
                .iter()
                .filter(|(host, _)| pad.wButtons & host != 0)
                .fold(0, |all, (_, bit)| all | bit),
            left_trigger: f32::from(pad.bLeftTrigger) / 255.0,
            right_trigger: f32::from(pad.bRightTrigger) / 255.0,
            left_x: stick(pad.sThumbLX),
            left_y: stick(pad.sThumbLY),
            right_x: stick(pad.sThumbRX),
            right_y: stick(pad.sThumbRY),
        }
    }

    fn from_dualsense(r: super::super::dualsense::Reading) -> PadState {
        PadState {
            buttons: r.buttons,
            left_trigger: r.left_trigger,
            right_trigger: r.right_trigger,
            left_x: r.left_x,
            left_y: r.left_y,
            right_x: r.right_x,
            right_y: r.right_y,
        }
    }

    #[derive(Default)]
    pub(super) struct Host {
        empty_until: [Option<Instant>; PADS],
    }

    impl Source for Host {
        fn pad(&mut self, slot: usize) -> Option<PadState> {
            // Player one is also served by PS5 DualSense / DualShock 4 over HID, so
            // a pad Windows never exposed through XInput still drives the title;
            // slot 3 keeps the old route for titles that only look at the last one.
            if (slot == 0 || slot == PADS - 1)
                && let Some(ds) = super::super::dualsense::latest()
            {
                victory_core::settings::set_active_device("PS5 DUALSENSE CONTROLLER");
                return Some(shape_gamepad(from_dualsense(ds)));
            }
            if self.empty_until[slot].is_some_and(|until| Instant::now() < until) {
                return None;
            }
            let mut state = XINPUT_STATE::default();
            // SAFETY: room for the state.
            if unsafe { XInputGetState(slot as u32, &mut state) } != 0 {
                self.empty_until[slot] = Some(Instant::now() + EMPTY_SLOT_RECHECK);
                if slot == 0 && super::super::dualsense::latest().is_none() {
                    victory_core::settings::set_active_device("NO CONTROLLER DETECTED");
                }
                return None;
            }
            self.empty_until[slot] = None;
            if slot == 0 {
                victory_core::settings::set_active_device("XBOX CONTROLLER (XINPUT)");
            }
            #[allow(unused_mut)]
            let mut pad = shape_gamepad(convert(&state.Gamepad));
            #[cfg(feature = "diagnostics")]
            if slot == 0 {
                for vk in scripted() {
                    if let Some(&(_, button)) =
                        super::FALLBACK_BUTTONS.iter().find(|(key, _)| *key == vk)
                    {
                        pad.buttons |= button;
                    }
                }
            }
            Some(pad)
        }

        fn keys(&mut self) -> Vec<KeyState> {
            // The keyboard is the source of the stand-in pad; `[Keyboard] mouse=0`
            // turns it off. The title also reads it as a keyboard of its own.
            if !victory_core::settings::controls().mouse {
             return Vec::new();
            }
            #[cfg(windows)]
            {
             held_keys()
            }
            #[cfg(not(windows))]
            {
             Vec::new()
            }
        }

        fn rumble(&mut self, slot: usize, low: u16, high: u16) {
            if !victory_core::settings::controls().pad_rumble {
                return;
            }
            let speeds = XINPUT_VIBRATION {
                wLeftMotorSpeed: low,
                wRightMotorSpeed: high,
            };
            // SAFETY: a valid vibration; an empty slot just fails.
            unsafe { XInputSetState(slot as u32, &speeds) };
        }
    }

    /// Debugging aid: `VICTORY_KEYS=<seconds>:<key>,...` holds each key for
    /// 0.2 s that long after input starts (`<from>-<to>:<key>`: all that
    /// time), with or without focus. A key is a
    /// letter, a digit, or `Enter`, `Esc`, `Tab`, `Back`, `Up`, `Down`,
    /// `Left`, `Right` (the stand-in pad's table maps them to buttons).
    #[cfg(feature = "diagnostics")]
    fn scripted() -> Vec<u8> {
        static SCRIPT: LazyLock<(Instant, Vec<(Duration, Duration, u8)>)> = LazyLock::new(|| {
            let list = std::env::var("VICTORY_KEYS").unwrap_or_default();
            let keys = list.split(',').filter_map(|entry| {
                let (at, key) = entry.split_once(':')?;
                let vk = match key.trim() {
                    "Enter" => 0x0D,
                    "Esc" => 0x1B,
                    "Tab" => 0x09,
                    "Back" => 0x08,
                    "Up" => 0x26,
                    "Down" => 0x28,
                    "Left" => 0x25,
                    "Right" => 0x27,
                    k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() => {
                        k.as_bytes()[0].to_ascii_uppercase()
                    }
                    _ => return None,
                };
                let time = |t: &str| Duration::try_from_secs_f64(t.trim().parse().ok()?).ok();
                let (from, to) = match at.split_once('-') {
                    Some((from, to)) => (time(from)?, time(to)?),
                    None => (time(at)?, time(at)? + Duration::from_millis(200)),
                };
                Some((from, to, vk))
            });
            (Instant::now(), keys.collect())
        });
        let (start, keys) = &*SCRIPT;
        let now = start.elapsed();
        keys.iter()
            .filter(|&&(from, to, _)| (from..to).contains(&now))
            .map(|&(_, _, vk)| vk)
            .collect()
    }

    #[test]
    fn host_pads_convert_to_console_pads() {
        let pad = XINPUT_GAMEPAD {
            wButtons: XINPUT_GAMEPAD_A | XINPUT_GAMEPAD_START | XINPUT_GAMEPAD_DPAD_LEFT,
            bLeftTrigger: 255,
            sThumbLX: -32768,
            sThumbLY: 32767,
            ..Default::default()
        };
        let state = convert(&pad);
        assert_eq!(state.buttons, A | MENU | LEFT);
        assert_eq!(
            (
                state.left_trigger,
                state.left_x,
                state.left_y,
                state.right_x
            ),
            (1.0, -1.0, 1.0, 0.0)
        );
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn menu_controller_routes_dpad_stick_and_confirmation() {
        let nav = overlay_navigation(PadState {
            buttons: A | B | RIGHT_SHOULDER | DOWN,
            left_x: -0.8,
            left_y: 0.3,
            right_x: 1.0,
            ..Default::default()
        });
        use victory_core::settings::*;
        assert_eq!(nav, OVERLAY_ACCEPT | OVERLAY_CANCEL | OVERLAY_NEXT_TAB | OVERLAY_DOWN | OVERLAY_LEFT);
        assert_eq!(overlay_navigation(PadState { left_x: 0.54, ..Default::default() }), 0);
    }

    #[test]
    fn menu_controller_is_neutral_until_closing_buttons_and_axes_release() {
        let mut gate = MenuPadGate::default();
        let held = PadState { buttons: B, left_x: 0.8, right_trigger: 1.0, ..Default::default() };
        assert_eq!(gate.filter(held, true), PadState::default());
        assert_eq!(gate.filter(held, false), PadState::default());
        assert_eq!(gate.filter(PadState::default(), false), PadState::default());
        assert_eq!(gate.filter(held, false), held);
    }

    #[test]
    fn virtual_controller_uses_deadzone_and_camera_inversion() {
        let raw = parse_virtual_pad("4 0 1 0.05 -1 0.6 0.6").unwrap();
        let p = shape_pad(raw, 0.2, true);
        assert_eq!((p.buttons, p.right_trigger, p.left_x, p.left_y), (4, 1.0, 0.0, -1.0));
        assert!((p.right_x - 0.5).abs() < 0.00001);
        assert!((p.right_y + 0.5).abs() < 0.00001);
    }

    #[test]
    fn virtual_controller_rejects_incomplete_or_nonfinite_input() {
        for bad in ["", "4 0 0", "4 0 0 0 0 NaN 0", "0 0 0 0 0 0 inf", "0 0 0 0 0 0 0 extra"] {
            assert!(parse_virtual_pad(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn virtual_controller_clamps_axes_and_masks_undefined_buttons() {
        let pad = parse_virtual_pad("65535 -1 2 -2 3 0.5 -0.5").unwrap();
        assert_eq!(pad.buttons, 0x3fff);
        assert_eq!((pad.left_trigger, pad.right_trigger), (0.0, 1.0));
        assert_eq!((pad.left_x, pad.left_y, pad.right_x, pad.right_y), (-1.0, 1.0, 0.5, -0.5));
    }
    use crate::HleResolver;
    use crate::HostPolicy;
    use victory_loader::Provenance;
    use victory_pe::ImportSymbol;

    #[derive(Default)]
    struct FakeHost {
        pads: [Option<PadState>; PADS],
        keys: Vec<KeyState>,
        rumble: Vec<(usize, u16, u16)>,
    }

    struct Fake(Arc<Mutex<FakeHost>>);

    impl Source for Fake {
        fn pad(&mut self, slot: usize) -> Option<PadState> {
            self.0.lock().unwrap().pads[slot]
        }
        fn keys(&mut self) -> Vec<KeyState> {
            self.0.lock().unwrap().keys.clone()
        }
        fn rumble(&mut self, slot: usize, low: u16, high: u16) {
            self.0.lock().unwrap().rumble.push((slot, low, high));
        }
    }

    fn fake() -> (&'static Hub, Arc<Mutex<FakeHost>>) {
        fake_with(false)
    }

    fn fake_with(one_pad: bool) -> (&'static Hub, Arc<Mutex<FakeHost>>) {
        let host = Arc::new(Mutex::new(FakeHost::default()));
        let hub = Hub::new(Box::new(Fake(Arc::clone(&host))), one_pad);
        hub.poll();
        (hub, host)
    }

    fn key(virtual_key: u8) -> KeyState {
        KeyState {
            scan_code: u32::from(virtual_key) + 0x100,
            virtual_key,
            ..Default::default()
        }
    }

    fn slot<F: Copy, T>(object: *const T, offset: usize) -> F {
        // SAFETY: our objects start with their table, which has the slot.
        let f = unsafe { *(*(object as *const *const *const ())).add(offset / 8) };
        // SAFETY: the caller names the slot's signature.
        unsafe { std::mem::transmute_copy(&f) }
    }

    /// Device callbacks seen: device index, current and previous status.
    type Log = Mutex<Vec<(usize, u32, u32)>>;

    extern "system" fn record(
        _token: u64,
        context: *mut c_void,
        device: *const Device,
        _timestamp: u64,
        current: u32,
        previous: u32,
    ) {
        // SAFETY: the test passes its log and one of the hub's devices.
        let (log, index) = unsafe { (&*(context as *const Log), (*device).index) };
        log.lock().unwrap().push((index, current, previous));
    }

    fn register(hub: &Hub, kind: u32, enumeration: u32, log: &Log) -> u64 {
        type Register = extern "system" fn(
            This,
            *const Device,
            u32,
            u32,
            u32,
            *mut c_void,
            Option<DeviceCallback>,
            *mut u64,
        ) -> HRESULT;
        let mut token = 0;
        let context = log as *const Log as *mut c_void;
        let register = slot::<Register, _>(&hub.object, 0x48);
        let hr = register(
            &hub.object,
            std::ptr::null(),
            kind,
            1,
            enumeration,
            context,
            Some(record),
            &mut token,
        );
        assert_eq!(hr, S_OK);
        assert_ne!(token, 0);
        token
    }

    fn result(hr: HRESULT, out: *const c_void) -> Result<*const Reading, HRESULT> {
        if hr == S_OK {
            Ok(out.cast())
        } else {
            assert!(out.is_null());
            Err(hr)
        }
    }

    fn current(hub: &Hub, kind: u32, device: usize) -> Result<*const Reading, HRESULT> {
        type Current = extern "system" fn(This, u32, *const Device, Out) -> HRESULT;
        let mut out = std::ptr::null();
        let hr = slot::<Current, _>(&hub.object, 0x20)(
            &hub.object,
            kind,
            &hub.devices[device],
            &mut out,
        );
        result(hr, out)
    }

    fn walk(hub: &Hub, offset: usize, from: *const Reading) -> Result<*const Reading, HRESULT> {
        type Walk = extern "system" fn(This, *const Reading, u32, *const Device, Out) -> HRESULT;
        let mut out = std::ptr::null();
        let device = reading(from).device;
        let hr =
            slot::<Walk, _>(&hub.object, offset)(&hub.object, from, GAMEPAD_KIND, device, &mut out);
        result(hr, out)
    }

    fn pad(reading: *const Reading) -> PadState {
        let mut state = PadState::default();
        let get =
            slot::<extern "system" fn(*const Reading, *mut PadState) -> bool, _>(reading, 0xb0);
        assert!(get(reading, &mut state));
        state
    }

    fn stamp(reading: *const Reading) -> (u64, u64) {
        let time = slot::<extern "system" fn(*const Reading) -> u64, _>(reading, 0x28);
        let sequence = slot::<extern "system" fn(*const Reading, u32) -> u64, _>(reading, 0x20);
        (time(reading), sequence(reading, GAMEPAD_KIND))
    }

    fn release(reading: *const Reading) {
        slot::<extern "system" fn(*const Reading) -> u32, _>(reading, 0x10)(reading);
    }

    #[test]
    fn ordinal_one_resolves_to_create() {
        let r = HleResolver::new(HostPolicy::none());
        assert_eq!(
            r.classify("GameInput.dll", &ImportSymbol::Ordinal(1)),
            Some(Provenance::Hle)
        );
        assert_eq!(r.classify("GameInput.dll", &ImportSymbol::Ordinal(2)), None);
    }

    #[test]
    fn pads_connect_report_and_disconnect() {
        let (hub, host) = fake();
        let log = Log::default();
        register(hub, GAMEPAD_KIND, 2, &log);
        // Blocking enumeration ran before registration returned: with no
        // host pad the keyboard's stand-in is the only one.
        assert_eq!(*log.lock().unwrap(), [(FALLBACK, STATUS_CONNECTED, 0)]);

        host.lock().unwrap().pads[1] = Some(PadState {
            buttons: A,
            left_x: 0.5,
            ..Default::default()
        });
        hub.poll();
        assert_eq!(
            log.lock().unwrap()[1..],
            [(1, STATUS_CONNECTED, 0), (FALLBACK, 0, STATUS_CONNECTED)]
        );

        let first = current(hub, GAMEPAD_KIND, 1).unwrap();
        assert_eq!(pad(first).buttons, A);
        assert_eq!(pad(first).left_x, 0.5);
        // No change, no new reading.
        hub.poll();
        let again = current(hub, GAMEPAD_KIND, 1).unwrap();
        assert_eq!(again, first);
        release(again);

        std::thread::sleep(Duration::from_millis(2));
        host.lock().unwrap().pads[1].as_mut().unwrap().buttons = B;
        hub.poll();
        let second = current(hub, GAMEPAD_KIND, 1).unwrap();
        assert_eq!(pad(second).buttons, B);
        let (t1, s1) = stamp(first);
        let (t2, s2) = stamp(second);
        assert!(t2 > t1 && s2 == s1 + 1);
        assert!(t2 <= now());

        // The title's edge check: previous of current, and back again.
        assert_eq!(walk(hub, 0x30, second), Ok(first));
        assert_eq!(walk(hub, 0x28, first), Ok(second));
        assert_eq!(walk(hub, 0x28, second), Err(READING_NOT_FOUND));
        assert_eq!(walk(hub, 0x30, first), Err(READING_NOT_FOUND));
        for r in [first, first, second, second] {
            release(r);
        }

        host.lock().unwrap().pads[1] = None;
        hub.poll();
        assert_eq!(
            log.lock().unwrap()[3..],
            [(1, 0, STATUS_CONNECTED), (FALLBACK, STATUS_CONNECTED, 0)]
        );
        assert_eq!(current(hub, GAMEPAD_KIND, 1), Err(DEVICE_DISCONNECTED));
        // The stand-in is back, at rest.
        let rest = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        assert_eq!(pad(rest), PadState::default());
        release(rest);
    }

    #[test]
    fn keys_feed_the_keyboard_without_emulating_a_gamepad() {
        let (hub, host) = fake();
        let log = Log::default();
        register(hub, KEYBOARD_KIND, 2, &log);
        assert_eq!(*log.lock().unwrap(), [(KEYBOARD, STATUS_CONNECTED, 0)]);

        let keys = vec![key(b'W'), key(0x0D), key(b'L'), key(b'C')];
        host.lock().unwrap().keys = keys.clone();
        hub.poll();
        let r = current(hub, KEYBOARD_KIND, KEYBOARD).unwrap();
        let count = slot::<extern "system" fn(*const Reading) -> u32, _>(r, 0x70);
        let state =
            slot::<extern "system" fn(*const Reading, u32, *mut KeyState) -> u32, _>(r, 0x78);
        assert_eq!(count(r), 4);
        let mut got = [KeyState::default(); 8];
        assert_eq!(state(r, 8, got.as_mut_ptr()), 4);
        assert_eq!(got[..4], keys[..]);
        release(r);

        let r = current(hub, GAMEPAD_KIND, FALLBACK).unwrap();
        // Keyboard-to-gamepad emulation is intentionally disabled in this
        // port. Preserve keyboard readings, but Enter/W/L/C must not become
        // a gamepad confirmation, movement, camera turn or trigger press.
        assert_eq!(pad(r), PadState::default());
        release(r);
        // A keyboard reading is no gamepad reading.
        assert_eq!(current(hub, GAMEPAD_KIND, KEYBOARD), Err(READING_NOT_FOUND));
    }

    #[test]
    fn a_host_pad_feeds_the_one_pad_which_never_goes() {
        let (hub, host) = fake_with(true);
        let log = Log::default();
        register(hub, GAMEPAD_KIND, 2, &log);
        assert_eq!(*log.lock().unwrap(), [(FALLBACK, STATUS_CONNECTED, 0)]);
        let pad = |hub: &Hub| match &hub.state().slots[FALLBACK].history.back().unwrap().value {
            Value::Pad(p) => *p,
            Value::Keys(_) => unreachable!(),
        };
        host.lock().unwrap().keys = vec![key(b'D')];
        hub.poll();
        assert_eq!(pad(hub), PadState::default());
        // A pad is switched on, in any slot: every physical value arrives
        // unchanged despite concurrent keys, and no device comes or goes.
        let physical = PadState {
            buttons: A,
            left_x: 0.25,
            left_y: -0.5,
            right_trigger: 1.0,
            ..Default::default()
        };
        host.lock().unwrap().pads[2] = Some(physical);
        hub.poll();
        assert_eq!(pad(hub), physical);
        let device: *const Device = &hub.devices[FALLBACK];
        set_rumble(device, &[1.0, 0.0, 0.0, 0.0]);
        assert_eq!(host.lock().unwrap().rumble, [(2, u16::MAX, 0)]);
        // And off again.
        host.lock().unwrap().pads[2] = None;
        host.lock().unwrap().keys.clear();
        hub.poll();
        assert_eq!(pad(hub), PadState::default());
        assert_eq!(log.lock().unwrap().len(), 1);
        assert!(!hub.state().slots[2].connected);
    }

    #[test]
    fn async_enumeration_waits_for_the_poll_and_unregistering_stops_callbacks() {
        let (hub, host) = fake();
        let log = Log::default();
        let token = register(hub, GAMEPAD_KIND, ASYNC_ENUMERATION, &log);
        assert!(log.lock().unwrap().is_empty());
        hub.poll();
        assert_eq!(*log.lock().unwrap(), [(FALLBACK, STATUS_CONNECTED, 0)]);

        let unregister = slot::<extern "system" fn(This, u64, u64) -> bool, _>(&hub.object, 0x68);
        assert!(unregister(&hub.object, token, 5000));
        host.lock().unwrap().pads[0] = Some(PadState::default());
        hub.poll();
        assert_eq!(log.lock().unwrap().len(), 1);
    }

    #[test]
    fn unregistering_waits_for_a_running_callback() {
        use std::sync::atomic::AtomicBool;
        static INSIDE: AtomicBool = AtomicBool::new(false);
        static LEAVE: AtomicBool = AtomicBool::new(false);
        static FROM_INSIDE: AtomicU32 = AtomicU32::new(0);
        extern "system" fn slow(
            token: u64,
            context: *mut c_void,
            _: *const Device,
            _: u64,
            _: u32,
            _: u32,
        ) {
            // From inside its own callback, unregistering fails at once.
            let unregister = slot::<extern "system" fn(This, u64, u64) -> bool, _>(context, 0x68);
            if !unregister(context.cast(), token, 0) {
                FROM_INSIDE.fetch_add(1, Ordering::SeqCst);
            }
            INSIDE.store(true, Ordering::SeqCst);
            while !LEAVE.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        let (hub, host) = fake();
        type Register = extern "system" fn(
            This,
            *const Device,
            u32,
            u32,
            u32,
            *mut c_void,
            Option<DeviceCallback>,
            *mut u64,
        ) -> HRESULT;
        let register = slot::<Register, _>(&hub.object, 0x48);
        let mut token = 0;
        let context = (&raw const hub.object).cast_mut().cast();
        assert_eq!(
            register(
                &hub.object,
                std::ptr::null(),
                GAMEPAD_KIND,
                1,
                0,
                context,
                Some(slow),
                &mut token
            ),
            S_OK
        );
        host.lock().unwrap().pads[1] = Some(PadState::default());
        let poller = std::thread::spawn(|| hub.poll());
        while !INSIDE.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let unregister = slot::<extern "system" fn(This, u64, u64) -> bool, _>(&hub.object, 0x68);
        assert!(
            !unregister(&hub.object, token, 5000),
            "times out while it runs"
        );
        let leave = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(50));
            LEAVE.store(true, Ordering::SeqCst);
        });
        let start = Instant::now();
        assert!(unregister(&hub.object, token, u64::MAX), "waits for it");
        assert!(start.elapsed() >= Duration::from_millis(40));
        assert_eq!(FROM_INSIDE.load(Ordering::SeqCst), 1);
        poller.join().unwrap();
        leave.join().unwrap();
    }

    #[test]
    fn devices_are_found_by_id_and_rumble_reaches_the_host() {
        let (hub, host) = fake();
        host.lock().unwrap().pads[2] = Some(PadState::default());
        hub.poll();
        let device = &hub.devices[2] as *const Device;
        let info = slot::<extern "system" fn(*const Device) -> *const u8, _>(device, 0x18);
        // SAFETY: the info has the id at +0x20.
        let id = unsafe { *(info(device).add(0x20) as *const [u8; 32]) };
        assert_ne!(id, [0; 32]);

        type Find = extern "system" fn(This, *const [u8; 32], Out) -> HRESULT;
        let find = slot::<Find, _>(&hub.object, 0x80);
        let mut out = std::ptr::null();
        assert_eq!(find(&hub.object, &id, &mut out), S_OK);
        assert_eq!(out, device.cast());
        assert_eq!(find(&hub.object, &[1; 32], &mut out), DEVICE_NOT_FOUND);
        assert!(out.is_null());

        type Rumble = extern "system" fn(*const Device, *const [f32; 4]);
        let rumble = slot::<Rumble, _>(device, 0x50);
        rumble(device, &[0.5, 1.0, 1.0, 1.0]);
        rumble(&hub.devices[FALLBACK], &[1.0; 4]);
        rumble(device, std::ptr::null());
        assert_eq!(host.lock().unwrap().rumble, [(2, 32767, 65535), (2, 0, 0)]);
    }
}
