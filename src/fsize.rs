//! Folder sizes for the Tab preview, calculated in the background.
//!
//! Walking a folder can take a long time, so the UI thread never does it. The
//! preview asks for the size of the selected folder, shows "calculating…"
//! until the answer arrives through `WM_APP_SIZE`, and then shows the size.
//! Answers are cached while the window is open. The walk stops at a time and
//! entry limit; a folder bigger than that shows its size with a `+`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

/// Posted to the UI window when a folder size is ready. `lParam` is a
/// `Box<SizeMsg>` pointer.
pub const WM_APP_SIZE: u32 = 0x8000 + 17;

/// Walk limits: after this many entries or milliseconds the answer is marked
/// as a lower bound (`capped`) so the UI is never blocked for long.
const MAX_ENTRIES: usize = 250_000;
const MAX_TIME_MS: u64 = 1500;
const MAX_DIRS: usize = 8192;

/// Size of one folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FolderSize {
    pub bytes: u64,
    /// True when the walk stopped at a limit before it saw every entry.
    pub capped: bool,
}

/// One finished size answer. The size itself is already in the cache; the
/// message only says which folder is ready.
pub struct SizeMsg {
    pub key: String,
}

#[derive(Default)]
struct State {
    results: HashMap<String, Option<FolderSize>>,
    pending: HashSet<String>,
    queue: VecDeque<String>,
}

fn state() -> &'static (Mutex<State>, Condvar) {
    static S: OnceLock<(Mutex<State>, Condvar)> = OnceLock::new();
    S.get_or_init(|| (Mutex::new(State::default()), Condvar::new()))
}

static UI_HWND: AtomicIsize = AtomicIsize::new(0);
static STARTED: std::sync::Once = std::sync::Once::new();

/// Remembers the UI window that receives `WM_APP_SIZE`.
pub fn set_hwnd(hwnd: HWND) {
    UI_HWND.store(hwnd as isize, Ordering::SeqCst);
}

fn key_of(path: &str) -> String {
    path.to_lowercase()
}

/// Cached size of a folder, if it was already calculated.
pub fn cached(path: &str) -> Option<FolderSize> {
    let key = key_of(path);
    let (lock, _) = state();
    let st = lock.lock().unwrap_or_else(|e| e.into_inner());
    st.results.get(&key).copied().flatten()
}

/// True when an answer (or a "not a folder" answer) is already cached.
pub fn known(path: &str) -> bool {
    let key = key_of(path);
    let (lock, _) = state();
    let st = lock.lock().unwrap_or_else(|e| e.into_inner());
    st.results.contains_key(&key)
}

/// Asks the background worker for the size of `path`. Does nothing when the
/// size is cached or already being calculated.
pub fn request(path: &str) {
    let key = key_of(path);
    {
        let (lock, _) = state();
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        if st.results.contains_key(&key) || st.pending.contains(&key) {
            return;
        }
        st.pending.insert(key.clone());
        st.queue.push_back(key);
    }
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("fsize".to_string())
            .stack_size(512 * 1024)
            .spawn(worker_loop);
    });
    let (_, cv) = state();
    cv.notify_one();
}

/// Drops cached sizes (window hides). Answers still in flight are kept when
/// they arrive; they are small.
pub fn clear() {
    let (lock, _) = state();
    let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
    st.results.clear();
    st.pending.clear();
}

fn worker_loop() {
    let (lock, cv) = state();
    loop {
        let key = {
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(k) = st.queue.pop_front() {
                    break k;
                }
                st = cv.wait(st).unwrap_or_else(|e| e.into_inner());
            }
        };
        let res = folder_size(Path::new(&key));
        {
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            st.pending.remove(&key);
            st.results.insert(key.clone(), res);
        }
        let msg = Box::into_raw(Box::new(SizeMsg { key }));
        let hwnd = UI_HWND.load(Ordering::SeqCst);
        if hwnd == 0 || unsafe { PostMessageW(hwnd as HWND, WM_APP_SIZE, 0, msg as isize) } == 0 {
            unsafe {
                drop(Box::from_raw(msg));
            }
        }
    }
}

/// True for a junction or other reparse point folder: it is skipped so a
/// loop (or a second link to the same files) cannot make the walk endless.
#[cfg(windows)]
fn is_reparse_point(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    std::fs::symlink_metadata(path)
        .map(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
        .unwrap_or(false)
}

/// Adds up the sizes of all files under `root`.
fn folder_size(root: &Path) -> Option<FolderSize> {
    let md = std::fs::symlink_metadata(root).ok()?;
    if !md.is_dir() {
        return None;
    }
    let start = Instant::now();
    let limit = Duration::from_millis(MAX_TIME_MS);
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    let mut total: u64 = 0;
    let mut entries = 0usize;
    let mut capped = false;
    'walk: while let Some(dir) = stack.pop() {
        if stack.len() >= MAX_DIRS {
            capped = true;
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd {
            if entries >= MAX_ENTRIES || start.elapsed() >= limit {
                capped = true;
                break 'walk;
            }
            entries += 1;
            let Ok(entry) = entry else {
                continue;
            };
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if !is_reparse_point(&entry.path()) {
                    stack.push(entry.path());
                }
            } else if ft.is_file() {
                if let Ok(md) = entry.metadata() {
                    total = total.saturating_add(md.len());
                }
            }
        }
    }
    Some(FolderSize { bytes: total, capped })
}
