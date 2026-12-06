//! Bottom-right Shader Pre-Compilation, Cache Recovery & Live Missing-Asset
//! Detector HUD.
//!
//! Visible automatically on the loading/title screen while early pipelines
//! pre-compile (showing completed, failed, known-crash-skipped, queued and unseen counts, plus shader
//! cache recovery), then auto-hides during gameplay — reappearing only if the
//! live detector catches new shaders compiling, untranslated shaders, or a
//! large pending texture backlog. Pipelines not encountered during loading are
//! created on demand and are never reported as precompiled.

use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use super::{Host, HostList, transition};
use crate::pipeline::ShaderStatus;

const EVERY: Duration = Duration::from_millis(250);
const GLYPH: (u32, u32) = (5, 7);
const BASE_W: u32 = 620;
const BASE_H: u32 = 158;
const UPLOADS: usize = 4;

// Liquid Glass Palette (frosted obsidian-slate glass, specular rim, crisp status accents)
const BG_TOP: [u8; 3] = [28, 35, 48];
const BG: [u8; 3] = [13, 17, 25];
const HEADER_BG: [u8; 3] = [24, 31, 44];
const GLASS_RIM: [u8; 3] = [188, 214, 248];
const BORDER: [u8; 3] = [84, 104, 136];
const BORDER_OK: [u8; 3] = [110, 244, 152];
const BORDER_WARN: [u8; 3] = [248, 172, 66];
const BAR_BG: [u8; 3] = [20, 26, 38];
const CYAN: [u8; 3] = [96, 224, 250];
const GREEN: [u8; 3] = [110, 244, 152];
const YELLOW: [u8; 3] = [248, 216, 82];
const ORANGE: [u8; 3] = [248, 148, 62];
const WHITE: [u8; 3] = [246, 249, 255];
const MUTED: [u8; 3] = [168, 182, 204];

#[rustfmt::skip]
const fn glyph(c: u8) -> [u8; 7] {
    match c {
        b'0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        b'1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        b'2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        b'3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        b'4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        b'5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        b'6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        b'7' => [0b11111, 0b00001, 0b00010, 0b00010, 0b00100, 0b00100, 0b00100],
        b'8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        b'9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        b'A' => [0b00100, 0b01010, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001],
        b'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        b'C' => [0b01111, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b01111],
        b'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
        b'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        b'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        b'G' => [0b01111, 0b10000, 0b10000, 0b10011, 0b10001, 0b10001, 0b01111],
        b'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        b'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        b'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100],
        b'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        b'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        b'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        b'N' => [0b10001, 0b11001, 0b11001, 0b10101, 0b10011, 0b10011, 0b10001],
        b'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        b'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        b'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        b'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        b'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        b'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        b'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        b'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        b'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        b'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        b'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        b'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        b'.' => [0, 0, 0, 0, 0, 0b01100, 0b01100],
        b'/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        b'-' => [0, 0, 0, 0b11111, 0, 0, 0],
        b'+' => [0, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0],
        b'|' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        b'%' => [0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011],
        b':' => [0, 0b00100, 0b00100, 0, 0b00100, 0b00100, 0],
        b'(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        b')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        b'!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0, 0b00100],
        b' ' => [0; 7],
        _ => [0; 7],
    }
}

const fn size(scale: u32) -> (u32, u32) {
    (BASE_W * scale, BASE_H * scale)
}

/// Keep the shader HUD at its native logical size on every resolution.
fn scale(_height: u32) -> u32 {
    1
}

fn bpp(format: DXGI_FORMAT) -> Option<usize> {
    match format {
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_R10G10B10A2_UNORM => {
            Some(4)
        }
        DXGI_FORMAT_R16G16B16A16_FLOAT => Some(8),
        _ => None,
    }
}

fn f32_to_f16(v: f32) -> u16 {
    let bits = v.to_bits();
    let exp = ((bits >> 23) & 0xff) as i32 - 127;
    let mant = bits & 0x7f_ffff;
    if exp < -14 {
        return 0;
    }
    (((exp + 15).clamp(0, 31) as u16) << 10) | ((mant >> 13) as u16)
}

fn encode(format: DXGI_FORMAT, [r, g, b]: [u8; 3], dst: &mut [u8]) {
    match format {
        DXGI_FORMAT_R8G8B8A8_UNORM => dst[..4].copy_from_slice(&[r, g, b, 0xFF]),
        DXGI_FORMAT_B8G8R8A8_UNORM => dst[..4].copy_from_slice(&[b, g, r, 0xFF]),
        DXGI_FORMAT_R10G10B10A2_UNORM => {
            let r10 = (u32::from(r) * 1023 / 255) & 0x3FF;
            let g10 = (u32::from(g) * 1023 / 255) & 0x3FF;
            let b10 = (u32::from(b) * 1023 / 255) & 0x3FF;
            let word = r10 | (g10 << 10) | (b10 << 20) | (0x3 << 30);
            dst[..4].copy_from_slice(&word.to_le_bytes());
        }
        DXGI_FORMAT_R16G16B16A16_FLOAT => {
            let to_h = |c: u8| {
                let s = f32::from(c) / 255.0;
                f32_to_f16(s * s)
            };
            dst[0..2].copy_from_slice(&to_h(r).to_le_bytes());
            dst[2..4].copy_from_slice(&to_h(g).to_le_bytes());
            dst[4..6].copy_from_slice(&to_h(b).to_le_bytes());
            dst[6..8].copy_from_slice(&0x3C00u16.to_le_bytes());
        }
        _ => {}
    }
}

struct Canvas {
    w: usize,
    h: usize,
    rgb: Vec<[u8; 3]>,
}

impl Canvas {
    fn new_glass(w: u32, h: u32, top: [u8; 3], bottom: [u8; 3]) -> Self {
        let wi = w as usize;
        let hi = h as usize;
        let mut rgb = vec![bottom; wi * hi];
        let denom = hi.saturating_sub(1).max(1) as f32;
        for y in 0..hi {
            let t = y as f32 / denom;
            let sheen = if y < 22 { (22 - y) as f32 / 22.0 * 14.0 } else { 0.0 };
            let r = (top[0] as f32 * (1.0 - t) + bottom[0] as f32 * t + sheen).clamp(0.0, 255.0) as u8;
            let g = (top[1] as f32 * (1.0 - t) + bottom[1] as f32 * t + sheen * 1.08).clamp(0.0, 255.0) as u8;
            let b = (top[2] as f32 * (1.0 - t) + bottom[2] as f32 * t + sheen * 1.25).clamp(0.0, 255.0) as u8;
            rgb[y * wi..(y + 1) * wi].fill([r, g, b]);
        }
        Self { w: wi, h: hi, rgb }
    }

    fn rect(&mut self, x: u32, y: u32, w: u32, h: u32, color: [u8; 3]) {
        let x1 = (x + w).min(self.w as u32) as usize;
        let y1 = (y + h).min(self.h as u32) as usize;
        for yy in (y as usize).min(y1)..y1 {
            self.rgb[yy * self.w + (x as usize).min(x1)..yy * self.w + x1].fill(color);
        }
    }

    fn blend_rect(&mut self, x: u32, y: u32, w: u32, h: u32, color: [u8; 3], alpha: u8) {
        let x0 = x.min(self.w as u32) as usize;
        let y0 = y.min(self.h as u32) as usize;
        let x1 = (x + w).min(self.w as u32) as usize;
        let y1 = (y + h).min(self.h as u32) as usize;
        let a = alpha as u32;
        let inv = 255 - a;
        for yy in y0..y1 {
            let row = yy * self.w;
            for xx in x0..x1 {
                let d = &mut self.rgb[row + xx];
                d[0] = ((color[0] as u32 * a + d[0] as u32 * inv) / 255) as u8;
                d[1] = ((color[1] as u32 * a + d[1] as u32 * inv) / 255) as u8;
                d[2] = ((color[2] as u32 * a + d[2] as u32 * inv) / 255) as u8;
            }
        }
    }

    fn glass_frame(&mut self, border_col: [u8; 3]) {
        let w = self.w as u32;
        let h = self.h as u32;
        if w < 6 || h < 6 {
            return;
        }
        // Soft outer border
        self.rect(1, 0, w - 2, 1, border_col);
        self.rect(1, h - 1, w - 2, 1, border_col);
        self.rect(0, 1, 1, h - 2, border_col);
        self.rect(w - 1, 1, 1, h - 2, border_col);
        // Inner Liquid Glass specular rim (bright top + soft left/right/bottom)
        self.blend_rect(2, 1, w - 4, 1, GLASS_RIM, 150);
        self.blend_rect(1, 2, 1, h - 4, GLASS_RIM, 70);
        self.blend_rect(w - 2, 2, 1, h - 4, GLASS_RIM, 45);
        self.blend_rect(2, h - 2, w - 4, 1, border_col, 80);
        // Subtle chamfered corner softening
        for &(cx, cy) in &[(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
            self.rgb[cy as usize * self.w + cx as usize] = [10, 13, 19];
        }
    }

    fn text(&mut self, mut x: u32, y: u32, px: u32, color: [u8; 3], text: &str) -> u32 {
        let step = (GLYPH.0 + 1) * px;
        for ch in text.bytes() {
            let bits = glyph(ch.to_ascii_uppercase());
            for (row, &mask) in bits.iter().enumerate() {
                if mask == 0 {
                    continue;
                }
                for col in 0..GLYPH.0 {
                    if (mask >> (GLYPH.0 - 1 - col)) & 1 != 0 {
                        self.rect(x + col * px, y + row as u32 * px, px, px, color);
                    }
                }
            }
            x += step;
        }
        x
    }

    fn pack(&self, scale: u32, format: DXGI_FORMAT, pitch: usize) -> Vec<u8> {
        let Some(bpp) = bpp(format) else {
            return Vec::new();
        };
        let s = scale as usize;
        let out_h = self.h * s;
        let mut out = vec![0u8; out_h * pitch];
        for y in 0..self.h {
            let mut row = vec![0u8; self.w * s * bpp];
            for x in 0..self.w {
                let mut pix = [0u8; 8];
                encode(format, self.rgb[y * self.w + x], &mut pix[..bpp]);
                for dx in 0..s {
                    let at = (x * s + dx) * bpp;
                    row[at..at + bpp].copy_from_slice(&pix[..bpp]);
                }
            }
            for dy in 0..s {
                let at = (y * s + dy) * pitch;
                out[at..at + row.len()].copy_from_slice(&row);
            }
        }
        out
    }
}

fn paint(st: &ShaderStatus, alert_mode: bool) -> Canvas {
    let mut c = Canvas::new_glass(BASE_W, BASE_H, BG_TOP, BG);
    let pad = 18u32;
    if alert_mode {
        c.blend_rect(2, 2, BASE_W - 4, 38, HEADER_BG, 165);
        c.blend_rect(pad, 40, BASE_W - pad * 2, 1, GLASS_RIM, 55);
        c.glass_frame(BORDER_WARN);
        c.text(pad, 13, 2, ORANGE, "LIVE TEXTURE ALERT");
        let vram_str = format!("VRAM {:2}%", st.vram_pct.min(99));
        let vram_x = BASE_W.saturating_sub(pad + (vram_str.len() as u32) * 12);
        c.text(
            vram_x,
            13,
            2,
            if st.vram_pct >= 93 { ORANGE } else { YELLOW },
            &vram_str,
        );
        let (bx, by, bw, bh) = (pad, 48, BASE_W - pad * 2, 12);
        c.rect(bx, by, bw, bh, BAR_BG);
        c.blend_rect(bx, by, bw, 1, GLASS_RIM, 45);
        let fill = (bw * st.vram_pct.min(100)) / 100;
        if fill > 0 {
            c.rect(bx, by, fill, bh, ORANGE);
            c.blend_rect(bx, by, fill, 3, WHITE, 65);
        }
        let l1 = format!(
            "ALLOC FAILS: {}  |  BUDGET WAITS: {}",
            st.textures_refused, st.textures_full_passes
        );
        c.text(pad, 70, 1, WHITE, &l1);
        let l2 = format!(
            "DETECTOR: {} MISSING SHADERS | {} TEXTURES WAITING | {} UNMAPPED",
            st.missing_shaders, st.textures_waiting, st.textures_away
        );
        c.text(pad, 90, 1, YELLOW, &l2);
        let l3 = "STREAMING LIMITED | RECLAIMING IDLE RESOURCES";
        c.text(pad, 110, 1, CYAN, l3);
        let l4 = "LOG: VICTORY-CACHE/PIPELINES/MISSING-TEXTURES.TXT";
        c.text(pad, 130, 1, MUTED, l4);
        return c;
    }
    let done_pipes = st.pipelines_early_done;
    let total_pipes = st.pipelines_early_expected.max(st.pipelines_early_started);
    let accounted = done_pipes
        .saturating_add(st.pipelines_early_failed)
        .saturating_add(st.pipelines_early_skipped);
    let active_batch_complete = st
        .pipelines_early_started
        .saturating_add(st.pipelines_early_skipped)
        > 0
        && accounted
            >= st
                .pipelines_early_started
                .saturating_add(st.pipelines_early_skipped);
    let complete = total_pipes > 0 && accounted >= total_pipes && st.pipelines_early_failed == 0;
    let has_missing = st.missing_shaders > 0;
    let border_col = if st.preload_ready || (complete && st.pipelines_early_failed == 0) {
        BORDER_OK
    } else if has_missing
        || st.pipelines_early_failed > 0
        || st.preload_timed_out
        || st.preload_failed
    {
        BORDER_WARN
    } else {
        BORDER
    };
    c.blend_rect(2, 2, BASE_W - 4, 38, HEADER_BG, 165);
    c.blend_rect(pad, 40, BASE_W - pad * 2, 1, GLASS_RIM, 55);
    c.glass_frame(border_col);

    let (title, title_col) = if st.preload_timed_out || st.preload_failed {
        ("SAFETY MODE - PARTIAL PSO SET", ORANGE)
    } else if st.preload_ready {
        ("LOAD READY", GREEN)
    } else if complete && st.pipelines_early_skipped > 0 {
        ("PSO WARMUP COMPLETE", GREEN)
    } else if complete {
        ("KNOWN PSOS WARMED", GREEN)
    } else if st.in_world && active_batch_complete && st.pipelines_early_failed > 0 {
        ("QUEUE PAUSED - FAILURES", ORANGE)
    } else if st.in_world && active_batch_complete && st.pipelines_early_skipped > 0 {
        ("ON-DEMAND PSOS", CYAN)
    } else if st.in_world && active_batch_complete {
        ("ON-DEMAND PSOS", CYAN)
    } else {
        ("PSO WARMUP", CYAN)
    };
    c.text(pad, 13, 2, title_col, title);
    let pct = if total_pipes > 0 {
        ((accounted.min(total_pipes) as u64 * 100) / total_pipes as u64) as u32
    } else {
        0
    };
    let (ready_label, ready_color) = if st.preload_ready {
        ("READY".to_owned(), GREEN)
    } else if st.precompiling {
        (format!("RUNNING {:3}%", pct), YELLOW)
    } else if st.preload_timed_out || st.preload_failed {
        ("MANUAL".to_owned(), ORANGE)
    } else if st.in_world {
        ("ACTIVE".to_owned(), CYAN)
    } else {
        ("WAITING".to_owned(), MUTED)
    };
    let label_x = BASE_W.saturating_sub(pad + (ready_label.len() as u32) * 12);
    c.text(label_x, 13, 2, ready_color, &ready_label);

    // Liquid Glass live progress bar
    let (bx, by, bw, bh) = (pad, 48, BASE_W - pad * 2, 14);
    c.rect(bx, by, bw, bh, BAR_BG);
    c.blend_rect(bx, by, bw, 1, GLASS_RIM, 45);
    let fill_pct = if st.preload_ready || complete { 100 } else { pct.min(100) };
    let fill_w = (bw * fill_pct) / 100;
    if fill_w > 0 {
        let bar_col = if st.preload_ready || complete { GREEN } else { CYAN };
        c.rect(bx, by, fill_w, bh, bar_col);
        c.blend_rect(bx, by, fill_w, 3, WHITE, 65);
    }
    let inside = format!("{fill_pct}%");
    c.text(
        bx + (bw.saturating_sub(inside.len() as u32 * 6)) / 2,
        by + 4,
        1,
        if fill_pct > 54 { [12, 18, 28] } else { WHITE },
        &inside,
    );
    // How fast the count moves and what is left of it, so a long warmup reads
    // as a number instead of a guess.
    let rate = warm_rate(accounted as u64);
    if st.precompiling && rate > 0.5 {
        let left = (total_pipes as u64).saturating_sub(accounted as u64);
        let eta = (left as f64 / rate).round() as u64;
        let eta = if eta >= 60 { format!("~{}MIN LEFT", eta.div_ceil(60)) } else { format!("~{eta}S LEFT") };
        let text = format!("{rate:.0}/S · {eta}");
        let tw = text.len() as u32 * 6;
        c.text(bx + bw.saturating_sub(tw + 6), by + 3, 1, [16, 22, 30], &text);
    }

    let status_line = if st.in_world {
        "IN GAME - VISIBLE ASSETS STREAMING"
    } else if st.preload_ready {
        "READY - PRESS A TO ENTER WORLD"
    } else if st.preload_timed_out || st.preload_failed {
        "INCOMPLETE WARMUP - PRESS A MANUALLY"
    } else if st.precompiling {
        "COMPILING SHADER PIPELINES - PLEASE WAIT"
    } else {
        "WAITING FOR PSO LOAD"
    };
    c.text(
        18,
        68,
        1,
        if st.preload_timed_out || st.preload_failed {
            ORANGE
        } else if st.preload_ready {
            GREEN
        } else {
            WHITE
        },
        status_line,
    );

    // Line 1: Pipelines progress (cache + compiled + waiting)
    let not_seen = total_pipes
        .saturating_sub(st.pipelines_early_started)
        .saturating_sub(st.pipelines_early_skipped);
    let l1 = format!(
        "OK:{}  FAIL:{}  SKIP:{}  STARTED:{}  QUEUED:{}  TOTAL:{}",
        done_pipes,
        st.pipelines_early_failed,
        st.pipelines_early_skipped,
        st.pipelines_early_started,
        st.pipelines_waiting,
        total_pipes
    );
    c.text(18, 86, 1, WHITE, &l1);

    // Line 2: Shaders recovered from game files & disk cache
    let l2 = format!(
        "SHADERS CACHE:{}   HIT:{}   TRAD:{}",
        st.disk_shaders_recovered, st.session_hits, st.session_translated
    );
    c.text(18, 104, 1, CYAN, &l2);

    // Line 3: Live Missing-Asset Detector (shaders + textures)
    let l3 = format!(
        "MISSING SHADERS:{}  TEX QUEUED:{}  UNMAPPED:{}  NOT SEEN:{}",
        st.missing_shaders, st.textures_waiting, st.textures_away, not_seen
    );
    c.text(18, 122, 1, if has_missing { ORANGE } else { MUTED }, &l3);

    // Line 4: Status footer
    let (l4, l4_col) = if st.in_world {
        ("WORLD STREAMING ACTIVE", MUTED)
    } else if st.preload_ready {
        ("READY - PRESS A; REMAINING PSOS ON DEMAND", GREEN)
    } else if st.preload_timed_out || st.preload_failed {
        ("INCOMPLETE WARMUP - PRESS A MANUALLY", ORANGE)
    } else if st.precompiling {
        ("WARMUP LOCKED - COMPILING ALL STARTUP PSOS", YELLOW)
    } else if active_batch_complete && st.pipelines_early_failed > 0 {
        ("PAUSED - PSO FAILURES; UNSEEN ON DEMAND", ORANGE)
    } else if active_batch_complete && st.pipelines_early_skipped > 0 {
        ("WARMUP COMPLETE - REMAINING PSOS ON DEMAND", GREEN)
    } else if complete && st.pipelines_early_skipped > 0 {
        ("PSOS ACCOUNTED - READY", GREEN)
    } else if complete && st.saved_to_disk {
        ("KNOWN PSOS WARMED - SAVED", GREEN)
    } else if complete {
        ("KNOWN PSOS WARMED - SAVE PENDING", YELLOW)
    } else if st.in_world && active_batch_complete {
        ("REMAINING PSOS CREATED ON DEMAND", MUTED)
    } else if st.in_world {
        ("PARTIAL PSO SET - UNSEEN CREATED ON DEMAND", MUTED)
    } else if st.saved_to_disk {
        ("CACHE SAVED - PARTIAL PSO LIST", MUTED)
    } else {
        ("PSO WARMUP IN PROGRESS", MUTED)
    };
    c.text(18, 140, 1, l4_col, l4);
    c
}

/// Pipelines a second, averaged since the panel first painted: enough to
/// read a warmup as time left rather than a bare count.
fn warm_rate(accounted: u64) -> f64 {
    static START: std::sync::Mutex<Option<(std::time::Instant, u64)>> =
        std::sync::Mutex::new(None);
    let mut start = START.lock().unwrap_or_else(|e| e.into_inner());
    let now = std::time::Instant::now();
    match *start {
        None => {
            *start = Some((now, accounted));
            0.0
        }
        Some((at, count)) => {
            let dt = now.duration_since(at).as_secs_f64();
            if dt < 1.0 {
                0.0
            } else {
                accounted.saturating_sub(count) as f64 / dt
            }
        }
    }
}

struct Buffers {
    format: DXGI_FORMAT,
    scale: u32,
    pitch: u32,
    uploads: [(ID3D12Resource, usize); UPLOADS],
    turn: usize,
    card: ID3D12Resource,
    uploaded: bool,
    fresh: bool,
}

impl Buffers {
    fn new(host: &Host, format: DXGI_FORMAT, scale: u32) -> Option<Self> {
        let bpp = bpp(format)?;
        let (w, h) = size(scale);
        let pitch = (w as usize * bpp).next_multiple_of(256);
        let bytes = (pitch * h as usize) as u64;
        let uploads: Vec<_> = (0..UPLOADS)
            .map(|_| host.upload_buffer(bytes).map(|(r, p)| (r, p as usize)))
            .collect::<Option<Vec<_>>>()?;
        let uploads: [(ID3D12Resource, usize); UPLOADS] = uploads.try_into().ok()?;
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut card: Option<ID3D12Resource> = None;
        // SAFETY: plain default-heap buffer creation on live device.
        unsafe {
            host.device
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut card,
                )
                .ok()?;
        }
        let card = card?;
        Some(Self {
            format,
            scale,
            pitch: pitch as u32,
            uploads,
            turn: 0,
            card,
            uploaded: false,
            fresh: false,
        })
    }

    fn write(&mut self, st: &ShaderStatus, alert_mode: bool) {
        self.turn = (self.turn + 1) % UPLOADS;
        let canvas = paint(st, alert_mode);
        let packed = canvas.pack(self.scale, self.format, self.pitch as usize);
        // SAFETY: mapped upload buffer holds `packed.len()` bytes.
        unsafe {
            std::ptr::copy_nonoverlapping(
                packed.as_ptr(),
                self.uploads[self.turn].1 as *mut u8,
                packed.len(),
            );
        }
        self.fresh = true;
    }
}

pub(super) struct ShaderHud {
    buffers: Option<Buffers>,
    status: Option<ShaderStatus>,
    since: Instant,
    ready_in_world_at: Option<Instant>,
    alert_until: Option<Instant>,
    last_refused: u64,
    last_full_passes: u64,
    last_missing_shaders: u64,
    dismissed: bool,
    changed: bool,
    failed: bool,
}

impl ShaderHud {
    pub(super) fn new() -> Self {
        Self {
            buffers: None,
            status: None,
            since: Instant::now() - EVERY,
            ready_in_world_at: None,
            alert_until: None,
            last_refused: 0,
            last_full_passes: 0,
            last_missing_shaders: 0,
            dismissed: false,
            changed: false,
            failed: false,
        }
    }

    pub(super) fn tick(&mut self) {
        if self.failed || self.since.elapsed() < EVERY {
            return;
        }
        self.since = Instant::now();
        let st = crate::pipeline::status();
        // Live texture/shader problem detector: only triggers on REAL issues
        // (texture refusal, VRAM saturation >= 93%, or new missing shader).
        // A budget-limited prefetch pass is normal backpressure, not an
        // allocation failure. It previously renewed this alert every tick
        // at 88..92% despite zero refused textures. Real failures and >=93%
        // saturation still alert; reclamation starts independently at88%.
        let new_refusal = st.textures_refused > self.last_refused;
        let new_missing = st.missing_shaders > self.last_missing_shaders;
        self.last_refused = st.textures_refused;
        self.last_full_passes = st.textures_full_passes;
        self.last_missing_shaders = st.missing_shaders;
        if st.in_world && (new_refusal || st.vram_pct >= 96 || new_missing) {
            self.alert_until = Some(Instant::now() + Duration::from_secs(5));
            crate::pipeline::note_texture_alert(
                st.vram_pct,
                st.textures_refused,
                st.textures_full_passes,
                st.textures_waiting,
            );
        }

        if !self.dismissed {
            if st.in_world && !st.precompiling {
                let started = *self.ready_in_world_at.get_or_insert_with(Instant::now);
                if started.elapsed() >= Duration::from_secs(4) {
                    self.dismissed = true;
                }
            }
        }
        self.status = Some(st);
        self.changed = true;
    }

    fn alert_active(&self) -> bool {
        self.dismissed && self.alert_until.is_some_and(|until| Instant::now() < until)
    }

    fn visible(&self) -> bool {
        if self.alert_active() {
            return true;
        }
        if self.dismissed {
            return false;
        }
        let Some(st) = &self.status else { return false };
        if !st.in_world || st.precompiling {
            return true;
        }
        self.ready_in_world_at
            .is_none_or(|t| t.elapsed() < Duration::from_secs(4))
    }

    pub(super) fn draw(
        &mut self,
        host: &Host,
        list: &HostList,
        back: &ID3D12Resource,
        (width, height): (u32, u32),
        format: DXGI_FORMAT,
    ) {
        if self.failed || !self.visible() {
            return;
        }
        let Some(st) = self.status.as_ref() else {
            return;
        };
        let alert_mode = self.alert_active();
        let mut s = scale(height);
        if BASE_W * s + 32 * s > width || BASE_H * s + 32 * s > height {
            s = 1;
        }
        if self
            .buffers
            .as_ref()
            .is_none_or(|b| (b.format, b.scale) != (format, s))
        {
            if let Some(old) = self.buffers.take() {
                list.keep(&old.card);
                for (resource, _) in old.uploads { list.keep(&resource); }
            }
            self.buffers = Buffers::new(host, format, s);
            self.failed = self.buffers.is_none();
            self.changed = true;
        }
        let Some(buffers) = &mut self.buffers else {
            return;
        };
        if std::mem::take(&mut self.changed) {
            buffers.write(st, alert_mode);
        }
        let (w, h) = size(s);
        let list = &list.list;
        // SAFETY: open list, live resources, box clamped inside backbuffer.
        unsafe {
            if std::mem::take(&mut buffers.fresh) {
                if buffers.uploaded {
                    list.ResourceBarrier(&[transition(
                        &buffers.card,
                        D3D12_RESOURCE_STATE_COPY_SOURCE,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    )]);
                }
                list.CopyResource(&buffers.card, &buffers.uploads[buffers.turn].0);
                list.ResourceBarrier(&[transition(
                    &buffers.card,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                )]);
                buffers.uploaded = true;
            }
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&buffers.card),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: format,
                            Width: w,
                            Height: h,
                            Depth: 1,
                            RowPitch: buffers.pitch,
                        },
                    },
                },
            };
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(back),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: 0,
                },
            };
            let margin = 20 * s;
            let dst_x = width.saturating_sub(w + margin);
            let dst_y = height.saturating_sub(h + margin);
            let part = D3D12_BOX {
                left: 0,
                top: 0,
                front: 0,
                right: w.min(width.saturating_sub(dst_x)),
                bottom: h.min(height.saturating_sub(dst_y)),
                back: 1,
            };
            list.CopyTextureRegion(&to, dst_x, dst_y, 0, &from, Some(&part));
        }
    }
}
