//! Small shared helpers.

use windows_sys::Win32::Graphics::Gdi::{BITMAPINFO, BITMAPINFOHEADER, RGBQUAD};
use windows_sys::Win32::System::Registry::*;

/// NUL-terminated UTF-16 for Win32 calls.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Reads a string value from the registry. `value` is `None` for the
/// default value of the key. Returns `None` when the key/value is missing.
pub fn reg_get_string(root: HKEY, subkey: &str, value: Option<&str>) -> Option<String> {
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let sub = wide(subkey);
        if RegOpenKeyExW(root, sub.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return None;
        }
        let name = value.map(wide);
        let name_ptr = match &name {
            Some(v) => v.as_ptr(),
            None => std::ptr::null(),
        };
        let mut ty: u32 = 0;
        let mut len: u32 = 0;
        let mut out: Option<String> = None;
        if RegQueryValueExW(hkey, name_ptr, std::ptr::null(), &mut ty, std::ptr::null_mut(), &mut len) == 0
            && len > 0
            && (ty == REG_SZ || ty == REG_EXPAND_SZ)
        {
            let mut buf = vec![0u16; (len as usize + 1) / 2 + 1];
            let mut len2 = (buf.len() * 2) as u32;
            if RegQueryValueExW(
                hkey,
                name_ptr,
                std::ptr::null(),
                &mut ty,
                buf.as_mut_ptr() as *mut u8,
                &mut len2,
            ) == 0
            {
                let units = (len2 as usize / 2).min(buf.len());
                let end = buf[..units].iter().position(|&c| c == 0).unwrap_or(units);
                out = Some(String::from_utf16_lossy(&buf[..end]));
            }
        }
        RegCloseKey(hkey);
        out
    }
}

/// Top-down 32 bpp BGRA bitmap description for StretchDIBits / CreateDIBSection.
pub fn bitmap_info(w: i32, h: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0,
            biSizeImage: (w.max(0) as u32) * (h.max(0) as u32) * 4,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [RGBQUAD {
            rgbBlue: 0,
            rgbGreen: 0,
            rgbRed: 0,
            rgbReserved: 0,
        }],
    }
}
