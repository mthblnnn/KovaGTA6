//! Windows resource build script: embeds the transparent GTA VI ("VI") icon
//! directly into `FOX-victory.exe` so Explorer, Desktop & Taskbar show it.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/vi_logo.ico");
    #[cfg(target_os = "windows")]
    embed_icon();
}

#[cfg(target_os = "windows")]
fn embed_icon() {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico = manifest_dir.join("assets").join("vi_logo.ico");
    if !ico.exists() {
        return;
    }
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let rc_file = out_dir.join("vi_icon.rc");
    let res_file = out_dir.join("vi_icon.res");
    let ico_escaped = ico.to_string_lossy().replace('\\', "\\\\");
    let rc_content = format!("1 ICON \"{ico_escaped}\"\n");
    if std::fs::write(&rc_file, rc_content).is_err() {
        return;
    }

    // Locate Windows SDK rc.exe
    let rc_exe = find_rc_exe();
    let Some(rc_exe) = rc_exe else {
        println!("cargo:warning=rc.exe not found; skipping EXE icon embedding");
        return;
    };
    let status = Command::new(rc_exe)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_file)
        .arg(&rc_file)
        .status();
    if let Ok(s) = status
        && s.success()
        && res_file.exists()
    {
        println!("cargo:rustc-link-arg-bin=victory={}", res_file.display());
    }
}

#[cfg(target_os = "windows")]
fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("RC") {
        let pb = PathBuf::from(p);
        if pb.exists() {
            return Some(pb);
        }
    }
    let kits = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut best: Option<PathBuf> = None;
    if let Ok(entries) = std::fs::read_dir(kits) {
        for entry in entries.flatten() {
            let candidate = entry.path().join("x64").join("rc.exe");
            if candidate.exists() {
                best = Some(candidate);
            }
        }
    }
    best
}
