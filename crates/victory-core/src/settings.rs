//! Shared live settings for graphics, genuine RAGE `settings.xml` PC quality
//! presets, and gamepad configuration.
//!
//! Settings are loaded at startup from `FOX-LAUNCH.ini`, `controls.ini`, and
//! the title's `settings.xml` (`<Data>/7952987A/storage/settings/settings.xml`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex};

#[derive(Clone, Debug)]
pub struct ControlSettings {
    pub pad_deadzone: f32,
    pub pad_rumble: bool,
    pub pad_invert_y: bool,
    /// Keyboard and mouse drive the title as a pad of their own
    /// (`VICTORY_KBM=0` turns them off; the menu INPUT tab shows them).
    pub mouse: bool,
    /// Pixels of a mouse move per frame that mean a fully deflected stick.
    pub look_sensitivity: f32,
    pub look_invert_x: bool,
    pub look_invert_y: bool,
    /// Faster flicks turn further; 0 is a straight line.
    pub look_accel: f32,
    /// 0 follows the mouse at once, higher trails it.
    pub look_smoothing: f32,
    /// Camera gain while the aim binding is held; scales `look_sensitivity`.
    pub look_ads: f32,
    /// Keys (virtual-key codes) of the actions the keyboard and mouse
    /// drive as the stand-in pad. 0x01/0x02 are the mouse buttons.
    pub bind_jump: u8,
    pub bind_sprint: u8,
    pub bind_fire: u8,
    pub bind_aim: u8,
    pub bind_vehicle: u8,
    pub bind_pause: u8,
}

impl Default for ControlSettings {
    fn default() -> Self {
        Self {
            pad_deadzone: 0.10,
            pad_rumble: true,
            pad_invert_y: false,
            mouse: true,
            look_sensitivity: 0.08,
            look_invert_x: false,
            look_invert_y: false,
            look_accel: 0.0,
            look_smoothing: 0.0,
            look_ads: 0.60,
            bind_jump: 0x20, // Space
            bind_sprint: 0x10, // Shift
            bind_fire: 0x01, // left mouse button
            bind_aim: 0x02, // right mouse button
            bind_vehicle: b'F',
            bind_pause: 0x1B, // Esc
        }
    }
}

#[derive(Clone, Debug)]
pub struct GraphicsSettings {
    // --- Engine / FOX-LAUNCH.ini settings ---
    pub preset: String, // "low", "medium", "high", "very-high", "ultra", "custom"
    pub fsr_4k: String, // "off", "performance", "balanced", "quality", "ultra"
    pub output_res: String, // "1920x1080", "2560x1440", "3840x2160"
    pub console: String, // "series-x", "series-s"
    pub ray_tracing: bool, // VICTORY_BVH_BUILDER=1
    pub ambient: f32,   // 0.0 (off), 0.6, 0.8, 1.0, 1.2
    pub ambient_air: f32, // 0.0 (off), 1.2, 1.5, 2.0
    pub frame_gen: bool, // VICTORY_FRAME_GEN=1 (GPU image interpolation)
    pub frame_gen_multiplier: u32, // Experimental output multiplier: 2..=6
    pub window_mode: String, // "borderless" or "windowed"; legacy fullscreen maps to borderless
    pub fps_cap: u32,   // 0 (unlimited), 30, 40, 60
    // --- Genuine RAGE settings.xml PC scalability knobs ---
    pub aniso: u32,             // 0, 4, 8, 16 -> <anisotropicFiltering>
    pub shadow_quality: String, // "low", "medium", "high", "ultra"
    pub water_quality: String,  // "low", "medium", "high", "ultra"
    pub lod_quality: String,    // "low", "medium", "high", "ultra"
    pub motion_blur: bool,      // <motionBlur>
    pub vsync: bool,            // <vSync> (0 or 1)
    pub memory_profile: String, // "custom", "economy", "balanced", "quality"
    pub restart_needed: bool,
}

impl Default for GraphicsSettings {
    fn default() -> Self {
        let fsr_4k = std::env::var("VICTORY_FSR_4K")
            .ok()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| matches!(s.as_str(), "ultra" | "quality" | "balanced" | "performance"))
            .map(|s| if s == "ultra" { "quality".to_owned() } else { s })
            .unwrap_or_else(|| "off".to_owned());
        let output_res = std::env::var("VICTORY_OUTPUT")
            .or_else(|_| std::env::var("VICTORY_DISPLAY_MODE"))
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "1920x1080".to_owned());
        let console = std::env::var("VICTORY_CONSOLE")
            .ok()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| s == "series-s" || s == "series-x")
            .unwrap_or_else(|| "series-x".to_owned());
        let ray_tracing = std::env::var("VICTORY_BVH_BUILDER").is_ok_and(|v| v.trim() == "1");
        let ambient = std::env::var("VICTORY_AMBIENT")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(1.0);
        let ambient_air = std::env::var("VICTORY_AMBIENT_AIR")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(1.25);
        let frame_gen = frame_gen_requested(std::env::var("VICTORY_FRAME_GEN").ok().as_deref());
        let frame_gen_multiplier = std::env::var("VICTORY_FRAME_GEN_MULTIPLIER")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .filter(|v| (2..=6).contains(v))
            .unwrap_or(2);
        let window_mode =
            parse_window_mode(std::env::var("VICTORY_WINDOW_MODE").ok().as_deref()).to_owned();
        let fps_cap = std::env::var("VICTORY_FRAME_INTERVAL_MS")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|ms| ms.is_finite() && *ms >= 0.0)
            .map(|ms| if ms <= 0.1 { 0 } else { (1000.0 / ms).round().clamp(1.0, 1000.0) as u32 })
            .unwrap_or(60);

        let mut cfg = Self {
            preset: "high".to_owned(),
            fsr_4k,
            output_res,
            console,
            ray_tracing,
            ambient,
            ambient_air,
            frame_gen,
            frame_gen_multiplier,
            window_mode,
            fps_cap,
            aniso: 16,
            shadow_quality: "high".to_owned(),
            water_quality: "high".to_owned(),
            lod_quality: "high".to_owned(),
            motion_blur: false,
            vsync: false,
            memory_profile: configured_memory_profile(),
            restart_needed: false,
        };
        load_settings_xml(&mut cfg);
        cfg.preset = detect_preset(&cfg).to_owned();
        cfg
    }
}

/// Applies one of the 5 genuine PC quality presets (`low`, `medium`, `high`,
/// `very-high`, `ultra`), updating both `FOX-LAUNCH.ini` and `settings.xml`
/// parameters coherently.
pub fn apply_preset(g: &mut GraphicsSettings, preset: &str) {
    match preset {
        "low" => {
            g.preset = "low".into();
            g.fsr_4k = "performance".into();
            g.aniso = 4;
            g.shadow_quality = "low".into();
            g.water_quality = "low".into();
            g.lod_quality = "low".into();
            g.motion_blur = false;
            g.vsync = false;
            g.ray_tracing = false;
        }
        "medium" => {
            g.preset = "medium".into();
            g.fsr_4k = "performance".into();
            g.aniso = 8;
            g.shadow_quality = "medium".into();
            g.water_quality = "medium".into();
            g.lod_quality = "medium".into();
            g.motion_blur = false;
            g.vsync = false;
            g.ray_tracing = false;
        }
        "high" => {
            // Champion v43 default: Series X visuals + 20+ FPS steady!
            g.preset = "high".into();
            g.fsr_4k = "performance".into();
            g.aniso = 16;
            g.shadow_quality = "high".into();
            g.water_quality = "high".into();
            g.lod_quality = "high".into();
            g.motion_blur = false;
            g.vsync = false;
            g.ray_tracing = false;
        }
        "very-high" => {
            g.preset = "very-high".into();
            g.fsr_4k = "balanced".into();
            g.aniso = 16;
            g.shadow_quality = "ultra".into();
            g.water_quality = "ultra".into();
            g.lod_quality = "high".into();
            g.motion_blur = false;
            g.vsync = false;
            g.ray_tracing = false;
        }
        "ultra" => {
            g.preset = "ultra".into();
            g.fsr_4k = "quality".into();
            g.aniso = 16;
            g.shadow_quality = "ultra".into();
            g.water_quality = "ultra".into();
            g.lod_quality = "ultra".into();
            g.motion_blur = false;
            g.vsync = false;
            g.ray_tracing = false;
        }
        _ => {
            g.preset = "custom".into();
        }
    }
    // The original presets assumed 4K output. At 1080p the old High preset
    // silently reduced the scene to 540p, amplifying aliasing and grain.
    if g.output_res != "3840x2160" {
        match preset {
            "medium" => g.fsr_4k = "balanced".into(),
            "high" | "very-high" | "ultra" => g.fsr_4k = "quality".into(),
            _ => {}
        }
    }
    if g.console == "series-s" { g.fsr_4k = "off".into(); }
    g.restart_needed = true;
}

/// Applies a conservative set of existing VRAM/RAM admission knobs. These
/// bound allocations and upload staging; they are not a promise of higher FPS.
fn configured_memory_profile() -> String {
    if let Ok(profile) = std::env::var("VICTORY_MEMORY_PROFILE") {
        let profile = profile.trim().to_ascii_lowercase();
        if memory_profile_values(&profile).is_some() {
            return profile;
        }
    }
    let keys = [
        "VICTORY_CARD_BUFFERS_MB",
        "VICTORY_MEMORY_CARD_MB",
        "VICTORY_TEXTURE_STAGE_MB",
        "VICTORY_TEXTURE_ROOM_PERCENT",
        "VICTORY_WINDOW_BUDGET_MB",
    ];
    let values = keys.map(|key| std::env::var(key).unwrap_or_default());
    infer_memory_profile([&values[0], &values[1], &values[2], &values[3], &values[4]]).to_owned()
}

fn infer_memory_profile(values: [&str; 5]) -> &'static str {
    ["economy", "balanced", "quality"]
        .into_iter()
        .find(|&profile| memory_profile_values(profile).is_some_and(|expected| expected == values))
        .unwrap_or("custom")
}

pub fn memory_profile_values(profile: &str) -> Option<[&'static str; 5]> {
    match profile {
        "economy" => Some(["512", "512", "32", "84", "256"]),
        "balanced" => Some(["768", "768", "64", "88", "384"]),
        "quality" => Some(["1536", "1536", "128", "90", "512"]),
        _ => None,
    }
}

pub fn apply_memory_profile(g: &mut GraphicsSettings, profile: &str) {
    if memory_profile_values(profile).is_none() {
        return;
    }
    g.memory_profile = profile.to_owned();
    g.restart_needed = true;
}

pub fn detect_preset(g: &GraphicsSettings) -> &'static str {
    let series_s = g.console == "series-s" && g.fsr_4k == "off";
    if g.shadow_quality == "low" && g.water_quality == "low" && g.lod_quality == "low" {
        "low"
    } else if g.shadow_quality == "medium"
        && (g.water_quality == "medium" || g.water_quality == "high")
        && g.lod_quality == "medium"
    {
        "medium"
    } else if g.shadow_quality == "high"
        && g.water_quality == "high"
        && g.lod_quality == "high"
        && g.aniso == 16
        && (series_s || g.fsr_4k == "performance" || (g.output_res != "3840x2160" && g.fsr_4k == "quality"))
    {
        "high"
    } else if g.shadow_quality == "ultra"
        && g.water_quality == "ultra"
        && g.lod_quality == "high"
        && (series_s || g.fsr_4k == "balanced" || (g.output_res != "3840x2160" && g.fsr_4k == "quality"))
    {
        "very-high"
    } else if g.shadow_quality == "ultra"
        && g.water_quality == "ultra"
        && g.lod_quality == "ultra"
        && (series_s || g.fsr_4k == "quality")
    {
        "ultra"
    } else {
        "custom"
    }
}

static MENU_OPEN: AtomicBool = AtomicBool::new(false);
// Preserve short window-key events across slow native frames. Async key-state
// polling alone loses a tap that starts and ends between two presents.
static OVERLAY_KEYS: AtomicU32 = AtomicU32::new(0);
fn overlay_key_bit(vk: u32) -> u32 {
    // Only F3 (0x72) is tracked for the compact Performance HUD toggle.
    if vk == 0x72 { 1 } else { 0 }
}
/// Last virtual key the window saw, for the overlay's binding capture.
static LAST_VK: AtomicU32 = AtomicU32::new(0);

pub fn record_overlay_key(vk: u32) {
 LAST_VK.store(vk, Ordering::Relaxed);
 OVERLAY_KEYS.fetch_or(overlay_key_bit(vk), Ordering::Relaxed);
}

/// The key that came since the last call, once, for a bind capture.
pub fn take_last_vk() -> Option<u8> {
 let vk = LAST_VK.swap(0, Ordering::Relaxed);
 u8::try_from(vk).ok().filter(|&vk| vk > 7 && vk < 0xE0)
}
pub fn take_overlay_key(vk: u32) -> bool {
    let bit = overlay_key_bit(vk);
    OVERLAY_KEYS.fetch_and(!bit, Ordering::Relaxed) & bit != 0
}
pub fn clear_overlay_keys() { OVERLAY_KEYS.store(0, Ordering::Relaxed); }
// Published by the 8 ms game-input poller. The renderer never calls back into
// GameInput while holding the presenter lock, and short controller taps survive
// a slow native frame just like window-key taps.
pub const OVERLAY_CANCEL: u32 = 1 << 0;
pub const OVERLAY_ACCEPT: u32 = 1 << 1;
pub const OVERLAY_UP: u32 = 1 << 6;
pub const OVERLAY_DOWN: u32 = 1 << 7;
pub const OVERLAY_LEFT: u32 = 1 << 8;
pub const OVERLAY_RIGHT: u32 = 1 << 9;
pub const OVERLAY_PREV_TAB: u32 = 1 << 10;
pub const OVERLAY_NEXT_TAB: u32 = 1 << 11;
static OVERLAY_PAD_DOWN: AtomicU32 = AtomicU32::new(0);
static OVERLAY_PAD_PRESSED: AtomicU32 = AtomicU32::new(0);

pub fn record_overlay_pad(down: u32) {
    let before = OVERLAY_PAD_DOWN.swap(down, Ordering::Relaxed);
    if menu_open() {
        OVERLAY_PAD_PRESSED.fetch_or(down & !before, Ordering::Relaxed);
    } else {
        OVERLAY_PAD_PRESSED.store(0, Ordering::Relaxed);
    }
}

/// (Currently held actions, initial presses since the previous renderer tick.)
pub fn take_overlay_pad() -> (u32, u32) {
    (OVERLAY_PAD_DOWN.load(Ordering::Relaxed), OVERLAY_PAD_PRESSED.swap(0, Ordering::Relaxed))
}
static RESTART_REQUESTED: AtomicBool = AtomicBool::new(false);
static LIVE_AMBIENT_BITS: AtomicU32 = AtomicU32::new(0xFFFF_FFFF); // sentinel = not overridden
static LIVE_AIR_BITS: AtomicU32 = AtomicU32::new(0xFFFF_FFFF);
static LIVE_FRAME_GEN: AtomicU32 = AtomicU32::new(u32::MAX);
static LIVE_FRAME_MULTIPLIER: AtomicU32 = AtomicU32::new(0);
static LIVE_VSYNC: AtomicU32 = AtomicU32::new(u32::MAX);
static LIVE_NATIVE_FPS: AtomicU32 = AtomicU32::new(u32::MAX);
static LIVE_WINDOW_MODE: AtomicU32 = AtomicU32::new(u32::MAX);
static ACTIVE_DEVICE: LazyLock<Mutex<String>> =
    LazyLock::new(|| Mutex::new("NO CONTROLLER DETECTED".to_owned()));

static CONTROLS: LazyLock<Mutex<ControlSettings>> = LazyLock::new(|| {
    let mut cfg = ControlSettings::default();
    load_controls_ini(&mut cfg);
    Mutex::new(cfg)
});

static GRAPHICS: LazyLock<Mutex<GraphicsSettings>> =
    LazyLock::new(|| Mutex::new(GraphicsSettings::default()));

pub fn menu_open() -> bool {
    MENU_OPEN.load(Ordering::Relaxed)
}

pub fn set_menu_open(open: bool) {
    OVERLAY_PAD_PRESSED.store(0, Ordering::Relaxed);
    MENU_OPEN.store(open, Ordering::Relaxed);
}

/// The selected output mode, applied to the next process after restart.
pub fn window_mode() -> String {
    match LIVE_WINDOW_MODE.load(Ordering::Relaxed) {
        0 => "windowed".to_owned(),
        1 => "borderless".to_owned(),
        2 => "borderless".to_owned(),
        _ => parse_window_mode(Some(&graphics().window_mode)).to_owned(),
    }
}

fn parse_window_mode(value: Option<&str>) -> &'static str {
    match value.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        // The console window/presenter dependency can deadlock an exclusive
        // mode transition. Retain old INIs safely as borderless fullscreen.
        Some("fullscreen") => "borderless",
        Some("windowed") => "windowed",
        _ => "borderless",
    }
}

/// Queues a restart for the title's lifecycle thread after settings are saved.
pub fn request_restart() {
    RESTART_REQUESTED.store(true, Ordering::Release);
}

/// Consumed by the HLE input poller, which can suspend and relaunch the title.
pub fn take_restart_request() -> bool {
    RESTART_REQUESTED.swap(false, Ordering::AcqRel)
}

pub fn saved_launch_environment() -> Vec<(String, String)> {
    let mut values = Vec::new();
    let Some(path) = launch_ini_path() else {
        return values;
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return values;
    };
    let mut section = String::new();
    for raw in text.lines() {
        let line = raw.trim();
        if let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section.clear();
            section.push_str(name.trim());
            continue;
        }
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        if section.eq_ignore_ascii_case("Env") && key.starts_with("VICTORY_") {
            values.push((key.to_owned(), value.to_owned()));
        } else if section.eq_ignore_ascii_case("Paths") && key.eq_ignore_ascii_case("Console") {
            values.push(("VICTORY_CONSOLE".to_owned(), value.to_owned()));
        }
    }
    values
}

pub fn set_active_device(label: &str) {
    if let Ok(mut guard) = ACTIVE_DEVICE.lock()
        && *guard != label
    {
        guard.clear();
        guard.push_str(label);
    }
}

pub fn active_device() -> String {
    ACTIVE_DEVICE
        .lock()
        .map(|g| g.clone())
        .unwrap_or_else(|_| "NO CONTROLLER DETECTED".to_owned())
}

/// Returns a live override for `VICTORY_AMBIENT` if changed via F2 menu.
pub fn live_ambient_override() -> Option<f32> {
    let bits = LIVE_AMBIENT_BITS.load(Ordering::Relaxed);
    (bits != 0xFFFF_FFFF).then(|| f32::from_bits(bits))
}

pub fn set_live_ambient(v: f32) {
    LIVE_AMBIENT_BITS.store(v.to_bits(), Ordering::Relaxed);
}

/// Returns a live override for `VICTORY_AMBIENT_AIR` if changed via F2 menu.
pub fn live_air_override() -> Option<f32> {
    let bits = LIVE_AIR_BITS.load(Ordering::Relaxed);
    (bits != 0xFFFF_FFFF).then(|| f32::from_bits(bits))
}

pub fn set_live_air(v: f32) {
    LIVE_AIR_BITS.store(v.to_bits(), Ordering::Relaxed);
}

/// Whether lightweight GPU frame interpolation is enabled right now.
/// Unlike the startup environment, the F2 menu takes effect immediately.
pub fn frame_generation() -> bool {
    static INITIAL: LazyLock<bool> = LazyLock::new(||
        frame_gen_requested(std::env::var("VICTORY_FRAME_GEN").ok().as_deref()));
    match LIVE_FRAME_GEN.load(Ordering::Relaxed) {
        0 => false,
        1 => true,
        _ => *INITIAL,
    }
}

/// Output multiplier for the experimental image interpolator.
pub fn frame_generation_multiplier() -> u32 {
    static INITIAL: LazyLock<u32> = LazyLock::new(|| {
        std::env::var("VICTORY_FRAME_GEN_MULTIPLIER").ok()
            .and_then(|v| v.parse().ok()).unwrap_or(2).clamp(2, 6)
    });
    let live = LIVE_FRAME_MULTIPLIER.load(Ordering::Relaxed);
    if live == 0 { *INITIAL } else { live }
}

/// DXGI presentation follows the selected setting rather than always tearing.
pub fn vsync() -> bool {
    match LIVE_VSYNC.load(Ordering::Relaxed) {
        0 => false,
        1 => true,
        _ => {
            let enabled = graphics().vsync;
            LIVE_VSYNC.store(u32::from(enabled), Ordering::Relaxed);
            enabled
        }
    }
}

pub fn native_fps_limit() -> u32 {
    static INITIAL: LazyLock<u32> = LazyLock::new(|| std::env::var("VICTORY_FRAME_INTERVAL_MS")
        .ok().and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|ms| ms.is_finite() && *ms >= 0.0)
        .map(|ms| if ms <= 0.1 { 0 } else { (1000.0/ms).round().clamp(1.0,1000.0) as u32 }).unwrap_or(60));
    let cap = LIVE_NATIVE_FPS.load(Ordering::Relaxed);
    if cap == u32::MAX { *INITIAL } else { cap }
}

fn frame_gen_requested(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "2" | "on" | "true"
        )
    })
}

pub fn controls() -> ControlSettings {
    CONTROLS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn update_controls<F: FnOnce(&mut ControlSettings)>(f: F) -> ControlSettings {
    let mut guard = CONTROLS.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut guard);
    let cloned = guard.clone();
    drop(guard);
    save_controls_ini(&cloned);
    cloned
}

pub fn graphics() -> GraphicsSettings {
    GRAPHICS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn update_graphics<F: FnOnce(&mut GraphicsSettings)>(f: F) -> GraphicsSettings {
    let mut guard = GRAPHICS.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut guard);
    let cloned = guard.clone();
    drop(guard);
    set_live_ambient(cloned.ambient);
    set_live_air(cloned.ambient_air);
    LIVE_FRAME_GEN.store(u32::from(cloned.frame_gen), Ordering::Relaxed);
    LIVE_FRAME_MULTIPLIER.store(cloned.frame_gen_multiplier.clamp(2, 6), Ordering::Relaxed);
    LIVE_VSYNC.store(u32::from(cloned.vsync), Ordering::Relaxed);
    LIVE_NATIVE_FPS.store(cloned.fps_cap, Ordering::Relaxed);
    LIVE_WINDOW_MODE.store(
        match cloned.window_mode.as_str() {
            "windowed" => 0,
            "borderless" => 1,
            "fullscreen" => 2,
            _ => 1,
        },
        Ordering::Relaxed,
    );
    save_graphics_to_launch_ini(&cloned);
    save_settings_xml(&cloned);
    cloned
}

fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(PathBuf::from)
}

fn controls_ini_path() -> Option<PathBuf> {
    Some(exe_dir()?.join("controls.ini"))
}

fn launch_ini_path() -> Option<PathBuf> {
    Some(exe_dir()?.join("FOX-LAUNCH.ini"))
}

/// Resolves the active title `settings.xml` from `[Paths] Data=` in
/// `FOX-LAUNCH.ini` (or `<exe_dir>/victory-data` fallback).
fn settings_xml_path() -> Option<PathBuf> {
    if let Some(data) = std::env::var_os("VICTORY_DATA_DIR") {
        let candidate = PathBuf::from(data).join("7952987A/storage/settings/settings.xml");
        if candidate.exists() {
            return Some(candidate);
        }
    }
    if let Some(ini) = launch_ini_path()
        && let Ok(text) = std::fs::read_to_string(&ini)
    {
        for raw in text.lines() {
            let line = raw.trim();
            if let Some((k, v)) = line.split_once('=')
                && k.trim().eq_ignore_ascii_case("Data")
            {
                let base = PathBuf::from(v.trim());
                let candidate = base
                    .join("7952987A")
                    .join("storage")
                    .join("settings")
                    .join("settings.xml");
                if candidate.exists() {
                    return Some(candidate);
                }
            }
        }
    }
    let fallback = exe_dir()?
        .join("victory-data")
        .join("7952987A")
        .join("storage")
        .join("settings")
        .join("settings.xml");
    fallback.exists().then_some(fallback)
}

fn xml_get_value<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let needle = format!("<{tag} value=\"");
    let start = xml.find(&needle)? + needle.len();
    let end = xml[start..].find('"')?;
    Some(&xml[start..start + end])
}

fn xml_set_value(xml: &str, tag: &str, new_val: &str) -> String {
    let needle = format!("<{tag} value=\"");
    let Some(pos) = xml.find(&needle) else {
        return xml.to_owned();
    };
    let val_start = pos + needle.len();
    let Some(rel_end) = xml[val_start..].find('"') else {
        return xml.to_owned();
    };
    let mut out = String::with_capacity(xml.len() + 16);
    out.push_str(&xml[..val_start]);
    out.push_str(new_val);
    out.push_str(&xml[val_start + rel_end..]);
    out
}

fn load_settings_xml(g: &mut GraphicsSettings) {
    let Some(path) = settings_xml_path() else {
        return;
    };
    let Ok(xml) = std::fs::read_to_string(&path) else {
        return;
    };
    if !std::env::var_os("VICTORY_OUTPUT").is_some()
        && !std::env::var_os("VICTORY_DISPLAY_MODE").is_some()
        && let Some((open, close)) = xml.find("<resolutionFullscreen>").and_then(|start| {
            let end = xml[start..].find("</resolutionFullscreen>")? + start;
            Some((start, end))
        })
    {
        let display = &xml[open..close];
        let width = xml_get_value(display, "width").and_then(|value| value.parse::<u32>().ok());
        let height = xml_get_value(display, "height").and_then(|value| value.parse::<u32>().ok());
        if let (Some(width), Some(height)) = (width, height) {
            g.output_res = format!("{width}x{height}");
        }
    }
    if let Some(v) = xml_get_value(&xml, "anisotropicFiltering").and_then(|s| s.parse::<u32>().ok())
    {
        g.aniso = match v {
            0 => 0,
            1..=4 => 4,
            5..=8 => 8,
            _ => 16,
        };
    }
    if let Some(v) = xml_get_value(&xml, "motionBlur") {
        g.motion_blur = v.eq_ignore_ascii_case("true");
    }
    if let Some(v) = xml_get_value(&xml, "vSync").and_then(|s| s.parse::<u32>().ok()) {
        g.vsync = v != 0;
    }
    let rt_dyn =
        xml_get_value(&xml, "rtDynamicShadows").is_none_or(|v| v.eq_ignore_ascii_case("true"));
    let sss = xml_get_value(&xml, "directionalScreenSpaceShadowQuality")
        .and_then(|s| s.parse::<f32>().ok())
        .unwrap_or(0.0);
    let part =
        xml_get_value(&xml, "shadowParticleShadows").is_none_or(|v| v.eq_ignore_ascii_case("true"));
    g.shadow_quality = if !rt_dyn {
        "low".into()
    } else if sss >= 0.5 {
        "ultra".into()
    } else if !part {
        "medium".into()
    } else {
        "high".into()
    };

    let wx = xml_get_value(&xml, "waterReflectionResX")
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(512);
    let ssr =
        xml_get_value(&xml, "waterReflectionSSR").is_none_or(|v| v.eq_ignore_ascii_case("true"));
    g.water_quality = if !ssr || wx <= 256 {
        "low".into()
    } else if wx < 512 {
        "medium".into()
    } else if wx >= 1024 {
        "ultra".into()
    } else {
        "high".into()
    };

    let lod = xml_get_value(&xml, "lodScale")
        .and_then(|s| s.parse::<f32>().ok())
        .unwrap_or(1.0);
    g.lod_quality = if lod <= 0.75 {
        "low".into()
    } else if lod <= 0.92 {
        "medium".into()
    } else if lod >= 1.10 {
        "ultra".into()
    } else {
        "high".into()
    };
}

pub fn patch_settings_xml_str(xml: &str, g: &GraphicsSettings) -> String {
    let mut out = xml.to_owned();
    if let Some(start) = out.find("<resolutionFullscreen>") {
        let close = "</resolutionFullscreen>";
        let end = out[start..]
            .find(close)
            .map(|offset| start + offset + close.len());
        if let Some(end) = end {
            let block_start = start;
            let block_end = end;
            let (width, height) = g
                .output_res
                .split_once('x')
                .and_then(|(width, height)| {
                    Some((width.parse::<u32>().ok()?, height.parse::<u32>().ok()?))
                })
                .unwrap_or((1920, 1080));
            let block = &out[start..end];
            let mut updated = xml_set_value(block, "width", &width.to_string());
            updated = xml_set_value(&updated, "height", &height.to_string());
            out.replace_range(block_start..block_end, &updated);
        }
    }
    if let (Some(start), Some((width, height))) = (out.find("<uiResolution>"), g.output_res.split_once('x')) {
        if let Some(end) = out[start..].find("</uiResolution>").map(|n| start + n + "</uiResolution>".len()) {
            let block = xml_set_value(&out[start..end], "width", width);
            let block = xml_set_value(&block, "height", height);
            out.replace_range(start..end, &block);
        }
    }
    out = xml_set_value(&out, "desiredFPS", &g.fps_cap.to_string());
    out = xml_set_value(&out, "frameRateLimit", &g.fps_cap.to_string());
    out = xml_set_value(&out, "anisotropicFiltering", &g.aniso.to_string());
    out = xml_set_value(
        &out,
        "motionBlur",
        if g.motion_blur { "true" } else { "false" },
    );
    out = xml_set_value(&out, "vSync", if g.vsync { "1" } else { "0" });
    out = xml_set_value(&out, "maxTexUpgradesPerFrame", "12");
    out = xml_set_value(&out, "sharpenIntensity", "0.350000");
    out = xml_set_value(&out, "fsrSharpen", "0.150000");

    // The Series X profile renders what the console renders: its shadow
    // settings are left as the title has them. They were written from the
    // table below, which the profile reached through its `high` preset, whose
    // entry has no alpha-tinted and no particle shadows: silhouettes lost the
    // light their lamps throw, and rooms read as flat walls and black corners
    // next to the console (reported from a beach house at 49 fps).
    if g.console != "series-x" {
        // Genuine shadow parameters
        let (rt_dyn, alpha_sh, part_sh, long_sh, sss, ssro) = match g.shadow_quality.as_str() {
            "low" => ("false", "false", "false", "false", "0.000000", "1"),
            "medium" => ("true", "true", "false", "false", "0.000000", "1"),
            "ultra" => ("true", "true", "true", "true", "1.000000", "4"),
            _ => ("true", "true", "true", "false", "0.000000", "2"), // high (Champion v43)
        };
        out = xml_set_value(&out, "rtDynamicShadows", rt_dyn);
        out = xml_set_value(&out, "shadowAlphaTintedShadows", alpha_sh);
        out = xml_set_value(&out, "shadowParticleShadows", part_sh);
        out = xml_set_value(&out, "shadowLongShadows", long_sh);
        out = xml_set_value(&out, "directionalScreenSpaceShadowQuality", sss);
        out = xml_set_value(&out, "ssroSampleCount", ssro);
    }

    // Genuine water & reflections parameters
    let (wx, wy, ssr) = match g.water_quality.as_str() {
        "low" => ("256", "128", "false"),
        "medium" => ("384", "192", "true"),
        "ultra" => ("1024", "512", "true"),
        _ => ("512", "256", "true"), // high (Champion v43)
    };
    out = xml_set_value(&out, "waterReflectionResX", wx);
    out = xml_set_value(&out, "waterReflectionResY", wy);
    out = xml_set_value(&out, "waterReflectionSSR", ssr);

    // Genuine LOD / vegetation / draw distance / HD vehicle parameters
    let (lod, grass, cull, veh_bias, veh_hd) = match g.lod_quality.as_str() {
        "low" => ("0.700000", "0.500000", "1.750000", "1.000000", "2"),
        "medium" => ("0.850000", "0.750000", "1.350000", "0.500000", "4"),
        "ultra" => ("1.150000", "1.150000", "0.850000", "0.000000", "8"),
        _ => ("1.000000", "1.000000", "1.000000", "0.000000", "6"), // high
    };
    out = xml_set_value(&out, "lodScale", lod);
    out = xml_set_value(&out, "grassLod", grass);
    out = xml_set_value(&out, "smallCullThreshold", cull);
    out = xml_set_value(&out, "vehicleLodBias", veh_bias);
    out = xml_set_value(&out, "vehicleHDCount", veh_hd);
    out
}

fn save_settings_xml(g: &GraphicsSettings) {
    let Some(path) = settings_xml_path() else {
        return;
    };
    let Ok(existing) = std::fs::read_to_string(&path) else {
        return;
    };
    // Preserve original backup once if not already saved.
    let backup = Path::new(&path).with_extension("xml.orig");
    if !backup.exists() {
        let _ = std::fs::write(&backup, &existing);
    }
    let updated = patch_settings_xml_str(&existing, g);
    let _ = std::fs::write(path, updated);
}

/// A key binding from the ini: a decimal virtual-key code, or a single
/// character (`F` is easier to write than 70).
fn bind_value(text: &str, bind: &mut u8) {
 if let Ok(code) = text.parse::<u8>() {
 if code != 0 && code < 0xE0 {
 *bind = code;
 }
 } else if text.len() == 1 {
 let b = text.as_bytes()[0];
 if b.is_ascii_alphanumeric() {
 *bind = b.to_ascii_uppercase();
 }
 }
}

fn load_controls_ini(cfg: &mut ControlSettings) {
    let Some(path) = controls_ini_path() else {
        return;
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty()
            || line.starts_with(';')
            || line.starts_with('#')
            || line.starts_with('[')
        {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "pad_deadzone" => {
                if let Ok(d) = v.parse::<f32>() {
                    cfg.pad_deadzone = d.clamp(0.02, 0.35);
                }
            }
            "pad_rumble" => cfg.pad_rumble = v != "0" && !v.eq_ignore_ascii_case("false"),
            "pad_invert_y" => cfg.pad_invert_y = v == "1" || v.eq_ignore_ascii_case("true"),
            "mouse" => cfg.mouse = v != "0" && !v.eq_ignore_ascii_case("false"),
            "look_sensitivity" => {
                if let Ok(d) = v.parse::<f32>() {
                    cfg.look_sensitivity = d.clamp(0.01, 0.50);
                }
            }
            "look_invert_x" => cfg.look_invert_x = v == "1" || v.eq_ignore_ascii_case("true"),
            "look_invert_y" => cfg.look_invert_y = v == "1" || v.eq_ignore_ascii_case("true"),
            "look_accel" => {
                if let Ok(d) = v.parse::<f32>() {
                    cfg.look_accel = d.clamp(0.0, 1.0);
                }
            }
            "look_smoothing" => {
                if let Ok(d) = v.parse::<f32>() {
                    cfg.look_smoothing = d.clamp(0.0, 0.9);
                }
            }
            "look_ads" => {
                if let Ok(d) = v.parse::<f32>() {
                    cfg.look_ads = d.clamp(0.10, 1.0);
                }
            }
            "bind_jump" => bind_value(v, &mut cfg.bind_jump),
            "bind_sprint" => bind_value(v, &mut cfg.bind_sprint),
            "bind_fire" => bind_value(v, &mut cfg.bind_fire),
            "bind_aim" => bind_value(v, &mut cfg.bind_aim),
            "bind_vehicle" => bind_value(v, &mut cfg.bind_vehicle),
            "bind_pause" => bind_value(v, &mut cfg.bind_pause),
            _ => {}
        }
    }
}

/// Writes an ini whole or not at all: a crash or a power cut mid-save
/// leaves the previous file intact rather than half a line, and a file
/// locked by an editor still gets written the direct way.
fn write_ini(path: &Path, text: &str) {
    let temp = path.with_extension("ini.tmp");
    if std::fs::write(&temp, text).is_ok() && std::fs::rename(&temp, path).is_ok() {
        return;
    }
    let _ = std::fs::remove_file(&temp);
    let _ = std::fs::write(path, text);
}

pub fn save_controls_ini(cfg: &ControlSettings) {
    let Some(path) = controls_ini_path() else {
        return;
    };
    let mut out = String::new();
    out.push_str("; GRAND THEFT AUTO VI | Made By Mth — Reglages Manette + Clavier / Souris\n");
    out.push_str("; Modifiable directement en jeu: F2 (video, memoire, qualite), F4 (clavier / souris)\n\n");
    out.push_str(&format!("pad_deadzone={:.2}\n", cfg.pad_deadzone));
    out.push_str(&format!("pad_rumble={}\n", u8::from(cfg.pad_rumble)));
    out.push_str(&format!("pad_invert_y={}\n", u8::from(cfg.pad_invert_y)));
    out.push_str("\n[Keyboard]\n");
    out.push_str("; F4 in game opens these; the pad settings above stay untouched.\n");
    out.push_str(&format!("mouse={}\n", u8::from(cfg.mouse)));
    out.push_str(&format!("look_sensitivity={:.2}\n", cfg.look_sensitivity));
    out.push_str(&format!("look_invert_x={}\n", u8::from(cfg.look_invert_x)));
    out.push_str(&format!("look_invert_y={}\n", u8::from(cfg.look_invert_y)));
    out.push_str(&format!("look_accel={:.2}\n", cfg.look_accel));
    out.push_str(&format!("look_smoothing={:.2}\n", cfg.look_smoothing));
    out.push_str(&format!("look_ads={:.2}\n", cfg.look_ads));
    out.push_str(&format!("bind_jump={}\n", cfg.bind_jump));
    out.push_str(&format!("bind_sprint={}\n", cfg.bind_sprint));
    out.push_str(&format!("bind_fire={}\n", cfg.bind_fire));
    out.push_str(&format!("bind_aim={}\n", cfg.bind_aim));
    out.push_str(&format!("bind_vehicle={}\n", cfg.bind_vehicle));
    out.push_str(&format!("bind_pause={}\n", cfg.bind_pause));
    write_ini(&path, &out);
}

fn save_graphics_to_launch_ini(g: &GraphicsSettings) {
    let Some(path) = launch_ini_path() else {
        return;
    };
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let mut updates: Vec<(&str, String)> = vec![
        ("Console", g.console.clone()),
        (
            "VICTORY_FSR_4K",
            if g.fsr_4k == "off" {
                "0".into()
            } else {
                g.fsr_4k.clone()
            },
        ),
        ("VICTORY_OUTPUT", g.output_res.clone()),
        ("VICTORY_DISPLAY_MODE", g.output_res.clone()),
        (
            "VICTORY_BVH_BUILDER",
            if g.ray_tracing {
                "1".into()
            } else {
                "0".into()
            },
        ),
        ("VICTORY_AMBIENT", format!("{:.1}", g.ambient)),
        ("VICTORY_AMBIENT_AIR", format!("{:.2}", g.ambient_air)),
        (
            "VICTORY_FRAME_GEN",
            if g.frame_gen { "1".into() } else { "0".into() },
        ),
        (
            "VICTORY_FRAME_GEN_MULTIPLIER",
            g.frame_gen_multiplier.clamp(2, 6).to_string(),
        ),
        ("VICTORY_WINDOW_MODE", g.window_mode.clone()),
        ("VICTORY_MEMORY_PROFILE", g.memory_profile.clone()),
        (
            "VICTORY_FRAME_INTERVAL_MS",
            match g.fps_cap {
                0 => "0".into(),
                30 => "33.333".into(),
                40 => "25.0".into(),
                60 => "16.667".into(),
                other => format!("{:.3}", 1000.0 / f64::from(other)),
            },
        ),
    ];
    if let Some(values) = memory_profile_values(&g.memory_profile) {
        updates.extend([
            "VICTORY_CARD_BUFFERS_MB", "VICTORY_MEMORY_CARD_MB", "VICTORY_TEXTURE_STAGE_MB",
            "VICTORY_TEXTURE_ROOM_PERCENT", "VICTORY_WINDOW_BUDGET_MB",
        ].into_iter().zip(values).map(|(key, value)| (key, value.to_owned())));
    }
    let mut lines: Vec<String> = existing.lines().map(ToOwned::to_owned).collect();
    if lines.is_empty() {
        lines.push("[Paths]".into());
        lines.push("Console=series-x".into());
        lines.push("[Env]".into());
    }
    for (key, val) in updates {
        let mut found = false;
        for line in &mut lines {
            let trimmed = line.trim();
            if let Some((k, _)) = trimmed.split_once('=')
                && k.trim().eq_ignore_ascii_case(key)
            {
                *line = format!("{key}={val}");
                found = true;
                break;
            }
        }
        if !found {
            let target_section = if key == "Console" { "[Paths]" } else { "[Env]" };
            if let Some(pos) = lines
                .iter()
                .position(|l| l.trim().eq_ignore_ascii_case(target_section))
            {
                lines.insert(pos + 1, format!("{key}={val}"));
            } else {
                lines.push(format!("{key}={val}"));
            }
        }
    }
    write_ini(&path, &(lines.join("\r\n") + "\r\n"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_overlay_taps_survive_until_consumed_once() {
        clear_overlay_keys();
        record_overlay_key(0x72);
        assert!(take_overlay_key(0x72));
        assert!(!take_overlay_key(0x72));
        record_overlay_key(0x72);
        clear_overlay_keys();
        assert!(!take_overlay_key(0x72));
    }

    #[test]
    fn memory_profiles_expose_only_supported_values() {
        assert_eq!(
            memory_profile_values("economy"),
            Some(["512", "512", "32", "84", "256"])
        );
        assert_eq!(
            memory_profile_values("balanced"),
            Some(["768", "768", "64", "88", "384"])
        );
        assert_eq!(
            memory_profile_values("quality"),
            Some(["1536", "1536", "128", "90", "512"])
        );
        assert_eq!(memory_profile_values("custom"), None);
        assert_eq!(
            infer_memory_profile(["1536", "1536", "128", "90", "512"]),
            "quality"
        );
        assert_eq!(infer_memory_profile(["7", "8", "9", "10", "11"]), "custom");
    }

    #[test]
    fn window_mode_is_read_from_the_current_graphics_settings() {
        let before = GRAPHICS.lock().unwrap().window_mode.clone();
        for (mode, expected) in [
            ("windowed", "windowed"),
            ("borderless", "borderless"),
            ("fullscreen", "borderless"),
        ] {
            LIVE_WINDOW_MODE.store(u32::MAX, Ordering::Relaxed);
            GRAPHICS.lock().unwrap().window_mode = mode.to_owned();
            assert_eq!(window_mode(), expected);
        }
        GRAPHICS.lock().unwrap().window_mode = before;
        LIVE_WINDOW_MODE.store(u32::MAX, Ordering::Relaxed);
    }

    #[test]
    fn window_mode_parser_redirects_legacy_exclusive_mode_safely() {
        for mode in ["FULLSCREEN", "fullscreen"] {
            assert_eq!(parse_window_mode(Some(mode)), "borderless");
        }
        assert_eq!(parse_window_mode(Some("windowed")), "windowed");
        assert_eq!(parse_window_mode(Some("borderless")), "borderless");
        assert_eq!(parse_window_mode(Some("invalid")), "borderless");
        assert_eq!(parse_window_mode(None), "borderless");
    }

    #[test]
    fn frame_generation_setting_accepts_common_on_values_only() {
        for value in ["1", "2", "on", "TRUE", " true "] {
            assert!(frame_gen_requested(Some(value)), "{value}");
        }
        for value in [None, Some("0"), Some("off"), Some("false"), Some("")] {
            assert!(!frame_gen_requested(value), "{value:?}");
        }
    }

    /// The value the title's document holds for `tag`.
    fn xml_value<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
        let at = xml.find(&format!("<{tag} value=\""))? + tag.len() + 9;
        let rest = &xml[at..];
        Some(&rest[..rest.find(char::from(34))?])
    }

    #[test]
    fn the_series_x_profile_keeps_the_titles_own_shadows() {
        let mut g = GraphicsSettings::default();
        let mut console = GraphicsSettings { console: "series-x".into(), ..g.clone() };
        console.output_res = "2560x1440".into();
        apply_preset(&mut console, "high");
        let patched = patch_settings_xml_str(r#"<advancedGraphics>\n  <rtDynamicShadows value="false" />\n  <shadowParticleShadows value="false" />\n</advancedGraphics>"#, &console);
        assert_eq!(xml_value(&patched, "rtDynamicShadows"), Some("false"));
        assert_eq!(xml_value(&patched, "shadowParticleShadows"), Some("false"));
        g.console = "pc".into();
        apply_preset(&mut g, "medium");
        let pc = patch_settings_xml_str(r#"<advancedGraphics>\n  <rtDynamicShadows value="false" />\n  <shadowParticleShadows value="false" />\n</advancedGraphics>"#, &g);
        assert_eq!(xml_value(&pc, "rtDynamicShadows"), Some("true"));
        assert_eq!(xml_value(&pc, "shadowParticleShadows"), Some("false"));
    }

    #[test]
    fn xml_presets_patch_real_rage_tags() {
        let sample = r#"<graphics>
  <anisotropicFiltering value="0" />
</graphics>
<advancedGraphics>
  <directionalScreenSpaceShadowQuality value="0.000000" />
  <grassLod value="1.000000" />
  <lodScale value="1.000000" />
  <smallCullThreshold value="1.000000" />
  <maxTexUpgradesPerFrame value="5" />
  <motionBlur value="true" />
  <rtDynamicShadows value="true" />
  <shadowAlphaTintedShadows value="true" />
  <shadowLongShadows value="false" />
  <shadowParticleShadows value="true" />
  <ssroSampleCount value="2" />
  <vehicleLodBias value="0.000000" />
  <waterReflectionResX value="512" />
  <waterReflectionResY value="256" />
  <waterReflectionSSR value="true" />
</advancedGraphics>
<video>
  <resolutionFullscreen>
    <width value="1920" />
    <height value="1080" />
  </resolutionFullscreen>
  <vSync value="2" />
</video>"#;

        let mut g = GraphicsSettings {
            preset: "high".into(),
            fsr_4k: "performance".into(),
            output_res: "3840x2160".into(),
            console: "series-x".into(),
            ray_tracing: false,
            ambient: 1.0,
            ambient_air: 1.25,
            frame_gen: false,
            frame_gen_multiplier: 2,
            window_mode: "borderless".into(),
            fps_cap: 60,
            aniso: 16,
            shadow_quality: "high".into(),
            water_quality: "high".into(),
            lod_quality: "high".into(),
            motion_blur: false,
            vsync: false,
            memory_profile: "custom".into(),
            restart_needed: false,
        };
        // A PC profile: the preset table writes the shadows (see the console case below).
    g.console = "pc".into();
    apply_preset(&mut g, "medium");
        assert_eq!(detect_preset(&g), "medium");
        let patched = patch_settings_xml_str(sample, &g);
        assert!(patched.contains("<anisotropicFiltering value=\"8\" />"));
        assert!(patched.contains("<resolutionFullscreen>"));
        assert!(patched.contains("<width value=\"3840\" />"));
        assert!(patched.contains("<height value=\"2160\" />"));
        assert!(patched.contains("<lodScale value=\"0.850000\" />"));
        assert!(patched.contains("<grassLod value=\"0.750000\" />"));
        assert!(patched.contains("<smallCullThreshold value=\"1.350000\" />"));
        assert!(patched.contains("<shadowParticleShadows value=\"false\" />"));
        assert!(patched.contains("<motionBlur value=\"false\" />"));
        assert!(patched.contains("<vSync value=\"0\" />"));
        assert!(patched.contains("<maxTexUpgradesPerFrame value=\"12\" />"));

        apply_preset(&mut g, "ultra");
        assert_eq!(detect_preset(&g), "ultra");
        let patched_ultra = patch_settings_xml_str(sample, &g);
        assert!(patched_ultra.contains("<anisotropicFiltering value=\"16\" />"));
        assert!(patched_ultra.contains("<width value=\"3840\" />"));
        assert!(patched_ultra.contains("<height value=\"2160\" />"));
        assert!(patched_ultra.contains("<waterReflectionResX value=\"1024\" />"));
        assert!(
            patched_ultra.contains("<directionalScreenSpaceShadowQuality value=\"1.000000\" />")
        );
        assert!(patched_ultra.contains("<lodScale value=\"1.150000\" />"));
        g.output_res = "1920x1080".into();
        let patched_1080p = patch_settings_xml_str(sample, &g);
        assert!(patched_1080p.contains("<width value=\"1920\" />"));
        assert!(patched_1080p.contains("<height value=\"1080\" />"));
    
        // The Series X profile keeps the title's own shadows: the console
        // renders alpha-tinted and particle shadows, and reaching them through
        // this table turned them off (the walls and floors nearest the lamps
        // stayed unlit). A PC preset still writes them.
        let mut console = GraphicsSettings { console: "series-x".into(), ..g.clone() };
        console.output_res = "2560x1440".into();
        apply_preset(&mut console, "high");
        let patched_console = patch_settings_xml_str(sample, &console);
        assert!(patched_console.contains("<shadowParticleShadows value=\"true\" />"));
        assert!(patched_console.contains("<shadowAlphaTintedShadows value=\"true\" />"));
        assert!(patched_console.contains("<rtDynamicShadows value=\"true\" />"));
        assert!(patched_console.contains("<ssroSampleCount value=\"2\" />"));
        // A PC preset on the same title still writes them.
        let mut pc = GraphicsSettings { console: "pc".into(), ..g.clone() };
        apply_preset(&mut pc, "medium");
        let patched_pc = patch_settings_xml_str(sample, &pc);
        assert!(patched_pc.contains("<shadowParticleShadows value=\"false\" />"));
        g.console = "series-s".into();

        for preset in ["high", "very-high", "ultra"] {
            apply_preset(&mut g, preset);
            assert_eq!(g.fsr_4k, "off");
            assert_eq!(detect_preset(&g), preset);
        }
    }
}
