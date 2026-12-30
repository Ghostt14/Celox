//! Opens a web search with the default browser's own search engine.
//!
//! Browsers have no public API for "search with my default engine", but the
//! pieces are all on disk or in the registry:
//!   * The default browser for `https` links: `AssocQueryStringW`, the
//!     `UserChoiceLatest\ProgId` key (Windows 11 24H2 and later), the older
//!     `UserChoice` key, and finally `HKCR\https\shell\open\command`.
//!   * Firefox and its forks: `<exe> -search <query>` uses their default
//!     search engine.
//!   * Chromium browsers (Chrome, Edge, Brave, Opera, Vivaldi, ...): the
//!     default search engine template is in the profile's `Preferences`
//!     (`default_search_provider_data.template_url_data.url`); the profile
//!     is the last used one from `Local State`. The URL is opened with the
//!     shell. When the template cannot be read, `<exe> --single-argument
//!     "? <query>"` (or `%1` replaced by `? <query>`) uses the address-bar
//!     search of the same browser, which also uses its default engine.
//!
//! A plain search URL is opened with the shell only as a last resort, when
//! no browser command can be read or started at all.

use std::sync::Mutex;

/// Registry keys that can hold the `https` ProgId. The first one is the
/// nested key used by Windows 11 24H2 and later: `UserChoiceLatest\ProgId`,
/// whose default value is the ProgId. The other two store it as the
/// `ProgId` value.
const HTTPS_CHOICE_KEYS: [&str; 3] = [
    r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https\UserChoiceLatest\ProgId",
    r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https\UserChoiceLatest",
    r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https\UserChoice",
];

static CACHE: Mutex<Option<Option<String>>> = Mutex::new(None);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub exe: String,
    pub args: Vec<String>,
    /// Raw command-line text appended after `args` (Chromium's
    /// `--single-argument` takes the rest of the line verbatim).
    pub raw: Option<String>,
}

/// Splits a registry command line into words; double quotes group text and
/// are removed.
pub fn split_command(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut started = false;
    for c in command.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            c => {
                cur.push(c);
                started = true;
            }
        }
    }
    if started {
        out.push(cur);
    }
    out
}

/// Returns the ProgId of the browser that handles https links. The reader is
/// passed the registry key and must return its ProgId (the default value for
/// the nested `...\ProgId` key, the `ProgId` value for the other keys).
fn pick_prog_id(read: impl Fn(&str) -> Option<String>) -> Option<String> {
    for key in HTTPS_CHOICE_KEYS {
        if let Some(v) = read(key) {
            let v = v.trim().trim_matches('"');
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

fn exe_name(exe: &str) -> String {
    exe.rsplit(['\\', '/']).next().unwrap_or(exe).to_ascii_lowercase()
}

fn is_firefox(exe: &str) -> bool {
    matches!(
        exe_name(exe).as_str(),
        "firefox.exe" | "firefox" | "waterfox.exe" | "librewolf.exe" | "floorp.exe" | "zen.exe" | "mullvad.exe"
    )
}

/// Builds the browser launch for `query` from a registry command template.
/// Returns `None` for an empty query or an unusable template.
pub fn search_launch(command: &str, query: &str) -> Option<Launch> {
    // Control characters and quotes would corrupt the command line.
    let q: String = query.chars().filter(|c| !c.is_control() && *c != '"').collect();
    let q = q.trim();
    if q.is_empty() || q.chars().count() > 2000 {
        return None;
    }
    let words = split_command(command);
    let exe = words.first()?.clone();
    if exe.is_empty() {
        return None;
    }
    if is_firefox(&exe) {
        // Firefox searches with its default engine for `-search <words>`.
        // A leading dash is dropped so Firefox does not read an option.
        let cleaned = q.trim_start_matches('-').trim();
        let arg = if cleaned.is_empty() { q } else { cleaned };
        return Some(Launch { exe, args: vec!["-search".to_string(), arg.to_string()], raw: None });
    }
    // Chromium family and other browsers that understand address-bar input.
    let mut args = words[1..].to_vec();
    if args.len() >= 2
        && args[args.len() - 1] == "%1"
        && args[args.len() - 2].eq_ignore_ascii_case("--single-argument")
    {
        args.pop();
        return Some(Launch { exe, args, raw: Some(format!("? {q}")) });
    }
    let mut replaced = false;
    for a in &mut args {
        if a.contains("%1") {
            // A placeholder inside a longer token (for example a URL
            // template) cannot carry a raw search phrase.
            if a != "%1" {
                return None;
            }
            *a = format!("? {q}");
            replaced = true;
        }
    }
    if !replaced {
        args.push(format!("? {q}"));
    }
    Some(Launch { exe, args, raw: None })
}

/// User-data directory of a known Chromium browser, or `None` when the exe
/// is not one of them. Opera has no profile subfolder; its user-data
/// directory is the profile itself.
fn chromium_user_data_dir(exe: &str, local_app_data: &str, app_data: &str) -> Option<(String, bool)> {
    let name = exe_name(exe);
    if name.starts_with("opera") {
        return Some((format!(r"{app_data}\Opera Software\Opera Stable"), true));
    }
    if name.starts_with("chrome") {
        return Some((format!(r"{local_app_data}\Google\Chrome\User Data"), false));
    }
    if name.starts_with("msedge") {
        return Some((format!(r"{local_app_data}\Microsoft\Edge\User Data"), false));
    }
    if name.starts_with("brave") {
        return Some((format!(r"{local_app_data}\BraveSoftware\Brave-Browser\User Data"), false));
    }
    if name.starts_with("vivaldi") {
        return Some((format!(r"{local_app_data}\Vivaldi\User Data"), false));
    }
    if name.starts_with("yandex") {
        return Some((format!(r"{local_app_data}\Yandex\YandexBrowser\User Data"), false));
    }
    if name.starts_with("chromium") {
        return Some((format!(r"{local_app_data}\Chromium\User Data"), false));
    }
    if name.starts_with("thorium") {
        return Some((format!(r"{local_app_data}\Thorium\User Data"), false));
    }
    None
}

/// Last used profile directory name from a Chromium `Local State` file, for
/// example `Default` or `Profile 2`.
fn last_used_profile(local_state: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(local_state).ok()?;
    let p = v.get("profile")?.get("last_used")?.as_str()?.trim();
    if p.is_empty() || p.contains("..") || p.contains('\\') || p.contains('/') {
        return None;
    }
    Some(p.to_string())
}

/// Search template URL from a Chromium `Preferences` file. Newer versions
/// store `default_search_provider_data.template_url_data.url`; older ones
/// stored `default_search_provider.search_url`.
fn search_template(prefs: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(prefs).ok()?;
    let new = v
        .get("default_search_provider_data")
        .and_then(|d| d.get("template_url_data"))
        .and_then(|t| t.get("url"))
        .and_then(|u| u.as_str());
    let old = v
        .get("default_search_provider")
        .and_then(|d| d.get("search_url"))
        .and_then(|u| u.as_str());
    for cand in [new, old].into_iter().flatten() {
        let t = cand.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    None
}

/// Fills a Chromium search template with `query`. `{searchTerms}` gets the
/// URL-encoded query, `{google:baseURL}` and the other known base URLs are
/// expanded, remaining `{...}` placeholders are dropped, and the result must
/// be an absolute http(s) URL.
pub fn expand_search_template(template: &str, query: &str) -> Option<String> {
    let mut t = template.trim().to_string();
    if t.is_empty() {
        return None;
    }
    t = t.replace("{google:baseURL}", "https://www.google.com/");
    t = t.replace("{bing:baseURL}", "https://www.bing.com/");
    t = t.replace("{yahoo:baseURL}", "https://search.yahoo.com/");
    t = t.replace("{duckduckgo:baseURL}", "https://duckduckgo.com/");
    t = t.replace("{yandex:baseURL}", "https://yandex.com/");
    // Drop every other `{placeholder}` but keep `{searchTerms}`.
    let mut stripped = String::with_capacity(t.len());
    let mut rest = t.as_str();
    while let Some(i) = rest.find('{') {
        let Some(j) = rest[i..].find('}') else { break };
        let token = &rest[i..i + j + 1];
        stripped.push_str(&rest[..i]);
        if token.eq_ignore_ascii_case("{searchTerms}") {
            stripped.push_str(token);
        }
        rest = &rest[i + j + 1..];
    }
    stripped.push_str(rest);
    let encoded = crate::format::url_encode(query);
    let url = if stripped.contains("{searchTerms}") {
        stripped.replace("{searchTerms}", &encoded)
    } else if stripped.contains("%s") {
        // Safari-style template, kept for browsers that register one.
        stripped.replacen("%s", &encoded, 1)
    } else {
        return None;
    };
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        Some(url)
    } else {
        None
    }
}

/// Reads the default search engine template of a Chromium browser profile
/// (last used profile, `Preferences` first, then `Secure Preferences`).
fn read_search_template(exe: &str) -> Option<String> {
    use std::path::PathBuf;
    let local = std::env::var("LOCALAPPDATA").ok()?;
    let roaming = std::env::var("APPDATA").unwrap_or_default();
    let (base, is_opera) = chromium_user_data_dir(exe, &local, &roaming)?;
    let base = PathBuf::from(base);
    let profile_dir = if is_opera {
        base
    } else {
        let profile = std::fs::read_to_string(base.join("Local State"))
            .ok()
            .and_then(|s| last_used_profile(&s))
            .unwrap_or_else(|| "Default".to_string());
        base.join(profile)
    };
    for name in ["Preferences", "Secure Preferences"] {
        if let Ok(text) = std::fs::read_to_string(profile_dir.join(name)) {
            if let Some(t) = search_template(&text) {
                return Some(t);
            }
        }
    }
    None
}

/// Search URL with the browser profile's default engine, when it can be read.
fn engine_search_url(exe: &str, query: &str) -> Option<String> {
    let template = read_search_template(exe)?;
    expand_search_template(&template, query)
}

/// `AssocQueryStringW` gives the ProgId Windows uses for `https` links. It
/// reads the current per-user choice, including `UserChoiceLatest`.
#[cfg(windows)]
fn assoc_prog_id() -> Option<String> {
    use windows_sys::Win32::UI::Shell::{AssocQueryStringW, ASSOCF_IS_PROTOCOL, ASSOCSTR_PROGID};
    let proto: Vec<u16> = "https\0".encode_utf16().collect();
    let mut len: u32 = 512;
    let mut buf = vec![0u16; len as usize];
    let hr = unsafe {
        AssocQueryStringW(
            ASSOCF_IS_PROTOCOL,
            ASSOCSTR_PROGID,
            proto.as_ptr(),
            std::ptr::null(),
            buf.as_mut_ptr(),
            &mut len,
        )
    };
    if hr < 0 || len == 0 {
        return None;
    }
    let n = (len as usize).saturating_sub(1).min(buf.len());
    let s = String::from_utf16_lossy(&buf[..n]);
    let s = s.trim().trim_matches('"').to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

#[cfg(windows)]
fn default_command() -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_CLASSES_ROOT, HKEY_CURRENT_USER};
    let read_prog = |key: &str| {
        if key.ends_with("\\ProgId") {
            crate::util::reg_get_string(HKEY_CURRENT_USER, key, None)
        } else {
            crate::util::reg_get_string(HKEY_CURRENT_USER, key, Some("ProgId"))
        }
    };
    let command_of = |prog: &str| {
        crate::util::reg_get_string(HKEY_CLASSES_ROOT, &format!(r"{prog}\shell\open\command"), None)
    };
    let cmd = assoc_prog_id()
        .and_then(|p| command_of(&p))
        .or_else(|| pick_prog_id(read_prog).and_then(|p| command_of(&p)))
        // Classic fallback: the protocol handler command itself.
        .or_else(|| crate::util::reg_get_string(HKEY_CLASSES_ROOT, r"https\shell\open\command", None))?;
    let cmd = cmd.trim().to_string();
    if cmd.is_empty() {
        None
    } else {
        Some(cmd)
    }
}

#[cfg(not(windows))]
fn default_command() -> Option<String> {
    None
}

/// Drops the cached browser command (called when the window opens so a
/// changed default browser is picked up).
pub fn refresh() {
    if let Ok(mut guard) = CACHE.lock() {
        *guard = None;
    }
}

#[cfg(windows)]
fn spawn(launch: &Launch) -> bool {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    let mut cmd = Command::new(&launch.exe);
    cmd.args(&launch.args);
    if let Some(raw) = &launch.raw {
        cmd.raw_arg(raw);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    cmd.spawn().is_ok()
}

#[cfg(not(windows))]
fn spawn(_launch: &Launch) -> bool {
    false
}

fn cached_command() -> Option<String> {
    if let Ok(mut guard) = CACHE.lock() {
        if guard.is_none() {
            *guard = Some(default_command());
        }
        return guard.as_ref().and_then(|v| v.clone());
    }
    default_command()
}

/// Opens a web search with the default browser's own search engine.
/// Returns false only when no browser could be started.
pub fn search(query: &str) -> bool {
    let q: String = query.chars().filter(|c| !c.is_control() && *c != '"').collect();
    let q = q.trim();
    if q.is_empty() || q.chars().count() > 2000 {
        return false;
    }
    if let Some(cmd) = cached_command() {
        // Firefox forks: `-search` already uses their default engine. Other
        // browsers: read the profile's default engine URL and open it with
        // the shell (the default browser), so the search really uses the
        // engine set in the browser, not Google.
        if let Some(exe) = split_command(&cmd).first() {
            if !is_firefox(exe) {
                if let Some(url) = engine_search_url(exe, q) {
                    if open_fallback(&url) {
                        return true;
                    }
                }
            }
        }
        if let Some(launch) = search_launch(&cmd, q) {
            if spawn(&launch) {
                return true;
            }
        }
    }
    // Last resort only: no browser command could be read or started. This
    // opens the Windows search page with the shell, not Google.
    let url = format!("https://www.bing.com/search?q={}", crate::format::url_encode(q));
    open_fallback(&url)
}

#[cfg(windows)]
fn open_fallback(url: &str) -> bool {
    crate::shell::open_url(url)
}

#[cfg(not(windows))]
fn open_fallback(_url: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_registry_commands() {
        assert_eq!(split_command(r#""C:\Program Files\Chrome\chrome.exe" --single-argument %1"#), vec![
            r"C:\Program Files\Chrome\chrome.exe",
            "--single-argument",
            "%1"
        ]);
        assert_eq!(split_command(r#""C:\Program Files\Firefox\firefox.exe" -osint -url "%1""#), vec![
            r"C:\Program Files\Firefox\firefox.exe",
            "-osint",
            "-url",
            "%1"
        ]);
        assert!(split_command("   ").is_empty());
        assert_eq!(split_command(r#"exe "a b""#), vec!["exe", "a b"]);
    }

    #[test]
    fn newest_user_choice_wins() {
        let read = |key: &str| {
            if key.ends_with(r"UserChoiceLatest\ProgId") {
                Some("FirefoxURL-308046B0AF4A39CB".to_string())
            } else if key.ends_with("UserChoiceLatest") {
                Some("ChromeHTML".to_string())
            } else {
                Some("MSEdgeHTM".to_string())
            }
        };
        // Windows 11 24H2 and later: the nested `UserChoiceLatest\ProgId` key.
        assert_eq!(pick_prog_id(read).as_deref(), Some("FirefoxURL-308046B0AF4A39CB"));
        let only_latest = |key: &str| if key.ends_with("UserChoiceLatest") { Some("ChromeHTML".to_string()) } else { None };
        assert_eq!(pick_prog_id(only_latest).as_deref(), Some("ChromeHTML"));
        let only_old = |key: &str| if key.ends_with("UserChoice") { Some("FirefoxURL-308046B0AF4A39CB".to_string()) } else { None };
        assert_eq!(pick_prog_id(only_old).as_deref(), Some("FirefoxURL-308046B0AF4A39CB"));
        let empty = |_: &str| Some("  ".to_string());
        assert_eq!(pick_prog_id(empty), None);
        assert!(HTTPS_CHOICE_KEYS[0].ends_with(r"UserChoiceLatest\ProgId"));
        assert!(HTTPS_CHOICE_KEYS.iter().all(|k| k.contains(r"UrlAssociations\https")));
    }

    #[test]
    fn chromium_search_engine_comes_from_the_profile() {
        let prefs = r#"{"default_search_provider_data":{"template_url_data":{"url":"https://duckduckgo.com/?q={searchTerms}&t=ffab&ia=web"}}}"#;
        let t = search_template(prefs).unwrap();
        assert_eq!(t, "https://duckduckgo.com/?q={searchTerms}&t=ffab&ia=web");
        assert_eq!(
            expand_search_template(&t, "rust lang").as_deref(),
            Some("https://duckduckgo.com/?q=rust+lang&t=ffab&ia=web")
        );
        // Google's template has extra placeholders and a baseURL token.
        let g = "{google:baseURL}search?q={searchTerms}&{google:RLZ}{google:originalQueryForSuggestion}{inputEncoding}&ie=UTF-8";
        assert_eq!(
            expand_search_template(g, "a b").as_deref(),
            Some("https://www.google.com/search?q=a+b&&ie=UTF-8")
        );
        // Bing and Startpage style templates keep their host and options.
        assert_eq!(
            expand_search_template("https://www.bing.com/search?q={searchTerms}&FORM=HDRSC1", "cats").as_deref(),
            Some("https://www.bing.com/search?q=cats&FORM=HDRSC1")
        );
        // A template without a query slot, or a non-http one, is rejected.
        assert_eq!(expand_search_template("https://example.com/", "cats"), None);
        assert_eq!(expand_search_template("file:///search?q={searchTerms}", "cats"), None);
        assert_eq!(expand_search_template("", "cats"), None);
        // Older Chromium stored the template under default_search_provider.
        assert_eq!(
            search_template(r#"{"default_search_provider":{"search_url":"https://search.brave.com/search?q={searchTerms}"}}"#).as_deref(),
            Some("https://search.brave.com/search?q={searchTerms}")
        );
        // No template in the Preferences JSON.
        assert_eq!(search_template(r#"{"other":1}"#), None);
        assert_eq!(search_template("not json"), None);
    }

    #[test]
    fn chromium_profile_and_user_data_dirs() {
        let ls = r#"{"profile":{"last_used":"Profile 2","info_cache":{}}}"#;
        assert_eq!(last_used_profile(ls).as_deref(), Some("Profile 2"));
        assert_eq!(last_used_profile(r#"{"profile":{"last_used":"..\\evil"}}"#), None);
        assert_eq!(last_used_profile("{}"), None);
        assert_eq!(
            chromium_user_data_dir(r"C:\Program Files\Google\Chrome\Application\chrome.exe", r"C:\L", r"C:\R"),
            Some((r"C:\L\Google\Chrome\User Data".to_string(), false))
        );
        assert_eq!(
            chromium_user_data_dir(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe", r"C:\L", r"C:\R"),
            Some((r"C:\L\Microsoft\Edge\User Data".to_string(), false))
        );
        assert_eq!(
            chromium_user_data_dir(r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe", r"C:\L", r"C:\R"),
            Some((r"C:\L\BraveSoftware\Brave-Browser\User Data".to_string(), false))
        );
        assert_eq!(
            chromium_user_data_dir(r"C:\Program Files\Opera\opera.exe", r"C:\L", r"C:\R"),
            Some((r"C:\R\Opera Software\Opera Stable".to_string(), true))
        );
        assert_eq!(chromium_user_data_dir(r"C:\x\unknown.exe", r"C:\L", r"C:\R"), None);
    }

    #[test]
    fn chromium_single_argument_uses_raw_search() {
        let l = search_launch(r#""C:\Program Files\Google\Chrome\Application\chrome.exe" --single-argument %1"#, "rust lang").unwrap();
        assert_eq!(l.exe, r"C:\Program Files\Google\Chrome\Application\chrome.exe");
        assert_eq!(l.args, vec!["--single-argument"]);
        assert_eq!(l.raw.as_deref(), Some("? rust lang"));
    }

    #[test]
    fn chromium_plain_template_replaces_placeholder() {
        let l = search_launch(r#""C:\Program Files\BraveSoftware\Brave\brave.exe" "%1""#, "cats").unwrap();
        assert_eq!(l.args, vec!["? cats"]);
        assert_eq!(l.raw, None);
        // No placeholder at all: the search goes at the end.
        let l = search_launch(r#""C:\Program Files\Opera\opera.exe" --new-window"#, "cats").unwrap();
        assert_eq!(l.args, vec!["--new-window", "? cats"]);
        // A URL template with %1 embedded cannot carry a query.
        assert!(search_launch(r#""C:\x\browser.exe" "https://example.com/?q=%1""#, "cats").is_none());
    }

    #[test]
    fn firefox_uses_search_switch() {
        let l = search_launch(r#""C:\Program Files\Mozilla Firefox\firefox.exe" -osint -url "%1""#, "rust lang").unwrap();
        assert_eq!(l.exe, r"C:\Program Files\Mozilla Firefox\firefox.exe");
        assert_eq!(l.args, vec!["-search", "rust lang"]);
        let l = search_launch(r#""C:\Program Files\Zen\zen.exe" "%1""#, "cats").unwrap();
        assert_eq!(l.args, vec!["-search", "cats"]);
        // A leading dash is dropped so Firefox does not read an option.
        let l = search_launch(r#""C:\Program Files\Mozilla Firefox\firefox.exe" "%1""#, "-cats").unwrap();
        assert_eq!(l.args, vec!["-search", "cats"]);
    }

    #[test]
    fn bad_queries_and_cleanup() {
        assert!(search_launch(r#""C:\x\chrome.exe" "%1""#, "   ").is_none());
        assert!(search_launch(r#""C:\x\chrome.exe" "%1""#, &"a".repeat(3000)).is_none());
        assert!(search_launch("", "cats").is_none());
        assert!(search_launch(r#""""#, "cats").is_none());
        let l = search_launch(r#""C:\x\chrome.exe" "%1""#, "a\"b\nc").unwrap();
        assert_eq!(l.args, vec!["? abc"]);
    }
}
