//! Native UI layout independent of scene resolution, retail 1.0.2.1.
//! Adapted from Remorc-e / Remorce, VIctory-NVIDIA PR541 (GPL-3.0-or-later):
//! https://github.com/trustno1-coder/VIctory-NVIDIA/pull/541
//! The title's own legacy UI mode scales its authored 4K layout to the
//! actual output. It does not switch the console profile or render the
//! scene at 4K. The extra UI surfaces need a correctly sized tiled pool.

use super::{Site, write};
use crate::frame_rate::Patched;
use victory_formats::texture::{Dimension, Swizzle, Texture, TextureDesc};

const COPY: Site = Site {
    at: 0x1d70b98,
    what: "native UI settings copy",
    bytes: &[0xc5,0xfc,0x11,0x86,0x38,0x06,0,0,0xc5,0xf8,0x77],
};
const CAVE: Site = Site {
    at: 0x55ff285,
    what: "native UI settings trampoline",
    bytes: &[0xcc; 59],
};
const POOL: Site = Site {
    at: 0x247ad4a,
    what: "native UI surface pool",
    bytes: &[0xb9,0,0,0,4],
};

fn surface_bytes(width: u32, height: u32) -> Option<u64> {
    let desc = TextureDesc { dimension: Dimension::Tex2d, width, height,
        depth_or_array: 1, mips: 1, format: 28, samples: 1,
        swizzle: Swizzle::SW_64KB_D_X };
    Some(Texture::new(&desc).ok()?.size.next_multiple_of(64 << 10))
}

fn pool_bytes(width: u32, height: u32) -> Option<u32> {
    let bytes = 2 * surface_bytes(3840,2160)? + 2 * surface_bytes(width,height)?;
    u32::try_from(bytes.next_multiple_of(2 << 20)).ok()
}

fn relative(from_end: usize, target: usize) -> [u8;4] {
    i32::try_from(target as i64 - from_end as i64).expect("nearby retail image sites").to_le_bytes()
}

fn code(width: u32, height: u32) -> Vec<u8> {
    let mut c = Vec::with_capacity(CAVE.bytes.len());
    // Replay the displaced 32-byte settings store, then preserve the
    // title's own UI flag/layout/output contract on every settings copy.
    c.extend([0xc5,0xfe,0x7f,0x86,0x38,0x06,0,0]);
    c.extend([0xc6,0x86,0x38,0x06,0,0,1]);
    for (offset,w,h) in [(0x3cu8,3840u32,2160u32),(0x54,width,height)] {
        c.extend([0x48,0xb8]);
        c.extend(w.to_le_bytes());c.extend(h.to_le_bytes());
        c.extend([0x48,0x89,0x86,offset,0x06,0,0]);
    }
    c.extend([0xc5,0xf8,0x77,0xe9]);
    c.extend(relative(CAVE.at+c.len()+4,COPY.at+COPY.bytes.len()));
    assert!(c.len() <= CAVE.bytes.len());
    c
}

/// Only called before any title thread starts. Verify every site before
/// writing any of them; publish the entry jump last.
pub(super) unsafe fn apply(base: usize, size: usize, width: u32, height: u32) -> Patched {
    for site in [&COPY,&CAVE,&POOL] {
        if site.at.checked_add(site.bytes.len()).is_none_or(|end| end > size) {
            return Patched::Failed("native UI site outside image");
        }
        // SAFETY: mapped image and extent checked above.
        let bytes = unsafe { std::slice::from_raw_parts((base+site.at) as *const u8,site.bytes.len()) };
        if bytes != site.bytes { return Patched::Differs; }
    }
    let Some(bytes) = pool_bytes(width,height) else { return Patched::Failed("unsupported UI pool layout"); };
    let mut pool = vec![0xb9];pool.extend(bytes.to_le_bytes());
    let mut jump = vec![0x90;COPY.bytes.len()];jump[0]=0xe9;
    jump[1..5].copy_from_slice(&relative(COPY.at+5,CAVE.at));
    for (site,replacement) in [(&CAVE,code(width,height)),(&POOL,pool),(&COPY,jump)] {
        // SAFETY: preflight verified all sites in the mapped, idle image.
        match unsafe { write(base,size,site,&replacement) } {
            Patched::Done => (),
            result => return result,
        }
    }
    Patched::Done
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pool_holds_authored_ui_and_output_surfaces() {
        assert_eq!(pool_bytes(1920,1080),Some(0x5200000));
        assert_eq!(pool_bytes(2560,1440),Some(0x5e00000));
    }
    #[test]
    fn trampoline_returns_after_the_whole_displaced_instruction_sequence() {
        for (w,h) in [(1280,720),(1920,1080),(2560,1440)] {
            let c=code(w,h);assert!(c.len()<=CAVE.bytes.len());
            assert_eq!(&c[..8], &[0xc5,0xfe,0x7f,0x86,0x38,0x06,0,0]);
            assert_eq!(&c[17..25], &[3840u32.to_le_bytes(),2160u32.to_le_bytes()].concat());
            assert_eq!(&c[34..42], &[w.to_le_bytes(),h.to_le_bytes()].concat());
            let jump=i32::from_le_bytes(c[c.len()-4..].try_into().unwrap());
            assert_eq!((CAVE.at+c.len()) as i64+i64::from(jump),(COPY.at+COPY.bytes.len()) as i64);
            assert_eq!(&c[c.len()-8..c.len()-5], &[0xc5,0xf8,0x77]);
        }
    }
}
