//! Pure-Rust automated end-to-end game tester.
//!
//! Launches `FOX-victory.exe` with `VICTORY_AUTO_A` + `VICTORY_AUTO_MOVE=1`,
//! waits for the 3D world to enter (`draws >= min_draws`), focuses the window,
//! captures real D3D12 backbuffer + HUD screenshots at multiple gameplay phases
//! (indoor/starting pan -> outdoor sprint/vehicle -> city travel), records full
//! metrics (median, avg, 1% low, min, max FPS, p95/p99 ms, RAM, VRAM, Shared,
//! draws, dropped, bottleneck, stability score), and cleanly exits.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};

use crate::bench;
use crate::Console;

pub struct Options {
    pub exe: PathBuf,
    pub game: PathBuf,
    pub out_dir: PathBuf,
    pub label: String,
    pub console: Console,
    pub min_draws: u64,
    pub wait_world_secs: u64,
    pub sample_secs: u64,
    pub data_dir: Option<PathBuf>,
    pub extra_env: Vec<(String, String)>,
}

pub fn run(opts: Options) -> Result<()> {
    std::fs::create_dir_all(&opts.out_dir)
        .with_context(|| format!("creating output dir {}", opts.out_dir.display()))?;

    let stop_file = opts.out_dir.join("stop-auto-a.flag");
    let shot_trigger = opts.out_dir.join("shot.req");
    let _ = std::fs::remove_file(&stop_file);
    let _ = std::fs::remove_file(&shot_trigger);
    let log_path = opts.out_dir.join("run.log");
    let report_path = opts.out_dir.join("report.txt");

    let console_arg = match opts.console {
        Console::SeriesX => "series-x",
        Console::SeriesS => "series-s",
    };

    let mut cmd = Command::new(&opts.exe);
    cmd.arg("run")
        .arg(&opts.game)
        .arg("--execute")
        .arg("--console")
        .arg(console_arg)
        .env("VICTORY_AUTO_A", (opts.wait_world_secs + 30).to_string())
        .env("VICTORY_AUTO_A_STOP_FILE", &stop_file)
        .env("VICTORY_AUTO_MOVE", "1")
        .env("VICTORY_AUTO_MOVE_START_FILE", &stop_file)
        .env("VICTORY_SHOT_TRIGGER", &shot_trigger)
        .env("VICTORY_PANEL", "1")
        .env("VICTORY_LOG", "info")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(dir) = &opts.data_dir {
        cmd.env("VICTORY_DATA_DIR", dir);
    }
    if let Some(game_dir) = opts.game.parent()
        && !game_dir.as_os_str().is_empty()
    {
        cmd.current_dir(game_dir);
        cmd.env("VICTORY_GAME_DIR", game_dir);
    }
    for (k, v) in &opts.extra_env {
        cmd.env(k, v);
    }

    println!(
        "[autotest] launching {} ({}) -> {}",
        opts.exe.display(),
        console_arg,
        opts.out_dir.display()
    );
    let mut child = cmd
        .spawn()
        .with_context(|| format!("spawning {}", opts.exe.display()))?;
    let pid = child.id();
    println!(
        "[autotest] pid={pid}, muting audio, auto-pressing A until world (>= {} draws)...",
        opts.min_draws
    );

    let mute_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mute_stop_bg = mute_stop.clone();
    std::thread::Builder::new()
        .name("autotest-mute".into())
        .spawn(move || mute_process_audio_until(pid, &mute_stop_bg))
        .ok();

    let samples: Arc<Mutex<Vec<bench::Sample>>> = Arc::new(Mutex::new(Vec::new()));
    let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let world_lines = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let move_logs = Arc::new(std::sync::atomic::AtomicUsize::new(0));

    if let Some(stdout) = child.stdout.take() {
        let out_log = opts.out_dir.join("stdout.log");
        std::thread::spawn(move || {
            let mut file = std::fs::File::create(out_log).ok();
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                if let Some(f) = file.as_mut() {
                    use std::io::Write;
                    let _ = writeln!(f, "{line}");
                }
            }
        });
    }

    let stderr = child.stderr.take().context("missing stderr pipe")?;
    let samples_bg = samples.clone();
    let errors_bg = errors.clone();
    let world_bg = world_lines.clone();
    let move_bg = move_logs.clone();
    let log_bg = log_path.clone();
    let min_draws = opts.min_draws;
    let reader_handle = std::thread::spawn(move || {
        let mut file = std::fs::File::create(&log_bg).ok();
        let reader = BufReader::new(stderr);
        for line in reader.lines().map_while(Result::ok) {
            if let Some(f) = file.as_mut() {
                use std::io::Write;
                let _ = writeln!(f, "{line}");
            }
            if line.contains("autotest virtual gamepad active") {
                move_bg.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            if line.contains("DEVICE_HUNG")
                || line.contains("DEVICE_REMOVED")
                || line.contains("0x887A0006")
                || line.contains("0x887A0005")
                || line.contains("0x8007000E")
                || line.contains("unhandled exception")
                || line.contains("0xc0000005")
                || line.contains("panicked")
            {
                errors_bg.lock().unwrap().push(line.clone());
            }
            if let Some(s) = bench::parse_log_line(&line) {
                if s.draws >= min_draws {
                    world_bg.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                samples_bg.lock().unwrap().push(s);
            }
        }
    });

    // Phase 1: Wait until the game enters the 3D world (2 world samples).
    let start = Instant::now();
    let mut world_entered_at: Option<Instant> = None;
    let mut crashed = false;
    while start.elapsed() < Duration::from_secs(opts.wait_world_secs) {
        if let Ok(Some(status)) = child.try_wait() {
            println!("[autotest] process exited early with {status}");
            crashed = true;
            break;
        }
        let w = world_lines.load(std::sync::atomic::Ordering::Relaxed);
        if w >= 2 {
            world_entered_at = Some(Instant::now());
            println!(
                "[autotest] world entered after {:.1}s ({w} world samples)!",
                start.elapsed().as_secs_f64()
            );
            let _ = std::fs::write(&stop_file, b"stop");
            break;
        }
        std::thread::sleep(Duration::from_millis(400));
    }

    let mut captured_shots: Vec<PathBuf> = Vec::new();
    let mut steady_start_idx = 0usize;

    if !crashed && world_entered_at.is_some() {
        // Give the game 14s after initial world draws to dismiss the loading
        // tip screen and finish first-frame texture streaming before measuring.
        if let Some(hwnd) = find_window_for_pid(pid) {
            focus_window(hwnd);
            if let Some(title) = get_window_title(hwnd) {
                println!("[autotest] window title: {title}");
            }
        }
        let settle_start = Instant::now();
        while settle_start.elapsed() < Duration::from_secs(14) {
            if let Ok(Some(status)) = child.try_wait() {
                println!("[autotest] process exited during world settle with {status}");
                crashed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(300));
        }

        steady_start_idx = samples.lock().unwrap().len();
        let sample_start = Instant::now();
        let shot_times = [
            Duration::from_secs(3),
            Duration::from_secs((opts.sample_secs / 3).max(9)),
            Duration::from_secs((opts.sample_secs * 2 / 3).max(17)),
            Duration::from_secs(opts.sample_secs.saturating_sub(2).max(23)),
        ];
        let mut next_shot = 0usize;

        while sample_start.elapsed() < Duration::from_secs(opts.sample_secs) {
            if let Ok(Some(status)) = child.try_wait() {
                println!("[autotest] process exited during sampling with {status}");
                crashed = true;
                break;
            }
            if next_shot < shot_times.len() && sample_start.elapsed() >= shot_times[next_shot] {
                let shot_path = opts.out_dir.join(format!("shot-{}.png", next_shot + 1));
                let _ = std::fs::remove_file(&shot_path);
                let _ = std::fs::write(&shot_trigger, shot_path.to_string_lossy().as_bytes());
                let wait_began = Instant::now();
                while !shot_path.exists() && wait_began.elapsed() < Duration::from_secs(6) {
                    std::thread::sleep(Duration::from_millis(100));
                }
                if shot_path.exists() {
                    println!(
                        "[autotest] captured D3D12 backbuffer + HUD -> {}",
                        shot_path.display()
                    );
                    captured_shots.push(shot_path);
                }
                next_shot += 1;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    mute_stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = child.kill();
    let _ = child.wait();
    let _ = reader_handle.join();
    let _ = std::fs::remove_file(&stop_file);
    let _ = std::fs::remove_file(&shot_trigger);

    let all_samples = samples.lock().unwrap().clone();
    let steady = if steady_start_idx < all_samples.len() {
        &all_samples[steady_start_idx..]
    } else {
        &all_samples[..]
    };
    let errs = errors.lock().unwrap().clone();
    let moves = move_logs.load(std::sync::atomic::Ordering::Relaxed);

    let mut report = String::new();
    report.push_str(&format!("LABEL: {}\n", opts.label));
    report.push_str(&format!("CRASHED: {crashed}\n"));
    report.push_str(&format!("ERRORS: {}\n", errs.len()));
    report.push_str(&format!("VIRTUAL_GAMEPAD_TICKS: {moves}\n"));
    report.push_str(&format!("SHOTS: {}\n", captured_shots.len()));
    if let Some(s) = bench::summarize(steady, &opts.label, opts.min_draws)
        .or_else(|| bench::summarize(&all_samples, &opts.label, opts.min_draws))
    {
        report.push_str(&bench::format_summary(&s));
    } else {
        report.push_str("NO WORLD SAMPLES CAPTURED\n");
    }
    for e in errs.iter().take(10) {
        report.push_str(&format!("ERR: {e}\n"));
    }
    let _ = std::fs::write(&report_path, &report);
    println!("{report}");
    Ok(())
}

fn find_window_for_pid(target_pid: u32) -> Option<isize> {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, IsWindowVisible,
    };
    struct State {
        pid: u32,
        found: isize,
    }
    extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> i32 {
        let st = unsafe { &mut *(lparam as *mut State) };
        let mut p = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut p) };
        if p == st.pid && unsafe { IsWindowVisible(hwnd) } != 0 {
            st.found = hwnd as isize;
            return 0;
        }
        1
    }
    let mut st = State {
        pid: target_pid,
        found: 0,
    };
    unsafe { EnumWindows(Some(cb), &raw mut st as isize) };
    (st.found != 0).then_some(st.found)
}

fn get_window_title(hwnd_raw: isize) -> Option<String> {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextW;
    let mut buf = [0u16; 256];
    let len = unsafe { GetWindowTextW(hwnd_raw as HWND, buf.as_mut_ptr(), buf.len() as i32) };
    (len > 0).then(|| String::from_utf16_lossy(&buf[..len as usize]))
}

fn focus_window(hwnd_raw: isize) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_SHOW, SetForegroundWindow, ShowWindow};
    let hwnd = hwnd_raw as HWND;
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
    }
}

fn mute_process_audio_until(target_pid: u32, stop: &std::sync::atomic::AtomicBool) {
    use windows::Win32::Media::Audio::{
        IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume,
        MMDeviceEnumerator, eMultimedia, eRender,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
    };
    use windows::core::Interface;

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        while !stop.load(std::sync::atomic::Ordering::Relaxed) {
            if let Ok(en) = CoCreateInstance::<_, IMMDeviceEnumerator>(
                &MMDeviceEnumerator,
                None,
                CLSCTX_ALL,
            ) && let Ok(dev) = en.GetDefaultAudioEndpoint(eRender, eMultimedia)
                && let Ok(mgr) = dev.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)
                && let Ok(list) = mgr.GetSessionEnumerator()
                && let Ok(count) = list.GetCount()
            {
                for i in 0..count {
                    if let Ok(ctrl) = list.GetSession(i)
                        && let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>()
                        && let Ok(pid) = ctrl2.GetProcessId()
                        && pid == target_pid
                        && let Ok(vol) = ctrl.cast::<ISimpleAudioVolume>()
                    {
                        let _ = vol.SetMute(true, std::ptr::null());
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        CoUninitialize();
    }
}
