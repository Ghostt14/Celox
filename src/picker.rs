//! Screen colour picker: a small floating preview that follows the mouse.
//!
//! Left click picks the colour under the mouse and copies it as hex text to
//! the clipboard; Esc or right click cancels. The preview shows the colour
//! swatch, the hex value and the RGB value. The picker window never takes
//! focus, so the mouse stays free for the whole screen.

use crate::gfx::{self, Face, Gfx};
use crate::util::{bitmap_info, wide};
use std::ffi::c_void;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const PW: i32 = 236;
const PH: i32 = 104;

unsafe extern "system" fn picker_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            BeginPaint(hwnd, &mut ps);
            EndPaint(hwnd, &ps);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn key_down(vk: i32) -> bool {
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

/// Draws one frame of the picker into a premultiplied BGRA buffer.
unsafe fn render_frame(bits: *mut c_void, r: u8, g: u8, b: u8) {
    std::ptr::write_bytes(bits as *mut u8, 0, (PW * PH * 4) as usize);
    let Some((gx, bmp)) = Gfx::new_layer(bits, PW, PH) else {
        return;
    };
    let w = PW as f32;
    let h = PH as f32;
    let hex = format!("#{r:02X}{g:02X}{b:02X}");
    let rgb_s = format!("rgb({r}, {g}, {b})");
    let c = ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
    // Rounded dark panel with a light border.
    gx.fill_round(0.0, 0.0, w, h, 14.0, gfx::rgb(0x111113, 0.97));
    gx.stroke_round(0.5, 0.5, w - 1.0, h - 1.0, 13.5, gfx::rgb(0xFFFFFF, 0.18), 1.0);
    // Colour swatch with a light outline so dark colours stay visible.
    gx.fill_round(12.0, 12.0, 64.0, 64.0, 10.0, gfx::rgb(c, 1.0));
    gx.stroke_round(12.5, 12.5, 63.0, 63.0, 9.5, gfx::rgb(0xFFFFFF, 0.30), 1.0);
    gx.text(&hex, Face::MonoB, 15.0, gfx::rgb(0xF5F5F7, 1.0), 90.0, 14.0, 134.0, 22.0, 0, 1, false);
    gx.text(&rgb_s, Face::Mono, 10.5, gfx::rgb(0xA1A1AA, 0.95), 90.0, 38.0, 134.0, 16.0, 0, 1, false);
    gx.text("Click to copy", Face::M, 11.0, gfx::rgb(0xF5F5F7, 0.90), 90.0, 58.0, 134.0, 16.0, 0, 1, false);
    gx.text(
        "Esc or right click: cancel",
        Face::R,
        10.5,
        gfx::rgb(0x6B6B74, 1.0),
        12.0,
        82.0,
        w - 24.0,
        16.0,
        0,
        1,
        false,
    );
    drop(gx);
    gfx::free_bitmap(bmp);
}

/// Shows the picker and blocks until the user picks a colour or cancels.
/// Returns the picked `(r, g, b)`.
pub fn pick() -> Option<(u8, u8, u8)> {
    gfx::ensure_started();
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let class = wide("CeloxColorPicker");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(picker_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: std::ptr::null_mut(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_CROSS),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
            hIconSm: std::ptr::null_mut(),
        };
        RegisterClassExW(&wc);
        let title = wide("Celox color picker");
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            PW,
            PH,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return None;
        }
        let screen = GetDC(std::ptr::null_mut());
        let dc = CreateCompatibleDC(screen);
        let bmi = bitmap_info(PW, PH);
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bmp = CreateDIBSection(screen, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        ReleaseDC(std::ptr::null_mut(), screen);
        if dc.is_null() || bmp.is_null() || bits.is_null() {
            if !bmp.is_null() {
                DeleteObject(bmp);
            }
            if !dc.is_null() {
                DeleteDC(dc);
            }
            DestroyWindow(hwnd);
            return None;
        }
        let old = SelectObject(dc, bmp);
        ShowWindow(hwnd, SW_SHOWNA);

        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let mut last_xy: Option<(i32, i32)> = None;
        let mut last_color: Option<(u8, u8, u8)> = None;
        let mut armed = false;
        let mut result: Option<(u8, u8, u8)> = None;
        let mut msg: MSG = std::mem::zeroed();

        loop {
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            if last_xy != Some((pt.x, pt.y)) {
                last_xy = Some((pt.x, pt.y));
                let sdc = GetDC(std::ptr::null_mut());
                if sdc.is_null() {
                    break;
                }
                let pixel = GetPixel(sdc, pt.x, pt.y);
                ReleaseDC(std::ptr::null_mut(), sdc);
                if pixel != CLR_INVALID {
                    let r = (pixel & 0xFF) as u8;
                    let g = ((pixel >> 8) & 0xFF) as u8;
                    let b = ((pixel >> 16) & 0xFF) as u8;
                    render_frame(bits, r, g, b);
                    let mut wx = pt.x + 20;
                    let mut wy = pt.y + 20;
                    if wx + PW > vx + vw {
                        wx = pt.x - PW - 20;
                    }
                    if wy + PH > vy + vh {
                        wy = pt.y - PH - 20;
                    }
                    let dst = POINT { x: wx.max(vx), y: wy.max(vy) };
                    let size = SIZE { cx: PW, cy: PH };
                    let src = POINT { x: 0, y: 0 };
                    UpdateLayeredWindow(hwnd, std::ptr::null_mut(), &dst, &size, dc, &src, 0, &blend, ULW_ALPHA);
                    last_color = Some((r, g, b));
                }
            }
            let lb = key_down(VK_LBUTTON as i32);
            let rb = key_down(VK_RBUTTON as i32);
            let esc = key_down(VK_ESCAPE as i32);
            if !lb && !rb {
                armed = true;
            }
            if esc || (armed && rb) {
                break;
            }
            if armed && lb {
                result = last_color;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }

        SelectObject(dc, old);
        DeleteObject(bmp);
        DeleteDC(dc);
        DestroyWindow(hwnd);
        result
    }
}
