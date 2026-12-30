//! System file icons (the real Windows shell icons) for result rows and the
//! preview pane, cached per extension/path. Icons come from the shell's
//! extra-large (48 px) image list so rows (32 px) and the preview (72 px)
//! stay sharp. The cache is cleared when the window hides, so idle memory
//! stays low.

use crate::util::wide;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use windows_sys::core::GUID;
use windows_sys::Win32::Graphics::GdiPlus::*;
use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows_sys::Win32::UI::Shell::{
    SHGetFileInfoW, SHGetImageList, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_SYSICONINDEX,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, HICON};

struct IconEntry {
    bmp: *mut GpBitmap,
    w: u32,
    h: u32,
}

thread_local! {
    static ICONS: RefCell<HashMap<String, Option<IconEntry>>> = RefCell::new(HashMap::new());
}

/// Cache key: folders and plain extensions share one icon; programs and
/// shortcuts (which mostly have their own icon) are keyed by full path.
pub fn key_for(path: &str, name: &str, is_dir: bool) -> String {
    if is_dir {
        return "dir".to_string();
    }
    let ext = match name.rsplit_once('.') {
        Some((_, e)) => e.to_ascii_lowercase(),
        None => String::new(),
    };
    match ext.as_str() {
        "exe" | "lnk" | "ico" | "url" | "appref-ms" | "msi" => format!("p:{}", path.to_lowercase()),
        "" => format!("x:{}", path.to_lowercase()),
        _ => format!("e:{ext}"),
    }
}

/// IImageList vtable (commoncontrols.h): IUnknown, seven image-list methods,
/// then `GetIcon` at slot 10. Only `GetIcon` and `Release` are called.
#[repr(C)]
struct IImageListVtbl {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    add: usize,
    replace_icon: usize,
    set_overlay_image: usize,
    replace: usize,
    add_masked: usize,
    draw: usize,
    remove: usize,
    get_icon: unsafe extern "system" fn(*mut c_void, i32, u32, *mut HICON) -> i32,
}

/// {46EB5926-582E-4017-9FDF-E8998DAA0950}, IID_IImageList.
const IID_IIMAGELIST: GUID = GUID {
    data1: 0x46EB_5926,
    data2: 0x582E,
    data3: 0x4017,
    data4: [0x9F, 0xDF, 0xE8, 0x99, 0x8D, 0xAA, 0x09, 0x50],
};
/// SHIL_EXTRALARGE: the 48 x 48 system image list.
const SHIL_EXTRALARGE: i32 = 2;
/// ILD_TRANSPARENT: keep the icon's alpha channel.
const ILD_TRANSPARENT: u32 = 1;

/// Returns the 48 px shell icon for a system image-list index, or a null
/// handle when the shell image list is not available.
unsafe fn shell_icon_48(index: i32) -> HICON {
    let mut list: *mut c_void = std::ptr::null_mut();
    if SHGetImageList(SHIL_EXTRALARGE, &IID_IIMAGELIST, &mut list) != 0 || list.is_null() {
        return std::ptr::null_mut();
    }
    let vtbl = *(list as *mut *const IImageListVtbl);
    let mut hicon: HICON = std::ptr::null_mut();
    if !vtbl.is_null() {
        let v = &*vtbl;
        if (v.get_icon)(list, index, ILD_TRANSPARENT, &mut hicon) != 0 {
            hicon = std::ptr::null_mut();
        }
    }
    if !vtbl.is_null() {
        ((*vtbl).release)(list);
    }
    hicon
}

unsafe fn hicon_to_entry(hicon: HICON) -> Option<IconEntry> {
    if hicon.is_null() {
        return None;
    }
    let mut bmp: *mut GpBitmap = std::ptr::null_mut();
    let st = GdipCreateBitmapFromHICON(hicon, &mut bmp);
    DestroyIcon(hicon);
    if st != 0 || bmp.is_null() {
        return None;
    }
    let (mut w, mut h) = (0u32, 0u32);
    GdipGetImageWidth(bmp as *mut GpImage, &mut w);
    GdipGetImageHeight(bmp as *mut GpImage, &mut h);
    if w == 0 || h == 0 {
        GdipDisposeImage(bmp as *mut GpImage);
        return None;
    }
    Some(IconEntry { bmp, w, h })
}

unsafe fn build(path: &str, is_dir: bool) -> Option<IconEntry> {
    let wpath = wide(path);
    let attrs = if is_dir { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_NORMAL };
    let shfi_size = std::mem::size_of::<SHFILEINFOW>() as u32;
    // First choice: the extra-large (48 px) icon from the system image list.
    let mut shfi: SHFILEINFOW = std::mem::zeroed();
    let sys = SHGetFileInfoW(wpath.as_ptr(), attrs, &mut shfi, shfi_size, SHGFI_SYSICONINDEX);
    if sys != 0 {
        let hicon = shell_icon_48(shfi.iIcon);
        if let Some(entry) = hicon_to_entry(hicon) {
            return Some(entry);
        }
    }
    // Fallback: the classic large (32 px) icon.
    let mut shfi: SHFILEINFOW = std::mem::zeroed();
    let r = SHGetFileInfoW(
        wpath.as_ptr(),
        attrs,
        &mut shfi,
        shfi_size,
        SHGFI_ICON | SHGFI_LARGEICON,
    );
    if r == 0 || shfi.hIcon.is_null() {
        return None;
    }
    hicon_to_entry(shfi.hIcon)
}

fn dispose_entry(entry: Option<IconEntry>) {
    if let Some(e) = entry {
        if !e.bmp.is_null() {
            unsafe {
                GdipDisposeImage(e.bmp as *mut GpImage);
            }
        }
    }
}

fn dispose_all(map: &mut HashMap<String, Option<IconEntry>>) {
    for (_, entry) in map.drain() {
        dispose_entry(entry);
    }
}

/// Returns the cached shell icon bitmap for `key`, loading it from the file
/// at `path` on first use. The returned pointer stays valid until
/// `clear()` is called (the window hides).
pub fn get(key: &str, path: &str, is_dir: bool) -> Option<(*mut c_void, u32, u32)> {
    ICONS.with(|cell| {
        let mut map = cell.borrow_mut();
        if let Some(entry) = map.get(key) {
            return entry.as_ref().map(|e| (e.bmp as *mut c_void, e.w, e.h));
        }
        // Bounded icon cache: drop half at a time instead of clearing
        // everything while scrolling.
        if map.len() >= 128 {
            let drop_keys: Vec<String> = map.keys().take(64).cloned().collect();
            for k in drop_keys {
                if let Some(entry) = map.remove(&k) {
                    dispose_entry(entry);
                }
            }
        }
        let built = unsafe { build(path, is_dir) };
        let res = built.as_ref().map(|e| (e.bmp as *mut c_void, e.w, e.h));
        map.insert(key.to_string(), built);
        res
    })
}

/// Disposes every cached shell icon.
pub fn clear() {
    ICONS.with(|cell| {
        let mut map = cell.borrow_mut();
        dispose_all(&mut map);
    });
}
