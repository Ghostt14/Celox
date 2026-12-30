//! Persisted settings, stored as JSON under
//! `%LOCALAPPDATA%\Celox\settings.json`.

use crate::priority::{self, PriorityKind};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// A result the user pinned to show under the search bar on open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin {
    /// Display name (file name, without the `.lnk` extension for apps).
    pub name: String,
    /// Full path of the file, folder or shortcut to open.
    pub path: String,
    /// True when the pin is a folder.
    #[serde(default)]
    pub is_dir: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Global hotkey that opens the launcher.
    pub hotkey_open: String,
    /// Global hotkey that opens the clipboard history.
    pub hotkey_clipboard: String,
    /// Maximum number of file results shown.
    pub max_results: usize,
    /// Record copied text, links, images and files.
    pub clipboard_enabled: bool,
    /// Maximum number of clipboard entries kept.
    pub clipboard_limit: usize,
    /// Result categories in the user's order (first = shown first).
    pub priority_order: Vec<PriorityKind>,
    /// False until the first-run welcome screen is completed once.
    pub welcome_done: bool,
    /// Theme id (see `ui::themes`). Default is the black Raycast theme.
    pub theme: String,
    /// Pinned results. They show under the search bar when it opens.
    pub pins: Vec<Pin>,
    /// Master switch of the pin feature: on shows pinned items under the
    /// search bar on open (empty query) and the pin buttons on rows; off
    /// hides both. Pins never change typed search results.
    pub pins_on_open: bool,
    /// Number of result rows shown at once (3 to 8, default 5).
    pub visible_rows: usize,
    /// Internal marker set once the 0.9.3 defaults were applied. Older
    /// files without it move the old default sizes (100 results, 60 history
    /// items) to the new defaults (40 and 40); other values are kept.
    #[serde(default)]
    pub defaults_v2: bool,
    /// Horizontal position of the popup: the search bar's centre as a
    /// percentage of the work area width (0 left, 50 centre, 100 right).
    pub popup_x: f32,
    /// Vertical position of the popup: the search bar's centre as a
    /// percentage of the work area height (0 top, 100 bottom).
    pub popup_y: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hotkey_open: "Alt+Space".to_string(),
            hotkey_clipboard: "Alt+Shift+Space".to_string(),
            max_results: 40,
            clipboard_enabled: true,
            clipboard_limit: 40,
            priority_order: priority::default_order(),
            welcome_done: false,
            theme: "raycast".to_string(),
            pins: Vec::new(),
            pins_on_open: true,
            visible_rows: 5,
            defaults_v2: true,
            popup_x: 50.0,
            popup_y: 42.0,
        }
    }
}

/// Lowest and highest number of visible result rows.
pub const VISIBLE_ROWS_MIN: usize = 3;
pub const VISIBLE_ROWS_MAX: usize = 8;

impl Settings {
    /// Folder for settings, clipboard history and saved clipboard images.
    pub fn data_dir() -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA")
            .or_else(|| std::env::var_os("APPDATA"))
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join("Celox")
    }

    pub fn path() -> PathBuf {
        Self::data_dir().join("settings.json")
    }

    pub fn clip_dir() -> PathBuf {
        Self::data_dir().join("clip")
    }

    pub fn clip_history_path() -> PathBuf {
        Self::data_dir().join("clipboard.json")
    }

    pub fn es_output_path() -> PathBuf {
        Self::data_dir().join("es_output.json")
    }

    /// Cached list of all DuckDuckGo bang shortcuts.
    pub fn bangs_path() -> PathBuf {
        Self::data_dir().join("bangs.tsv")
    }

    fn clamp(&mut self) {
        self.max_results = self.max_results.clamp(10, 200);
        self.clipboard_limit = self.clipboard_limit.clamp(10, 200);
        self.visible_rows = self.visible_rows.clamp(VISIBLE_ROWS_MIN, VISIBLE_ROWS_MAX);
        self.popup_x = if self.popup_x.is_finite() { self.popup_x.clamp(0.0, 100.0) } else { 50.0 };
        self.popup_y = if self.popup_y.is_finite() { self.popup_y.clamp(0.0, 100.0) } else { 42.0 };
        if self.hotkey_open.trim().is_empty() {
            self.hotkey_open = "Alt+Space".to_string();
        }
        const THEMES: [&str; 4] = ["raycast", "midnight", "graphite", "light"];
        if !THEMES.contains(&self.theme.as_str()) {
            self.theme = THEMES[0].to_string();
        }
        // Pins: drop empty paths and duplicates, keep the newest first.
        let mut seen: Vec<String> = Vec::new();
        self.pins.retain(|p| {
            let key = p.path.trim().to_lowercase();
            if key.is_empty() || p.name.trim().is_empty() || seen.contains(&key) {
                false
            } else {
                seen.push(key);
                true
            }
        });
        self.pins.truncate(60);
        if self.priority_order.is_empty() {
            self.priority_order = priority::default_order();
        } else {
            // Drop unknown duplicates but keep the user's order.
            let mut seen: Vec<PriorityKind> = Vec::new();
            self.priority_order.retain(|k| {
                if seen.iter().any(|s| s.same_kind(k)) {
                    false
                } else {
                    seen.push(k.clone());
                    true
                }
            });
        }
        // Clean extension lists. "Apps" is .exe only (also in settings saved
        // by older versions); custom and preset lists get lower-case formats
        // without dots, without duplicates.
        for kind in self.priority_order.iter_mut() {
            if let PriorityKind::Extensions { name, extensions } = kind {
                if name.eq_ignore_ascii_case("Apps") {
                    *extensions = vec!["exe".to_string()];
                    continue;
                }
                let mut clean: Vec<String> = Vec::new();
                for e in extensions.iter() {
                    let e = e.trim().trim_start_matches(['.', '*']).to_ascii_lowercase();
                    if !e.is_empty() && e.len() <= 16 && !clean.contains(&e) && clean.len() < 40 {
                        clean.push(e);
                    }
                }
                *extensions = clean;
            }
        }
    }

    /// Moves the old default sizes to the new defaults once. Values the
    /// user changed to something else stay as they are.
    fn migrate_defaults(&mut self) {
        if !self.defaults_v2 {
            if self.max_results == 100 {
                self.max_results = 40;
            }
            if self.clipboard_limit == 60 {
                self.clipboard_limit = 40;
            }
            self.defaults_v2 = true;
        }
    }

    pub fn load() -> Self {
        let mut s: Settings = std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        s.migrate_defaults();
        s.clamp();
        s
    }

    pub fn save(&self) -> bool {
        let dir = Self::data_dir();
        if std::fs::create_dir_all(&dir).is_err() {
            return false;
        }
        match serde_json::to_string_pretty(self) {
            Ok(text) => std::fs::write(Self::path(), text).is_ok(),
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_sane() {
        let s = Settings::default();
        assert_eq!(s.hotkey_open, "Alt+Space");
        assert!(s.clipboard_enabled);
        assert!(s.max_results >= 10);
        assert!(!s.welcome_done);
        assert_eq!(s.priority_order, priority::default_order());
        assert_eq!(s.theme, "raycast");
        assert!(s.pins.is_empty());
        assert!(s.pins_on_open);
        assert_eq!(s.visible_rows, 5);
        assert_eq!(s.max_results, 40);
        assert_eq!(s.clipboard_limit, 40);
        assert_eq!(s.popup_x, 50.0);
        assert_eq!(s.popup_y, 42.0);
    }

    #[test]
    fn old_default_sizes_move_to_40_once() {
        // A 0.9.2 file with the old defaults gets the new ones.
        let mut old: Settings = serde_json::from_str(r#"{"max_results": 100, "clipboard_limit": 60}"#).unwrap();
        assert!(!old.defaults_v2);
        old.migrate_defaults();
        assert_eq!(old.max_results, 40);
        assert_eq!(old.clipboard_limit, 40);
        assert!(old.defaults_v2);
        // A value the user chose stays, and is kept on the next load.
        let mut mine: Settings = serde_json::from_str(r#"{"max_results": 100, "clipboard_limit": 80}"#).unwrap();
        mine.migrate_defaults();
        assert_eq!(mine.max_results, 40);
        assert_eq!(mine.clipboard_limit, 80);
        mine.max_results = 100;
        mine.migrate_defaults();
        assert_eq!(mine.max_results, 100);
    }

    #[test]
    fn new_options_clamp_and_old_priority_migrates() {
        let mut s = Settings::default();
        s.visible_rows = 1;
        s.popup_x = 140.0;
        s.popup_y = -20.0;
        s.clamp();
        assert_eq!(s.visible_rows, VISIBLE_ROWS_MIN);
        assert_eq!(s.popup_x, 100.0);
        assert_eq!(s.popup_y, 0.0);
        s.visible_rows = 99;
        s.popup_x = f32::NAN;
        s.popup_y = f32::INFINITY;
        s.clamp();
        assert_eq!(s.visible_rows, VISIBLE_ROWS_MAX);
        assert_eq!(s.popup_x, 50.0);
        assert_eq!(s.popup_y, 42.0);

        // Settings from 0.7.0: Apps listed shortcuts and scripts, and there
        // was no Custom category. Apps becomes .exe only; odd formats are
        // cleaned.
        let old = r#"{
            "priority_order": [
                {"Extensions": {"name": "Apps", "extensions": ["exe", "bat", "cmd", "lnk", "url"]}},
                {"Extensions": {"name": "Custom", "extensions": [".PSD", " psd ", "*.ai", "", "toolongextensionname"]}}
            ]
        }"#;
        let mut s: Settings = serde_json::from_str(old).unwrap();
        s.clamp();
        assert_eq!(s.priority_order[0].ext_text().as_deref(), Some("exe"));
        assert_eq!(s.priority_order[1].ext_text().as_deref(), Some("psd · ai"));
        assert!(s.priority_order[1].is_custom());

        // Missing new fields from an older file use the defaults.
        let old: Settings = serde_json::from_str(r#"{"theme": "midnight", "history_enabled": true}"#).unwrap();
        assert_eq!(old.visible_rows, 5);
        assert_eq!(old.popup_x, 50.0);
        assert_eq!(old.popup_y, 42.0);
    }

    #[test]
    fn unknown_theme_falls_back_to_default() {
        let mut s = Settings::default();
        s.theme = "raycast_dark".to_string();
        s.clamp();
        assert_eq!(s.theme, "raycast");
        for id in ["raycast", "midnight", "graphite", "light"] {
            let mut t = Settings::default();
            t.theme = id.to_string();
            t.clamp();
            assert_eq!(t.theme, id);
        }
    }

    #[test]
    fn pins_survive_and_dedupe() {
        let mut s = Settings::default();
        s.pins = vec![
            Pin { name: "notes.txt".into(), path: r"C:\Users\me\notes.txt".into(), is_dir: false },
            Pin { name: "notes again".into(), path: r"c:\users\me\notes.txt".into(), is_dir: false },
            Pin { name: "empty".into(), path: "  ".into(), is_dir: false },
            Pin { name: "Projects".into(), path: r"C:\Users\me\Projects".into(), is_dir: true },
        ];
        let text = serde_json::to_string(&s).unwrap();
        let mut back: Settings = serde_json::from_str(&text).unwrap();
        back.clamp();
        assert_eq!(back.pins.len(), 2);
        assert_eq!(back.pins[0].name, "notes.txt");
        assert!(back.pins[1].is_dir);
        // Settings written by an older version keep working.
        let mut old: Settings = serde_json::from_str(r#"{"theme": "amoled", "max_results": 80}"#).unwrap();
        assert_eq!(old.max_results, 80);
        old.clamp();
        assert_eq!(old.theme, "raycast");
        assert!(old.pins.is_empty());
        assert!(old.pins_on_open);
    }

    #[test]
    fn serde_round_trip_and_back_compat() {
        let s = Settings::default();
        let text = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back.hotkey_clipboard, s.hotkey_clipboard);
        // Missing fields fall back to defaults.
        let old: Settings = serde_json::from_str(r#"{"max_results": 80}"#).unwrap();
        assert_eq!(old.max_results, 80);
        assert_eq!(old.hotkey_open, "Alt+Space");
        assert_eq!(old.priority_order, priority::default_order());
        assert!(!old.welcome_done);
    }

    #[test]
    fn priority_order_survives_and_clamps() {
        let mut s = Settings::default();
        s.priority_order = vec![PriorityKind::Folders, PriorityKind::AnyFile, PriorityKind::Folders];
        let text = serde_json::to_string(&s).unwrap();
        let mut back: Settings = serde_json::from_str(&text).unwrap();
        back.clamp();
        assert_eq!(back.priority_order, vec![PriorityKind::Folders, PriorityKind::AnyFile]);
        let mut empty = Settings::default();
        empty.priority_order.clear();
        empty.clamp();
        assert_eq!(empty.priority_order, priority::default_order());
    }
}
