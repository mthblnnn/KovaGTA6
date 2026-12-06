//! `FOX-victory.exe` — GRAND THEFT AUTO VI | Made By Mth
//!
//! Single unified pure-Rust native PC runtime, launcher, hardware auto-tuner,
//! benchmark analyzer, and automated tester built on Belobug/VIctory-Belobug-AMD
//! with Renderer Ports 1/2/5/6/7, PC FSR 4.1.2, AZERTY+Mouse+DualSense controls,
//! and in-game F2 Settings Overlay.

mod autotest;
mod bench;
mod census;
mod discord_rpc;
mod hardware;
mod inspect;
#[cfg(all(windows, feature = "diagnostics"))]
mod replay;
mod run;
mod shader;
mod translate;
#[cfg(windows)]
mod warm;

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(
    name = "victory",
    version,
    about = "GRAND THEFT AUTO VI | Made By Mth — Native PC Runtime (AMD/NVIDIA Auto-Tuned)"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)]
enum Command {
    /// Summarise one PE image: headers, sections, imports, TLS, build id.
    Inspect {
        file: PathBuf,
        #[arg(long)]
        imports: bool,
        #[arg(long)]
        exports: bool,
    },
    /// Aggregate the imports of every PE image under the given paths.
    Census {
        paths: Vec<PathBuf>,
        #[arg(long)]
        strict: bool,
        #[arg(long)]
        missing: bool,
    },
    /// List the `dll!export` pairs an import library describes.
    LibExports {
        lib: PathBuf,
        #[arg(long)]
        list: bool,
    },
    /// Find shader containers in files or directories and report their layout.
    ShaderInfo {
        paths: Vec<PathBuf>,
        #[arg(short, long)]
        verbose: bool,
        #[arg(long)]
        disasm: bool,
    },
    /// Run every shader found through the translator.
    Translate {
        paths: Vec<PathBuf>,
        #[arg(long)]
        validate: bool,
        #[arg(long)]
        pipelines: bool,
        #[arg(long)]
        list: bool,
        #[arg(long)]
        jobs: Option<usize>,
        #[arg(long)]
        warm: Option<PathBuf>,
    },
    /// Pre-translate every shader found into the versioned shader cache.
    Shaders {
        paths: Vec<PathBuf>,
        #[arg(long)]
        jobs: Option<usize>,
        #[arg(long)]
        list: Option<PathBuf>,
    },
    /// Pre-warm host D3D12 pipelines into the driver cache.
    #[cfg(windows)]
    Warm {
        #[arg(long)]
        jobs: Option<usize>,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long)]
        again: bool,
        #[arg(long)]
        used: bool,
        #[arg(long, hide = true)]
        these: Option<String>,
    },
    /// Prepare, map and bind a title executable; with --execute, run it.
    Run {
        exe: PathBuf,
        #[arg(long, value_enum, default_value_t = Unimplemented::Trap)]
        unimplemented: Unimplemented,
        #[arg(long)]
        strict: bool,
        #[arg(long)]
        execute: bool,
        #[arg(long, value_enum)]
        console: Option<Console>,
        #[arg(last = true)]
        title_args: Vec<String>,
    },
    /// Optimized one-click launcher.
    Play {
        #[arg(long)]
        game: Option<PathBuf>,
        #[arg(long, value_enum)]
        console: Option<Console>,
        #[arg(long)]
        ray_tracing: bool,
        #[arg(long)]
        fsr4k: Option<String>,
        #[arg(long, default_value_t = true)]
        panel: bool,
    },
    /// Benchmark & telemetry analyzer (median, 1% low, min/max, RAM/VRAM, bottleneck).
    Bench {
        log: PathBuf,
        #[arg(long, default_value = "run")]
        label: String,
        #[arg(long, default_value_t = 500)]
        min_draws: u64,
    },
    /// Automated multi-phase gameplay & visual test runner.
    Autotest {
        #[arg(long)]
        game: Option<PathBuf>,
        #[arg(long)]
        out_dir: PathBuf,
        #[arg(long, default_value = "autotest")]
        label: String,
        #[arg(long, value_enum, default_value_t = Console::SeriesX)]
        console: Console,
        #[arg(long, default_value_t = 500)]
        min_draws: u64,
        #[arg(long, default_value_t = 180)]
        wait_world_secs: u64,
        #[arg(long, default_value_t = 28)]
        sample_secs: u64,
        #[arg(long)]
        data_dir: Option<PathBuf>,
        #[arg(long = "env")]
        extra_env: Vec<String>,
    },
    /// Print detected PC hardware and auto-tuned knobs.
    Hardware,
    /// Run a captured frame's GPU work again.
    #[cfg(all(windows, feature = "diagnostics"))]
    Replay(replay::Replay),
    /// Show the resolved configuration and check it.
    Config,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Unimplemented {
    Trap,
    Zero,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Console {
    SeriesX,
    SeriesS,
}

#[cfg(windows)]
fn hide_console_if_double_clicked() {
    if std::env::args_os().len() == 1 {
        use windows_sys::Win32::System::Console::{GetConsoleProcessList, GetConsoleWindow};
        use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};
        let mut pids = [0u32; 2];
        unsafe {
            let count = GetConsoleProcessList(pids.as_mut_ptr(), 2);
            if count <= 1 {
                let hwnd = GetConsoleWindow();
                if !hwnd.is_null() {
                    ShowWindow(hwnd, SW_HIDE);
                }
            }
        }
    }
}

fn load_launch_ini() -> (Option<PathBuf>, Console) {
    let Some(exe) = std::env::current_exe().ok() else {
        return (None, Console::SeriesX);
    };
    let Some(dir) = exe.parent() else {
        return (None, Console::SeriesX);
    };
    let ini = dir.join("FOX-LAUNCH.ini");
    let mut game: Option<PathBuf> = None;
    let mut console = Console::SeriesX;
    let set_if_missing = |key: &str, val: &str| {
        if std::env::var_os(key).is_none() {
            unsafe { std::env::set_var(key, val) };
        }
    };
    if let Ok(text) = std::fs::read_to_string(&ini) {
        let mut section = "";
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                section = rest.trim();
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let (k, v) = (k.trim(), v.trim());
            if k.is_empty() || v.is_empty() {
                continue;
            }
            if section.eq_ignore_ascii_case("Env") {
                set_if_missing(k, v);
            } else if section.eq_ignore_ascii_case("Paths") {
                let resolve_rel = |p: &str| {
                    let pb = PathBuf::from(p);
                    if pb.is_absolute() { pb } else { dir.join(pb) }
                };
                if k.eq_ignore_ascii_case("Cache") {
                    if let Some(s) = resolve_rel(v).to_str() {
                        set_if_missing("VICTORY_CACHE_DIR", s);
                    }
                } else if k.eq_ignore_ascii_case("Data") {
                    if let Some(s) = resolve_rel(v).to_str() {
                        set_if_missing("VICTORY_DATA_DIR", s);
                    }
                } else if k.eq_ignore_ascii_case("FidelityFX") {
                    if let Some(s) = resolve_rel(v).to_str() {
                        set_if_missing("VICTORY_FIDELITYFX_DIR", s);
                    }
                } else if k.eq_ignore_ascii_case("Game") {
                    game = Some(resolve_rel(v));
                } else if k.eq_ignore_ascii_case("Console") {
                    console = match v.to_ascii_lowercase().as_str() {
                        "series-x" | "seriesx" | "x" => Console::SeriesX,
                        _ => Console::SeriesS,
                    };
                }
            }
        }
    }
    if let Ok(c) = std::env::var("VICTORY_CONSOLE") {
        console = match c.trim().to_ascii_lowercase().as_str() {
            "series-x" | "seriesx" | "x" => Console::SeriesX,
            _ => Console::SeriesS,
        };
    }
    if let Some(cache) = dir.join("victory-cache").to_str() {
        set_if_missing("VICTORY_CACHE_DIR", cache);
    }
    if let Some(data) = dir.join("victory-data").to_str() {
        set_if_missing("VICTORY_DATA_DIR", data);
    }
    let ffx = dir.join("fidelityfx");
    if ffx.join("amd_fidelityfx_upscaler_dx12.dll").exists()
        && let Some(s) = ffx.to_str()
    {
        set_if_missing("VICTORY_FIDELITYFX_DIR", s);
    }
    set_if_missing("VICTORY_AUTO_CONFIG", "1");

    let resolved_game = game.or_else(|| {
        let fallback = dir.join("game_scarlett_master.exe");
        fallback.exists().then_some(fallback)
    });
    (resolved_game, console)
}

fn resolve_game(given: Option<PathBuf>, default_game: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(p) = given.or(default_game) {
        anyhow::ensure!(p.exists(), "game executable not found: {}", p.display());
        return Ok(p);
    }
    let cwd = std::env::current_dir()?.join("game_scarlett_master.exe");
    anyhow::ensure!(cwd.exists(), "pass --game <path to game_scarlett_master.exe>");
    Ok(cwd)
}

fn main() -> Result<()> {
    #[cfg(windows)]
    hide_console_if_double_clicked();

    let (default_game, default_console) = load_launch_ini();

    // Double-click (0 args): launch GTA VI immediately with auto-config!
    if std::env::args_os().len() == 1 {
        let game = resolve_game(None, default_game)?;
        victory_core::logging::init("info");
        hardware::auto();
        discord_rpc::spawn();
        return run::run(&game, Unimplemented::Trap, false, true, default_console);
    }

    let cli = Cli::parse();
    match cli.command {
        Command::Bench { log, label, min_draws } => bench::run(&log, &label, min_draws),
        Command::Hardware => {
            if let Some(hw) = hardware::detect() {
                println!("{}", hardware::summary(&hw));
                hardware::apply(&hw);
                let mut vars: Vec<(String, String)> = std::env::vars()
                    .filter(|(k, _)| k.starts_with("VICTORY_"))
                    .collect();
                vars.sort_by(|a, b| a.0.cmp(&b.0));
                for (k, v) in vars {
                    println!("  {k}={v}");
                }
            } else {
                println!("Could not detect PC hardware.");
            }
            Ok(())
        }
        Command::Autotest {
            game,
            out_dir,
            label,
            console,
            min_draws,
            wait_world_secs,
            sample_secs,
            data_dir,
            extra_env,
        } => {
            let game = resolve_game(game, default_game)?;
            let exe = std::env::current_exe()?;
            let mut parsed_env = Vec::new();
            for item in extra_env {
                if let Some((k, v)) = item.split_once('=') {
                    parsed_env.push((k.trim().to_owned(), v.trim().to_owned()));
                }
            }
            autotest::run(autotest::Options {
                exe,
                game,
                out_dir,
                label,
                console,
                min_draws,
                wait_world_secs,
                sample_secs,
                data_dir,
                extra_env: parsed_env,
            })
        }
        Command::Play {
            game,
            console,
            ray_tracing,
            fsr4k,
            panel,
        } => {
            let game = resolve_game(game, default_game)?;
            if ray_tracing {
                unsafe { std::env::set_var("VICTORY_BVH_BUILDER", "1") };
            }
            if let Some(mode) = fsr4k {
                unsafe { std::env::set_var("VICTORY_FSR_4K", mode) };
            }
            unsafe { std::env::set_var("VICTORY_PANEL", if panel { "1" } else { "0" }) };
            victory_core::logging::init("info");
            hardware::auto();
            run::run(&game, Unimplemented::Trap, false, true, console.unwrap_or(default_console))
        }
        other => {
            victory_core::logging::init("info");
            #[cfg(all(windows, feature = "diagnostics"))]
            if victory_hle::modules::audio::capture::child() {
                return Ok(());
            }
            match other {
                Command::Inspect { file, imports, exports } => inspect::run(&file, imports, exports),
                Command::Census { paths, strict, missing } => census::run(paths, strict, missing),
                Command::LibExports { lib, list } => inspect::lib_exports(&lib, list),
                Command::ShaderInfo { paths, verbose, disasm } => {
                    shader::run(paths, verbose || disasm, disasm)
                }
                Command::Translate { paths, validate, pipelines, list, jobs, warm } => {
                    if let Some(n) = std::env::var("VICTORY_VIEW_LIMIT").ok().and_then(|v| v.parse().ok()) {
                        victory_shader::emit::set_view_heap_limit(n);
                    }
                    let wave = translate::host_wave::select(
                        std::env::var("VICTORY_HOST_WAVE").ok().as_deref(),
                        std::env::var("VICTORY_HOST_MAX_WAVE").ok().as_deref(),
                        |message| eprintln!("{message}"),
                    );
                    if let Some(file) = warm {
                        return translate::warm(paths, &file, jobs, wave);
                    }
                    translate::run(paths, validate, pipelines, list, jobs, wave)
                }
                Command::Shaders { paths, jobs, list } => translate::precompile(paths, jobs, list),
                #[cfg(windows)]
                Command::Warm { jobs, limit, again, used, these } => {
                    hardware::auto();
                    warm::run(jobs, limit, again, used, these)
                }
                Command::Run { exe, unimplemented, strict, execute, console, title_args } => {
                    hardware::auto();
                    victory_hle::runtime::set_title_args(title_args);
                    run::run(&exe, unimplemented, strict, execute, console.unwrap_or(default_console))
                }
                #[cfg(all(windows, feature = "diagnostics"))]
                Command::Replay(options) => replay::run(options),
                Command::Config => show_config(),
                _ => unreachable!(),
            }
        }
    }
}

fn show_config() -> Result<()> {
    let cfg = victory_core::Config::load()?;
    let status = |p: &Option<PathBuf>| match p {
        Some(p) if p.exists() => format!("{}", p.display()),
        Some(p) => format!("{}  (does not exist)", p.display()),
        None => "(not set)".to_owned(),
    };
    println!(
        "config file : {}",
        cfg.source.as_ref().map_or("(none)".into(), |p| p.display().to_string())
    );
    println!("game_dir    : {}", status(&cfg.game_dir));
    println!("cache_dir   : {}", cfg.cache_dir.display());
    println!("data_dir    : {}", cfg.data_dir.display());
    println!("fidelityfx  : {}", status(&cfg.fidelityfx_dir));
    Ok(())
}

pub(crate) fn default_paths(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>> {
    if !paths.is_empty() {
        return Ok(paths);
    }
    let cfg = victory_core::Config::load()?;
    let all: Vec<PathBuf> = cfg.game_dir.into_iter().chain(cfg.test_titles).collect();
    anyhow::ensure!(
        !all.is_empty(),
        "no paths given and none configured (see victory.example.toml)"
    );
    Ok(all)
}
