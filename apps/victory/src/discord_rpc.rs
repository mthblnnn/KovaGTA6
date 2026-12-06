//! Native zero-dependency Discord Rich Presence (IPC named pipe) for KovaGTA6.
//!
//! Runs on a low-priority background thread and connects to Discord's local IPC
//! pipe (`\\.\pipe\discord-ipc-0..9`). Never blocks gameplay and silently skips
//! or retries if Discord is not running.
//!
//! Environment overrides:
//! - `VICTORY_DISCORD_RPC=0`       : disable Discord Rich Presence
//! - `VICTORY_DISCORD_APP_ID=...`  : custom Discord Application Client ID

#[cfg(windows)]
pub fn spawn() {
    if std::env::var("VICTORY_DISCORD_RPC").is_ok_and(|v| v.trim() == "0") {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("discord-rpc".into())
        .spawn(run_loop);
}

#[cfg(not(windows))]
pub fn spawn() {}

#[cfg(windows)]
fn run_loop() {
    use std::fs::OpenOptions;
    use std::io::{Read, Write};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    const DEFAULT_APP_ID: &str = "1445160676522856458";
    const LOGO_URL: &str =
        "https://raw.githubusercontent.com/mthblnnn/KovaGTA6/main/assets/gta6_vi_logo_v2.png";

    let app_id = std::env::var("VICTORY_DISCORD_APP_ID")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_APP_ID.to_owned());

    let start_ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let pid = std::process::id();

    let send_frame = |pipe: &mut std::fs::File, opcode: u32, payload: &str| -> std::io::Result<()> {
        let bytes = payload.as_bytes();
        let mut header = [0u8; 8];
        header[0..4].copy_from_slice(&opcode.to_le_bytes());
        header[4..8].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
        pipe.write_all(&header)?;
        pipe.write_all(bytes)?;
        pipe.flush()
    };

    let read_frame = |pipe: &mut std::fs::File| -> std::io::Result<(u32, String)> {
        let mut header = [0u8; 8];
        pipe.read_exact(&mut header)?;
        let opcode = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
        let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        if len > 65536 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "discord ipc frame too large",
            ));
        }
        let mut buf = vec![0u8; len];
        pipe.read_exact(&mut buf)?;
        Ok((opcode, String::from_utf8_lossy(&buf).into_owned()))
    };

    loop {
        let mut connected = None;
        for idx in 0..10 {
            let path = format!(r"\\.\pipe\discord-ipc-{idx}");
            if let Ok(file) = OpenOptions::new().read(true).write(true).open(&path) {
                connected = Some(file);
                break;
            }
        }

        let Some(mut pipe) = connected else {
            std::thread::sleep(Duration::from_secs(15));
            continue;
        };

        let handshake = format!(r#"{{"v":1,"client_id":"{app_id}"}}"#);
        if send_frame(&mut pipe, 0, &handshake).is_err() {
            std::thread::sleep(Duration::from_secs(15));
            continue;
        }
        if read_frame(&mut pipe).is_err() {
            std::thread::sleep(Duration::from_secs(15));
            continue;
        }

        let activity = format!(
            concat!(
                r#"{{"cmd":"SET_ACTIVITY","args":{{"pid":{},"activity":{{"#,
                r#""details":"Grand Theft Auto VI By Mth","#,
                r#""timestamps":{{"start":{}}},"#,
                r#""assets":{{"large_image":"{}","large_text":"Grand Theft Auto VI By Mth"}}"#,
                r#"}}}},"nonce":"kovagta6-rpc-1"}}"#
            ),
            pid, start_ts, LOGO_URL
        );

        if send_frame(&mut pipe, 1, &activity).is_ok() {
            let _ = read_frame(&mut pipe);
            tracing::info!(app_id = %app_id, "Discord Rich Presence connected");
        }

        // Keep pipe open until Discord disconnects, sending a lightweight ping every 60s.
        loop {
            std::thread::sleep(Duration::from_secs(60));
            if send_frame(&mut pipe, 3, "{}").is_err() {
                break;
            }
            let _ = read_frame(&mut pipe);
        }
    }
}
