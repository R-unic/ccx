//! The status tray icons: the app icon with an orange (waiting), blue (working) or grey (queue paused) dot in its lower right corner, drawn at runtime
//! so no second icon resource has to be kept in step with the first.

use windows_sys::Win32::Graphics::Gdi::{CreateBitmap, CreateDIBSection, DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS};
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, GetIconInfo, HICON, ICONINFO};

/// Opaque orange (a session waits for the user), as a 0xAARRGGBB pixel.
pub(crate) const DOT: u32 = 0xFFFF_8C00;
/// Blue: sessions are working.
pub(crate) const WORKING: u32 = 0xFF3B_82F6;
/// Grey: a queue is paused.
pub(crate) const PAUSED: u32 = 0xFF9C_A3AF;

/// Paint the dot (a little over half the icon wide, so it reads at 16 px) into top-down 32-bit pixels.
fn paint_dot(pixels: &mut [u32], w: usize, h: usize, color: u32) {
    let r = (w.min(h) as f32 * 0.3).max(1.0);
    let (cx, cy) = (w as f32 - r, h as f32 - r);
    for (i, p) in pixels.iter_mut().enumerate().take(w * h) {
        let (dx, dy) = ((i % w) as f32 + 0.5 - cx, (i / w) as f32 + 0.5 - cy);
        if dx * dx + dy * dy <= r * r {
            *p = color;
        }
    }
}

/// A new icon (the caller destroys it) that is `icon` plus the dot, or null if any GDI step fails.
pub(crate) unsafe fn badged(icon: HICON, color: u32) -> HICON {
    let mut info: ICONINFO = std::mem::zeroed();
    if GetIconInfo(icon, &mut info) == 0 {
        return std::ptr::null_mut();
    }
    let result = draw(&info, color);
    // GetIconInfo hands out copies of both bitmaps.
    DeleteObject(info.hbmColor);
    DeleteObject(info.hbmMask);
    result
}

unsafe fn draw(info: &ICONINFO, color_dot: u32) -> HICON {
    let null = std::ptr::null_mut();
    let mut bm: BITMAP = std::mem::zeroed();
    if info.hbmColor.is_null() || GetObjectW(info.hbmColor, std::mem::size_of::<BITMAP>() as i32, &mut bm as *mut _ as *mut _) == 0 {
        return null;
    }
    let (w, h) = (bm.bmWidth, bm.bmHeight);
    if w <= 0 || h <= 0 {
        return null;
    }
    let mut header: BITMAPINFO = std::mem::zeroed();
    header.bmiHeader = BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB, ..std::mem::zeroed() };
    let dc = GetDC(null);
    let mut bits: *mut core::ffi::c_void = null;
    let color = CreateDIBSection(dc, &header, DIB_RGB_COLORS, &mut bits, null, 0);
    let copied = !color.is_null() && !bits.is_null() && GetDIBits(dc, info.hbmColor, 0, h as u32, bits, &mut header, DIB_RGB_COLORS) != 0;
    ReleaseDC(null, dc);
    let mut out = null;
    if copied {
        let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize);
        // An icon without an alpha channel relies on its mask; make it opaque where it has colour, so the dot's alpha
        // does not turn the rest invisible.
        if pixels.iter().all(|p| p >> 24 == 0) {
            pixels.iter_mut().filter(|p| **p != 0).for_each(|p| *p |= 0xFF00_0000);
        }
        paint_dot(pixels, w as usize, h as usize, color_dot);
        // An all-zero mask: the 32-bit colour bitmap's alpha decides what shows.
        let zeros = vec![0u8; ((w as usize + 15) / 16) * 2 * h as usize];
        let mask = CreateBitmap(w, h, 1, 1, zeros.as_ptr() as *const _);
        let new = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        out = CreateIconIndirect(&new);
        DeleteObject(mask);
    }
    if !color.is_null() {
        DeleteObject(color);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, LoadIconW, IDI_APPLICATION};

    #[test]
    fn dot_sits_in_the_lower_right() {
        let mut p = vec![0u32; 16 * 16];
        paint_dot(&mut p, 16, 16, DOT);
        assert_eq!(p[11 * 16 + 11], DOT);
        assert_eq!(p[0], 0);
        assert_eq!(p[15], 0);
        assert_eq!(p[15 * 16], 0);
    }

    #[test]
    fn badges_a_real_icon() {
        unsafe {
            let icon = badged(LoadIconW(std::ptr::null_mut(), IDI_APPLICATION), WORKING);
            assert!(!icon.is_null());
            DestroyIcon(icon);
        }
    }
}
