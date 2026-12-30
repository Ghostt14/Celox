//! Downloads the DuckDuckGo bang list with WinHTTP and keeps the local cache
//! (`%LOCALAPPDATA%\Celox\bangs.tsv`) up to date.
//!
//! The download runs on a background thread with short timeouts and sends
//! only a plain GET request for `https://duckduckgo.com/bang.js`. The cache
//! is refreshed when it is missing or older than seven days. When the
//! download fails, the existing cache (or the built-in list) stays in use.

use crate::bangs;
use crate::ipc::WM_APP_BANGS;
use crate::settings::Settings;
use crate::util::wide;
use crate::wiki::WikiSummary;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Networking::WinHttp::*;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

/// WinHTTP handle (same as the `HINTERNET` type in the Windows headers).
type Hinternet = *mut core::ffi::c_void;

const BANGS_HOST: &str = "duckduckgo.com";
const BANGS_PATH: &str = "/bang.js";
/// Largest download accepted (bytes).
const MAX_BYTES: usize = 8 << 20;
/// The cache is refreshed after this long.
const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// True while a download is running.
static REFRESHING: AtomicBool = AtomicBool::new(false);

/// True when the bang cache is missing, too small or older than seven days.
fn stale(path: &std::path::Path) -> bool {
    let Ok(md) = std::fs::metadata(path) else {
        return true;
    };
    if md.len() < 1024 {
        return true;
    }
    let Ok(modified) = md.modified() else {
        return false;
    };
    match SystemTime::now().duration_since(modified) {
        Ok(age) => age > MAX_AGE,
        Err(_) => false,
    }
}

unsafe fn read_body(request: Hinternet) -> Option<Vec<u8>> {
    let mut out: Vec<u8> = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let mut avail: u32 = 0;
        if WinHttpQueryDataAvailable(request, &mut avail) == 0 {
            return None;
        }
        if avail == 0 {
            break;
        }
        let take = (avail as usize).min(buf.len());
        if out.len() + take > MAX_BYTES {
            return None;
        }
        let mut read: u32 = 0;
        if WinHttpReadData(request, buf.as_mut_ptr() as *mut _, take as u32, &mut read) == 0 {
            return None;
        }
        if read == 0 {
            break;
        }
        out.extend_from_slice(&buf[..read as usize]);
    }
    Some(out)
}

/// GET `https://host/path` and return the body text. `None` on any error or
/// when the server does not answer 200.
unsafe fn fetch(host: &str, path: &str) -> Option<String> {
    let agent = wide("Celox");
    let mut session = WinHttpOpen(
        agent.as_ptr(),
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        std::ptr::null(),
        std::ptr::null(),
        0,
    );
    if session.is_null() {
        session = WinHttpOpen(agent.as_ptr(), 0, std::ptr::null(), std::ptr::null(), 0);
    }
    if session.is_null() {
        return None;
    }
    WinHttpSetTimeouts(session, 3000, 3000, 5000, 10000);
    let w_host = wide(host);
    let connect = WinHttpConnect(session, w_host.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0);
    if connect.is_null() {
        WinHttpCloseHandle(session);
        return None;
    }
    let verb = wide("GET");
    let w_path = wide(path);
    let request = WinHttpOpenRequest(
        connect,
        verb.as_ptr(),
        w_path.as_ptr(),
        std::ptr::null(),
        std::ptr::null(),
        std::ptr::null(),
        WINHTTP_FLAG_SECURE,
    );
    let result = if request.is_null() {
        None
    } else {
        let sent = WinHttpSendRequest(
            request,
            std::ptr::null(),
            0,
            std::ptr::null(),
            0,
            0,
            0,
        );
        if sent == 0 || WinHttpReceiveResponse(request, std::ptr::null_mut()) == 0 {
            None
        } else {
            let mut status: u32 = 0;
            let mut len = std::mem::size_of::<u32>() as u32;
            let ok = WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                std::ptr::null(),
                &mut status as *mut u32 as *mut _,
                &mut len,
                std::ptr::null_mut(),
            );
            if ok == 0 || status != 200 {
                None
            } else {
                read_body(request).map(|b| String::from_utf8_lossy(&b).into_owned())
            }
        }
    };
    if !request.is_null() {
        WinHttpCloseHandle(request);
    }
    WinHttpCloseHandle(connect);
    WinHttpCloseHandle(session);
    result
}

/// Starts a background download of the bang list when the cache is stale.
/// On success the cache is replaced and the window gets `WM_APP_BANGS`.
pub fn schedule_refresh(ui_hwnd: isize) {
    let path = Settings::bangs_path();
    if !stale(&path) {
        return;
    }
    if REFRESHING.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("bangs".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let text = unsafe { fetch(BANGS_HOST, BANGS_PATH) };
            if let Some(text) = text {
                let list = bangs::parse_bang_json(&text);
                // Only replace the cache with a complete list.
                if list.len() >= 1000 {
                    if let Some(dir) = path.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    let tmp = path.with_extension("tsv.tmp");
                    if std::fs::write(&tmp, bangs::to_tsv(&list)).is_ok() {
                        let _ = std::fs::remove_file(&path);
                        let _ = std::fs::rename(&tmp, &path);
                        unsafe {
                            PostMessageW(ui_hwnd as HWND, WM_APP_BANGS, 0, 0);
                        }
                    }
                }
            }
            REFRESHING.store(false, Ordering::SeqCst);
        });
    if spawned.is_err() {
        REFRESHING.store(false, Ordering::SeqCst);
    }
}

/// Posted to the UI window with a boxed `WikiReply` when a lookup is done.
pub const WM_APP_WIKI: u32 = 0x8000 + 18;
const WIKI_HOST: &str = "en.wikipedia.org";

/// The answer of one background Wikipedia lookup.
pub struct WikiReply {
    /// The query the answer belongs to (stale answers are dropped).
    pub query: String,
    pub summary: Option<WikiSummary>,
}

/// Starts a background Wikipedia lookup for `query`. The answer is posted
/// to `ui_hwnd` as `WM_APP_WIKI` with a boxed `WikiReply`.
pub fn spawn_wiki_fetch(ui_hwnd: isize, query: String) {
    let spawned = std::thread::Builder::new()
        .name("wiki".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let path = crate::wiki::api_path(&query);
            let summary = unsafe { fetch(WIKI_HOST, &path) }
                .and_then(|body| crate::wiki::parse_summary(&body));
            let reply = Box::new(WikiReply { query, summary });
            unsafe {
                PostMessageW(ui_hwnd as HWND, WM_APP_WIKI, 0, Box::into_raw(reply) as isize);
            }
        });
    let _ = spawned;
}
