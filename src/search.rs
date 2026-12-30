//! Everything search protocol helpers and result ranking.
//!
//! Celox talks to a running Everything client directly over its
//! window-message IPC (`EVERYTHING_TASKBAR_NOTIFICATION` + `WM_COPYDATA`),
//! the same protocol the official SDK DLL wraps. That means no DLL download
//! is needed. The byte layouts below come from Everything's public IPC
//! header (`Everything_IPC.h`).
//!
//! This module is pure so the encoders and parsers can be unit tested on
//! any platform.

use crate::format;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileHit {
    pub name: String,
    pub full_path: String,
    pub is_dir: bool,
}

/// `dwData` for a Unicode version-2 query (Everything 1.4.1+).
pub const IPC_QUERY2W: u32 = 18;
/// `dwData` for a Unicode version-1 query. The official SDK uses this for
/// plain name+path queries, and every Everything version supports it.
pub const IPC_QUERYW: u32 = 2;
/// Request flags: file name and path.
pub const REQUEST_NAME_PATH: u32 = 0x0000_0001 | 0x0000_0002;
/// Sort: name ascending (always instant in Everything).
pub const SORT_NAME_ASCENDING: u32 = 1;
/// Search flag: match the query against the whole path, not only the name.
pub const SEARCH_MATCHPATH: u32 = 0x0000_0004;
/// Everything window class.
pub const IPC_WINDOW_CLASS: &str = "EVERYTHING_TASKBAR_NOTIFICATION";
/// `WM_USER`, used for the version/option messages.
pub const EVERYTHING_WM_IPC: u32 = 0x0400;

/// Builds a version-2 Unicode query: seven `u32` fields, then the
/// NUL-terminated UTF-16 search text.
pub fn encode_query2(
    search: &str,
    reply_hwnd: u32,
    reply_id: u32,
    max: u32,
    search_flags: u32,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(28 + (search.len() + 1) * 2);
    for field in [
        reply_hwnd,
        reply_id,
        search_flags,
        0, // offset
        max,
        REQUEST_NAME_PATH,
        SORT_NAME_ASCENDING,
    ] {
        out.extend_from_slice(&field.to_le_bytes());
    }
    push_wide_nul(&mut out, search);
    out
}

/// Builds a version-1 Unicode query: five `u32` fields, then the
/// NUL-terminated UTF-16 search text.
pub fn encode_query1(
    search: &str,
    reply_hwnd: u32,
    reply_id: u32,
    max: u32,
    search_flags: u32,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(20 + (search.len() + 1) * 2);
    for field in [reply_hwnd, reply_id, search_flags, 0, max] {
        out.extend_from_slice(&field.to_le_bytes());
    }
    push_wide_nul(&mut out, search);
    out
}

fn push_wide_nul(out: &mut Vec<u8>, text: &str) {
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    let s = data.get(at..at + 4)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn wide_at(data: &[u8], at: usize, units: usize) -> Option<String> {
    let bytes = units.checked_mul(2)?;
    let end = at.checked_add(bytes)?;
    if end > data.len() {
        return None;
    }
    let v: Vec<u16> = data[at..end]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Some(String::from_utf16_lossy(&v))
}

fn wide_z_at(data: &[u8], at: usize) -> Option<String> {
    if at >= data.len() {
        return None;
    }
    let mut units: Vec<u16> = Vec::new();
    let mut p = at;
    loop {
        let s = data.get(p..p + 2)?;
        let u = u16::from_le_bytes([s[0], s[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
        p += 2;
        if units.len() > 32_768 {
            return None;
        }
    }
    Some(String::from_utf16_lossy(&units))
}

/// Length-prefixed UTF-16 string: `u32` character count (without the
/// terminator), the characters, then one NUL unit.
fn read_lpwstr(data: &[u8], p: &mut usize) -> Option<String> {
    let len = u32_at(data, *p)? as usize;
    let start = p.checked_add(4)?;
    let text = wide_at(data, start, len)?;
    *p = start.checked_add((len + 1) * 2)?;
    if *p > data.len() {
        return None;
    }
    Some(text)
}

fn join_path(path: &str, name: &str) -> String {
    if path.is_empty() {
        name.to_string()
    } else if path.ends_with('\\') || path.ends_with('/') || name.starts_with('\\') {
        format!("{path}{name}")
    } else {
        format!("{path}\\{name}")
    }
}

/// Parses a version-2 result list (`EVERYTHING_IPC_LIST2`) that was requested
/// with `REQUEST_NAME_PATH`.
pub fn parse_list2(data: &[u8]) -> Option<Vec<FileHit>> {
    if data.len() < 20 {
        return None;
    }
    let numitems = u32_at(data, 4)? as usize;
    let request_flags = u32_at(data, 12)?;
    if request_flags & 0x1 == 0 {
        return None;
    }
    let has_path = request_flags & 0x2 != 0;
    let slots = (data.len() - 20) / 8;
    let count = numitems.min(slots).min(200_000);
    let mut out = Vec::with_capacity(count.min(1024));
    for i in 0..count {
        let base = 20 + i * 8;
        let flags = u32_at(data, base)?;
        let data_off = u32_at(data, base + 4)? as usize;
        let mut p = data_off;
        let name = read_lpwstr(data, &mut p)?;
        let path = if has_path { read_lpwstr(data, &mut p)? } else { String::new() };
        if name.is_empty() {
            continue;
        }
        let full_path = join_path(&path, &name);
        out.push(FileHit { name, full_path, is_dir: flags & 0x1 != 0 });
    }
    Some(out)
}

/// Parses a version-1 result list (`EVERYTHING_IPC_LISTW`).
pub fn parse_listw(data: &[u8]) -> Option<Vec<FileHit>> {
    if data.len() < 28 {
        return None;
    }
    let numitems = u32_at(data, 20)? as usize;
    let slots = (data.len() - 28) / 12;
    let count = numitems.min(slots).min(200_000);
    let mut out = Vec::with_capacity(count.min(1024));
    for i in 0..count {
        let base = 28 + i * 12;
        let flags = u32_at(data, base)?;
        let name_off = u32_at(data, base + 4)? as usize;
        let path_off = u32_at(data, base + 8)? as usize;
        let name = wide_z_at(data, name_off)?;
        let path = wide_z_at(data, path_off).unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let full_path = join_path(&path, &name);
        out.push(FileHit { name, full_path, is_dir: flags & 0x1 != 0 });
    }
    Some(out)
}

fn is_abs_path(s: &str) -> bool {
    s.starts_with("\\\\")
        || s.starts_with("//")
        || (s.len() >= 3 && s.as_bytes()[1] == b':' && (s.as_bytes()[2] == b'\\' || s.as_bytes()[2] == b'/'))
}

fn hit_from_full_path(full: &str) -> FileHit {
    let full = full.trim().to_string();
    let name = format::base_name(&full).to_string();
    let is_dir = full.ends_with('\\') || full.ends_with('/');
    FileHit { name, full_path: full.trim_end_matches(['\\', '/']).to_string(), is_dir }
}

/// Parses the JSON produced by `es.exe -export-json` / `-json`. The shape
/// varies with the ES version and the columns it prints, so every common
/// key is accepted.
pub fn parse_es_json(text: &str) -> Vec<FileHit> {
    let trimmed = text.trim().trim_start_matches('\u{feff}');
    if trimmed.is_empty() {
        return Vec::new();
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) else {
        return Vec::new();
    };
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        if let Some(obj) = item.as_object() {
            let s = |key: &str| obj.get(key).and_then(|v| v.as_str()).map(str::to_string);
            let filename = s("filename").or_else(|| s("name"));
            let path = s("path");
            let full = s("full_path").or_else(|| s("full_path_and_name"));
            let hit = if let Some(f) = full.filter(|f| !f.is_empty()) {
                Some(hit_from_full_path(&f))
            } else {
                match (filename, path.filter(|p| !p.is_empty())) {
                    (Some(f), _) if is_abs_path(&f) => Some(hit_from_full_path(&f)),
                    (Some(f), Some(p)) => {
                        let full_path = join_path(&p, &f);
                        Some(FileHit { name: f, full_path, is_dir: false })
                    }
                    (Some(f), None) => Some(FileHit { full_path: f.clone(), name: f, is_dir: false }),
                    _ => None,
                }
            };
            if let Some(hit) = hit {
                if !hit.name.is_empty() {
                    out.push(hit);
                }
            }
        } else if let Some(full) = item.as_str() {
            let hit = hit_from_full_path(full);
            if !hit.name.is_empty() {
                out.push(hit);
            }
        }
    }
    out
}

/// Fuzzy score for a name. `q` and `n` must already be lower case. Higher is
/// better; `None` means no match. Empty query matches everything.
pub fn app_score_lower(q: &str, n: &str) -> Option<i32> {
    if q.is_empty() {
        return Some(100);
    }
    if n == q {
        return Some(2000);
    }
    if n.starts_with(q) {
        return Some(1500 - n.len().min(200) as i32);
    }
    // Word boundary start (after a space, dash, underscore or dot).
    let bytes = n.as_bytes();
    for (i, _) in n.match_indices(q) {
        if i > 0 {
            let prev = bytes[i - 1];
            if prev == b' ' || prev == b'-' || prev == b'_' || prev == b'.' {
                return Some(1200 - i.min(200) as i32);
            }
        }
    }
    if let Some(i) = n.find(q) {
        return Some(900 - i.min(300) as i32);
    }
    // Initials of the words, e.g. "vs" or "vsc" for "Visual Studio Code".
    if q.chars().count() >= 2 && initials_start_with(n, q) {
        return Some(1300 - q.len().min(100) as i32 * 4);
    }
    // Subsequence match, penalising gaps.
    let mut from = 0usize;
    let mut gaps = 0i32;
    for ch in q.chars() {
        let rest = n.get(from..)?;
        let idx = rest.find(ch)?;
        gaps += idx.min(20) as i32;
        from += idx + ch.len_utf8();
    }
    Some(400 - gaps.min(300))
}

/// Lower-case stem of a file name: `chrome.exe` -> `chrome`. Names without a
/// dot, and dot files such as `.gitignore`, keep their whole name.
pub fn stem_lower(name_lower: &str) -> &str {
    match name_lower.rfind('.') {
        Some(i) if i > 0 => &name_lower[..i],
        _ => name_lower,
    }
}

/// True when `name_lower` is exactly the query, or is a file whose stem is
/// exactly the query (`chrome` matches `chrome.exe`).
pub fn exact_match(name_lower: &str, q_lower: &str, is_dir: bool) -> bool {
    !q_lower.is_empty() && (name_lower == q_lower || (!is_dir && stem_lower(name_lower) == q_lower))
}

fn is_word_sep(b: u8) -> bool {
    matches!(
        b,
        b' ' | b'-' | b'_' | b'.' | b'(' | b')' | b'[' | b']' | b'+' | b',' | b'&' | b'"' | b'\''
    )
}

/// Initials of the words in a lower-case name: `visual studio code` -> `vsc`.
fn initials_of(name_lower: &str) -> String {
    name_lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .filter_map(|w| w.chars().next())
        .collect()
}

/// True when the initials of the words in `name_lower` start with `prefix`,
/// without building the initials string.
fn initials_start_with(name_lower: &str, prefix: &str) -> bool {
    let mut pc = prefix.chars();
    let Some(mut want) = pc.next() else {
        return true;
    };
    for w in name_lower.split(|c: char| !c.is_alphanumeric()) {
        let Some(ch) = w.chars().next() else {
            continue;
        };
        if ch != want {
            return false;
        }
        match pc.next() {
            Some(c) => want = c,
            None => return true,
        }
    }
    false
}

fn at_word_start(name_lower: &str, w: &str) -> bool {
    let bytes = name_lower.as_bytes();
    name_lower
        .match_indices(w)
        .any(|(i, _)| i == 0 || is_word_sep(bytes[i - 1]))
}

/// True when every word of `q_lower` starts a word in `name_lower` (in any
/// order), e.g. `code studio` for `Visual Studio Code`. A word may also be
/// the start of the name's initials, so `vs` and `vs code` match
/// `Visual Studio Code`.
pub fn words_at_word_starts(name_lower: &str, q_lower: &str) -> bool {
    let mut words = q_lower.split_whitespace();
    let Some(first) = words.next() else {
        return false;
    };
    let Some(second) = words.next() else {
        // Single word (the common case in the index search): no Vec and no
        // initials string needed.
        return at_word_start(name_lower, first)
            || (first.chars().count() >= 2 && initials_start_with(name_lower, first));
    };
    let initials = initials_of(name_lower);
    let ok = |w: &str| at_word_start(name_lower, w) || (w.chars().count() >= 2 && initials.starts_with(w));
    ok(first) && ok(second) && words.all(ok)
}

/// How well a file or folder name matches a query: 0 literal exact name,
/// 1 name (or file stem) starts with the query, 2 every query word starts a
/// word of the name (or its initials), 3 every query word is somewhere in
/// the name, 4 anything else.
pub fn match_quality(name_lower: &str, q_lower: &str, is_dir: bool) -> u8 {
    if q_lower.is_empty() || name_lower == q_lower {
        return 0;
    }
    if name_lower.starts_with(q_lower) || (!is_dir && stem_lower(name_lower).starts_with(q_lower)) {
        return 1;
    }
    if words_at_word_starts(name_lower, q_lower) {
        return 2;
    }
    // No Vec per hit: this runs for every result on every search and on
    // every paint of the result list.
    let mut any = false;
    let all = q_lower.split_whitespace().all(|w| {
        any = true;
        name_lower.contains(w)
    });
    if any && all {
        return 3;
    }
    4
}

/// True when at least one hit is a real match (not just anything): its name
/// has an exact, prefix, word-start or substring match for the query.
pub fn has_strong_match(hits: &[FileHit], query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    hits.iter().any(|h| {
        let n = h.name.to_lowercase();
        match_quality(&n, &q, h.is_dir) <= 3
    })
}

/// Builds a fuzzy Everything query from a plain query: every character of a
/// word is followed by `*`, so `chrme` becomes `c*h*r*m*e*` and matches
/// `Chrome`. Returns `None` when the query has nothing to fuzz (single
/// letters, Everything operators or punctuation only).
pub fn fuzzy_wildcard_query(query: &str) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for word in query.split_whitespace() {
        let chars: Vec<char> = word.chars().collect();
        if chars.len() < 2 || chars.len() > 32 {
            return None;
        }
        if chars
            .iter()
            .any(|c| matches!(c, '*' | '?' | '"' | '|' | ':' | '<' | '>'))
        {
            return None;
        }
        if chars.iter().filter(|c| c.is_alphanumeric()).count() < 2 {
            return None;
        }
        let mut pat = String::new();
        for (i, c) in chars.iter().enumerate() {
            if i > 0 {
                pat.push('*');
            }
            for lc in c.to_lowercase() {
                pat.push(lc);
            }
        }
        pat.push('*');
        parts.push(pat);
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" "))
    }
}

/// True when `a` and `b` (lower case) are at most one edit apart for words of
/// 4-6 letters, or two edits apart for words of 7 or more letters. Used to
/// forgive small typos such as `chorme` or `settigns`.
pub fn close_match(a: &str, b: &str) -> bool {
    // Stack buffers: no heap allocations on the search hot path. Very long
    // words (over 64 chars) are only compared literally.
    const N: usize = 65;
    let mut av = ['\0'; N];
    let mut bv = ['\0'; N];
    let mut la = 0usize;
    for c in a.chars() {
        if la >= N - 1 {
            return a == b;
        }
        av[la] = c;
        la += 1;
    }
    let mut lb = 0usize;
    for c in b.chars() {
        if lb >= N - 1 {
            return a == b;
        }
        bv[lb] = c;
        lb += 1;
    }
    let longest = la.max(lb);
    let max = if longest >= 7 {
        2
    } else if longest >= 4 {
        1
    } else {
        return false;
    };
    if la == 0 || lb == 0 || la.abs_diff(lb) > max {
        return false;
    }
    let mut prev2 = [0usize; N];
    let mut prev = [0usize; N];
    let mut cur = [0usize; N];
    for (j, slot) in prev.iter_mut().enumerate().take(lb + 1) {
        *slot = j;
    }
    for i in 1..=la {
        cur[0] = i;
        for j in 1..=lb {
            let cost = usize::from(av[i - 1] != bv[j - 1]);
            let mut v = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1 && j > 1 && av[i - 1] == bv[j - 2] && av[i - 2] == bv[j - 1] {
                v = v.min(prev2[j - 2] + 1);
            }
            cur[j] = v;
        }
        prev2 = prev;
        prev = cur;
    }
    prev[lb] <= max
}

/// True when a word of `name_lower` (letters and digits only) is a close
/// typo match for `word`.
pub fn tokens_close_match(name_lower: &str, word: &str) -> bool {
    let trimmed = word.trim();
    if trimmed.is_empty() {
        return false;
    }
    let wl: String;
    let w: &str = if trimmed.bytes().any(|b| b.is_ascii_uppercase()) {
        wl = trimmed.to_lowercase();
        &wl
    } else {
        trimmed
    };
    let wc = w.chars().count();
    if wc < 4 {
        return false;
    }
    name_lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|t| t.chars().count() >= 3 && close_match(t, w))
}

/// True when one lower-case query word matches a file or folder name: a
/// substring, a word start, an acronym/initials match, or a small typo in
/// one of the name's words.
pub fn word_matches_name(name_lower: &str, w: &str) -> bool {
    if w.is_empty() {
        return false;
    }
    if name_lower.contains(w) {
        return true;
    }
    if words_at_word_starts(name_lower, w) {
        return true;
    }
    tokens_close_match(name_lower, w)
}

/// Like `word_matches_name` but without the typo (edit distance) check.
fn word_matches_name_strong(name_lower: &str, w: &str) -> bool {
    if w.is_empty() {
        return false;
    }
    name_lower.contains(w) || words_at_word_starts(name_lower, w)
}

/// Folder names in a lower-case path, without the file name and the drive.
fn dir_components(path_lower: &str) -> impl Iterator<Item = &str> {
    path_lower
        .rsplit_once(['\\', '/'])
        .map(|(dir, _)| dir)
        .unwrap_or("")
        .split(['\\', '/'])
        .filter(|c| !c.is_empty() && !c.ends_with(':'))
}

/// True when one query word matches a folder name in the file's path, at a
/// word start (for example `proj` or `projects` for
/// `C:\work\Projects\notes.txt`). Short words of one or two letters do not
/// match folders: they would list every file under a common folder.
pub fn word_matches_dir(path_lower: &str, w: &str) -> bool {
    if w.chars().count() < 3 {
        return false;
    }
    dir_components(path_lower).any(|c| {
        c == w || words_at_word_starts(c, w) || (w.chars().count() >= 4 && tokens_close_match(c, w))
    })
}

/// Like `word_matches_dir` but without the typo (edit distance) check.
fn word_matches_dir_strong(path_lower: &str, w: &str) -> bool {
    if w.chars().count() < 3 {
        return false;
    }
    dir_components(path_lower).any(|c| c == w || words_at_word_starts(c, w))
}

/// True when one query word names the file's type: its extension, or a
/// common kind word such as `app`, `image`, `video`, `pdf`, `folder`.
pub fn word_matches_type(name_lower: &str, is_dir: bool, w: &str) -> bool {
    if is_dir {
        return ["folder", "directory", "dir"]
            .iter()
            .any(|k| *k == w || (w.chars().count() >= 3 && k.starts_with(w)));
    }
    if let Some((_, ext)) = name_lower.rsplit_once('.') {
        if !ext.is_empty() && (ext == w || (w.chars().count() >= 3 && ext.starts_with(w))) {
            return true;
        }
    }
    let words: &[&str] = match format::file_kind(name_lower, false).label {
        "APP" => &["app", "application", "program", "exe", "executable"],
        "IMG" => &["image", "picture", "photo", "img"],
        "VID" => &["video", "movie", "vid"],
        "AUD" => &["audio", "music", "sound", "aud"],
        "PDF" => &["pdf", "document", "doc"],
        "DOC" => &["document", "doc", "text"],
        "XLS" => &["spreadsheet", "excel", "sheet", "xls"],
        "PPT" => &["presentation", "slides", "ppt"],
        "ZIP" => &["archive", "zip", "compressed"],
        "TXT" => &["text", "txt", "document"],
        "CODE" => &["code", "source", "script"],
        _ => &["file"],
    };
    words.iter().any(|k| {
        *k == w
            || (w.chars().count() >= 3 && k.starts_with(w))
            || (w.chars().count() >= 4 && k.chars().count() >= 4 && close_match(k, w))
    })
}

/// Like `word_matches_type` but without the typo (edit distance) check.
fn word_matches_type_strong(name_lower: &str, is_dir: bool, w: &str) -> bool {
    if is_dir {
        return ["folder", "directory", "dir"]
            .iter()
            .any(|k| *k == w || (w.chars().count() >= 3 && k.starts_with(w)));
    }
    if let Some((_, ext)) = name_lower.rsplit_once('.') {
        if !ext.is_empty() && (ext == w || (w.chars().count() >= 3 && ext.starts_with(w))) {
            return true;
        }
    }
    let words: &[&str] = match format::file_kind(name_lower, false).label {
        "APP" => &["app", "application", "program", "exe", "executable"],
        "IMG" => &["image", "picture", "photo", "img"],
        "VID" => &["video", "movie", "vid"],
        "AUD" => &["audio", "music", "sound", "aud"],
        "PDF" => &["pdf", "document", "doc"],
        "DOC" => &["document", "doc", "text"],
        "XLS" => &["spreadsheet", "excel", "sheet", "xls"],
        "PPT" => &["presentation", "slides", "ppt"],
        "ZIP" => &["archive", "zip", "compressed"],
        "TXT" => &["text", "txt", "document"],
        "CODE" => &["code", "source", "script"],
        _ => &["file"],
    };
    words.iter().any(|k| *k == w || (w.chars().count() >= 3 && k.starts_with(w)))
}

/// True when a hit really matches the query: every query word must match
/// the file name, a folder name in its path, or its type. A path-like query
/// (with a slash, backslash or drive colon) must match the full path.
///
/// `q` is already trimmed and lower case and `words` are its words (empty
/// for a path-like query). The full path is lower-cased only when the name
/// and type checks do not already match, and no word list is rebuilt per
/// hit, so filtering a pool of results allocates much less than before.
fn hit_relevant_lower(hit: &FileHit, q: &str, words: &[&str]) -> bool {
    if q.is_empty() {
        return true;
    }
    let name = hit.name.to_lowercase();
    if q.contains('\\') || q.contains('/') || q.contains(':') {
        let path = hit.full_path.to_lowercase();
        let qp = q.replace('/', "\\");
        let qp = qp.trim_end_matches('\\');
        if !qp.is_empty() && path.contains(qp) {
            return true;
        }
        let pwords: Vec<&str> = q
            .split(|c: char| c.is_whitespace() || c == '\\' || c == '/' || c == ':')
            .filter(|w| !w.is_empty())
            .collect();
        return !pwords.is_empty() && pwords.iter().all(|w| path.contains(w));
    }
    if words.is_empty() {
        return true;
    }
    // Fast pass: literal and word-start checks only (no typo edit distance).
    // Name and type first; only a word that needs the folder path pays for
    // lower-casing the whole path.
    let mut path_lower: Option<String> = None;
    let mut strong = true;
    for w in words {
        if name.contains(w)
            || words_at_word_starts(&name, w)
            || word_matches_type_strong(&name, hit.is_dir, w)
        {
            continue;
        }
        let path = path_lower.get_or_insert_with(|| hit.full_path.to_lowercase());
        if !word_matches_dir_strong(path, w) {
            strong = false;
            break;
        }
    }
    if strong {
        return true;
    }
    // Slow pass: the same checks including small typos.
    words.iter().all(|w| {
        if word_matches_name(&name, w) || word_matches_type(&name, hit.is_dir, w) {
            return true;
        }
        let path = path_lower.get_or_insert_with(|| hit.full_path.to_lowercase());
        word_matches_dir(path, w)
    })
}

/// Removes hits that do not really match the query (see `hit_relevant_lower`).
pub fn filter_hits(hits: &mut Vec<FileHit>, query: &str) {
    if query.trim().is_empty() {
        return;
    }
    let q = query.trim().to_lowercase();
    let path_mode = q.contains('\\') || q.contains('/') || q.contains(':');
    let words: Vec<&str> = if path_mode { Vec::new() } else { q.split_whitespace().collect() };
    hits.retain(|h| hit_relevant_lower(h, &q, &words));
}

/// Fuzzy score for the built-in app index. Higher is better; `None` means no
/// match. Empty query matches everything.
pub fn app_score(query: &str, name: &str) -> Option<i32> {
    let q = query.trim().to_lowercase();
    let n = name.to_lowercase();
    app_score_lower(&q, &n)
}

/// Searches a pre-built list of shortcuts/apps.
pub fn search_apps(entries: &[FileHit], query: &str, max: usize) -> Vec<FileHit> {
    if query.trim().is_empty() {
        return entries.iter().take(max).cloned().collect();
    }
    let mut scored: Vec<(i32, usize, FileHit)> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| app_score(query, &e.name).map(|s| (s, i, e.clone())))
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().take(max).map(|(_, _, e)| e).collect()
}

/// One entry of the built-in index (fallback when Everything is not running).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexEntry {
    pub path: String,
    pub name_lower: String,
    pub is_dir: bool,
}

/// Walks `roots` depth-first in the given order and passes entries to `push`
/// in small batches. Folders named in `skip_names` are not entered and not
/// indexed; symlinks and junctions are skipped. Stops at `cap` entries or
/// when `stop()` returns true. Pure `std::fs`, so it can be tested on any OS.
pub fn scan_index(
    roots: &[std::path::PathBuf],
    skip_names: &[&str],
    cap: usize,
    stop: &dyn Fn() -> bool,
    push: &mut dyn FnMut(Vec<IndexEntry>),
) {
    if cap == 0 {
        return;
    }
    let mut count = 0usize;
    let mut batch: Vec<IndexEntry> = Vec::with_capacity(256);
    let mut stack: Vec<std::path::PathBuf> = roots.iter().rev().cloned().collect();
    'walk: while let Some(dir) = stack.pop() {
        if stop() || count >= cap {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            if count + batch.len() >= cap || stop() {
                break 'walk;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            let path = entry.path();
            if ft.is_dir() {
                if skip_names.iter().any(|s| s.eq_ignore_ascii_case(&name)) {
                    continue;
                }
                batch.push(IndexEntry {
                    path: path.to_string_lossy().to_string(),
                    name_lower: name.to_lowercase(),
                    is_dir: true,
                });
                stack.push(path);
            } else if ft.is_file() {
                batch.push(IndexEntry {
                    path: path.to_string_lossy().to_string(),
                    name_lower: name.to_lowercase(),
                    is_dir: false,
                });
            }
            if batch.len() >= 256 {
                count += batch.len();
                push(std::mem::take(&mut batch));
            }
        }
    }
    if !batch.is_empty() {
        push(batch);
    }
}

/// Searches the built-in index. Every query word must match the name, a
/// folder name in the path, or the type (see `hit_relevant`); a path-like
/// query matches the full path. Files inside a folder whose name matches
/// the query are listed too. Returns up to `max` hits, best first; the UI
/// then applies the user's Result priority order.
pub fn index_search(entries: &[IndexEntry], query: &str, max: usize) -> Vec<FileHit> {
    let q = query.trim().to_lowercase();
    if q.is_empty() || max == 0 {
        return Vec::new();
    }
    let words: Vec<&str> = q.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let path_mode = q.contains('\\') || q.contains('/') || q.contains(':');
    let qp = q.replace('/', "\\");
    let qp = qp.trim_end_matches('\\');
    // (score, name length, entry index)
    let mut scored: Vec<(i32, usize, usize)> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let name_len = e.name_lower.chars().count();
        if path_mode {
            let pl = e.path.to_lowercase().replace('/', "\\");
            if !qp.is_empty() && pl.contains(qp) {
                let score = if word_matches_name(&e.name_lower, &q) { 600 } else { 300 };
                scored.push((score, name_len, i));
            }
            continue;
        }
        let mut path_lower: Option<String> = None;
        let mut score = 0i32;
        let mut ok = true;
        for w in &words {
            if word_matches_name_strong(&e.name_lower, w) {
                score += app_score_lower(w, &e.name_lower).unwrap_or(0);
                continue;
            }
            let pl = path_lower.get_or_insert_with(|| e.path.to_lowercase());
            if word_matches_dir_strong(pl, w) || word_matches_type_strong(&e.name_lower, e.is_dir, w) {
                score += 150;
                continue;
            }
            ok = false;
            break;
        }
        if ok {
            scored.push((score, name_len, i));
        }
    }
    // Typo pass: only when the strong pass found few results, so normal
    // queries never pay for edit-distance work over the whole index.
    if !path_mode && scored.len() < max.max(8).saturating_mul(2) {
        for (i, e) in entries.iter().enumerate() {
            let name_len = e.name_lower.chars().count();
            let mut path_lower: Option<String> = None;
            let mut score = 0i32;
            let mut ok = true;
            let mut strong = true;
            for w in &words {
                if word_matches_name_strong(&e.name_lower, w) {
                    score += app_score_lower(w, &e.name_lower).unwrap_or(0);
                    continue;
                }
                let pl = path_lower.get_or_insert_with(|| e.path.to_lowercase());
                if word_matches_dir_strong(pl, w) || word_matches_type_strong(&e.name_lower, e.is_dir, w) {
                    score += 150;
                    continue;
                }
                strong = false;
                if word_matches_name(&e.name_lower, w) {
                    let base = app_score_lower(w, &e.name_lower).unwrap_or(0);
                    score += base.max(700);
                    continue;
                }
                if word_matches_dir(pl, w) || word_matches_type(&e.name_lower, e.is_dir, w) {
                    score += 150;
                    continue;
                }
                ok = false;
                break;
            }
            if ok && !strong {
                scored.push((score, name_len, i));
            }
        }
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let mut out: Vec<FileHit> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (_, _, i) in scored {
        let e = &entries[i];
        if !seen.insert(e.path.to_lowercase()) {
            continue;
        }
        out.push(FileHit {
            name: format::base_name(&e.path).to_string(),
            full_path: e.path.clone(),
            is_dir: e.is_dir,
        });
        if out.len() >= max {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_u32(v: &mut Vec<u8>, x: u32) {
        v.extend_from_slice(&x.to_le_bytes());
    }

    fn put_lpwstr(v: &mut Vec<u8>, s: &str) -> u32 {
        let off = v.len() as u32;
        let units: Vec<u16> = s.encode_utf16().collect();
        put_u32(v, units.len() as u32);
        for u in &units {
            v.extend_from_slice(&u.to_le_bytes());
        }
        v.extend_from_slice(&0u16.to_le_bytes());
        off
    }

    #[test]
    fn index_finds_folders_files_and_multiword_queries() {
        let dir = std::env::temp_dir().join(format!("omni_idx_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sub = dir.join("Projects");
        let skip = dir.join("AppData");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&skip).unwrap();
        std::fs::write(sub.join("quarterly_budget.xlsx"), b"x").unwrap();
        std::fs::write(sub.join("notes.txt"), b"x").unwrap();
        std::fs::write(skip.join("budget_hidden.txt"), b"x").unwrap();
        let mut entries: Vec<IndexEntry> = Vec::new();
        scan_index(&[dir.clone()], &["AppData"], 1000, &|| false, &mut |b| entries.extend(b));
        assert!(entries.iter().all(|e| !e.name_lower.contains("hidden")));
        assert!(entries.iter().any(|e| e.is_dir && e.name_lower == "projects"));
        // A folder is found by its literal name and comes first.
        let hits = index_search(&entries, "Projects", 10);
        assert_eq!(hits[0].name, "Projects");
        assert!(hits[0].is_dir);
        // Files under that folder match its name too.
        assert!(hits.iter().any(|h| h.name == "notes.txt" && !h.is_dir));
        // Every word must match: "quarterly budget" finds the underscored file.
        let hits = index_search(&entries, "quarterly budget", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "quarterly_budget.xlsx");
        // A two-letter word only matches as a real substring.
        let hits = index_search(&entries, "pr", 10);
        assert!(hits.iter().any(|h| h.name == "Projects"));
        assert!(index_search(&entries, "zz", 10).is_empty());
        // A path-like query matches the full path (either slash works).
        let hits = index_search(&entries, "projects/quarterly", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "quarterly_budget.xlsx");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn query2_layout() {
        let bytes = encode_query2("abc", 0x1234, 77, 50, SEARCH_MATCHPATH);
        assert_eq!(&bytes[0..4], &0x1234u32.to_le_bytes());
        assert_eq!(&bytes[4..8], &77u32.to_le_bytes());
        assert_eq!(&bytes[8..12], &SEARCH_MATCHPATH.to_le_bytes());
        assert_eq!(&bytes[12..16], &0u32.to_le_bytes());
        assert_eq!(&bytes[16..20], &50u32.to_le_bytes());
        assert_eq!(&bytes[20..24], &REQUEST_NAME_PATH.to_le_bytes());
        assert_eq!(&bytes[24..28], &SORT_NAME_ASCENDING.to_le_bytes());
        assert_eq!(bytes.len(), 28 + 4 * 2);
        assert_eq!(u16::from_le_bytes([bytes[28], bytes[29]]), b'a' as u16);
        assert_eq!(&bytes[bytes.len() - 2..], &[0, 0]);
    }

    #[test]
    fn query1_layout() {
        let bytes = encode_query1("Hi", 0xABCD, 0x11, 2000, SEARCH_MATCHPATH);
        assert_eq!(&bytes[0..4], &0xABCDu32.to_le_bytes());
        assert_eq!(&bytes[4..8], &0x11u32.to_le_bytes());
        assert_eq!(&bytes[8..12], &SEARCH_MATCHPATH.to_le_bytes());
        assert_eq!(&bytes[12..16], &0u32.to_le_bytes());
        assert_eq!(&bytes[16..20], &2000u32.to_le_bytes());
        assert_eq!(bytes.len(), 20 + 3 * 2);
        assert_eq!(u16::from_le_bytes([bytes[20], bytes[21]]), b'H' as u16);
        assert_eq!(&bytes[bytes.len() - 2..], &[0, 0]);
    }

    #[test]
    fn list2_round_trip() {
        // Header + 2 items + data.
        let mut data = Vec::new();
        put_u32(&mut data, 2); // totitems
        put_u32(&mut data, 2); // numitems
        put_u32(&mut data, 0); // offset
        put_u32(&mut data, REQUEST_NAME_PATH); // request_flags
        put_u32(&mut data, SORT_NAME_ASCENDING);
        let items_at = data.len();
        put_u32(&mut data, 0); // item 0 flags not used yet
        put_u32(&mut data, 0); // item 0 data offset placeholder
        put_u32(&mut data, 1); // item 1 flags: folder
        put_u32(&mut data, 0);
        let d0 = put_lpwstr(&mut data, "notes.txt");
        put_lpwstr(&mut data, r"C:\Users\me");
        let d1 = put_lpwstr(&mut data, "Projects");
        put_lpwstr(&mut data, r"C:\Users\me");
        data[items_at + 4..items_at + 8].copy_from_slice(&d0.to_le_bytes());
        data[items_at + 12..items_at + 16].copy_from_slice(&d1.to_le_bytes());

        let hits = parse_list2(&data).expect("parse");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].name, "notes.txt");
        assert_eq!(hits[0].full_path, r"C:\Users\me\notes.txt");
        assert!(!hits[0].is_dir);
        assert_eq!(hits[1].name, "Projects");
        assert_eq!(hits[1].full_path, r"C:\Users\me\Projects");
        assert!(hits[1].is_dir);
    }

    #[test]
    fn list2_rejects_garbage() {
        assert!(parse_list2(&[]).is_none());
        assert!(parse_list2(&[0u8; 24]).is_none());
    }

    #[test]
    fn listw_parse() {
        let mut data = Vec::new();
        for v in [0u32, 0, 1, 0, 0, 1, 0] {
            put_u32(&mut data, v);
        }
        // item: flags, filename_offset, path_offset
        put_u32(&mut data, 0);
        put_u32(&mut data, 0);
        put_u32(&mut data, 0);
        let name_off = data.len() as u32;
        for u in "report.pdf".encode_utf16() {
            data.extend_from_slice(&u.to_le_bytes());
        }
        data.extend_from_slice(&0u16.to_le_bytes());
        let path_off = data.len() as u32;
        for u in r"D:\docs".encode_utf16() {
            data.extend_from_slice(&u.to_le_bytes());
        }
        data.extend_from_slice(&0u16.to_le_bytes());
        data[28 + 4..28 + 8].copy_from_slice(&name_off.to_le_bytes());
        data[28 + 8..28 + 12].copy_from_slice(&path_off.to_le_bytes());
        let hits = parse_listw(&data).expect("parse");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].full_path, r"D:\docs\report.pdf");
        assert!(!hits[0].is_dir);
    }

    #[test]
    fn es_json_shapes() {
        let a = r#"[{"filename":"C:\\Windows\\notepad.exe","size":"1234"}]"#;
        let hits = parse_es_json(a);
        assert_eq!(hits[0].name, "notepad.exe");
        assert_eq!(hits[0].full_path, r"C:\Windows\notepad.exe");

        let b = r#"[{"name":"chrome.exe","path":"C:\\Program Files\\Google\\Chrome"}]"#;
        let hits = parse_es_json(b);
        assert_eq!(hits[0].full_path, r"C:\Program Files\Google\Chrome\chrome.exe");

        let c = r#"[{"full_path":"D:\\a\\b.txt"}]"#;
        assert_eq!(parse_es_json(c)[0].name, "b.txt");

        assert!(parse_es_json("").is_empty());
        assert!(parse_es_json("not json").is_empty());
    }

    #[test]
    fn app_scoring() {
        assert!(app_score("ch", "Google Chrome") > app_score("ch", "Photoshop Chroma"));
        assert!(app_score("calc", "Calculator").unwrap_or(0) > 0);
        assert!(app_score("clc", "Calculator").is_some());
        assert!(app_score("zzz", "Calculator").is_none());
        let entries = vec![
            FileHit { name: "Calculator".into(), full_path: r"C:\calc.lnk".into(), is_dir: false },
            FileHit { name: "Chrome".into(), full_path: r"C:\chrome.lnk".into(), is_dir: false },
        ];
        let r = search_apps(&entries, "chr", 5);
        assert_eq!(r[0].name, "Chrome");
    }

    #[test]
    fn acronyms_and_word_starts_score_well() {
        // "vs" and "vsc" are the initials of "Visual Studio Code".
        assert!(app_score("vs", "Visual Studio Code").unwrap_or(0) >= 1200);
        assert!(app_score("vsc", "Visual Studio Code").unwrap_or(0) >= 1200);
        assert!(app_score("vs", "Visual Studio Code").unwrap_or(0) > app_score("vs", "Server Tools").unwrap_or(0));
        // Word-start matches beat deep substring matches.
        assert!(app_score("report", "my report.pdf").unwrap_or(0) > app_score("report", "myreport.pdf").unwrap_or(0));
    }

    #[test]
    fn exact_names_word_starts_and_quality() {
        assert_eq!(stem_lower("archive.tar.gz"), "archive.tar");
        assert_eq!(stem_lower(".gitignore"), ".gitignore");
        assert_eq!(stem_lower("notes"), "notes");
        assert!(words_at_word_starts("visual studio code", "code studio"));
        assert!(words_at_word_starts("visual studio code", "studio"));
        assert!(words_at_word_starts("my_report.pdf", "report"));
        assert!(!words_at_word_starts("myreport.pdf", "report"));
        assert_eq!(match_quality("chrome.exe", "chrome.exe", false), 0);
        assert_eq!(match_quality("chrome.exe", "chrome", false), 1);
        assert_eq!(match_quality("chrome.exe", "chr", false), 1);
        assert_eq!(match_quality("google chrome", "chrome", false), 2);
        assert_eq!(match_quality("myreport.pdf", "report", false), 3);
        assert_eq!(match_quality("visual studio code", "vs code", false), 2);
        assert_eq!(match_quality("visual studio code", "vs", false), 2);
        assert_eq!(match_quality("alpha.txt", "zzz", false), 4);
    }

    #[test]
    fn typo_and_wildcard_helpers() {
        fn hit(name: &str, is_dir: bool) -> FileHit {
            FileHit { name: name.into(), full_path: format!(r"C:\data\{name}"), is_dir }
        }
        assert!(close_match("chrome", "chorme"));
        assert!(close_match("settings", "settigns"));
        assert!(close_match("history", "histry"));
        assert!(close_match("settings", "setings"));
        assert!(!close_match("chrome", "chromium"));
        assert!(!close_match("cat", "bat"));
        assert!(!close_match("chrome", "zzzzzz"));
        assert!(tokens_close_match("google chrome", "chorme"));
        assert!(!tokens_close_match("google chrome", "chro"));
        assert_eq!(fuzzy_wildcard_query("chrme").as_deref(), Some("c*h*r*m*e*"));
        assert_eq!(fuzzy_wildcard_query("vs code").as_deref(), Some("v*s* c*o*d*e*"));
        assert_eq!(fuzzy_wildcard_query("a"), None);
        assert_eq!(fuzzy_wildcard_query("a b"), None);
        assert_eq!(fuzzy_wildcard_query("c++"), None);
        assert_eq!(fuzzy_wildcard_query("*x*"), None);
        let hits = vec![hit("chrome.exe", false), hit("my report.pdf", false)];
        assert!(has_strong_match(&hits, "chr"));
        assert!(has_strong_match(&hits, "report"));
        assert!(!has_strong_match(&hits, "chorme"));
        assert!(!has_strong_match(&hits, "vs code"));
        assert!(!has_strong_match(&[], "chrome"));
    }

    #[test]
    fn relevance_keeps_name_dir_type_and_drops_the_rest() {
        fn hit(name: &str, full: &str, is_dir: bool) -> FileHit {
            FileHit { name: name.into(), full_path: full.into(), is_dir }
        }
        let all = vec![
            hit("report.pdf", r"C:\Users\me\Downloads\report.pdf", false),
            hit("random.txt", r"C:\Users\me\Downloads\random.txt", false),
            hit("report.docx", r"C:\Users\me\Documents\report.docx", false),
            hit("chrome.exe", r"C:\Program Files\Google\Chrome\chrome.exe", false),
            hit("notes.txt", r"C:\work\Projects\notes.txt", false),
            hit("Projects", r"C:\work\Projects", true),
        ];
        // One word from the folder, one from the name.
        let mut h = all.clone();
        filter_hits(&mut h, "downloads report");
        let names: Vec<&str> = h.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, vec!["report.pdf"]);
        // Files inside a folder found by its name (the folder too).
        let mut h = all.clone();
        filter_hits(&mut h, "projects");
        let names: Vec<&str> = h.iter().map(|x| x.name.as_str()).collect();
        assert!(names.contains(&"Projects"));
        assert!(names.contains(&"notes.txt"));
        assert_eq!(names.len(), 2);
        // Typos and type words still match; unrelated files do not.
        let mut h = all.clone();
        filter_hits(&mut h, "chorme");
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].name, "chrome.exe");
        let mut h = all.clone();
        filter_hits(&mut h, "pdf");
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].name, "report.pdf");
        let mut h = all.clone();
        filter_hits(&mut h, "folder");
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].name, "Projects");
        let mut h = all.clone();
        filter_hits(&mut h, "zzzz");
        assert!(h.is_empty());
        // A path-like query matches the full path (either slash works).
        let mut h = all.clone();
        filter_hits(&mut h, "projects/notes");
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].name, "notes.txt");
        // Short words do not pull in every file under a folder.
        let mut h = all.clone();
        filter_hits(&mut h, "us");
        assert!(h.is_empty());
    }

    #[test]
    fn index_search_finds_acronyms_and_typos() {
        let entries = vec![
            IndexEntry { path: r"C:\apps\Visual Studio Code.exe".into(), name_lower: "visual studio code.exe".into(), is_dir: false },
            IndexEntry { path: r"C:\apps\chrome.exe".into(), name_lower: "chrome.exe".into(), is_dir: false },
            IndexEntry { path: r"C:\docs\Projects".into(), name_lower: "projects".into(), is_dir: true },
        ];
        let hits = index_search(&entries, "vs code", 10);
        assert_eq!(hits[0].name, "Visual Studio Code.exe");
        let hits = index_search(&entries, "vsc", 10);
        assert_eq!(hits[0].name, "Visual Studio Code.exe");
        let hits = index_search(&entries, "chorme", 10);
        assert_eq!(hits[0].name, "chrome.exe");
    }
}
