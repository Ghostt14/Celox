//! Image thumbnails for result rows and the preview pane, decoded with GDI+
//! (already linked for drawing, so no extra image decoders or libraries are
//! needed).
//!
//! Decoding a photo is slow, so the UI thread never decodes an image. It asks
//! a small pool of background decoder threads for a small row thumbnail
//! (at most 128 px) or a preview thumbnail (at most 1280 x 960 px). A preview
//! decode makes both sizes from one decoded image. Finished thumbnails come
//! back through `WM_APP_THUMB` and live in two small caches on the UI thread.
//! The preview requests nearby results ahead of time, so moving through a
//! list of images with the Tab pane open shows each one at once.

use crate::util::wide;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Condvar, Mutex, Once, OnceLock};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::GdiPlus::*;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

/// Posted to the UI window when one thumbnail job is done. `lParam` is a
/// `Box<ThumbDone>` pointer.
pub const WM_APP_THUMB: u32 = 0x8000 + 16;

/// Largest row thumbnail side (px).
const ROW_MAX: u32 = 128;
/// Largest preview thumbnail width and height (px).
const PREVIEW_MAX_W: u32 = 1280;
const PREVIEW_MAX_H: u32 = 960;
/// Images larger than this are skipped so decoding never stalls on them.
const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;
/// Cached row thumbnails (128 x 128 px is about 64 KB decoded).
const ROW_CACHE_MAX: usize = 128;
/// Cached preview thumbnails (about 5 MB each at most).
const PREVIEW_CACHE_MAX: usize = 10;
/// Decoder threads.
const WORKERS: usize = 2;

/// A decoded thumbnail bitmap. Freed on drop.
pub struct Thumb {
    pub bmp: *mut GpBitmap,
    /// Pixel size of the thumbnail bitmap.
    pub w: u32,
    pub h: u32,
    /// Pixel size of the original image (same for every thumbnail of it).
    pub orig_w: u32,
    pub orig_h: u32,
    /// Horizontal resolution of the original image in DPI (0 when unknown).
    pub dpi: u32,
}

// The thumbnail is created on a decoder thread and then owned only by the UI
// thread, which draws it and drops it, so moving it between threads is safe.
unsafe impl Send for Thumb {}

impl Drop for Thumb {
    fn drop(&mut self) {
        if !self.bmp.is_null() {
            unsafe {
                GdipDisposeImage(self.bmp as *mut GpImage);
            }
            self.bmp = std::ptr::null_mut();
        }
    }
}

/// Result of one decoder job.
pub struct ThumbDone {
    pub key: String,
    pub row: Option<Thumb>,
    pub preview: Option<Thumb>,
    pub preview_requested: bool,
}

enum Job {
    Row(String),
    Preview(String),
}

struct Queue {
    jobs: VecDeque<Job>,
}

fn queue() -> &'static (Mutex<Queue>, Condvar) {
    static Q: OnceLock<(Mutex<Queue>, Condvar)> = OnceLock::new();
    Q.get_or_init(|| (Mutex::new(Queue { jobs: VecDeque::new() }), Condvar::new()))
}

static UI_HWND: AtomicIsize = AtomicIsize::new(0);
static WORKERS_STARTED: AtomicBool = AtomicBool::new(false);
static GDI_START: Once = Once::new();

/// Remembers the UI window that receives `WM_APP_THUMB`.
pub fn set_hwnd(hwnd: HWND) {
    UI_HWND.store(hwnd as isize, Ordering::SeqCst);
}

// ---------------------------------------------------------------------------
// Decoder threads (no UI state, no GDI+ globals from `gfx`)

/// Starts GDI+ for the process from a decoder thread. `GdiplusStartup` may be
/// called more than once; the UI thread has its own token in `gfx`.
fn ensure_gdiplus() {
    GDI_START.call_once(|| unsafe {
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: 0,
            SuppressExternalCodecs: 0,
        };
        let mut token: usize = 0;
        let mut out: GdiplusStartupOutput = std::mem::zeroed();
        GdiplusStartup(&mut token, &input, &mut out);
    });
}

fn send_job(job: Job) {
    if !WORKERS_STARTED.swap(true, Ordering::SeqCst) {
        for i in 0..WORKERS {
            let _ = std::thread::Builder::new()
                .name(format!("thumb-{i}"))
                .stack_size(512 * 1024)
                .spawn(worker_loop);
        }
    }
    let (lock, cv) = queue();
    let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
    q.jobs.push_back(job);
    cv.notify_one();
}

fn worker_loop() {
    ensure_gdiplus();
    let (lock, cv) = queue();
    loop {
        // Preview requests go first, and the newest preview request first:
        // it belongs to the row the user looks at now.
        let job = {
            let mut q = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                let preview = q.jobs.iter().rposition(|j| matches!(j, Job::Preview(_)));
                if let Some(pos) = preview {
                    break q.jobs.remove(pos).unwrap();
                }
                if let Some(job) = q.jobs.pop_front() {
                    break job;
                }
                q = cv.wait(q).unwrap_or_else(|e| e.into_inner());
            }
        };
        let done = match job {
            Job::Row(key) => {
                let row = load_thumb(Path::new(&key), ROW_MAX, ROW_MAX);
                ThumbDone { key, row, preview: None, preview_requested: false }
            }
            Job::Preview(key) => {
                let (row, preview) = load_two(Path::new(&key));
                ThumbDone { key, row, preview, preview_requested: true }
            }
        };
        let ptr = Box::into_raw(Box::new(done));
        let hwnd = UI_HWND.load(Ordering::SeqCst);
        if hwnd == 0 || unsafe { PostMessageW(hwnd as HWND, WM_APP_THUMB, 0, ptr as isize) } == 0 {
            // No window (the app is closing): reclaim the result.
            unsafe {
                drop(Box::from_raw(ptr));
            }
        }
    }
}

/// True when the file can be decoded: it exists and is not too large.
fn usable(path: &Path) -> bool {
    match std::fs::metadata(path).ok() {
        Some(md) => md.is_file() && md.len() > 0 && md.len() <= MAX_IMAGE_BYTES,
        None => false,
    }
}

/// Scale factor so the image fits inside `max_w` x `max_h` without growing.
fn fit_scale(iw: u32, ih: u32, max_w: u32, max_h: u32) -> f32 {
    (max_w as f32 / iw as f32).min(max_h as f32 / ih as f32).min(1.0)
}

fn make_thumb(src: *mut GpBitmap, iw: u32, ih: u32, max_w: u32, max_h: u32, dpi: u32) -> Option<Thumb> {
    let scale = fit_scale(iw, ih, max_w, max_h);
    let tw = ((iw as f32 * scale).round() as u32).max(1);
    let th = ((ih as f32 * scale).round() as u32).max(1);
    let mut thumb: *mut GpImage = std::ptr::null_mut();
    let ok = unsafe { GdipGetImageThumbnail(src as *mut GpImage, tw, th, &mut thumb, 0, std::ptr::null_mut()) } == 0
        && !thumb.is_null();
    if !ok {
        return None;
    }
    let (mut rw, mut rh) = (0u32, 0u32);
    unsafe {
        GdipGetImageWidth(thumb, &mut rw);
        GdipGetImageHeight(thumb, &mut rh);
    }
    Some(Thumb {
        bmp: thumb as *mut GpBitmap,
        w: rw.max(1),
        h: rh.max(1),
        orig_w: iw,
        orig_h: ih,
        dpi,
    })
}

/// Reads the pixel size and the horizontal resolution (DPI) of a decoded
/// image. Runs on a decoder thread.
fn image_info(bmp: *mut GpBitmap) -> (u32, u32, u32) {
    let (mut iw, mut ih) = (0u32, 0u32);
    let (mut dx, mut dy) = (0f32, 0f32);
    unsafe {
        GdipGetImageWidth(bmp as *mut GpImage, &mut iw);
        GdipGetImageHeight(bmp as *mut GpImage, &mut ih);
        let _ = GdipGetImageHorizontalResolution(bmp as *mut GpImage, &mut dx);
        let _ = GdipGetImageVerticalResolution(bmp as *mut GpImage, &mut dy);
    }
    let dpi = if dx > 1.0 && dx.is_finite() {
        dx.round() as u32
    } else if dy > 1.0 && dy.is_finite() {
        dy.round() as u32
    } else {
        0
    };
    (iw, ih, dpi)
}

/// Decodes an image file once and returns a thumbnail that fits `max_w` x
/// `max_h`. Runs on a decoder thread.
fn load_thumb(path: &Path, max_w: u32, max_h: u32) -> Option<Thumb> {
    if !usable(path) {
        return None;
    }
    let w = wide(&path.to_string_lossy());
    let mut bmp: *mut GpBitmap = std::ptr::null_mut();
    if unsafe { GdipCreateBitmapFromFile(w.as_ptr(), &mut bmp) } != 0 || bmp.is_null() {
        return None;
    }
    let (iw, ih, dpi) = image_info(bmp);
    let out = if iw > 0 && ih > 0 { make_thumb(bmp, iw, ih, max_w, max_h, dpi) } else { None };
    unsafe {
        GdipDisposeImage(bmp as *mut GpImage);
    }
    out
}

/// One decode of the image gives both the row thumbnail and the larger
/// preview thumbnail. Runs on a decoder thread.
fn load_two(path: &Path) -> (Option<Thumb>, Option<Thumb>) {
    if !usable(path) {
        return (None, None);
    }
    let w = wide(&path.to_string_lossy());
    let mut bmp: *mut GpBitmap = std::ptr::null_mut();
    if unsafe { GdipCreateBitmapFromFile(w.as_ptr(), &mut bmp) } != 0 || bmp.is_null() {
        return (None, None);
    }
    let (iw, ih, dpi) = image_info(bmp);
    let (row, preview) = if iw > 0 && ih > 0 {
        (
            make_thumb(bmp, iw, ih, ROW_MAX, ROW_MAX, dpi),
            make_thumb(bmp, iw, ih, PREVIEW_MAX_W, PREVIEW_MAX_H, dpi),
        )
    } else {
        (None, None)
    };
    unsafe {
        GdipDisposeImage(bmp as *mut GpImage);
    }
    (row, preview)
}

// ---------------------------------------------------------------------------
// UI-thread caches

#[derive(Default)]
struct UiState {
    row: HashMap<String, Rc<Thumb>>,
    row_order: VecDeque<String>,
    preview: HashMap<String, Rc<Thumb>>,
    preview_order: VecDeque<String>,
    pending_row: HashSet<String>,
    pending_preview: HashSet<String>,
    failed: HashSet<String>,
}

thread_local! {
    static UI: RefCell<UiState> = RefCell::new(UiState::default());
}

fn key_of(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

fn warm_preview_locked(st: &mut UiState, key: &str) {
    if st.preview.contains_key(key) || st.failed.contains(key) || st.pending_preview.contains(key) {
        return;
    }
    st.pending_preview.insert(key.to_string());
    send_job(Job::Preview(key.to_string()));
}

fn insert_row(st: &mut UiState, key: &str, thumb: Thumb) {
    if st.row.contains_key(key) {
        return;
    }
    while st.row.len() >= ROW_CACHE_MAX {
        let Some(old) = st.row_order.pop_front() else { break };
        st.row.remove(&old);
    }
    st.row.insert(key.to_string(), Rc::new(thumb));
    st.row_order.push_back(key.to_string());
}

fn insert_preview(st: &mut UiState, key: &str, thumb: Thumb) {
    if st.preview.contains_key(key) {
        return;
    }
    while st.preview.len() >= PREVIEW_CACHE_MAX {
        let Some(old) = st.preview_order.pop_front() else { break };
        st.preview.remove(&old);
    }
    st.preview.insert(key.to_string(), Rc::new(thumb));
    st.preview_order.push_back(key.to_string());
}

/// Row thumbnail of an image file, if it is already decoded. On a miss the
/// decoder is asked for it; the call returns at once and the row shows the
/// file icon until `WM_APP_THUMB` arrives.
pub fn row_thumb(path: &Path) -> Option<Rc<Thumb>> {
    let key = key_of(path);
    UI.with(|cell| {
        let mut st = cell.borrow_mut();
        if let Some(t) = st.row.get(&key) {
            return Some(t.clone());
        }
        if !st.pending_row.contains(&key) && !st.pending_preview.contains(&key) && !st.failed.contains(&key) {
            st.pending_row.insert(key.clone());
            send_job(Job::Row(key));
        }
        None
    })
}

/// Row thumbnail already in the cache (no request).
pub fn cached_row(path: &Path) -> Option<Rc<Thumb>> {
    let key = key_of(path);
    UI.with(|cell| cell.borrow().row.get(&key).cloned())
}

/// Large preview thumbnail of an image file, if it is already decoded. On a
/// miss the decoder is asked for it (both sizes come from one decode) and the
/// call returns `None` at once.
pub fn preview_thumb(path: &Path) -> Option<Rc<Thumb>> {
    let key = key_of(path);
    UI.with(|cell| {
        let mut st = cell.borrow_mut();
        if let Some(t) = st.preview.get(&key) {
            return Some(t.clone());
        }
        warm_preview_locked(&mut st, &key);
        None
    })
}

/// Asks the decoder for a preview thumbnail ahead of time (neighbouring
/// results while the preview pane is open). Does nothing when the image is
/// cached, pending or failed.
pub fn warm_preview(path: &Path) {
    let key = key_of(path);
    UI.with(|cell| {
        let mut st = cell.borrow_mut();
        warm_preview_locked(&mut st, &key);
    });
}

/// True when the image could not be decoded (missing, too large, broken).
pub fn failed(path: &Path) -> bool {
    let key = key_of(path);
    UI.with(|cell| cell.borrow().failed.contains(&key))
}

/// Stores one finished decoder result in the caches (UI thread).
pub fn apply_done(done: ThumbDone) {
    UI.with(|cell| {
        let mut st = cell.borrow_mut();
        st.pending_row.remove(&done.key);
        if done.preview_requested {
            st.pending_preview.remove(&done.key);
            match done.preview {
                Some(t) => insert_preview(&mut st, &done.key, t),
                None => {
                    st.failed.insert(done.key.clone());
                }
            }
        }
        match done.row {
            Some(r) => insert_row(&mut st, &done.key, r),
            None => {
                if !done.preview_requested {
                    st.failed.insert(done.key);
                }
            }
        }
    });
}

/// Drops every cached thumbnail and pending marker (window hides).
pub fn clear_caches() {
    UI.with(|cell| {
        let mut st = cell.borrow_mut();
        st.row.clear();
        st.row_order.clear();
        st.preview.clear();
        st.preview_order.clear();
        st.pending_row.clear();
        st.pending_preview.clear();
        st.failed.clear();
    });
}

/// Reads the pixel size of an image file without keeping it decoded.
pub fn image_dims(path: &Path) -> Option<(u32, u32)> {
    let w = wide(&path.to_string_lossy());
    let mut bmp: *mut GpBitmap = std::ptr::null_mut();
    if unsafe { GdipCreateBitmapFromFile(w.as_ptr(), &mut bmp) } != 0 || bmp.is_null() {
        return None;
    }
    let (mut iw, mut ih) = (0u32, 0u32);
    let ok = unsafe {
        GdipGetImageWidth(bmp as *mut GpImage, &mut iw);
        GdipGetImageHeight(bmp as *mut GpImage, &mut ih);
        GdipDisposeImage(bmp as *mut GpImage);
        true
    };
    if ok && iw > 0 && ih > 0 {
        Some((iw, ih))
    } else {
        None
    }
}

