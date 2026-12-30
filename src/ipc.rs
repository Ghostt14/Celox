//! Search worker: talks to a running Everything client directly over its
//! window-message IPC, so no `Everything64.dll` download is needed.
//!
//! Protocol order follows the official Everything SDK:
//! 1. Everything window-message IPC version 1 (the SDK's path for plain
//!    name + path queries; supported by every Everything version), then
//!    version 2 (Everything 1.4.1+, also used if version 1 is refused).
//!    Everything's result arrives as a `WM_COPYDATA` message at a hidden
//!    reply window. That window lives on its own thread that only pumps
//!    messages, so a reply is taken at once and Everything is never left
//!    waiting for it.
//! 2. `es.exe` (Everything's command-line client) if it is installed.
//! 3. A built-in index of Start Menu shortcuts and apps, plus the user's
//!    folders and fixed drives. The index is built in the background while
//!    the window is open and searched in memory, so fallback results are
//!    instant and include folders. It is freed when the window hides.
//!
//! Queries ask Everything for a pool of results (the "max" in the IPC
//! message is the number of results before our own ranking), then the UI
//! ranks that pool with the user's priority order and shows the best
//! `max_results` items. Plain words are matched against names only, which
//! is quicker and lists a folder found by its literal name; queries with a
//! path separator or drive letter match the full path.
//!
//! All search work runs on a background thread with a small stack. The UI
//! thread only sends a request and receives the result through
//! `WM_APP_SEARCH`.

use crate::search::{self, FileHit};
use crate::settings::Settings;
use crate::util::wide;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Condvar, Mutex, Once, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDriveStringsW};
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Posted to the UI window when a search response is ready. `lParam` is a
/// `Box<SearchResponse>` pointer.
pub const WM_APP_SEARCH: u32 = WM_APP + 10;
/// Posted to the UI window when the bang cache was updated on disk.
pub const WM_APP_BANGS: u32 = WM_APP + 13;

/// How long Everything may take to accept a query message (ms).
const SEND_TIMEOUT_MS: u32 = 500;
/// How long we wait for the result message after it was accepted (ms).
const REPLY_TIMEOUT_MS: u64 = 450;
const VERSION_TIMEOUT_MS: u32 = 200;
const REPLY_CLASS: &str = "CeloxIpcReply";
/// Largest reply we copy (bytes).
const MAX_REPLY_BYTES: usize = 8 << 20;
/// Smallest number of results requested from Everything before ranking.
const POOL_MIN: usize = 128;
/// Largest number of results requested from Everything before ranking.
const POOL_MAX: usize = 480;
/// How long a new query waits for more typing before it goes to Everything
/// (ms). Fast typing sends one search instead of one per keystroke.
const TYPING_PAUSE_MS: u64 = 12;
/// After a failed direct query, Everything's IPC is skipped for this many
/// milliseconds so a busy or elevated Everything cannot stall typing.
const DIRECT_RETRY_MS: u64 = 15_000;
/// Same for the es.exe fallback.
const ES_RETRY_MS: u64 = 15_000;
/// Cap of the built-in fallback index.
const INDEX_MAX_ENTRIES: usize = 80_000;

/// Number of results to request from Everything for display `max` results.
/// A small pool keeps the IPC reply short, so typing stays fast: about two
/// candidates per shown result, with a little reserve for filtered hits.
fn pool_for(max: usize) -> usize {
    max.saturating_mul(2).saturating_add(64).clamp(POOL_MIN, POOL_MAX)
}

/// Everything matches names only for plain words (fewer, better matches and
/// a smaller reply); queries with a path separator or drive letter match the
/// full path.
fn search_flags_for(query: &str) -> u32 {
    if query.contains('\\') || query.contains('/') || query.contains(':') {
        search::SEARCH_MATCHPATH
    } else {
        0
    }
}

/// The reply awaited right now: its id, or 0 when nothing is awaited.
static CURRENT_ID: AtomicU32 = AtomicU32::new(0);
/// The last reply taken from Everything, with its id.
static REPLY: Mutex<Option<(u32, Vec<u8>)>> = Mutex::new(None);
static REPLY_CV: Condvar = Condvar::new();
static NEXT_ID: AtomicU32 = AtomicU32::new(1);
/// Our reply window (owned by the reply thread), as an isize (0 = none).
static REPLY_HWND: OnceLock<isize> = OnceLock::new();

static FOUND_WINDOW: AtomicIsize = AtomicIsize::new(0);

#[derive(Debug, Clone)]
pub struct BackendStatus {
    /// True when results come from Everything (directly or through es.exe).
    pub connected: bool,
    pub via_es: bool,
    /// True when Everything's notification window exists.
    pub running: bool,
    pub version: Option<(u32, u32, u32, u32)>,
}

impl BackendStatus {
    pub fn offline() -> Self {
        Self {
            connected: false,
            via_es: false,
            running: false,
            version: None,
        }
    }
}

#[derive(Debug)]
pub struct SearchRequest {
    pub gen: u64,
    pub query: String,
    pub max: usize,
    /// True when the window was hidden: free the fallback index.
    pub clear: bool,
}

#[derive(Debug)]
pub struct SearchResponse {
    pub gen: u64,
    pub hits: Vec<FileHit>,
    pub status: BackendStatus,
    /// True while the built-in index is still filling: the UI asks again.
    pub warming: bool,
}

/// Starts the background search worker. Responses are posted to `ui_hwnd`
/// as `WM_APP_SEARCH`.
pub fn spawn_worker(ui_hwnd: HWND) -> Sender<SearchRequest> {
    let (tx, rx) = mpsc::channel::<SearchRequest>();
    let hwnd = ui_hwnd as isize;
    std::thread::Builder::new()
        .name("search".into())
        .stack_size(512 * 1024)
        .spawn(move || {
            let mut worker = Worker::new(hwnd);
            while let Ok(mut req) = rx.recv() {
                // Only the newest request matters while the user types.
                while let Ok(next) = rx.try_recv() {
                    req = next;
                }
                if !req.clear && !req.query.trim().is_empty() {
                    // Short pause: keys pressed in a quick burst become one
                    // Everything query instead of several in a row.
                    let deadline = Instant::now() + Duration::from_millis(TYPING_PAUSE_MS);
                    loop {
                        let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                            break;
                        };
                        match rx.recv_timeout(left) {
                            Ok(next) => req = next,
                            Err(_) => break,
                        }
                    }
                }
                if req.clear {
                    // The window hides: free the fallback index and app list.
                    worker.clear();
                    continue;
                }
                let resp = worker.run(&req);
                let ptr = Box::into_raw(Box::new(resp));
                let ok = unsafe { PostMessageW(hwnd as HWND, WM_APP_SEARCH, 0, ptr as isize) };
                if ok == 0 {
                    // Window is gone: reclaim the box.
                    unsafe {
                        drop(Box::from_raw(ptr));
                    }
                }
            }
        })
        .expect("spawn search worker");
    tx
}

struct Worker {
    /// The UI window, for notifications (bang cache updated).
    ui_hwnd: isize,
    ipc: Option<EverythingIpc>,
    es: Option<PathBuf>,
    /// Start Menu app list, read only when Everything is unavailable.
    apps: Option<Vec<FileHit>>,
    /// Built-in index for the fallback search (only while the window is open).
    index: Option<Arc<Index>>,
    /// Direct Everything IPC and es.exe are skipped until these instants
    /// after a failure, so a busy or elevated Everything cannot stall typing.
    ipc_retry_at: Option<Instant>,
    es_retry_at: Option<Instant>,
    /// Everything window that failed the direct IPC (a new window means
    /// Everything restarted, so the direct IPC is tried again at once).
    ipc_retry_tee: Option<HWND>,
    es_out: PathBuf,
}

impl Worker {
    fn new(ui_hwnd: isize) -> Self {
        Self {
            ui_hwnd,
            ipc: None,
            es: find_es(),
            apps: None,
            index: None,
            ipc_retry_at: None,
            es_retry_at: None,
            ipc_retry_tee: None,
            es_out: Settings::es_output_path(),
        }
    }

    /// Frees everything that is only needed while the window is open.
    fn clear(&mut self) {
        self.drop_index();
        self.apps = None;
        self.ipc_retry_at = None;
        self.es_retry_at = None;
        self.ipc_retry_tee = None;
    }

    fn ensure_apps(&mut self) {
        if self.apps.is_none() {
            self.apps = Some(scan_apps());
        }
    }

    fn drop_index(&mut self) {
        if let Some(ix) = self.index.take() {
            ix.stop.store(true, Ordering::SeqCst);
        }
    }

    /// Returns the fallback index, starting its background build if needed.
    fn ensure_index(&mut self) -> Arc<Index> {
        if let Some(ix) = &self.index {
            return ix.clone();
        }
        let ix = Arc::new(Index::new());
        let bg = ix.clone();
        let spawned = std::thread::Builder::new()
            .name("index".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                let roots = index_roots();
                search::scan_index(
                    &roots,
                    FS_SKIP,
                    INDEX_MAX_ENTRIES,
                    &|| bg.stop.load(Ordering::Relaxed),
                    &mut |batch| {
                        if let Ok(mut list) = bg.entries.lock() {
                            list.extend(batch);
                        }
                    },
                );
                // The vec grew by doubling while it filled: give the unused
                // tail back so the fallback index keeps less memory.
                if let Ok(mut list) = bg.entries.lock() {
                    list.shrink_to_fit();
                }
                bg.done.store(true, Ordering::SeqCst);
            });
        if spawned.is_err() {
            ix.done.store(true, Ordering::SeqCst);
        }
        self.index = Some(ix.clone());
        ix
    }

    fn probe_status(&mut self) -> BackendStatus {
        // "Check again" and timer probes always test the direct IPC again.
        self.ipc_retry_at = None;
        self.es_retry_at = None;
        self.ipc_retry_tee = None;
        if find_everything_window().is_none() {
            self.ipc = None;
            return BackendStatus::offline();
        }
        if self.ipc.is_none() {
            self.ipc = EverythingIpc::connect();
        }
        match &self.ipc {
            Some(ipc) if ipc.version.is_some() || ipc.answered => connected_status(ipc.version),
            _ => BackendStatus { connected: false, via_es: false, running: true, version: None },
        }
    }

    fn run(&mut self, req: &SearchRequest) -> SearchResponse {
        let q = req.query.trim().to_string();
        if q.is_empty() {
            // Pick up a changed default browser or search engine while the
            // window opens, and update the bang list when the cache is old.
            crate::browser::refresh();
            crate::net::schedule_refresh(self.ui_hwnd);
            let status = self.probe_status();
            if !status.connected && !status.running {
                // Warm the built-in index while the user types the first word.
                let _ = self.ensure_index();
            }
            if !status.connected {
                self.ensure_apps();
            }
            return SearchResponse { gen: req.gen, hits: Vec::new(), status, warming: false };
        }
        let now = Instant::now();
        let tee = find_everything_window();
        let running = tee.is_some();
        let pool = pool_for(req.max);
        // Retry the direct IPC after the rest period, or at once when a new
        // Everything window appeared (Everything was restarted).
        let ipc_ready =
            self.ipc_retry_at.map(|t| now >= t).unwrap_or(true) || tee != self.ipc_retry_tee;
        if running && ipc_ready {
            if self.ipc.is_none() {
                self.ipc = EverythingIpc::connect();
            }
            let flags = search_flags_for(&q);
            let mut outcome: Option<Vec<FileHit>> = None;
            if let Some(ipc) = &mut self.ipc {
                if let Ok(mut hits) = ipc.search(&q, pool, flags) {
                    ipc.answered = true;
                    // Nothing found for the literal text? The user may have
                    // typed a similar word ("chrme") or words that only
                    // appear in the folder path ("downloads report"). Try
                    // Everything's wildcards, then a path search; both are
                    // extra work only when the plain query had no hits.
                    if !search::has_strong_match(&hits, &q) {
                        // The wildcard retry is only for one-word queries: on
                        // many words it is slow and rarely useful.
                        let single_word = !q.split_whitespace().skip(1).any(|_| true);
                        if single_word {
                            if let Some(fuzzy) = search::fuzzy_wildcard_query(&q) {
                                if fuzzy != q {
                                    if let Ok(extra) = ipc.search(&fuzzy, pool, 0) {
                                        merge_hits(&mut hits, extra);
                                    }
                                }
                            }
                        }
                        if !search::has_strong_match(&hits, &q) && flags != search::SEARCH_MATCHPATH {
                            if let Ok(extra) = ipc.search(&q, pool, search::SEARCH_MATCHPATH) {
                                merge_hits(&mut hits, extra);
                            }
                        }
                    }
                    outcome = Some(hits);
                }
            }
            if let Some(hits) = outcome {
                // Everything works: no need to keep fallback data in memory.
                self.ipc_retry_at = None;
                self.drop_index();
                self.apps = None;
                let status = connected_status(self.ipc.as_ref().and_then(|ipc| ipc.version));
                return SearchResponse { gen: req.gen, hits, status, warming: false };
            }
            // The direct query failed: do not try it on every keystroke for a
            // while (a busy or elevated Everything would stall typing).
            self.ipc = None;
            self.ipc_retry_tee = tee;
            self.ipc_retry_at = Some(now + Duration::from_millis(DIRECT_RETRY_MS));
        }
        // Second path: Everything's own command-line client, also with a
        // short rest after a failure.
        let es_ready = self.es_retry_at.map(|t| now >= t).unwrap_or(true);
        if running && es_ready {
            if let Some(es) = self.es.clone() {
                if let Some(hits) = run_es(&es, &q, pool, &self.es_out) {
                    self.es_retry_at = None;
                    return SearchResponse {
                        gen: req.gen,
                        hits,
                        status: BackendStatus { connected: true, via_es: true, running: true, version: None },
                        warming: false,
                    };
                }
                self.es_retry_at = Some(now + Duration::from_millis(ES_RETRY_MS));
            }
        }
        // Fallback: start menu apps plus the built-in index. The index keeps
        // filling in the background; the UI asks again until `warming` is false.
        let (hits, warming) = self.offline_search(&q, req.max);
        let status = if running {
            BackendStatus { connected: false, via_es: false, running: true, version: None }
        } else {
            BackendStatus::offline()
        };
        SearchResponse { gen: req.gen, hits, status, warming }
    }

    /// Fallback when Everything is not connected: Start Menu apps plus an
    /// instant in-memory search of the built-in index.
    fn offline_search(&mut self, q: &str, max: usize) -> (Vec<FileHit>, bool) {
        self.ensure_apps();
        let ix = self.ensure_index();
        let mut hits = match &self.apps {
            Some(apps) => search::search_apps(apps, q, max),
            None => Vec::new(),
        };
        let mut seen: std::collections::HashSet<String> =
            hits.iter().map(|h| h.full_path.to_lowercase()).collect();
        let index_hits = {
            let list = ix.entries.lock().unwrap_or_else(|e| e.into_inner());
            search::index_search(&list, q, max)
        };
        for h in index_hits {
            if hits.len() >= max {
                break;
            }
            if seen.insert(h.full_path.to_lowercase()) {
                hits.push(h);
            }
        }
        let warming = !ix.done.load(Ordering::SeqCst);
        (hits, warming)
    }
}

/// Adds hits from an extra query, skipping paths that are already there.
fn merge_hits(base: &mut Vec<FileHit>, extra: Vec<FileHit>) {
    if extra.is_empty() {
        return;
    }
    let mut seen: std::collections::HashSet<String> =
        base.iter().map(|h| h.full_path.to_lowercase()).collect();
    for h in extra {
        if base.len() >= 4000 {
            break;
        }
        if seen.insert(h.full_path.to_lowercase()) {
            base.push(h);
        }
    }
}

/// Built-in fallback index, filled by a background thread.
struct Index {
    entries: Mutex<Vec<search::IndexEntry>>,
    done: AtomicBool,
    stop: AtomicBool,
}

impl Index {
    fn new() -> Self {
        Self {
            entries: Mutex::new(Vec::new()),
            done: AtomicBool::new(false),
            stop: AtomicBool::new(false),
        }
    }
}

/// Folder names skipped during the fallback index walk (system and build
/// folders).
const FS_SKIP: &[&str] = &[
    "$Recycle.Bin",
    "System Volume Information",
    "Windows",
    "WinSxS",
    "Program Files",
    "Program Files (x86)",
    "ProgramData",
    "AppData",
    "Recovery",
    "PerfLogs",
    "Windows.old",
    "OneDriveTemp",
    "$WinREAgent",
    "$SysReset",
    "Config.Msi",
    "MSOCache",
    "Users",
    "node_modules",
    ".git",
];

/// Roots for the built-in index: the user profile (which holds Desktop,
/// Documents, Downloads and so on; AppData and junctions are skipped), the
/// OneDrive folder and every fixed drive.
fn index_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let p = PathBuf::from(profile);
        if p.is_dir() {
            roots.push(p);
        }
    }
    if let Some(od) = std::env::var_os("OneDrive") {
        let p = PathBuf::from(od);
        if p.is_dir() && !roots.contains(&p) {
            roots.push(p);
        }
    }
    let mut buf = [0u16; 512];
    let len = unsafe { GetLogicalDriveStringsW(buf.len() as u32 - 1, buf.as_mut_ptr()) } as usize;
    let len = len.min(buf.len());
    let mut start = 0usize;
    for i in 0..len {
        if buf[i] == 0 {
            if i > start {
                let drive = String::from_utf16_lossy(&buf[start..i]);
                let w: Vec<u16> = drive.encode_utf16().chain(std::iter::once(0)).collect();
                // DRIVE_FIXED = 3 (local disks).
                if unsafe { GetDriveTypeW(w.as_ptr()) } == 3 {
                    let p = PathBuf::from(&drive);
                    if p.is_dir() {
                        roots.push(p);
                    }
                }
            }
            start = i + 1;
        }
    }
    roots
}

fn connected_status(version: Option<(u32, u32, u32, u32)>) -> BackendStatus {
    BackendStatus { connected: true, via_es: false, running: true, version }
}

// ---------------------------------------------------------------------------
// Direct Everything IPC
// ---------------------------------------------------------------------------

unsafe extern "system" fn enum_proc(hwnd: HWND, _lp: LPARAM) -> BOOL {
    let mut buf = [0u16; 256];
    let len = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if len > 0 {
        let name = String::from_utf16_lossy(&buf[..len as usize]);
        if name.starts_with(search::IPC_WINDOW_CLASS) {
            FOUND_WINDOW.store(hwnd as isize, Ordering::SeqCst);
            return 0;
        }
    }
    1
}

/// Finds Everything's hidden notification window (the IPC endpoint).
/// Everything 1.4 uses `EVERYTHING_TASKBAR_NOTIFICATION`; 1.5 alpha appends
/// `_(1.5a)`, and named instances append their name.
fn find_everything_window() -> Option<HWND> {
    let class = wide(search::IPC_WINDOW_CLASS);
    let h = unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) };
    if !h.is_null() {
        return Some(h);
    }
    FOUND_WINDOW.store(0, Ordering::SeqCst);
    unsafe {
        EnumWindows(Some(enum_proc), 0);
    }
    let found = FOUND_WINDOW.load(Ordering::SeqCst);
    if found != 0 {
        Some(found as HWND)
    } else {
        None
    }
}

unsafe extern "system" fn reply_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_COPYDATA && lparam != 0 {
        let cds = &*(lparam as *const COPYDATASTRUCT);
        let want = CURRENT_ID.load(Ordering::SeqCst);
        let len = cds.cbData as usize;
        if want != 0 && cds.dwData == want as usize && !cds.lpData.is_null() && len <= MAX_REPLY_BYTES {
            let bytes = if len > 0 {
                std::slice::from_raw_parts(cds.lpData as *const u8, len).to_vec()
            } else {
                Vec::new()
            };
            let mut slot = REPLY.lock().unwrap_or_else(|e| e.into_inner());
            *slot = Some((want, bytes));
            REPLY_CV.notify_all();
        }
        // Always claim the message: Everything waits for an answer.
        return 1;
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn create_reply_window() -> Option<HWND> {
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let class = wide(REPLY_CLASS);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(reply_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: std::ptr::null_mut(),
            hCursor: std::ptr::null_mut(),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
            hIconSm: std::ptr::null_mut(),
        };
        RegisterClassExW(&wc);
    });
    let class = wide(REPLY_CLASS);
    let hinst = unsafe { GetModuleHandleW(std::ptr::null()) };
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        return None;
    }
    // If Celox runs elevated, allow WM_COPYDATA from a normal
    // (non-elevated) Everything process through UIPI.
    unsafe {
        ChangeWindowMessageFilterEx(hwnd, WM_COPYDATA, MSGFLT_ALLOW, std::ptr::null_mut());
    }
    Some(hwnd)
}

/// The reply window's thread: creates the message-only window and pumps its
/// messages forever. Everything's reply is taken right away, even while the
/// search worker is still inside its send call.
fn reply_hwnd() -> Option<HWND> {
    let raw = *REPLY_HWND.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<isize>();
        let spawned = std::thread::Builder::new()
            .name("everything-reply".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let hwnd = create_reply_window();
                let _ = tx.send(hwnd.map(|h| h as isize).unwrap_or(0));
                if hwnd.is_none() {
                    return;
                }
                let mut msg: MSG = unsafe { std::mem::zeroed() };
                unsafe {
                    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            });
        match spawned {
            Ok(_) => rx.recv().unwrap_or(0),
            Err(_) => 0,
        }
    });
    if raw == 0 {
        None
    } else {
        Some(raw as HWND)
    }
}

enum QueryOutcome {
    Hits(Vec<FileHit>),
    /// Everything refused the query format.
    Unsupported,
    /// Everything did not answer in time, or the reply was bad.
    Failed,
}

struct EverythingIpc {
    /// Our reply window (owned by the reply thread).
    hwnd: HWND,
    /// Everything's notification window.
    tee: HWND,
    version: Option<(u32, u32, u32, u32)>,
    /// True after at least one query was answered.
    answered: bool,
    /// True when version-2 queries are the first choice.
    use_v2: bool,
}

unsafe fn send_ipc(tee: HWND, command: u32) -> usize {
    let mut result: usize = 0;
    let ok = SendMessageTimeoutW(
        tee,
        search::EVERYTHING_WM_IPC,
        command as usize,
        0,
        SMTO_ABORTIFHUNG | SMTO_BLOCK,
        VERSION_TIMEOUT_MS,
        &mut result,
    );
    if ok == 0 {
        0
    } else {
        result
    }
}

impl EverythingIpc {
    fn connect() -> Option<Self> {
        let tee = find_everything_window()?;
        let hwnd = reply_hwnd()?;
        let version = unsafe {
            let major = send_ipc(tee, 0) as u32;
            let minor = send_ipc(tee, 1) as u32;
            let revision = send_ipc(tee, 2) as u32;
            let build = send_ipc(tee, 3) as u32;
            if major > 0 && major < 100 {
                Some((major, minor, revision, build))
            } else {
                None
            }
        };
        Some(Self { hwnd, tee, version, answered: false, use_v2: false })
    }

    fn search(&mut self, query: &str, max: usize, search_flags: u32) -> Result<Vec<FileHit>, ()> {
        if unsafe { IsWindow(self.tee) } == 0 {
            return Err(());
        }
        // Version 1 first: this is what the official SDK sends for a plain
        // name + path query, and it works with every Everything version.
        // Version 2 is tried only when version 1 was refused; a timeout is
        // not retried, so a busy Everything never costs two waits.
        let first = self.use_v2;
        match self.try_query(query, max, search_flags, first) {
            QueryOutcome::Hits(hits) => return Ok(hits),
            QueryOutcome::Failed => return Err(()),
            QueryOutcome::Unsupported => {}
        }
        let second = !first;
        match self.try_query(query, max, search_flags, second) {
            QueryOutcome::Hits(hits) => {
                self.use_v2 = second;
                Ok(hits)
            }
            _ => Err(()),
        }
    }

    fn try_query(&self, query: &str, max: usize, search_flags: u32, v2: bool) -> QueryOutcome {
        let v = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        let reply_id = 0x4F4D_0000u32 | (v & 0xFFFF);
        let (req, dw_data) = if v2 {
            (
                search::encode_query2(query, self.hwnd as u32, reply_id, max as u32, search_flags),
                search::IPC_QUERY2W,
            )
        } else {
            (
                search::encode_query1(query, self.hwnd as u32, reply_id, max as u32, search_flags),
                search::IPC_QUERYW,
            )
        };
        let cds = COPYDATASTRUCT {
            dwData: dw_data as usize,
            cbData: req.len() as u32,
            lpData: req.as_ptr() as *mut c_void,
        };
        {
            let mut slot = REPLY.lock().unwrap_or_else(|e| e.into_inner());
            *slot = None;
        }
        CURRENT_ID.store(reply_id, Ordering::SeqCst);
        let mut result: usize = 0;
        // The reply window has its own thread, so Everything's reply is
        // taken while this call waits.
        let ok = unsafe {
            SendMessageTimeoutW(
                self.tee,
                WM_COPYDATA,
                self.hwnd as usize,
                &cds as *const COPYDATASTRUCT as isize,
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                SEND_TIMEOUT_MS,
                &mut result,
            )
        };
        if ok == 0 {
            CURRENT_ID.store(0, Ordering::SeqCst);
            return QueryOutcome::Failed;
        }
        if result == 0 {
            CURRENT_ID.store(0, Ordering::SeqCst);
            return QueryOutcome::Unsupported;
        }
        let data = wait_reply(reply_id, REPLY_TIMEOUT_MS);
        CURRENT_ID.store(0, Ordering::SeqCst);
        let Some(data) = data else {
            return QueryOutcome::Failed;
        };
        if data.is_empty() {
            return QueryOutcome::Hits(Vec::new());
        }
        let parsed = if v2 { search::parse_list2(&data) } else { search::parse_listw(&data) };
        match parsed {
            Some(hits) => QueryOutcome::Hits(hits),
            None => QueryOutcome::Failed,
        }
    }
}

/// Waits for the reply with the given id. Replies for older ids are dropped.
fn wait_reply(want: u32, timeout_ms: u64) -> Option<Vec<u8>> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut slot = REPLY.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some((id, data)) = slot.take() {
            if id == want {
                return Some(data);
            }
        }
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        let (guard, _) = REPLY_CV
            .wait_timeout(slot, deadline - now)
            .unwrap_or_else(|e| e.into_inner());
        slot = guard;
    }
}

// ---------------------------------------------------------------------------
// es.exe fallback
// ---------------------------------------------------------------------------

fn find_es() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("es.exe"));
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            candidates.push(dir.join("es.exe"));
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join(r"Microsoft\WindowsApps\es.exe"));
    }
    for var in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(pf) = std::env::var_os(var) {
            candidates.push(PathBuf::from(&pf).join(r"Everything\es.exe"));
            candidates.push(PathBuf::from(&pf).join(r"Everything 1.5a\es.exe"));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn run_es(es: &Path, query: &str, max: usize, out: &Path) -> Option<Vec<FileHit>> {
    if let Some(dir) = out.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::remove_file(out);
    let mut cmd = std::process::Command::new(es);
    cmd.arg("-export-json")
        .arg(out)
        .arg("-n")
        .arg(max.to_string())
        .arg(query);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = cmd.output().ok()?;
    let code = output.status.code().unwrap_or(-1);
    // 0 = success (possibly empty), 9 = no results with -no-result-error,
    // 8 = Everything IPC not found, 7 = query failed.
    if code != 0 && code != 9 {
        return None;
    }
    let text = std::fs::read_to_string(out).unwrap_or_default();
    let _ = std::fs::remove_file(out);
    Some(search::parse_es_json(&text))
}

// ---------------------------------------------------------------------------
// Built-in app index (fallback when Everything is not running)
// ---------------------------------------------------------------------------

fn scan_apps() -> Vec<FileHit> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(p) = std::env::var_os("ProgramData") {
        roots.push(PathBuf::from(p).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Some(p) = std::env::var_os("APPDATA") {
        roots.push(PathBuf::from(p).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    let mut out: Vec<FileHit> = Vec::new();
    for root in roots {
        walk_apps(&root, 0, &mut out);
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out.dedup_by(|a, b| a.name.to_lowercase() == b.name.to_lowercase());
    out
}

fn walk_apps(dir: &Path, depth: u32, out: &mut Vec<FileHit>) {
    if depth > 8 || out.len() >= 5000 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= 5000 {
            return;
        }
        let path = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            walk_apps(&path, depth + 1, out);
        } else {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            if !matches!(ext.as_str(), "lnk" | "exe" | "url" | "appref-ms" | "bat" | "cmd") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
            if stem.len() < 2 || stem.starts_with("Uninstall") || stem.starts_with("unins") {
                continue;
            }
            out.push(FileHit {
                name: stem.to_string(),
                full_path: path.to_string_lossy().to_string(),
                is_dir: false,
            });
        }
    }
}
