//! The small sign on the screen that shows whether the microphone is live.
//!
//! A plain Windows window of about 44 by 44 pixels, drawn once per change. It exists only while
//! it shows something, never takes clicks or focus, and needs no browser, so it costs almost no
//! memory. All functions must run on the main thread.

use std::cell::RefCell;
use std::ptr::{null, null_mut};

use voiceclear_engine::settings::Corner;
use windows_sys::Win32::Foundation::{HWND, POINT, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SetWindowPos, ShowWindow, SystemParametersInfoW,
    UpdateLayeredWindow, HWND_TOPMOST, SPI_GETWORKAREA, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_SHOWNOACTIVATE,
    ULW_ALPHA, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sign {
    Muted,
    /// Push-to-talk is on and the key is not held.
    Waiting,
    Live,
}

type Shown = (Sign, Corner, i32, (i32, i32));

thread_local! {
    static WINDOW: RefCell<Option<(HWND, Shown)>> = const { RefCell::new(None) };
}

/// Shows, changes or removes the sign.
pub fn show(want: Option<(Sign, Corner)>) {
    WINDOW.with_borrow_mut(|window| {
        let Some((sign, corner)) = want else {
            if let Some((hwnd, _)) = window.take() {
                unsafe { DestroyWindow(hwnd) };
            }
            return;
        };
        let size = 44 * unsafe { GetDpiForSystem() } as i32 / 96;
        let shown = (sign, corner, size, place(corner, size));
        let hwnd = match window {
            // Another window may have moved above it since.
            Some((hwnd, now)) if *now == shown => {
                unsafe { SetWindowPos(*hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) };
                return;
            }
            Some((hwnd, _)) => *hwnd,
            None => create(),
        };
        if hwnd.is_null() {
            log::warn!("could not create the mute sign");
            return;
        }
        *window = Some((hwnd, shown));
        paint(hwnd, &draw(sign, size as usize), size, shown.3);
        unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    });
}

fn place(corner: Corner, size: i32) -> (i32, i32) {
    let mut area = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut area).cast(), 0) };
    let gap = size * 3 / 8;
    let (left, right) = (area.left + gap, area.right - gap - size);
    let (top, bottom) = (area.top + gap, area.bottom - gap - size);
    match corner {
        Corner::TopLeft => (left, top),
        Corner::TopRight => (right, top),
        Corner::BottomLeft => (left, bottom),
        Corner::BottomRight => (right, bottom),
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn create() -> HWND {
    let name = wide("VoiceClearSign");
    unsafe {
        let instance = GetModuleHandleW(null());
        let class = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(DefWindowProcW),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: name.as_ptr(),
        };
        // Fails harmlessly when the class is already there from last time.
        RegisterClassW(&class);
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            name.as_ptr(),
            wide("VoiceClear microphone sign").as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null(),
        )
    }
}

fn paint(hwnd: HWND, pixels: &[u32], size: i32, at: (i32, i32)) {
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            // Negative: the first row is the top one.
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let mut bits = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if !bitmap.is_null() && !bits.is_null() {
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast(), pixels.len());
            let before = SelectObject(dc, bitmap);
            let (to, from) = (POINT { x: at.0, y: at.1 }, POINT { x: 0, y: 0 });
            let extent = SIZE { cx: size, cy: size };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            UpdateLayeredWindow(hwnd, null_mut(), &to, &extent, dc, &from, 0, &blend, ULW_ALPHA);
            SelectObject(dc, before);
            DeleteObject(bitmap);
        }
        DeleteDC(dc);
    }
}

/// Distance from a point to the line between two others.
pub fn line(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (px, py, bx, by) = (p.0 - a.0, p.1 - a.1, b.0 - a.0, b.1 - a.1);
    let t = ((px * bx + py * by) / (bx * bx + by * by)).clamp(0.0, 1.0);
    (px - bx * t).hypot(py - by * t)
}

/// A microphone in a circle, crossed out unless it is live. Pixels are premultiplied BGRA.
fn draw(sign: Sign, size: usize) -> Vec<u32> {
    // Muted is a filled red disc and live an outlined dark one, so colour is not the only sign.
    let (disc, ink, solid) = match sign {
        Sign::Muted => ([240.0, 112.0, 95.0], [42.0, 11.0, 7.0], 1.0),
        Sign::Waiting => ([21.0, 24.0, 27.0], [154.0, 165.0, 174.0], 0.92),
        Sign::Live => ([21.0, 24.0, 27.0], [111.0, 214.0, 178.0], 0.92),
    };
    let scale = size as f32 / 24.0;
    let cover = |distance: f32| (0.5 - distance * scale).clamp(0.0, 1.0);
    let mut out = Vec::with_capacity(size * size);
    for y in 0..size {
        for x in 0..size {
            let p = ((x as f32 + 0.5) / scale, (y as f32 + 0.5) / scale);
            let from_middle = (p.0 - 12.0).hypot(p.1 - 12.0);
            let inside = cover(from_middle - 11.6);
            // The microphone: capsule, cradle, stem and foot.
            let capsule = line(p, (12.0, 7.6), (12.0, 11.0)) - 2.1;
            let around = (p.0 - 12.0).hypot(p.1 - 11.2);
            let cradle = if p.1 > 11.2 { (around - 4.2).abs() - 0.65 } else { line(p, (7.8, 11.2), (7.8, 11.2)).min(line(p, (16.2, 11.2), (16.2, 11.2))) - 0.65 };
            let stem = line(p, (12.0, 15.4), (12.0, 17.6)) - 0.65;
            let foot = line(p, (9.8, 17.8), (14.2, 17.8)) - 0.65;
            let mut mark = cover(capsule.min(cradle).min(stem).min(foot));
            if sign != Sign::Live {
                let slash = line(p, (6.4, 6.2), (17.6, 17.8));
                mark = (mark * (1.0 - cover(slash - 1.7))).max(cover(slash - 0.7));
            } else {
                mark = mark.max(cover((from_middle - 11.0).abs() - 0.5));
            }
            let alpha = inside * (solid + (1.0 - solid) * mark);
            let channel = |i: usize| ((disc[i] + (ink[i] - disc[i]) * mark) * alpha).round() as u32;
            out.push(((alpha * 255.0).round() as u32) << 24 | channel(0) << 16 | channel(1) << 8 | channel(2));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_are_valid_pictures_and_differ() {
        for size in [44, 55, 88] {
            let all = [Sign::Muted, Sign::Waiting, Sign::Live].map(|s| draw(s, size));
            for p in &all {
                assert_eq!(p.len(), size * size);
                assert_eq!(p[0], 0, "corners are see-through");
                // Premultiplied colours can never exceed their alpha.
                assert!(p.iter().all(|v| (0..3).all(|c| (v >> (8 * c)) & 255 <= v >> 24)));
            }
            assert!(all[0] != all[1] && all[1] != all[2]);
        }
    }
}
