//! Result priority: the user's order of result categories.
//!
//! The order lives in `settings.json` as `priority_order`. Every result
//! (math, commands, files and folders, plus exact name matches) is placed by
//! this order: the first category in the list shows first. Pure logic, unit
//! tested.

use crate::search::{self, FileHit};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PriorityKind {
    Math,
    ExactMatch,
    Extensions { name: String, extensions: Vec<String> },
    AnyFile,
    Folders,
    Commands,
}

fn exts(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

/// Apps are `.exe` files only. Use a custom category for other formats.
pub fn apps_kind() -> PriorityKind {
    PriorityKind::Extensions { name: "Apps".into(), extensions: exts(&["exe"]) }
}

/// The editable category: the user picks its formats in Settings.
pub fn custom_kind() -> PriorityKind {
    PriorityKind::Extensions { name: "Custom".into(), extensions: Vec::new() }
}

/// Default priority order: math, exact names, apps, files, folders, commands.
/// Commands (Settings, Clipboard history, Quit) come last so a word like
/// "history" shows matching files and folders before the clipboard command.
pub fn default_order() -> Vec<PriorityKind> {
    vec![
        PriorityKind::Math,
        PriorityKind::ExactMatch,
        apps_kind(),
        PriorityKind::AnyFile,
        PriorityKind::Folders,
        PriorityKind::Commands,
    ]
}

/// Categories that can be added to the list.
pub fn presets() -> Vec<PriorityKind> {
    vec![
        apps_kind(),
        PriorityKind::Extensions {
            name: "Images".into(),
            extensions: exts(&["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "ico", "tif", "tiff"]),
        },
        PriorityKind::Extensions {
            name: "Videos".into(),
            extensions: exts(&["mp4", "mkv", "avi", "mov", "webm", "wmv", "m4v", "flv"]),
        },
        PriorityKind::Extensions {
            name: "Documents".into(),
            extensions: exts(&[
                "pdf", "doc", "docx", "txt", "md", "rtf", "odt", "xls", "xlsx", "csv", "ppt", "pptx", "odp",
            ]),
        },
        PriorityKind::Extensions {
            name: "Audio".into(),
            extensions: exts(&["mp3", "wav", "flac", "ogg", "m4a", "aac", "wma", "opus"]),
        },
        PriorityKind::Extensions {
            name: "Archives".into(),
            extensions: exts(&["zip", "rar", "7z", "tar", "gz", "bz2", "xz", "iso"]),
        },
        PriorityKind::Extensions {
            name: "Code".into(),
            extensions: exts(&[
                "rs", "py", "js", "ts", "tsx", "jsx", "c", "cc", "cpp", "h", "hpp", "cs", "java", "go", "rb",
                "php", "lua", "sh", "ps1", "json", "xml", "html", "htm", "css", "scss", "yml", "yaml", "toml",
                "sql",
            ]),
        },
        custom_kind(),
        PriorityKind::Commands,
    ]
}

impl PriorityKind {
    pub fn label(&self) -> String {
        match self {
            PriorityKind::Math => "Math (if math equation)".to_string(),
            PriorityKind::ExactMatch => "Exact text match".to_string(),
            PriorityKind::Extensions { name, .. } => name.clone(),
            PriorityKind::AnyFile => "Files".to_string(),
            PriorityKind::Folders => "Folders".to_string(),
            PriorityKind::Commands => "Commands".to_string(),
        }
    }

    /// Extension list for extension categories, e.g. `exe · bat · cmd`.
    pub fn ext_text(&self) -> Option<String> {
        match self {
            PriorityKind::Extensions { extensions, .. } => Some(extensions.join(" · ")),
            _ => None,
        }
    }

    /// Extension categories and the command list can be removed.
    pub fn removable(&self) -> bool {
        matches!(self, PriorityKind::Extensions { .. } | PriorityKind::Commands)
    }

    /// True for the category whose formats the user edits in Settings.
    pub fn is_custom(&self) -> bool {
        matches!(self, PriorityKind::Extensions { name, .. } if name.eq_ignore_ascii_case("Custom"))
    }

    pub fn matches(&self, name_lower: &str, is_dir: bool) -> bool {
        match self {
            PriorityKind::Math | PriorityKind::ExactMatch | PriorityKind::Commands => false,
            PriorityKind::AnyFile => !is_dir,
            PriorityKind::Folders => is_dir,
            PriorityKind::Extensions { extensions, .. } => {
                if is_dir {
                    return false;
                }
                let Some((_, ext)) = name_lower.rsplit_once('.') else {
                    return false;
                };
                // No allocation per extension per hit: the search hot path
                // checks this for every result.
                extensions.iter().any(|e| {
                    let e = e.trim_start_matches('.');
                    !e.is_empty() && ext.eq_ignore_ascii_case(e)
                })
            }
        }
    }

    pub fn same_kind(&self, other: &PriorityKind) -> bool {
        match (self, other) {
            (PriorityKind::Math, PriorityKind::Math)
            | (PriorityKind::ExactMatch, PriorityKind::ExactMatch)
            | (PriorityKind::AnyFile, PriorityKind::AnyFile)
            | (PriorityKind::Folders, PriorityKind::Folders)
            | (PriorityKind::Commands, PriorityKind::Commands) => true,
            (PriorityKind::Extensions { name: a, .. }, PriorityKind::Extensions { name: b, .. }) => {
                a.eq_ignore_ascii_case(b)
            }
            _ => false,
        }
    }
}

/// Indexes into `presets()` of the categories that are not in `order` yet.
pub fn available_presets(order: &[PriorityKind]) -> Vec<usize> {
    presets()
        .iter()
        .enumerate()
        .filter(|(_, p)| !order.iter().any(|k| k.same_kind(p)))
        .map(|(i, _)| i)
        .collect()
}

/// Position in `order` of the first category that matches the file or
/// folder, or `order.len()` when none matches.
pub fn category_position(name_lower: &str, is_dir: bool, order: &[PriorityKind]) -> usize {
    order
        .iter()
        .position(|k| k.matches(name_lower, is_dir))
        .unwrap_or(order.len())
}

/// Position in `order` of a file or folder result, or `order.len()` when no
/// category in the list matches it. An exact name match (also the stem of a
/// file: `chrome` for `chrome.exe`) counts at the `Exact match` slot too, so
/// it shows at least as early as its category.
pub fn file_position(name_lower: &str, is_dir: bool, exact: bool, order: &[PriorityKind]) -> usize {
    let cat = category_position(name_lower, is_dir, order);
    if exact {
        if let Some(p) = order.iter().position(|k| matches!(k, PriorityKind::ExactMatch)) {
            return p.min(cat);
        }
    }
    cat
}

/// Sorts Everything hits by the user's priority order:
/// 1. position in `order` of the first matching category (exact name matches
///    count at the `Exact match` slot),
/// 2. match quality: exact name, prefix, word starts, substring,
/// 3. the position of the file's own category (ties keep the category order),
/// 4. shorter names first.
/// Equal keys keep their incoming order (stable), so relevance ranking of
/// fallback app results is preserved. Duplicate paths are removed.
pub fn sort_hits(hits: &mut Vec<FileHit>, query: &str, order: &[PriorityKind]) {
    let q = query.trim().to_lowercase();
    let mut seen = std::collections::HashSet::with_capacity(hits.len());
    let mut keyed: Vec<((u32, u8, u32, usize), FileHit)> = Vec::with_capacity(hits.len());
    for h in hits.drain(..) {
        if !seen.insert(h.full_path.to_lowercase()) {
            continue;
        }
        let name = h.name.to_lowercase();
        let exact = search::exact_match(&name, &q, h.is_dir);
        let cat = category_position(&name, h.is_dir, order) as u32;
        // An exact name match counts at the Exact match slot too. The
        // category is already known, so it is checked only once per hit.
        let pos = if exact {
            order
                .iter()
                .position(|k| matches!(k, PriorityKind::ExactMatch))
                .map(|p| p.min(cat as usize) as u32)
                .unwrap_or(cat)
        } else {
            cat
        };
        let quality = if q.is_empty() { 0 } else { search::match_quality(&name, &q, h.is_dir) };
        let len = name.chars().count().min(400);
        keyed.push(((pos, quality, cat, len), h));
    }
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    *hits = keyed.into_iter().map(|(_, h)| h).collect();
}

/// The app command that must be the first option for a typed query:
/// `settings` for "Open Settings" (query "settings", "sett", or a small
/// typo), `clear_history` for "Clear History" ("clear history", "clear",
/// "clear clipboard", ...), `clipboard` for "Search History" (query
/// "history", "hist", "search history", "clipboard" or a small typo),
/// `screenshot` for "Entire Screen Capture" ("screenshot", "screen
/// capture", ...) and `color_picker` for "Pick a Color from Screen"
/// ("color picker", "colour picker", "eyedropper", ...).
/// Returns `None` for other queries.
pub fn top_command(query_lower: &str) -> Option<&'static str> {
    let q = query_lower.trim();
    if q.is_empty() {
        return None;
    }
    let strong = |key: &str| -> bool {
        q == key
            || q.starts_with(&format!("{key} "))
            || (key.starts_with(q) && q.chars().count() >= 4)
            || (!q.contains(' ') && search::close_match(key, q))
    };
    if strong("settings") {
        return Some("settings");
    }
    if clear_history_match(q) {
        return Some("clear_history");
    }
    if strong("history") || strong("search history") || strong("clipboard") {
        return Some("clipboard");
    }
    if strong("screenshot") || strong("screen capture") || strong("screencapture") {
        return Some("screenshot");
    }
    if strong("color picker") || strong("colour picker") || strong("eyedropper") {
        return Some("color_picker");
    }
    None
}

/// True when the query asks for the "Clear History" command: "clear",
/// "clear history", "clear clipboard", "clear search history", "clear all",
/// "wipe history", "delete history", small typos of "clear", and similar.
pub fn clear_history_match(query_lower: &str) -> bool {
    let q = query_lower.trim();
    if q.is_empty() {
        return false;
    }
    let words: Vec<&str> = q.split_whitespace().collect();
    let first = words[0];
    let first_ok = ["clear", "wipe", "reset", "delete", "remove"]
        .iter()
        .any(|k| k.starts_with(first) || (first.chars().count() >= 4 && search::close_match(k, first)));
    if !first_ok {
        return false;
    }
    if words.len() == 1 {
        return true;
    }
    words[1..].iter().all(|w| {
        ["history", "clipboard", "all", "search", "the", "my"]
            .iter()
            .any(|k| k.starts_with(*w) || (w.chars().count() >= 4 && search::close_match(k, w)))
    })
}

/// True when a typed query looks like one of a command's keywords: prefix,
/// every word at a word start, or a small typo (for example `histry` -> 
/// `history`, `settigns` -> `settings`).
pub fn command_matches(keys: &[&str], query_lower: &str) -> bool {
    let q = query_lower.trim();
    if q.is_empty() {
        return false;
    }
    let words: Vec<&str> = q.split_whitespace().collect();
    keys.iter().any(|key| {
        let k = key.to_lowercase();
        if k.starts_with(q) {
            return true;
        }
        words.iter().all(|w| {
            k.split([' ', '-', '_'])
                .any(|t| t.starts_with(w) || search::close_match(t, w) || search::close_match(w, t))
                || search::app_score_lower(w, &k).map(|s| s >= 1100).unwrap_or(false)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(name: &str, is_dir: bool) -> FileHit {
        FileHit {
            name: name.to_string(),
            full_path: format!(r"C:\data\{name}"),
            is_dir,
        }
    }

    fn names(hits: &[FileHit]) -> Vec<&str> {
        hits.iter().map(|h| h.name.as_str()).collect()
    }

    #[test]
    fn default_order_is_sane() {
        let order = default_order();
        assert_eq!(order[0], PriorityKind::Math);
        assert_eq!(order[1], PriorityKind::ExactMatch);
        assert!(order.iter().any(|k| k.same_kind(&apps_kind())));
        // Commands come after files and folders by default: a word like
        // "history" must not put "Open Clipboard History" on top.
        assert!(order.iter().position(|k| *k == PriorityKind::Folders) < order.iter().position(|k| *k == PriorityKind::Commands));
        assert_eq!(order.last(), Some(&PriorityKind::Commands));
        assert!(PriorityKind::Math.matches("x.txt", false) == false);
        assert!(PriorityKind::AnyFile.matches("x.txt", false));
        assert!(!PriorityKind::AnyFile.matches("x", true));
        assert!(PriorityKind::Folders.matches("x", true));
        assert!(apps_kind().matches("chrome.exe", false));
        assert!(!apps_kind().matches("chrome.exe", true));
        // Apps are .exe files only; shortcuts and scripts are not apps.
        assert!(!apps_kind().matches("chrome.lnk", false));
        assert!(!apps_kind().matches("build.bat", false));
        assert!(!apps_kind().matches("tool.msi", false));
        assert_eq!(apps_kind().ext_text().as_deref(), Some("exe"));
        // The custom category matches what the user typed, nothing by default.
        let mut custom = custom_kind();
        assert!(custom.is_custom());
        assert!(!custom.matches("song.mp3", false));
        assert!(presets().iter().any(|p| p.is_custom()));
        if let PriorityKind::Extensions { extensions, .. } = &mut custom {
            *extensions = vec!["mp3".into(), "flac".into()];
        }
        assert!(custom.matches("song.mp3", false));
        assert!(custom.matches("song.flac", false));
        assert!(!custom.matches("song.mp3", true));
    }

    #[test]
    fn commands_match_similar_words() {
        let settings = ["settings", "preferences", "prefs", "options"];
        let history = ["history", "recent", "recent files"];
        assert!(command_matches(&settings, "set"));
        assert!(command_matches(&settings, "settings"));
        assert!(command_matches(&settings, "settigns"));
        assert!(command_matches(&settings, "prefs"));
        assert!(!command_matches(&settings, "history"));
        assert!(command_matches(&history, "hist"));
        assert!(command_matches(&history, "histry"));
        assert!(command_matches(&history, "recent"));
        assert!(!command_matches(&history, "settings"));
        assert!(!command_matches(&history, ""));
        assert!(command_matches(&["clipboard"], "clip"));
    }

    #[test]
    fn settings_history_and_clear_commands_are_first() {
        assert_eq!(top_command("settings"), Some("settings"));
        assert_eq!(top_command("sett"), Some("settings"));
        assert_eq!(top_command("settigns"), Some("settings"));
        assert_eq!(top_command("settings theme"), Some("settings"));
        // "Search History" opens the clipboard history.
        assert_eq!(top_command("history"), Some("clipboard"));
        assert_eq!(top_command("hist"), Some("clipboard"));
        assert_eq!(top_command("histry"), Some("clipboard"));
        assert_eq!(top_command("search history"), Some("clipboard"));
        assert_eq!(top_command("clipboard"), Some("clipboard"));
        // "Clear History" clears the clipboard history.
        assert_eq!(top_command("clear"), Some("clear_history"));
        assert_eq!(top_command("clear history"), Some("clear_history"));
        assert_eq!(top_command("clear clipboard"), Some("clear_history"));
        assert_eq!(top_command("clear all history"), Some("clear_history"));
        assert_eq!(top_command("clera history"), Some("clear_history"));
        assert_eq!(top_command("chrome"), None);
        assert_eq!(top_command(""), None);
        // Screenshot and colour picker commands.
        assert_eq!(top_command("screenshot"), Some("screenshot"));
        assert_eq!(top_command("screen capture"), Some("screenshot"));
        assert_eq!(top_command("screnshot"), Some("screenshot"));
        assert_eq!(top_command("color picker"), Some("color_picker"));
        assert_eq!(top_command("colour picker"), Some("color_picker"));
        assert_eq!(top_command("eyedropper"), Some("color_picker"));
        assert_eq!(top_command("tiger"), None);
        assert!(!clear_history_match("history"));
        assert!(clear_history_match("clear history"));
        assert!(clear_history_match("clear"));
        assert!(!clear_history_match("clear somethingelse"));
    }

    #[test]
    fn exact_match_always_first() {
        let mut hits = vec![hit("notes-app.exe", false), hit("notes", true), hit("notes.txt", false)];
        sort_hits(&mut hits, "notes", &default_order());
        // Literal name first, then the exact stem (notes.txt), then prefix.
        assert_eq!(names(&hits), vec!["notes", "notes.txt", "notes-app.exe"]);
        // A typed full file name puts that file above shorter partial names.
        let mut hits = vec![hit("report.pdf", false), hit("report", false), hit("report-2024.pdf", false)];
        sort_hits(&mut hits, "report.pdf", &default_order());
        assert_eq!(names(&hits)[0], "report.pdf");
    }

    #[test]
    fn reorder_changes_result_order() {
        let mut hits = vec![hit("report.pdf", false), hit("report.exe", false)];
        // Default: Apps before Files.
        let mut a = hits.clone();
        sort_hits(&mut a, "report", &default_order());
        assert_eq!(names(&a), vec!["report.exe", "report.pdf"]);

        // Files first, then Apps: the document wins.
        let order = vec![PriorityKind::AnyFile, apps_kind()];
        sort_hits(&mut hits, "report", &order);
        assert_eq!(names(&hits), vec!["report.pdf", "report.exe"]);
    }

    #[test]
    fn added_image_category_goes_first() {
        let mut order = default_order();
        let images = presets()
            .into_iter()
            .find(|p| p.label() == "Images")
            .expect("images preset");
        order.insert(2, images);
        let mut hits = vec![hit("logo.exe", false), hit("logo.png", false), hit("logo.txt", false)];
        sort_hits(&mut hits, "logo", &order);
        assert_eq!(names(&hits), vec!["logo.png", "logo.exe", "logo.txt"]);
    }

    #[test]
    fn folders_can_be_raised_and_duplicates_are_dropped() {
        let order = vec![PriorityKind::Folders, PriorityKind::AnyFile];
        let mut hits = vec![hit("alpha.txt", false), hit("alpha", true), hit("alpha.txt", false)];
        sort_hits(&mut hits, "alpha", &order);
        assert_eq!(names(&hits), vec!["alpha", "alpha.txt"]);
    }

    #[test]
    fn prefix_matches_before_other_matches() {
        let mut hits = vec![hit("my-notes.txt", false), hit("notes.txt", false), hit("notes.txt", false)];
        hits[2].full_path = r"C:\other\notes.txt".into();
        sort_hits(&mut hits, "notes", &default_order());
        assert_eq!(hits[0].full_path, r"C:\data\notes.txt");
        assert_eq!(hits[1].full_path, r"C:\other\notes.txt");
        assert_eq!(hits[2].name, "my-notes.txt");
    }

    #[test]
    fn file_position_follows_the_list() {
        let order = default_order();
        // Exact name (folder "history"): exact-match slot, before files.
        assert_eq!(file_position("history", true, true, &order), 1);
        // A folder named otherwise sits at the Folders slot.
        assert_eq!(file_position("my history", true, false, &order), 4);
        // A plain file sits at the Files slot.
        assert_eq!(file_position("history.txt", false, false, &order), 3);
        // Moving Folders above Files moves folder hits up.
        let moved = vec![PriorityKind::Folders, PriorityKind::AnyFile];
        assert_eq!(file_position("my history", true, false, &moved), 0);
        assert_eq!(file_position("history.txt", false, false, &moved), 1);
        // An exact name is never pushed below its category.
        assert_eq!(file_position("history", true, true, &moved), 0);
        // No matching category: after everything listed.
        assert_eq!(file_position("x.bin", false, false, &[PriorityKind::Folders]), 1);
    }

    #[test]
    fn commands_rank_by_the_list() {
        let mut order = vec![PriorityKind::Commands, PriorityKind::ExactMatch, PriorityKind::AnyFile, PriorityKind::Folders];
        let cmd = order.iter().position(|k| matches!(k, PriorityKind::Commands)).unwrap();
        let f = file_position("history.txt", false, false, &order);
        assert!(cmd < f, "commands first when listed first");
        order.retain(|k| !matches!(k, PriorityKind::Commands));
        // Missing from the list: commands rank after every listed category.
        let unlisted = order.len();
        let f = file_position("history", true, true, &order);
        assert!(f < unlisted);
    }

    #[test]
    fn available_presets_skips_existing() {
        let order = default_order();
        let avail = available_presets(&order);
        assert!(!avail.is_empty());
        assert!(avail.iter().all(|&i| presets()[i].label() != "Apps"));
        let mut all = order.clone();
        all.extend(presets().into_iter().filter(|p| p.label() != "Apps"));
        assert!(available_presets(&all).is_empty());
    }

    #[test]
    fn serde_round_trip() {
        let order = default_order();
        let text = serde_json::to_string(&order).unwrap();
        let back: Vec<PriorityKind> = serde_json::from_str(&text).unwrap();
        assert_eq!(back, order);
    }
}
