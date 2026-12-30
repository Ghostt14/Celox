//! Celox main window: state, input handling, actions and window glue.
//!
//! One small Win32 top-level window, drawn with GDI+ into a 32 bpp DIB and
//! pushed with UpdateLayeredWindow (the same technique Edge-Drop uses).
//! The window stays hidden in the tray when not in use; the global hotkey
//! shows it in a few milliseconds because the process is already running.

use crate::bangs;
use crate::browser;
use crate::clipboard;
use crate::color;
use crate::format;
use crate::fsize;
use crate::gfx::{self, Gfx};
use crate::graph;
use crate::history::{ClipBody, ClipStore};
use crate::icons;
use crate::ipc::{self, BackendStatus, SearchRequest, SearchResponse, WM_APP_SEARCH};
use crate::mathexpr;
use crate::priority;
use crate::priority::PriorityKind;
use crate::search::{self, FileHit};
use crate::settings::{Pin, Settings, VISIBLE_ROWS_MAX, VISIBLE_ROWS_MIN};
use crate::shell;
use crate::thumbs::{self, Thumb};
use crate::util::{bitmap_info, wide};
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::mpsc::Sender;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::GdiPlus::GdipCreateHICONFromBitmap;
use windows_sys::Win32::System::DataExchange::{AddClipboardFormatListener, RemoveClipboardFormatListener};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForSystem, GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::{Shell_NotifyIconW, NOTIFYICONDATAW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const APP_CLASS: &str = "CeloxMain";

const WM_APP_TRAY: u32 = WM_APP + 11;
const WM_APP_SHOW: u32 = WM_APP + 12;
const WM_APP_BANGS: u32 = ipc::WM_APP_BANGS;
/// A second launch from the exe: show the welcome screen.
const WM_APP_RELAUNCH: u32 = WM_APP + 14;
/// Posted by `paint()`: one deferred, coalesced repaint.
const WM_APP_PAINT: u32 = WM_APP + 15;
/// Posted by a background Wikipedia lookup with a boxed `net::WikiReply`.
const WM_APP_WIKI: u32 = crate::net::WM_APP_WIKI;
const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_CARET: usize = 1;
const TIMER_FLASH: usize = 2;
const TIMER_EV: usize = 3;
const TIMER_WARM: usize = 4;
const TIMER_CLIP: usize = 5;
const TIMER_PREVIEW: usize = 6;
/// Drives the short green "copied" animation.
const TIMER_COPY: usize = 7;
/// Debounce before a Wikipedia lookup for the typed words starts.
const TIMER_WIKI: usize = 8;
const TRAY_ID: u32 = 1;

/// Shown in the top-right corner of Settings.
pub(crate) const VERSION: &str = "1.0.0";
/// How long the green copy animation lasts (milliseconds).
pub(crate) const COPY_FX_MS: u64 = 900;

// Logical layout in dp (scaled by the monitor DPI at draw time).
pub(crate) const BAR_H: f32 = 62.0;
pub(crate) const ROW_H: f32 = 52.0;
/// Height of the header of a unified graph card (icon, equation, subtitle).
pub(crate) const GRAPH_HEAD_H: f32 = 62.0;
/// Padding between the graph bitmap and the card edge.
pub(crate) const GRAPH_PAD: f32 = 12.0;
/// Pixel size the inline graph is rendered at (matches the card's inner box).
pub(crate) const GRAPH_IMG_W: u32 = 596;
/// 2D explicit curves use a wide image; 3D surfaces and implicit curves use
/// a taller one so the drawing has more room.
pub(crate) const GRAPH_IMG_H: u32 = 196;
pub(crate) const GRAPH_IMG_H_TALL: u32 = 280;
/// Height of the colour bar that makes up a colour row.
pub(crate) const COLOR_SWATCH_H: f32 = 84.0;
/// Height of the summary text under the header of a Wikipedia card.
pub(crate) const WIKI_BODY_H: f32 = 62.0;
/// Image preview zoom limits (`1.0` = the whole image fits the card).
pub(crate) const IMG_ZOOM_MIN: f32 = 1.0;
pub(crate) const IMG_ZOOM_MAX: f32 = 6.0;
pub(crate) const LIST_W: f32 = 640.0;
pub(crate) const PANE_W: f32 = 320.0;
/// The preview pane is wider while an image is shown, so the image is bigger.
pub(crate) const PANE_W_IMAGE: f32 = 460.0;
pub(crate) const PANE_BODY_MIN: f32 = 196.0;
pub(crate) const EMPTY_BODY_H: f32 = 78.0;
pub(crate) const SETTINGS_W: f32 = 640.0;
pub(crate) const SETTINGS_H: f32 = 600.0;
pub(crate) const PANEL_RADIUS: f32 = 16.0;
pub(crate) const WELCOME_W: f32 = 640.0;
pub(crate) const WELCOME_H: f32 = 600.0;

/// The three sliders of the Settings page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SliderKind {
    /// Visible result rows, 3 to 8.
    Rows,
    /// Maximum file results per search, 10 to 200 in steps of 10.
    Max,
    /// Maximum saved clipboard items, 10 to 200 in steps of 10.
    Clip,
}

impl SliderKind {
    pub(crate) fn idx(self) -> usize {
        match self {
            SliderKind::Rows => 0,
            SliderKind::Max => 1,
            SliderKind::Clip => 2,
        }
    }
}

/// What the left mouse button is dragging right now.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Drag {
    List { grab: f32 },
    Settings { grab: f32 },
    /// A Settings slider being dragged.
    Slider(SliderKind),
    /// The settings page itself, dragged to a new popup position (screen
    /// pixels from the panel's top-left corner to the mouse).
    MovePanel { grab_x: f32, grab_y: f32 },
    /// Selecting text in the search bar with the mouse.
    SelectText,
    /// Dragging a 3D graph to rotate it (last mouse position in dp).
    RotateGraph { last_x: f32, last_y: f32 },
    /// Dragging a zoomed preview image to move it (last mouse position in dp).
    PanImage { last_x: f32, last_y: f32 },
}

/// Scrollbar geometry in panel dp coordinates, recorded while drawing.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ScrollbarGeom {
    pub track_y: f32,
    pub track_h: f32,
    pub thumb_h: f32,
    pub max_scroll: f32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum View {
    Search,
    Clipboard,
    Settings,
    Welcome,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Cmd {
    Settings,
    /// The clipboard history (labelled "Search History").
    Clipboard,
    /// Clear the clipboard history without opening Settings.
    ClearHistory,
    /// Capture the whole screen and copy the image to the clipboard.
    Screenshot,
    /// Pick a colour from the screen and copy its hex code.
    ColorPicker,
    Quit,
}

impl Cmd {
    /// Words that match this command in the search box.
    pub(crate) fn keywords(self) -> &'static [&'static str] {
        match self {
            Cmd::Settings => &["settings", "preferences", "prefs", "options"],
            Cmd::Clipboard => &[
                "history",
                "search history",
                "clipboard",
                "clipboard history",
                "clips",
                "clip",
                "copied",
                "recent",
                "recent files",
            ],
            Cmd::ClearHistory => &["clear history", "clear clipboard", "clear all history"],
            Cmd::Screenshot => &[
                "screenshot",
                "screen capture",
                "screen shot",
                "capture screen",
                "screencapture",
            ],
            Cmd::ColorPicker => &[
                "color picker",
                "colour picker",
                "colorpicker",
                "eyedropper",
                "pick color",
                "pick colour",
            ],
            Cmd::Quit => &["quit", "exit", "close"],
        }
    }

    /// The command that is the first option for a typed query: "Open
    /// Settings" for "settings", "Clear History" for "clear history" and
    /// "Search History" (the clipboard history) for "history".
    pub(crate) fn top_for(query_lower: &str) -> Option<Cmd> {
        match priority::top_command(query_lower)? {
            "settings" => Some(Cmd::Settings),
            "clear_history" => Some(Cmd::ClearHistory),
            "clipboard" => Some(Cmd::Clipboard),
            "screenshot" => Some(Cmd::Screenshot),
            "color_picker" => Some(Cmd::ColorPicker),
            _ => None,
        }
    }
}

/// A 2D curve, 3D surface or implicit equation row. The graph is drawn
/// under the row in the result list and again in the Tab preview pane.
#[derive(Clone, Debug)]
pub(crate) struct GraphRow {
    /// `y = f(x)`, `z = f(x, y)` or `lhs = rhs`.
    pub title: String,
    pub is_3d: bool,
    /// Right-hand side of an explicit graph (`y = expr`).
    pub expr: String,
    /// Left and right side of an implicit equation (`lhs = rhs`).
    pub implicit: Option<(String, String)>,
    /// Parameters the graph uses, with their current values: the stand-in
    /// values first, or the numbers the user typed in the preview, e.g.
    /// `[('a', 1.0), ('b', 0.0), ('c', 0.0)]`. Empty for plain graphs.
    pub params: Vec<(char, f64)>,
    /// Parameters the user gave a value to in the Tab preview.
    pub given: Vec<char>,
}

impl GraphRow {
    fn function(expr: String, is_3d: bool, params: Vec<(char, f64)>) -> Self {
        let title = if is_3d { format!("z = {expr}") } else { format!("y = {expr}") };
        Self { title, is_3d, expr, implicit: None, params, given: Vec::new() }
    }
    fn implicit(lhs: String, rhs: String, is_3d: bool, params: Vec<(char, f64)>) -> Self {
        let title = format!("{lhs} = {rhs}");
        Self { title, is_3d, expr: String::new(), implicit: Some((lhs, rhs)), params, given: Vec::new() }
    }
    pub(crate) fn key(&self) -> String {
        let base = match &self.implicit {
            Some((l, r)) => format!("implicit:{}{l}={r}", if self.is_3d { "3d:" } else { "" }),
            None => format!("{}:{expr}", if self.is_3d { "3d" } else { "2d" }, expr = self.expr),
        };
        if self.params.is_empty() {
            base
        } else {
            let vals = self
                .params
                .iter()
                .map(|(c, v)| format!("{c}={v:.6}"))
                .collect::<Vec<_>>()
                .join(",");
            format!("{base}|{vals}")
        }
    }
    /// Parameters that still use their stand-in value.
    fn assumed_params(&self) -> Vec<(char, f64)> {
        self.params.iter().copied().filter(|(c, _)| !self.given.contains(c)).collect()
    }
    /// Parameters the user set in the preview.
    fn given_params(&self) -> Vec<(char, f64)> {
        self.params.iter().copied().filter(|(c, _)| self.given.contains(c)).collect()
    }
    /// `a = 1, b = 0, c = 0` for the values this graph assumes, or empty.
    pub(crate) fn assumed_text(&self) -> String {
        params_text(&self.assumed_params())
    }
    /// Gives parameter `c` the value `value` (typed in the preview).
    pub(crate) fn set_param(&mut self, c: char, value: f64) {
        if let Some(p) = self.params.iter_mut().find(|(k, _)| *k == c) {
            p.1 = value;
        }
        if !self.given.contains(&c) {
            self.given.push(c);
            self.given.sort_unstable();
        }
    }
    /// Facts shown in the Tab preview below the graph: one `Label: value`
    /// line per fact, so the pane can show them in a neat two-column list.
    /// The equation and the graph itself are not repeated there (the result
    /// row already shows them).
    fn info_lines(&self, data: Option<&graph::GraphImageData>) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let kind = match (&self.implicit, self.is_3d) {
            (Some(_), true) => "3D implicit surface",
            (Some(_), false) => "2D implicit curve",
            (None, true) => "3D surface",
            (None, false) => "2D curve",
        };
        out.push(format!("Type: {kind}"));
        let axis = |label: &str, r: Option<(f64, f64)>| -> Option<String> {
            r.map(|(a, b)| format!("{label}: {} to {}", trim_num(a), trim_num(b)))
        };
        match data {
            Some(d) => {
                if let Some(l) = axis("x range", d.x_range) {
                    out.push(l);
                }
                if let Some(l) = axis("y range", d.y_range) {
                    out.push(l);
                }
                if self.is_3d {
                    if let Some(l) = axis("z range", d.z_range) {
                        out.push(l);
                    }
                }
            }
            None => out.push("View: no curve or surface was found".to_string()),
        }
        if let Some(d) = data {
            if let Some(l) = axis("x span", d.x_extent) {
                out.push(l);
            }
            if let Some(l) = axis("y span", d.y_extent) {
                out.push(l);
            }
            if self.is_3d {
                if let Some(l) = axis("z span", d.z_extent) {
                    out.push(l);
                }
            }
        }
        out.push(if self.is_3d {
            "Axes: x red · y green · z blue".to_string()
        } else {
            "Axes: x red · y green".to_string()
        });
        let assumed = self.assumed_params();
        if !assumed.is_empty() {
            out.push(format!("Assumed: {}", params_text(&assumed)));
        }
        let given = self.given_params();
        if !given.is_empty() {
            out.push(format!("You set: {}", params_text(&given)));
        }
        out
    }
    /// Renders the graph and computes its facts (no GDI+ bitmap).
    fn render_data(
        &self,
        th: &crate::ui::Theme,
        w: u32,
        h: u32,
        cam: graph::Camera3d,
    ) -> Option<(graph::GraphImageData, Vec<String>)> {
        let colors = graph_colors(th);
        let data = match &self.implicit {
            Some((l, r)) => {
                // Values typed in the preview replace the stand-in values.
                let lhs = mathexpr::parse_expression(l)?.with_params(&self.params);
                let rhs = mathexpr::parse_expression(r)?.with_params(&self.params);
                if self.is_3d {
                    graph::render_implicit_3d_cam(&lhs, &rhs, w, h, colors, cam)
                } else {
                    graph::render_implicit(&lhs, &rhs, w, h, colors)
                }
            }
            None => {
                let ex = mathexpr::parse_expression(&self.expr)?.with_params(&self.params);
                if self.is_3d {
                    graph::render_3d_cam(&ex, w, h, colors, cam)
                } else {
                    graph::render(&ex, false, w, h, colors)
                }
            }
        }?;
        let info = self.info_lines(Some(&data));
        Some((data, info))
    }
    pub(crate) fn render(&self, th: &crate::ui::Theme, w: u32, h: u32, cam: graph::Camera3d) -> Option<GraphImage> {
        let (data, info) = self.render_data(th, w, h, cam)?;
        GraphImage::new(data, info)
    }
    /// The facts shown in the Tab preview. The graph image itself is not
    /// drawn again there: the result list already shows it.
    pub(crate) fn render_info(&self, th: &crate::ui::Theme, w: u32, h: u32, cam: graph::Camera3d) -> Vec<String> {
        match self.render_data(th, w, h, cam) {
            Some((_, info)) => info,
            None => {
                let mut lines = self.info_lines(None);
                lines.insert(
                    0,
                    "Notice: no curve or surface was found for this equation in the checked ranges.".to_string(),
                );
                lines
            }
        }
    }
}

/// `a = 1, b = 0, c = 0` for a list of parameters and assumed values.
pub(crate) fn params_text(params: &[(char, f64)]) -> String {
    params
        .iter()
        .map(|(c, v)| format!("{c} = {}", trim_num(*v)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Number text without trailing zeros, e.g. `-4`, `4.5`, `0`.
pub(crate) fn trim_num(v: f64) -> String {
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

/// A colour value typed as text (`#ff6347`, `rgb(255, 99, 71)`). The list
/// shows only a colour bar; the Tab preview lists the same colour in other
/// colour types (hex, RGB, HSL, HSV).
#[derive(Clone, Debug)]
pub(crate) struct ColorRow {
    /// The text the user typed.
    pub input: String,
    pub color: color::ColorValue,
}

#[derive(Clone, Debug)]
pub(crate) enum Row {
    /// A math result: `text` is the computed value (copied on Enter),
    /// `input` the expression that was typed (`1/2`, `2^10`) for the visual
    /// equation `input = text`.
    Math { text: String, input: Option<String> },
    /// Valid math with no finite result, e.g. division by zero. The UI
    /// shows the reason and the Tab preview explains what to check.
    MathError(mathexpr::MathError),
    /// A 2D curve `y = f(x)`, 3D surface `z = f(x, y)` or implicit equation.
    Graph(GraphRow),
    /// A colour value: a colour bar in the list, facts in the Tab preview.
    Color(ColorRow),
    /// A Wikipedia summary fetched for a typed word or phrase: one card in
    /// the list with its title, description and article start.
    Wiki(crate::wiki::WikiSummary),
    Command(Cmd),
    File(FileHit),
    /// A pinned result, shown at the top of the list.
    Pinned(FileHit),
    /// A web search row. `title` and `detail` are written when the row is
    /// built, so history entries keep their own text. `native` holds the
    /// query for the browser's own search engine (no fixed URL); bang rows
    /// keep their concrete `url`.
    Web {
        url: String,
        native: Option<String>,
        title: String,
        detail: String,
    },
    Clip(u64),
}

/// Pixel height of a graph row's inline image: 3D surfaces and implicit
/// equations use the tall image.
pub(crate) fn graph_img_h(gr: &GraphRow) -> u32 {
    if gr.is_3d || gr.implicit.is_some() {
        GRAPH_IMG_H_TALL
    } else {
        GRAPH_IMG_H
    }
}

/// Height of a row in the result list: a graph row is one card that holds
/// the equation header and the graph image under a divider; a Wikipedia
/// row is one card that holds its title and summary; a colour row is only
/// its colour bar.
pub(crate) fn row_height(row: &Row) -> f32 {
    match row {
        Row::Graph(g) => GRAPH_HEAD_H + graph_img_h(g) as f32 + 2.0 * GRAPH_PAD,
        Row::Color(_) => COLOR_SWATCH_H + 8.0,
        Row::Wiki(_) => GRAPH_HEAD_H + WIKI_BODY_H,
        _ => ROW_H,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum HotkeySlot {
    Open,
    Clipboard,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Hit {
    Row(usize),
    /// Drag handle of the inline 3D graph of result row `i`.
    RotateInline(usize),
    /// The image shown in the preview pane: drag it to move a zoomed image.
    ImageArea,
    /// One parameter input box of a graph preview (index in `pv.params`).
    ParamField(usize),
    /// The pin button on the right of a result row.
    Pin(usize),
    Gear,
    PvAction(u8),
    Back,
    ToggleStartup,
    ToggleClipboard,
    ClrClip,
    /// The "Visible results" slider in Settings.
    SliderRows,
    /// The "Results per search" slider in Settings.
    SliderMax,
    /// The "History size" slider in Settings.
    SliderClip,
    /// The search text field of the launcher or of Settings.
    SearchBar,
    /// The Move button of the Popup card (drag the search-box handle).
    MovePopup,
    /// The search box shown on the settings page while the popup is moved.
    MoveBar,
    /// Open the custom-format editor of the Result priority row.
    PrioEdit(usize),
    CustomSave,
    CustomCancel,
    HotOpen,
    HotClip,
    RetryEv,
    DownloadEv,
    StartEv,
    GetStarted,
    ShowWelcome,
    TogglePinsOpen,
    SetTheme(usize),
    ScrollList,
    ScrollSettings,
    PrioUp(usize),
    PrioDown(usize),
    PrioRemove(usize),
    PrioAdd(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PreviewKind {
    /// A file or folder card with a thumbnail or a shell icon.
    Thumb,
    /// A text card (web row, command, clipboard text, math error).
    Text,
    /// An image with zoom and pan. No title, meta or path.
    Image,
}

/// Geometry of the image preview recorded while drawing (dp). Used to keep
/// the zoomed image inside its card when it is dragged.
#[derive(Clone, Copy)]
pub(crate) struct ImageView {
    pub w: f32,
    pub h: f32,
    /// Size of the image at zoom 1 (it fits the card).
    pub base_w: f32,
    pub base_h: f32,
}

pub(crate) struct PreviewAction {
    pub id: u8,
    pub icon: &'static str,
    pub label: String,
    pub key: String,
}

pub(crate) struct PreviewData {
    pub key: String,
    pub kind: PreviewKind,
    pub title: String,
    pub meta: String,
    pub path: String,
    pub body_text: Option<String>,
    pub icon_asset: &'static str,
    /// Path + is_dir for the Windows shell icon fallback in the preview pane.
    pub icon_path: Option<(String, bool)>,
    pub badge: (&'static str, u32),
    pub actions: Vec<PreviewAction>,
    /// Thumbnail of an image preview (shared with the row thumbnail cache).
    pub thumb: Option<Rc<Thumb>>,
    /// Lower-case path of the image an image preview shows; used to match
    /// the background thumbnail and folder size answers.
    pub source: String,
    /// Parameters of a graph and their current values (input boxes in the
    /// info card). Empty for everything else.
    pub params: Vec<(char, f64)>,
    /// Facts listed in the info card as `Label: value` lines.
    pub info: Vec<String>,
    /// Colour swatch drawn at the top of a colour preview card.
    pub swatch: Option<(u8, u8, u8, f32)>,
    /// Pixel size of a clipboard image preview (file images get theirs from
    /// the decoded thumbnail). Zero when unknown.
    pub dims: (u32, u32),
}

/// A rendered graph bitmap. The GDI+ bitmap borrows `pixels`; `bmp` is freed
/// on drop.
pub(crate) struct GraphImage {
    pub bmp: *mut c_void,
    pub w: u32,
    pub h: u32,
    /// Graph background colour (for tick label backdrops).
    pub bg: [u8; 3],
    /// Axis letters (x, y, z) and numeric ticks at their place over the
    /// bitmap (output pixels).
    pub labels: Vec<graph::GraphLabel>,
    /// Important facts for the Tab preview: equation, type, shown ranges,
    /// drawn span, axis colours, assumed parameter values.
    pub info: Vec<String>,
    pixels: Box<[u8]>,
}

impl GraphImage {
    pub(crate) fn new(data: graph::GraphImageData, info: Vec<String>) -> Option<Self> {
        gfx::ensure_started();
        let bg = data.bg;
        let pixels: Box<[u8]> = data.bgra.into_boxed_slice();
        let bmp = gfx::make_bgra_bitmap(data.w, data.h, &pixels);
        if bmp.is_null() {
            return None;
        }
        Some(Self {
            bmp,
            w: data.w,
            h: data.h,
            bg,
            labels: data.labels,
            info,
            pixels,
        })
    }
}

impl Drop for GraphImage {
    fn drop(&mut self) {
        gfx::free_bitmap(self.bmp);
        let _ = &self.pixels;
    }
}

/// A short notice in the search bar (not a pop-up), e.g. "Removed from
/// history" or an error. Copies use the green copy animation instead.
pub(crate) struct Flash {
    pub text: String,
    pub until_ms: u64,
}

/// What the green copy animation is drawn on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CopyFxTarget {
    /// Result row `i` of the current list.
    Row(usize),
    /// The search bar (Ctrl+C / Ctrl+X on selected text).
    Bar,
}


/// The short green "copied" animation: a tinted row and a popping check.
#[derive(Clone, Copy)]
pub(crate) struct CopyFx {
    pub target: CopyFxTarget,
    pub start_ms: u64,
}

/// The DuckDuckGo bang that currently owns the search bar: a plain box with
/// the exact command (`!yt`) replaces the typed `!trigger ` prefix while the
/// search words are typed after it. Shown only after the space that activates
/// the bang.
#[derive(Clone)]
pub(crate) struct ActiveBang {
    /// The exact command as typed, without the trailing space: `!yt`.
    pub command: String,
    /// Bytes of the query taken by the leading `!trigger` and its space.
    pub prefix_len: usize,
}

/// Formats being typed for the "Custom" priority category.
pub(crate) struct CustomEdit {
    pub index: usize,
    pub text: String,
}

/// The Wikipedia answer (or pending lookup) for one typed query.
pub(crate) struct WikiState {
    /// The query the answer belongs to.
    pub query: String,
    /// `None` while the lookup runs or when nothing was found.
    pub summary: Option<crate::wiki::WikiSummary>,
}

/// Text being typed into one parameter box of a graph preview.
#[derive(Clone)]
pub(crate) struct ParamEdit {
    /// Result row of the graph.
    pub row: usize,
    /// Parameter letter (`a`, `b`, ...).
    pub param: char,
    pub text: String,
    /// True until the first character is typed: the first key replaces the
    /// shown value instead of adding to it.
    pub fresh: bool,
}

struct Layer {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut c_void,
    w: i32,
    h: i32,
}

impl Layer {
    fn new() -> Self {
        Self {
            dc: std::ptr::null_mut(),
            bmp: std::ptr::null_mut(),
            old: std::ptr::null_mut(),
            bits: std::ptr::null_mut(),
            w: 0,
            h: 0,
        }
    }

    fn ensure(&mut self, w: i32, h: i32) -> bool {
        if w <= 0 || h <= 0 {
            return false;
        }
        if !self.dc.is_null() && self.w == w && self.h == h {
            return true;
        }
        self.free();
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            if screen.is_null() {
                return false;
            }
            let dc = CreateCompatibleDC(screen);
            let bmi = bitmap_info(w, h);
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(screen, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            ReleaseDC(std::ptr::null_mut(), screen);
            if dc.is_null() || bmp.is_null() || bits.is_null() {
                if !bmp.is_null() {
                    DeleteObject(bmp);
                }
                if !dc.is_null() {
                    DeleteDC(dc);
                }
                return false;
            }
            self.old = SelectObject(dc, bmp);
            self.dc = dc;
            self.bmp = bmp;
            self.bits = bits;
            self.w = w;
            self.h = h;
        }
        true
    }

    fn free(&mut self) {
        unsafe {
            if !self.dc.is_null() {
                if !self.old.is_null() {
                    SelectObject(self.dc, self.old);
                }
                DeleteDC(self.dc);
            }
            if !self.bmp.is_null() {
                DeleteObject(self.bmp);
            }
        }
        self.dc = std::ptr::null_mut();
        self.bmp = std::ptr::null_mut();
        self.old = std::ptr::null_mut();
        self.bits = std::ptr::null_mut();
        self.w = 0;
        self.h = 0;
    }

    fn present(&self, hwnd: HWND, x: i32, y: i32, w: i32, h: i32) {
        if self.dc.is_null() {
            return;
        }
        let dst = POINT { x, y };
        let size = SIZE { cx: w, cy: h };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            UpdateLayeredWindow(hwnd, std::ptr::null_mut(), &dst, &size, self.dc, &src, 0, &blend, ULW_ALPHA);
        }
    }
}

pub struct App {
    hwnd: HWND,
    pub(crate) scale: f32,
    work: RECT,
    pub(crate) settings_scroll: f32,
    pub(crate) settings_max_scroll: f32,
    layer: Layer,
    visible: bool,
    shown: bool,
    pub(crate) view: View,
    pub(crate) prev_view: View,
    pub(crate) query: String,
    pub(crate) cursor: usize,
    pending_hi: Option<u16>,
    pub(crate) results: Vec<Row>,
    pub(crate) selected: usize,
    /// First visible row of the result list, in dp (pixel scrolling).
    pub(crate) scroll_px: f32,
    pub(crate) list_scrollbar: Option<ScrollbarGeom>,
    pub(crate) settings_scrollbar: Option<ScrollbarGeom>,
    pub(crate) drag: Option<Drag>,
    /// True while the built-in fallback index is still filling: the UI asks
    /// again for the same query so results fill in.
    warming: bool,
    pub(crate) preview_open: bool,
    /// Clickable regions in dp coordinates, rebuilt on every paint.
    pub(crate) hits: Vec<(f32, f32, f32, f32, Hit)>,
    pub(crate) hover: Option<Hit>,
    pub(crate) status: BackendStatus,
    pub(crate) flash: Option<Flash>,
    /// Active green copy animation, if any (see `TIMER_COPY`).
    pub(crate) copy_fx: Option<CopyFx>,
    /// The quick-search bang shown as a plain command box in the search bar,
    /// if any (only after the space that activates it).
    pub(crate) bang: Option<ActiveBang>,
    /// Zoom of the image preview (1 = whole image fits) and its pan offset.
    pub(crate) img_zoom: f32,
    pub(crate) img_pan: (f32, f32),
    /// Geometry of the image preview, recorded while drawing.
    pub(crate) img_view: Option<ImageView>,
    /// Camera of the 3D graphs (shared by the inline card and the preview).
    pub(crate) cam3d: graph::Camera3d,
    pub(crate) settings: Settings,
    /// DuckDuckGo bangs (`!yt cats`). Loaded on demand while the window is
    /// shown, the first time a query starts with `!`.
    pub(crate) bangs: Vec<bangs::Bang>,
    bangs_loaded: bool,
    /// Slider track geometry recorded while drawing Settings, per
    /// `SliderKind::idx()`: left and right x of the knob travel (panel dp).
    pub(crate) sliders: [Option<(f32, f32)>; 3],
    /// Formats being typed for the Custom priority category.
    pub(crate) custom_edit: Option<CustomEdit>,
    /// Start of the selected text in the search bar (byte offset); `None`
    /// when nothing is selected.
    pub(crate) sel_anchor: Option<usize>,
    /// True while a repaint is already queued (see `paint`).
    paint_pending: bool,
    /// Remaining retries when the clipboard was busy during a copy.
    clip_retry: u8,
    /// Character boundaries of the search bar text with their x position in
    /// dp, recorded while drawing (mouse clicks and selection).
    pub(crate) bar_carets: Vec<(usize, f32)>,
    /// True while the settings page is dragged to a new popup position.
    pub(crate) moving: bool,
    /// True after keyboard navigation: the mouse cursor is ignored (no
    /// hover highlight, no selection change) until it moves to another item.
    pub(crate) kbd_nav: bool,
    pub(crate) capturing: Option<HotkeySlot>,
    pub(crate) hotkey_err: Option<String>,
    pub(crate) clip: ClipStore,
    pub(crate) preview: Option<PreviewData>,
    /// Parameter box of a graph preview that has keyboard focus.
    pub(crate) param_edit: Option<ParamEdit>,
    /// Cached wrapped lines of the current preview text (key, lines).
    pub(crate) preview_wrap: Option<(String, Vec<String>)>,
    /// True when a delayed preview rebuild is scheduled.
    preview_pending: bool,
    /// The graph drawn under the inline graph row (theme:key, bitmap).
    pub(crate) inline_graph: Option<(String, GraphImage)>,
    /// Wikipedia summary for the current typed query, if any.
    pub(crate) wiki: Option<WikiState>,
    /// Cached background pixels (shadow, panel gradient, border).
    bg_pixels: Box<[u8]>,
    bg_key: Option<(i32, i32, String)>,
    pub(crate) caret_on: bool,
    pub(crate) now_ms: u64,
    tx: Sender<SearchRequest>,
    gen: u64,
    hits_files: Vec<FileHit>,
    mouse_tracking: bool,
    tray_icon: HICON,
    taskbar_created_msg: u32,
    everything_created_msg: u32,
}

impl Drop for App {
    fn drop(&mut self) {
        self.layer.free();
        if !self.tray_icon.is_null() {
            unsafe {
                DestroyIcon(self.tray_icon);
            }
        }
    }
}

pub fn run(show_welcome: bool) {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hinst = GetModuleHandleW(std::ptr::null());
        let class = wide(APP_CLASS);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: std::ptr::null_mut(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
            hIconSm: std::ptr::null_mut(),
        };
        RegisterClassExW(&wc);
        let title = wide("Celox");
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            10,
            10,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return;
        }
        let app_ptr = Box::into_raw(Box::new(App::new(hwnd)));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
        let app = &mut *app_ptr;
        app.init(show_welcome);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        drop(Box::from_raw(app_ptr));
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let app = &mut *ptr;
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            BeginPaint(hwnd, &mut ps);
            EndPaint(hwnd, &ps);
            0
        }
        WM_CHAR => {
            app.on_char(wp as u16);
            0
        }
        WM_KEYDOWN => {
            app.on_key(wp as u32);
            0
        }
        WM_SYSKEYDOWN => {
            if app.capturing.is_some() {
                app.on_key(wp as u32);
                0
            } else {
                DefWindowProcW(hwnd, msg, wp, lp)
            }
        }
        WM_SYSCHAR => DefWindowProcW(hwnd, msg, wp, lp),
        WM_MOUSEMOVE => {
            let x = (lp as i16) as f32;
            let y = ((lp >> 16) as i16) as f32;
            app.on_mouse_move(x, y);
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lp as i16) as f32;
            let y = ((lp >> 16) as i16) as f32;
            app.on_click(x, y);
            0
        }
        WM_LBUTTONUP => {
            app.on_mouse_up();
            0
        }
        WM_RBUTTONDOWN => 0,
        WM_RBUTTONUP => 0,
        WM_CAPTURECHANGED => {
            app.cancel_drag();
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp >> 16) as i16) as i32;
            let sx = ((lp & 0xFFFF) as u16 as i16) as i32;
            let sy = (((lp >> 16) & 0xFFFF) as u16 as i16) as i32;
            // The wheel message carries screen coordinates; the hits use
            // client coordinates. Without this the wheel never finds the
            // image under the cursor and zooms nothing.
            let mut pt = POINT { x: sx, y: sy };
            unsafe {
                ScreenToClient(hwnd, &mut pt);
            }
            app.on_wheel(delta, pt.x as f32, pt.y as f32);
            0
        }
        WM_MOUSELEAVE => {
            app.on_mouse_leave();
            0
        }
        WM_KILLFOCUS => {
            if app.visible {
                app.hide_window();
            }
            0
        }
        WM_TIMER => {
            app.on_timer(wp);
            0
        }
        WM_HOTKEY => {
            app.on_hotkey(wp as i32);
            0
        }
        WM_APP_SEARCH => {
            if lp != 0 {
                let resp = *Box::from_raw(lp as *mut SearchResponse);
                app.on_search(resp);
            }
            0
        }
        WM_CLIPBOARDUPDATE => {
            app.on_clipboard_update();
            0
        }
        WM_APP_TRAY => {
            app.on_tray(lp as u32);
            0
        }
        WM_APP_SHOW => {
            app.show_launcher();
            0
        }
        WM_APP_RELAUNCH => {
            app.show_window(View::Welcome);
            0
        }
        WM_APP_PAINT => {
            app.paint_pending = false;
            app.paint_now();
            0
        }
        WM_APP_BANGS => {
            app.reload_bangs();
            0
        }
        WM_APP_WIKI => {
            if lp != 0 {
                let reply = *Box::from_raw(lp as *mut crate::net::WikiReply);
                app.on_wiki(reply);
            }
            0
        }
        thumbs::WM_APP_THUMB => {
            if lp != 0 {
                let done = *Box::from_raw(lp as *mut thumbs::ThumbDone);
                app.on_thumb(done);
            }
            0
        }
        fsize::WM_APP_SIZE => {
            if lp != 0 {
                let msg = *Box::from_raw(lp as *mut fsize::SizeMsg);
                app.on_folder_size(msg);
            }
            0
        }
        WM_SETCURSOR => {
            if app.hover.is_some() && !app.kbd_nav {
                SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_HAND));
                1
            } else {
                DefWindowProcW(hwnd, msg, wp, lp)
            }
        }
        WM_DESTROY => {
            app.on_destroy();
            0
        }
        _ => {
            if app.taskbar_created_msg != 0 && msg == app.taskbar_created_msg {
                app.tray_add();
                0
            } else if app.everything_created_msg != 0 && msg == app.everything_created_msg {
                // Everything just started: refresh the connection right away.
                app.probe_backend();
                0
            } else {
                DefWindowProcW(hwnd, msg, wp, lp)
            }
        }
    }
}

impl App {
    fn new(hwnd: HWND) -> Self {
        let tx = ipc::spawn_worker(hwnd);
        thumbs::set_hwnd(hwnd);
        fsize::set_hwnd(hwnd);
        Self {
            hwnd,
            scale: 1.0,
            work: RECT { left: 0, top: 0, right: 1920, bottom: 1080 },
            settings_scroll: 0.0,
            settings_max_scroll: 0.0,
            layer: Layer::new(),
            visible: false,
            shown: false,
            view: View::Search,
            prev_view: View::Search,
            query: String::new(),
            cursor: 0,
            pending_hi: None,
            results: Vec::new(),
            selected: 0,
            scroll_px: 0.0,
            list_scrollbar: None,
            settings_scrollbar: None,
            drag: None,
            warming: false,
            preview_open: false,
            hits: Vec::new(),
            hover: None,
            status: BackendStatus::offline(),
            flash: None,
            copy_fx: None,
            bang: None,
            img_zoom: 1.0,
            img_pan: (0.0, 0.0),
            img_view: None,
            cam3d: graph::Camera3d::default(),
            settings: Settings::load(),
            bangs: Vec::new(),
            bangs_loaded: false,
            sliders: [None; 3],
            custom_edit: None,
            sel_anchor: None,
            paint_pending: false,
            clip_retry: 0,
            bar_carets: Vec::new(),
            moving: false,
            kbd_nav: false,
            capturing: None,
            hotkey_err: None,
            // Loaded from disk only while the window is visible (low idle RAM).
            clip: ClipStore::default(),
            preview: None,
            param_edit: None,
            preview_wrap: None,
            preview_pending: false,
            inline_graph: None,
            wiki: None,
            bg_pixels: Box::new([]),
            bg_key: None,
            caret_on: true,
            now_ms: clipboard::now_ms(),
            tx,
            gen: 0,
            hits_files: Vec::new(),
            mouse_tracking: false,
            tray_icon: std::ptr::null_mut(),
            taskbar_created_msg: 0,
            everything_created_msg: 0,
        }
    }

    fn init(&mut self, show_welcome: bool) {
        let dpi = unsafe { GetDpiForSystem() };
        if dpi > 0 {
            self.scale = dpi as f32 / 96.0;
        }
        // An older Start with Windows entry has no `--startup` switch: add
        // it so a boot launch stays hidden in the tray.
        if let Some(entry) = shell::startup_entry() {
            if !entry.to_ascii_lowercase().contains(shell::STARTUP_ARG) {
                shell::set_startup(true);
            }
        }
        let msg = wide("TaskbarCreated");
        self.taskbar_created_msg = unsafe { RegisterWindowMessageW(msg.as_ptr()) };
        let created = wide("EVERYTHING_IPC_CREATED");
        self.everything_created_msg = unsafe { RegisterWindowMessageW(created.as_ptr()) };
        unsafe {
            AddClipboardFormatListener(self.hwnd);
        }
        // Remove leftover clipboard images that no entry references. The
        // history itself is not kept in memory until the window is shown.
        {
            let store = ClipStore::load(&Settings::clip_history_path());
            let keep_owned: Vec<String> = store.image_files().into_iter().map(str::to_string).collect();
            let keep: Vec<&str> = keep_owned.iter().map(String::as_str).collect();
            clipboard::cleanup_images(&Settings::clip_dir(), &keep);
        }
        self.tray_add();
        self.register_hotkeys();
        // Ask the worker for the current Everything status.
        self.probe_backend();
        // A launch from the exe (first launch or not) shows the welcome
        // screen. The quick command, the tray icon and a start with Windows
        // go straight to the search bar (or stay hidden in the tray).
        if show_welcome {
            self.show_window(View::Welcome);
        } else {
            trim_working_set();
        }
    }

    fn probe_backend(&self) {
        let _ = self.tx.send(SearchRequest {
            gen: self.gen,
            query: String::new(),
            max: self.settings.max_results,
            clear: false,
        });
    }

    // ------------------------------------------------------------------
    // Window show / hide
    // ------------------------------------------------------------------

    fn show_launcher(&mut self) {
        self.show_window(View::Search);
    }

    fn show_window(&mut self, view: View) {
        self.now_ms = clipboard::now_ms();
        // Clipboard history lives in memory only while the window is shown.
        // The bang list loads on demand, the first time a query starts with !.
        self.clip = ClipStore::load(&Settings::clip_history_path());
        self.bangs = Vec::new();
        self.bangs.shrink_to_fit();
        self.bangs_loaded = false;
        self.clip_retry = 0;
        unsafe {
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            let work = if GetMonitorInfoW(mon, &mut mi) != 0 {
                mi.rcWork
            } else {
                RECT { left: 0, top: 0, right: 1920, bottom: 1080 }
            };
            self.work = work;
            let dpi = GetDpiForWindow(self.hwnd);
            if dpi > 0 {
                self.scale = dpi as f32 / 96.0;
            }
        }
        self.view = view;
        self.prev_view = View::Search;
        self.query.clear();
        self.cursor = 0;
        self.pending_hi = None;
        self.selected = 0;
        self.scroll_px = 0.0;
        self.drag = None;
        self.warming = false;
        self.preview_open = false;
        self.preview = None;
        self.param_edit = None;
        self.preview_wrap = None;
        self.preview_pending = false;
        self.capturing = None;
        self.hotkey_err = None;
        self.flash = None;
        self.copy_fx = None;
        self.bang = None;
        self.wiki = None;
        self.img_zoom = 1.0;
        self.img_pan = (0.0, 0.0);
        self.img_view = None;
        self.hover = None;
        self.settings_scroll = 0.0;
        self.custom_edit = None;
        self.sliders = [None; 3];
        self.sel_anchor = None;
        self.bar_carets.clear();
        self.moving = false;
        self.kbd_nav = false;
        self.visible = true;
        self.caret_on = true;
        self.hits.clear();
        self.hits_files.clear();
        self.rebuild_rows();
        self.update_preview();
        self.paint();
        unsafe {
            SetForegroundWindow(self.hwnd);
            SetFocus(self.hwnd);
            if view != View::Welcome {
                SetTimer(self.hwnd, TIMER_CARET, 530, None);
            } else {
                KillTimer(self.hwnd, TIMER_CARET);
            }
            KillTimer(self.hwnd, TIMER_COPY);
            KillTimer(self.hwnd, TIMER_WIKI);
        }
        if view == View::Search {
            self.request_search(true);
        }
    }

    fn switch_view(&mut self, view: View) {
        self.switch_view_with_query(view, String::new());
    }

    /// Switches the view and starts with `query` already typed.
    #[allow(dead_code)]
    fn switch_view_with_query(&mut self, view: View, query: String) {
        if view == View::Settings {
            self.open_settings();
            return;
        }
        // Drop replies to queries from the old view.
        self.cancel_drag();
        self.gen += 1;
        self.view = view;
        self.prev_view = View::Search;
        self.query = query;
        self.cursor = self.query.len();
        self.pending_hi = None;
        self.selected = 0;
        self.scroll_px = 0.0;
        self.drag = None;
        self.warming = false;
        self.preview_open = false;
        self.preview = None;
        self.param_edit = None;
        self.capturing = None;
        self.hotkey_err = None;
        self.flash = None;
        self.copy_fx = None;
        self.bang = None;
        self.wiki = None;
        self.img_zoom = 1.0;
        self.img_pan = (0.0, 0.0);
        self.img_view = None;
        self.hover = None;
        self.custom_edit = None;
        self.sel_anchor = None;
        self.moving = false;
        self.kbd_nav = false;
        self.settings_scroll = 0.0;
        unsafe {
            KillTimer(self.hwnd, TIMER_COPY);
            KillTimer(self.hwnd, TIMER_WIKI);
        }
        self.rebuild_rows();
        self.update_preview();
        self.restart_caret();
        self.paint();
        if view == View::Search {
            self.request_search(true);
        }
    }

    fn hide_window(&mut self) {
        self.visible = false;
        self.shown = false;
        unsafe {
            ShowWindow(self.hwnd, SW_HIDE);
            KillTimer(self.hwnd, TIMER_CARET);
            KillTimer(self.hwnd, TIMER_FLASH);
            KillTimer(self.hwnd, TIMER_CLIP);
            KillTimer(self.hwnd, TIMER_PREVIEW);
            KillTimer(self.hwnd, TIMER_COPY);
            KillTimer(self.hwnd, TIMER_WIKI);
        }
        self.clip_retry = 0;
        self.flash = None;
        self.copy_fx = None;
        self.bang = None;
        self.wiki = None;
        self.img_zoom = 1.0;
        self.img_pan = (0.0, 0.0);
        self.img_view = None;
        self.cam3d = graph::Camera3d::default();
        self.preview_open = false;
        self.preview = None;
        self.param_edit = None;
        self.preview_wrap = None;
        self.preview_pending = false;
        self.inline_graph = None;
        self.wiki = None;
        self.bg_pixels = Box::new([]);
        self.bg_key = None;
        self.query.clear();
        self.cursor = 0;
        self.pending_hi = None;
        self.view = View::Search;
        self.prev_view = View::Search;
        self.drag = None;
        self.capturing = None;
        self.hotkey_err = None;
        self.hover = None;
        self.warming = false;
        self.custom_edit = None;
        self.sliders = [None; 3];
        self.sel_anchor = None;
        self.bar_carets.clear();
        self.bar_carets.shrink_to_fit();
        self.moving = false;
        self.kbd_nav = false;
        self.hits.clear();
        self.hits_files.clear();
        self.hits_files.shrink_to_fit();
        self.results = Vec::new();
        self.scroll_px = 0.0;
        self.list_scrollbar = None;
        self.settings_scrollbar = None;
        self.gen += 1;
        unsafe {
            KillTimer(self.hwnd, TIMER_WARM);
        }
        // The search worker frees its fallback index and app list too.
        let _ = self.tx.send(SearchRequest { gen: self.gen, query: String::new(), max: 0, clear: true });
        // Drop everything that is not needed while hidden: clipboard
        // history, the bang list, decoded icons and thumbnails, text caches,
        // the layered bitmap. Then ask Windows to trim the working set.
        self.clip = ClipStore::default();
        self.bangs = Vec::new();
        self.bangs.shrink_to_fit();
        self.bangs_loaded = false;
        self.settings_scroll = 0.0;
        self.settings_max_scroll = 0.0;
        self.settings_scrollbar = None;
        gfx::release_caches();
        icons::clear();
        thumbs::clear_caches();
        fsize::clear();
        self.layer.free();
        trim_working_set();
    }

    /// Number of result rows shown at once (3..8, set in Settings).
    pub(crate) fn visible_rows(&self) -> usize {
        self.settings.visible_rows.clamp(VISIBLE_ROWS_MIN, VISIBLE_ROWS_MAX)
    }

    /// Width of the preview pane: wider while an image is shown, so the
    /// image has more room.
    pub(crate) fn preview_pane_w(&self) -> f32 {
        if self.preview_is_image() {
            PANE_W_IMAGE
        } else {
            PANE_W
        }
    }

    /// Height the preview pane needs at least. It follows the selected
    /// preview, so a short text preview no longer forces a very tall window;
    /// a longer result list (more visible rows) gives the preview more room.
    fn preview_min_h(&self) -> f32 {
        let Some(pv) = self.preview.as_ref() else {
            return PANE_BODY_MIN;
        };
        let acts = (pv.actions.len() as f32 * 36.0 - 4.0).max(0.0);
        // Each value is the worst case for that preview: a title on two lines,
        // a path on two lines, a wrapped fact list and the action buttons.
        let need = match pv.kind {
            // Image: the pane is wider and taller so the image is big; the
            // header line above it shows the dimensions and resolution.
            PreviewKind::Image => 12.0 + 26.0 + 300.0 + 12.0 + acts + 14.0,
            PreviewKind::Thumb => {
                let path_h = if pv.path.is_empty() { 0.0 } else { 32.0 };
                16.0 + 44.0 + 24.0 + 156.0 + 10.0 + path_h + 6.0 + acts + 14.0
            }
            // Web search: only the quick command hints (the action buttons).
            PreviewKind::Text if pv.badge.0 == "WEB" => 12.0 + acts + 14.0,
            PreviewKind::Text if !pv.info.is_empty() => {
                // Facts card (math result, graph, colour): structured rows,
                // an optional colour swatch and optional parameter boxes.
                let swatch = if pv.swatch.is_some() { 48.0 } else { 0.0 };
                let facts = (pv.info.len().max(1) + 1) as f32 * 22.0 + 24.0;
                let params = if pv.params.is_empty() {
                    0.0
                } else {
                    ((pv.params.len() + 1) / 2) as f32 * 30.0 + 10.0
                };
                16.0 + swatch + facts + params + 10.0 + acts + 14.0
            }
            PreviewKind::Text => 16.0 + 44.0 + 24.0 + 43.0 + 10.0 + 32.0 + 6.0 + acts + 14.0,
        };
        let cap = if pv.kind == PreviewKind::Image { 470.0 } else { 380.0 };
        need.max(PANE_BODY_MIN).min(cap)
    }

    fn logical_size(&self) -> (f32, f32) {
        match self.view {
            View::Welcome => return (WELCOME_W, WELCOME_H),
            // While moving, the window is only the search box handle itself,
            // so it can be placed anywhere on the screen.
            View::Settings if self.moving => return (SETTINGS_W, BAR_H),
            View::Settings => return (SETTINGS_W, SETTINGS_H),
            _ => {}
        }
        let rows = self.results.len();
        // An empty search bar is only the bar, unless pinned items show
        // under it (then the list takes the rows it needs).
        let bar_only = self.view == View::Search && self.query.trim().is_empty() && rows == 0;
        let body = if bar_only {
            0.0
        } else if rows == 0 {
            EMPTY_BODY_H
        } else {
            self.list_view_h()
        };
        let show_preview = self.preview_open && rows > 0;
        let body = if show_preview { body.max(self.preview_min_h()) } else { body };
        let width = LIST_W + if show_preview { self.preview_pane_w() } else { 0.0 };
        (width, BAR_H + body)
    }

    /// Top-left corner of the panel in screen pixels for a popup position of
    /// `px`% of the work area width and `py`% of its height. The anchor point
    /// is the centre of the search bar. In Settings the panel is centred on
    /// that anchor, so it opens around the place where the search bar sits.
    /// The panel is clamped so it always fits on the work area.
    fn panel_origin_at(&self, lw: f32, lh: f32, px: f32, py: f32) -> (i32, i32) {
        let panel_w = lw * self.scale;
        let panel_h = lh * self.scale;
        let work = self.work;
        let pad = 6.0 * self.scale;
        let work_w = (work.right - work.left) as f32;
        let work_h = (work.bottom - work.top) as f32;
        if self.view == View::Welcome {
            // The welcome screen is always centred on the monitor that has
            // the mouse, never tied to the saved search box position.
            let min_x = work.left as f32 + pad;
            let max_x = (work.right as f32 - panel_w - pad).max(min_x);
            let min_y = work.top as f32 + pad;
            let max_y = (work.bottom as f32 - panel_h - pad).max(min_y);
            let x = (work.left as f32 + (work_w - panel_w) / 2.0).clamp(min_x, max_x);
            let y = (work.top as f32 + (work_h - panel_h) / 2.0).clamp(min_y, max_y);
            return (x.round() as i32, y.round() as i32);
        }
        let anchor_x = work.left as f32 + work_w * (px / 100.0).clamp(0.0, 1.0);
        let anchor_y = work.top as f32 + work_h * (py / 100.0).clamp(0.0, 1.0);
        // Settings opens centred on the search box anchor; the search view,
        // the move handle and the clipboard view put the search bar's centre
        // on the anchor.
        let anchor_off = if self.view == View::Settings && !self.moving {
            panel_h / 2.0
        } else {
            (BAR_H * self.scale) / 2.0
        };
        let y = anchor_y - anchor_off;
        let min_y = work.top as f32 + pad;
        let max_y = (work.bottom as f32 - panel_h - pad).max(min_y);
        let y = y.clamp(min_y, max_y);
        let min_x = work.left as f32 + pad;
        let max_x = (work.right as f32 - panel_w - pad).max(min_x);
        let x = (anchor_x - panel_w / 2.0).clamp(min_x, max_x);
        (x.round() as i32, y.round() as i32)
    }

    fn panel_origin(&self, lw: f32, lh: f32) -> (i32, i32) {
        self.panel_origin_at(lw, lh, self.settings.popup_x, self.settings.popup_y)
    }

    /// Reads the bang list on first use (`!` queries only), so a normal
    /// search never keeps 13,000 bangs in memory.
    fn ensure_bangs(&mut self) {
        if !self.bangs_loaded {
            self.bangs = bangs::load(&Settings::bangs_path());
            self.bangs_loaded = true;
        }
    }

    /// Re-reads the bang list from disk after a background update.
    fn reload_bangs(&mut self) {
        if !self.visible || !self.bangs_loaded {
            return;
        }
        self.bangs = bangs::load(&Settings::bangs_path());
        if self.view == View::Search && !self.query.trim().is_empty() {
            self.rebuild_rows();
            self.update_preview();
            self.paint();
        }
    }

    /// Queues one repaint. Many quick events (wheel bursts, mouse moves while
    /// dragging) collapse into a single draw of the latest state, which keeps
    /// scrolling and moving smooth.
    pub(crate) fn paint(&mut self) {
        if self.paint_pending {
            return;
        }
        self.paint_pending = true;
        unsafe {
            let _ = PostMessageW(self.hwnd, WM_APP_PAINT, 0, 0);
        }
    }

    fn paint_now(&mut self) {
        if !self.visible {
            return;
        }
        self.now_ms = clipboard::now_ms();
        self.sync_bang_state();
        let (lw, lh) = self.logical_size();
        let margin = (crate::ui::SHADOW * self.scale).round() as i32;
        let w = (lw * self.scale).round() as i32 + 2 * margin;
        let h = (lh * self.scale).round() as i32 + 2 * margin;
        if w < 8 || h < 8 {
            return;
        }
        if !self.layer.ensure(w, h) {
            return;
        }
        self.hits.clear();
        // The shadow, panel gradient and border cost the most to draw and
        // never change while scrolling: keep them in a pixel buffer and copy
        // it into the layered bitmap on every paint.
        let bg_key = (w, h, self.settings.theme.clone());
        let len = (w as usize) * (h as usize) * 4;
        let need_bg = self.bg_key.as_ref() != Some(&bg_key) || self.bg_pixels.len() != len;
        if need_bg {
            let mut buf = vec![0u8; len];
            {
                let Some((g, bmp)) = Gfx::new_layer(buf.as_mut_ptr() as *mut c_void, w, h) else {
                    return;
                };
                g.clear(0);
                let th = crate::ui::theme_by_id(&self.settings.theme);
                crate::ui::draw_background(&g, lw, lh, self.scale, &th);
                drop(g);
                gfx::free_bitmap(bmp);
            }
            self.bg_pixels = buf.into_boxed_slice();
            self.bg_key = Some(bg_key);
        }
        unsafe {
            std::ptr::copy_nonoverlapping(self.bg_pixels.as_ptr(), self.layer.bits as *mut u8, len);
        }
        {
            let Some((g, bmp)) = Gfx::new_layer(self.layer.bits, w, h) else {
                return;
            };
            crate::ui::draw_content(self, &g, lw, lh);
            drop(g);
            gfx::free_bitmap(bmp);
        }
        let (panel_x, panel_y) = self.panel_origin(lw, lh);
        self.layer.present(self.hwnd, panel_x - margin, panel_y - margin, w, h);
        if self.visible && !self.shown {
            unsafe {
                ShowWindow(self.hwnd, SW_SHOW);
                SetForegroundWindow(self.hwnd);
                SetFocus(self.hwnd);
            }
            self.shown = true;
        }
    }

    // ------------------------------------------------------------------
    // Search and rows
    // ------------------------------------------------------------------

    /// The text sent to Everything for the current query. For a DuckDuckGo
    /// bang (`!yt cats`) it is the part after the bang: `cats`. `/settings`
    /// does not search files at all.
    fn search_text(&self) -> String {
        let raw = self.query.trim();
        if self.view != View::Search {
            return raw.to_string();
        }
        if let bangs::Slash::Command { token, args } = bangs::parse_bang(raw) {
            if !token.is_empty() && bangs::lookup(&self.bangs, token).is_some() {
                return args.unwrap_or("").trim().to_string();
            }
            return String::new();
        }
        if let bangs::Slash::Command { token, .. } = bangs::parse_slash(raw) {
            let tl = token.to_lowercase();
            if !tl.is_empty() && "settings".starts_with(&tl) {
                return String::new();
            }
        }
        raw.to_string()
    }

    fn request_search(&mut self, probe: bool) {
        if self.view != View::Search {
            return;
        }
        if self.query.trim_start().starts_with('!') {
            self.ensure_bangs();
        }
        let q = self.search_text();
        if q.is_empty() && !probe {
            // Nothing to ask Everything: drop stale file hits so `/` commands
            // and `/yt` without words show only their own rows.
            self.hits_files.clear();
            return;
        }
        let _ = self.tx.send(SearchRequest {
            gen: self.gen,
            query: q,
            max: self.settings.max_results,
            clear: false,
        });
    }

    fn on_search(&mut self, resp: SearchResponse) {
        self.status = resp.status;
        if resp.gen == self.gen && self.view == View::Search {
            let warming = resp.warming && !self.query.trim().is_empty();
            self.hits_files = resp.hits;
            self.apply_ranking();
            self.rebuild_rows();
            self.update_preview();
            self.warming = warming;
            if self.visible {
                unsafe {
                    if warming {
                        // The fallback index is still filling: ask again soon.
                        SetTimer(self.hwnd, TIMER_WARM, 160, None);
                    } else {
                        KillTimer(self.hwnd, TIMER_WARM);
                    }
                }
            }
        }
        if self.visible {
            self.paint();
        }
    }

    /// Applies the user's result priority order to the last Everything hits
    /// and keeps only the configured number of results.
    fn apply_ranking(&mut self) {
        if self.query.trim_start().starts_with('!') {
            self.ensure_bangs();
        }
        let q = self.search_text();
        // Drop hits that do not match the name, the folder or the type.
        search::filter_hits(&mut self.hits_files, &q);
        priority::sort_hits(&mut self.hits_files, &q, &self.settings.priority_order);
        let max = self.settings.max_results;
        if self.hits_files.len() > max {
            self.hits_files.truncate(max);
            self.hits_files.shrink_to_fit();
        }
    }

    /// Re-ranks the current hits after the priority order changed.
    fn reapply_priority(&mut self) {
        self.apply_ranking();
        if self.view == View::Search && !self.query.trim().is_empty() {
            self.rebuild_rows();
            self.update_preview();
        }
        self.paint();
    }

    fn query_changed(&mut self) {
        self.cursor = self.cursor.min(self.query.len());
        if !self.query.is_char_boundary(self.cursor) {
            self.cursor = floor_char_boundary(&self.query, self.cursor);
        }
        if let Some(a) = self.sel_anchor {
            let a = a.min(self.query.len());
            self.sel_anchor = Some(if self.query.is_char_boundary(a) { a } else { floor_char_boundary(&self.query, a) });
        }
        // Drop a Wikipedia answer that belongs to the old text.
        let wiki_q = self.query.trim().to_string();
        if self.wiki.as_ref().map(|w| !w.query.eq_ignore_ascii_case(&wiki_q)).unwrap_or(false) {
            self.wiki = None;
        }
        if self.view == View::Settings {
            // The settings search box changed: filter the settings cards.
            self.settings_scroll = 0.0;
            self.settings_scrollbar = None;
            self.rebuild_rows();
            self.restart_caret();
            self.paint();
            return;
        }
        self.gen += 1;
        self.selected = 0;
        self.scroll_px = 0.0;
        self.drag = None;
        if self.view == View::Search {
            // `/settings ` opens Settings right away when the space after the
            // command is typed.
            if self.try_slash_view() {
                return;
            }
            // Keep the previous results on screen until the new ones arrive,
            // so typing never flashes an empty list. The background index
            // still reports through `warming`.
            self.warming = false;
            unsafe {
                KillTimer(self.hwnd, TIMER_WARM);
            }
        }
        self.rebuild_rows();
        self.update_preview();
        self.restart_caret();
        self.paint();
        self.request_search(false);
        self.schedule_wiki();
    }

    /// True when the typed words should be sent to Wikipedia: a plain word
    /// or phrase that is not a command.
    fn wiki_query_ok(&self, q: &str) -> bool {
        let ql = q.trim().to_lowercase();
        if !crate::wiki::is_wiki_query(q) {
            return false;
        }
        if Cmd::top_for(&ql).is_some() || priority::clear_history_match(&ql) {
            return false;
        }
        for cmd in [Cmd::Settings, Cmd::Clipboard, Cmd::Screenshot, Cmd::ColorPicker, Cmd::Quit] {
            if priority::command_matches(cmd.keywords(), &ql) {
                return false;
            }
        }
        true
    }

    /// Schedules a Wikipedia lookup for the current query after a short
    /// typing pause. Stale answers and unchanged queries are skipped.
    fn schedule_wiki(&mut self) {
        unsafe {
            KillTimer(self.hwnd, TIMER_WIKI);
        }
        if self.view != View::Search || !self.visible {
            return;
        }
        let q = self.query.trim().to_string();
        if q.is_empty() || !self.wiki_query_ok(&q) {
            self.wiki = None;
            return;
        }
        if self.wiki.as_ref().map(|w| w.query.eq_ignore_ascii_case(&q)).unwrap_or(false) {
            return;
        }
        unsafe {
            SetTimer(self.hwnd, TIMER_WIKI, 360, None);
        }
    }

    /// One background Wikipedia lookup is done. Stores the answer when it
    /// still belongs to the typed text, then refreshes the list.
    fn on_wiki(&mut self, reply: crate::net::WikiReply) {
        if !self.visible || self.view != View::Search {
            return;
        }
        if !self.query.trim().eq_ignore_ascii_case(&reply.query) {
            return;
        }
        self.wiki = Some(WikiState { query: reply.query, summary: reply.summary });
        self.rebuild_rows();
        self.update_preview();
        self.paint();
    }

    /// The Screenshot command: hide the launcher, grab the whole desktop and
    /// put the image on the clipboard. The clipboard history records it.
    fn take_screenshot(&mut self) {
        self.hide_window();
        std::thread::sleep(std::time::Duration::from_millis(140));
        if !clipboard::capture_screen() {
            self.show_launcher();
            self.flash("Could not take a screenshot");
        }
    }

    /// The Color Picker command: hide the launcher, show the floating
    /// picker, then copy the picked colour as hex text.
    fn pick_screen_color(&mut self) {
        self.hide_window();
        match crate::picker::pick() {
            Some((r, g, b)) => {
                let hex = format!("#{r:02X}{g:02X}{b:02X}");
                let _ = clipboard::write_body(&ClipBody::Text(hex.clone()), &Settings::clip_dir());
                self.show_launcher();
                self.flash(&format!("Copied {hex}"));
            }
            None => self.show_launcher(),
        }
    }

    /// True when the query is `/settings` followed by a space: opens
    /// Settings right away.
    fn try_slash_view(&mut self) -> bool {
        if self.view != View::Search {
            return false;
        }
        let q = self.query.clone();
        let bangs::Slash::Command { token, args: Some(_) } = bangs::parse_slash(&q) else {
            return false;
        };
        if token.eq_ignore_ascii_case("settings") {
            self.open_settings();
            return true;
        }
        false
    }

    fn rebuild_rows(&mut self) {
        self.now_ms = clipboard::now_ms();
        self.param_edit = None;
        let mut rows: Vec<Row> = Vec::new();
        match self.view {
            View::Settings | View::Welcome => {}
            View::Clipboard => {
                let limit = self.clip.entries.len().max(1);
                for e in self.clip.search(&self.query, limit) {
                    rows.push(Row::Clip(e.id));
                }
            }
            View::Search => {
                let q = self.query.trim().to_string();
                if q.starts_with('!') {
                    self.ensure_bangs();
                }
                if q.is_empty() {
                    // Empty query: only the bar, plus pinned results when the
                    // "show pins on open" setting is on.
                    if self.settings.pins_on_open {
                        for p in &self.settings.pins {
                            rows.push(Row::Pinned(pin_hit(p)));
                        }
                    }
                } else if let bangs::Slash::Command { token, args } = bangs::parse_bang(&q) {
                    // `!yt cats`: a known bang (or just `!`) shows the bang and
                    // file hits for the words after it. An unknown bang is a
                    // normal search.
                    if token.is_empty() || bangs::lookup(&self.bangs, token).is_some() {
                        self.build_bang_rows(token, args, &mut rows);
                    } else {
                        self.build_search_rows(&q, &mut rows);
                    }
                } else if let bangs::Slash::Command { token, .. } = bangs::parse_slash(&q) {
                    let tl = token.to_lowercase();
                    if !tl.is_empty() && "settings".starts_with(&tl) {
                        rows.push(Row::Command(Cmd::Settings));
                    } else {
                        self.build_search_rows(&q, &mut rows);
                    }
                } else {
                    self.build_search_rows(&q, &mut rows);
                }
            }
        }
        self.results = rows;
        if self.results.is_empty() {
            self.selected = 0;
            self.scroll_px = 0.0;
        } else {
            if self.selected >= self.results.len() {
                self.selected = self.results.len() - 1;
            }
            self.ensure_visible();
        }
        self.list_scrollbar = None;
        self.update_inline_graph();
    }

    /// Rows for a DuckDuckGo bang: `!yt cats` searches YouTube for "cats"
    /// and also lists files named `cats`. A lone `!` lists common bangs.
    fn build_bang_rows(&self, token: &str, args: Option<&str>, rows: &mut Vec<Row>) {
        let tl = token.to_lowercase();
        if tl.is_empty() {
            for trig in ["yt", "g", "w", "gh", "ddg", "maps", "so"] {
                if let Some(b) = bangs::lookup(&self.bangs, trig) {
                    rows.push(Row::Web {
                        url: bangs::search_url(b, ""),
                        native: None,
                        title: format!("Search on {}", b.name),
                        detail: "Quick search · opens in your default browser".to_string(),
                    });
                }
            }
            return;
        }
        let Some(b) = bangs::lookup(&self.bangs, token) else {
            return;
        };
        let detail = "Quick search · opens in your default browser".to_string();
        let rest = args.unwrap_or("").trim();
        if rest.is_empty() {
            rows.push(Row::Web {
                url: bangs::search_url(b, ""),
                native: None,
                title: format!("Search on {}", b.name),
                detail,
            });
        } else {
            rows.push(Row::Web {
                url: bangs::search_url(b, rest),
                native: None,
                title: format!("Search {} for \"{}\"", b.name, format::first_line(rest, 44)),
                detail,
            });
            self.push_ranked_files(&rest.to_lowercase(), rows);
        }
    }

    /// Adds the last Everything hits, ranked by the Result priority order.
    fn push_ranked_files(&self, q_lower: &str, rows: &mut Vec<Row>) {
        let order = &self.settings.priority_order;
        let mut ranked: Vec<(usize, u8, Row)> = Vec::new();
        for h in &self.hits_files {
            let name = h.name.to_lowercase();
            let exact = search::exact_match(&name, q_lower, h.is_dir);
            let pos = priority::file_position(&name, h.is_dir, exact, order);
            ranked.push((pos, 2, Row::File(h.clone())));
        }
        ranked.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        rows.extend(ranked.into_iter().map(|(_, _, row)| row));
    }

    /// Normal search rows in the user's result priority order: the Settings
    /// / Search History / Clear History command for those words, math or a
    /// graph, other matching commands, ranked files (exact name matches sit
    /// in the Exact matches slot of the priority list, never forced above
    /// commands or math) and the web search row last. Pins never show for a
    /// typed query.
    fn build_search_rows(&self, q: &str, rows: &mut Vec<Row>) {
        let ql = q.to_lowercase();
        let order = &self.settings.priority_order;
        let mut shown_cmds: Vec<Cmd> = Vec::new();
        let mut ranked: Vec<(usize, u8, Row)> = Vec::new();
        let cmd_pos = order
            .iter()
            .position(|k| matches!(k, PriorityKind::Commands))
            .unwrap_or(order.len());
        // Typing "settings", "history" or "clear history" puts that app
        // command first.
        if let Some(cmd) = Cmd::top_for(&ql) {
            rows.push(Row::Command(cmd));
            shown_cmds.push(cmd);
        }
        if priority::clear_history_match(&ql) && !shown_cmds.contains(&Cmd::ClearHistory) {
            rows.push(Row::Command(Cmd::ClearHistory));
            shown_cmds.push(Cmd::ClearHistory);
        }
        let math_pos = order
            .iter()
            .position(|k| matches!(k, PriorityKind::Math))
            .unwrap_or(order.len());
        let color_hit = color::parse(q);
        if let Some(cv) = color_hit {
            // A colour value typed as text (`#ff6347`, `rgb(255, 0, 0)`):
            // a swatch card at the math slot, above the file hits.
            ranked.push((math_pos, 0, Row::Color(ColorRow { input: q.to_string(), color: cv })));
        }
        match if color_hit.is_some() { None } else { mathexpr::analyze(q) } {
            Some(mathexpr::MathResult::Value(v)) => {
                ranked.push((
                    math_pos,
                    0,
                    Row::Math { text: format_math(v), input: Some(q.to_string()) },
                ));
            }
            Some(mathexpr::MathResult::Graph { expr, is_3d, params }) => {
                ranked.push((math_pos, 0, Row::Graph(GraphRow::function(expr, is_3d, params))));
            }
            Some(mathexpr::MathResult::Implicit { lhs, rhs, is_3d, params }) => {
                ranked.push((math_pos, 0, Row::Graph(GraphRow::implicit(lhs, rhs, is_3d, params))));
            }
            Some(mathexpr::MathResult::Error(e)) => {
                ranked.push((math_pos, 0, Row::MathError(e)));
            }
            None => {}
        }
        for cmd in [Cmd::Settings, Cmd::Clipboard, Cmd::Screenshot, Cmd::ColorPicker, Cmd::Quit] {
            if shown_cmds.contains(&cmd) {
                continue;
            }
            if priority::command_matches(cmd.keywords(), &ql) {
                ranked.push((cmd_pos, 1, Row::Command(cmd)));
            }
        }
        for h in &self.hits_files {
            let name = h.name.to_lowercase();
            let exact = search::exact_match(&name, &ql, h.is_dir);
            let pos = priority::file_position(&name, h.is_dir, exact, order);
            ranked.push((pos, 2, Row::File(h.clone())));
        }
        // Stable sort: files keep their ranked order within a slot.
        ranked.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        // Wikipedia summary for a plain word or phrase, above the file hits.
        if let Some(w) = self.wiki.as_ref() {
            if w.query.eq_ignore_ascii_case(q.trim()) {
                if let Some(s) = &w.summary {
                    rows.push(Row::Wiki(s.clone()));
                }
            }
        }
        rows.extend(ranked.into_iter().map(|(_, _, row)| row));
        rows.push(Row::Web {
            url: String::new(),
            native: Some(q.to_string()),
            title: format!("Search the web for \"{}\"", format::first_line(q, 46)),
            detail: "Searches with your browser's default search engine".to_string(),
        });
    }

    /// Top of row `idx` in list content coordinates (dp).
    pub(crate) fn row_top(&self, idx: usize) -> f32 {
        self.results.iter().take(idx).map(row_height).sum()
    }

    pub(crate) fn list_content_h(&self) -> f32 {
        self.results.iter().map(row_height).sum()
    }

    /// Visible height of the result list: the rows that fit in the
    /// configured visible-row count, plus the inline graph area when a graph
    /// row is shown.
    pub(crate) fn list_view_h(&self) -> f32 {
        if self.results.is_empty() {
            return 0.0;
        }
        // Graph rows are one taller card and still count as one visible row:
        // the list grows by the extra height of those cards. Math results
        // keep the normal row height.
        let mut extra = 0.0f32;
        for r in &self.results {
            if matches!(r, Row::Graph(_) | Row::Color(_) | Row::Wiki(_)) {
                extra += row_height(r) - ROW_H;
            }
        }
        let mut cap = self.visible_rows() as f32 * ROW_H + extra;
        // With the preview pane open the window can be taller than the row
        // count asks for (an image or folder preview needs room). The list
        // then fills that height with more loaded results instead of
        // leaving an empty area at the bottom.
        if self.preview_open {
            cap = cap.max(self.preview_min_h());
        }
        self.list_content_h().min(cap)
    }

    /// Largest scroll offset (dp) for the current results.
    fn list_max_scroll(&self) -> f32 {
        (self.list_content_h() - self.list_view_h()).max(0.0)
    }

    fn ensure_visible(&mut self) {
        if self.results.is_empty() {
            return;
        }
        let view_h = self.list_view_h();
        let top = self.row_top(self.selected);
        let bottom = top + row_height(&self.results[self.selected]);
        if top < self.scroll_px {
            self.scroll_px = top;
        } else if bottom > self.scroll_px + view_h {
            self.scroll_px = bottom - view_h;
        }
        self.scroll_px = self.scroll_px.clamp(0.0, self.list_max_scroll());
    }

    fn selected_row(&self) -> Option<Row> {
        self.results.get(self.selected).cloned()
    }

    fn move_selection(&mut self, delta: isize) {
        // Keyboard navigation wins over the mouse: the hover highlight is
        // hidden and the cursor is ignored until it moves to another item.
        let was_kbd = self.kbd_nav;
        self.kbd_nav = true;
        if self.results.is_empty() {
            if !was_kbd {
                self.paint();
            }
            return;
        }
        let max = self.results.len() as isize - 1;
        let next = (self.selected as isize + delta).clamp(0, max) as usize;
        if next != self.selected {
            self.selected = next;
            self.param_edit = None;
            self.ensure_visible();
            self.preview_soon();
            self.restart_caret();
            self.paint();
        } else if !was_kbd {
            self.paint();
        }
    }

    // ------------------------------------------------------------------
    // Preview pane
    // ------------------------------------------------------------------

    fn toggle_preview(&mut self) {
        if self.view == View::Settings || self.view == View::Welcome || self.results.is_empty() {
            return;
        }
        self.preview_open = !self.preview_open;
        self.preview_pending = false;
        self.param_edit = None;
        if self.preview_open {
            self.update_preview();
        } else {
            self.preview = None;
        }
        self.paint();
    }

    /// Builds the preview pane again at once. Building a preview no longer
    /// decodes images or calculates sizes on the UI thread (those run in the
    /// background), so the old 90 ms delay is gone and moving through the
    /// results updates the pane at once.
    fn preview_soon(&mut self) {
        if !self.preview_open || self.view == View::Settings || self.view == View::Welcome {
            return;
        }
        self.preview_pending = false;
        self.update_preview();
    }

    /// Asks the background decoder for the big preview image of the image
    /// rows close to the selection, so moving up or down shows each image at
    /// once.
    fn warm_image_neighbors(&self) {
        if !self.preview_open || self.results.is_empty() {
            return;
        }
        let n = self.results.len();
        let center = self.selected.min(n - 1);
        let lo = center.saturating_sub(3);
        let hi = (center + 4).min(n);
        for r in &self.results[lo..hi] {
            if let Row::File(h) | Row::Pinned(h) = r {
                let p = std::path::Path::new(&h.full_path);
                if !h.is_dir && format::is_image_name(&h.name) && !thumbs::failed(p) {
                    thumbs::warm_preview(p);
                }
            }
        }
    }

    /// One background thumbnail decode is ready. Stores it in the caches and
    /// updates the image preview when it shows that image.
    fn on_thumb(&mut self, done: thumbs::ThumbDone) {
        // The window hides and drops its caches: a late answer is just freed.
        if !self.visible {
            return;
        }
        let key = done.key.clone();
        let preview_ready = done.preview_requested;
        thumbs::apply_done(done);
        let showing = self
            .preview
            .as_ref()
            .map(|p| p.kind == PreviewKind::Image && p.source == key)
            .unwrap_or(false);
        if showing && preview_ready {
            let path = std::path::Path::new(&key);
            let t = thumbs::preview_thumb(path);
            if let Some(t) = t {
                if let Some(pv) = self.preview.as_mut() {
                    pv.thumb = Some(t);
                }
                self.paint();
                return;
            }
            if thumbs::failed(path) {
                // The image cannot be decoded: show its normal file card.
                self.preview = None;
                self.update_preview();
            }
        }
        if self.visible {
            self.paint();
        }
    }

    /// One background folder size is ready. Rebuilds the preview when it
    /// shows that folder.
    fn on_folder_size(&mut self, msg: fsize::SizeMsg) {
        if !self.visible || !self.preview_open {
            return;
        }
        let showing = self
            .preview
            .as_ref()
            .map(|p| !p.path.is_empty() && p.path.to_lowercase() == msg.key)
            .unwrap_or(false);
        if showing {
            self.preview = None;
            self.update_preview();
        }
        self.paint();
    }

    /// Key of an inline graph bitmap for the active theme and camera.
    fn graph_view_key(&self, g: &GraphRow) -> String {
        format!(
            "{}:{}:{:.3}:{:.3}",
            self.settings.theme,
            g.key(),
            self.cam3d.yaw,
            self.cam3d.pitch
        )
    }

    /// Renders (or reuses) the graph drawn inside the inline graph card.
    fn update_inline_graph(&mut self) {
        let want = self.results.iter().find_map(|r| match r {
            Row::Graph(g) => Some((self.graph_view_key(g), g.clone())),
            _ => None,
        });
        let same = match (&want, &self.inline_graph) {
            (Some((k, _)), Some((cur, _))) => *k == *cur,
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.inline_graph = None;
        if let Some((key, g)) = want {
            let th = crate::ui::theme_by_id(&self.settings.theme);
            if let Some(img) = g.render(&th, GRAPH_IMG_W, graph_img_h(&g), self.cam3d) {
                self.inline_graph = Some((key, img));
            }
        }
    }

    /// Draws an inline graph again after a camera change.
    fn refresh_inline_graph(&mut self) {
        let Some(g) = self.results.iter().find_map(|r| match r {
            Row::Graph(g) => Some(g.clone()),
            _ => None,
        }) else {
            return;
        };
        let th = crate::ui::theme_by_id(&self.settings.theme);
        let key = self.graph_view_key(&g);
        self.inline_graph = g.render(&th, GRAPH_IMG_W, graph_img_h(&g), self.cam3d).map(|img| (key, img));
    }

    /// Rotates the 3D camera by a mouse drag in dp and redraws the graph.
    fn rotate_graph(&mut self, dx: f32, dy: f32) {
        let cam = self.cam3d;
        self.cam3d = graph::Camera3d { yaw: cam.yaw - dx * 0.011, pitch: cam.pitch + dy * 0.011 }.clamped();
        self.refresh_inline_graph();
        self.paint();
    }

    /// The bang that owns the search bar right now: the query starts with a
    /// known `!trigger` followed by a space (`!yt ` or `!yt cats`). Without
    /// the space the box is not shown.
    fn current_bang(&self) -> Option<ActiveBang> {
        if self.view != View::Search {
            return None;
        }
        let bangs::Slash::Command { token, args } = bangs::parse_bang(&self.query) else {
            return None;
        };
        if token.is_empty() || args.is_none() || bangs::lookup(&self.bangs, token).is_none() {
            return None;
        }
        let (command, prefix_len) = bangs::active_bang_command(&self.query)?;
        Some(ActiveBang { command, prefix_len })
    }

    /// Keeps `bang` in step with the query. There is no animation and no
    /// colour: the plain command box shows while the bang is active.
    fn sync_bang_state(&mut self) {
        let cur = self.current_bang();
        let same = match (&self.bang, &cur) {
            (Some(a), Some(b)) => a.command == b.command && a.prefix_len == b.prefix_len,
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.bang = cur;
        }
    }

    fn update_preview(&mut self) {
        self.preview_pending = false;
        if !self.preview_open || self.view == View::Settings || self.view == View::Welcome {
            self.preview = None;
            return;
        }
        // Decode the images around the selected row ahead of time.
        self.warm_image_neighbors();
        let Some(row) = self.selected_row() else {
            self.preview = None;
            return;
        };
        let key = match &row {
            Row::Math { text, input } => format!("math:{text}:{}", input.as_deref().unwrap_or("")),
            Row::MathError(e) => format!("matherr:{e:?}"),
            Row::Graph(g) => format!("graph:{}", self.graph_view_key(g)),
            Row::Color(c) => format!("color:{:06X}:{:.3}", c.color.rgb_u32(), c.color.a),
            Row::Wiki(w) => format!("wiki:{}", w.url),
            Row::Command(c) => format!("cmd:{c:?}"),
            Row::File(h) => format!("file:{}", h.full_path),
            Row::Pinned(h) => format!("pin:{}", h.full_path),
            Row::Web { url, native, .. } => format!("web:{url}:{}", native.as_deref().unwrap_or("")),
            Row::Clip(id) => {
                let ts = self.clip.get(*id).map(|e| e.ts).unwrap_or(0);
                format!("clip:{id}:{ts}")
            }
        };
        if self.preview.as_ref().map(|p| p.key.as_str()) == Some(key.as_str()) {
            return;
        }
        self.img_zoom = 1.0;
        self.img_pan = (0.0, 0.0);
        self.img_view = None;
        self.preview = Some(self.build_preview(row, key));
    }

    /// Starts editing one parameter box of the graph preview. The shown
    /// number is replaced by the first key typed.
    fn begin_param_edit(&mut self, field: usize) {
        let row = self.selected;
        let Some(Row::Graph(g)) = self.results.get(row) else {
            return;
        };
        let Some((c, v)) = g.params.get(field).copied() else {
            return;
        };
        self.param_edit = Some(ParamEdit { row, param: c, text: trim_num(v), fresh: true });
        self.kbd_nav = false;
        self.restart_caret();
        self.paint();
    }

    /// Applies the number typed in a parameter box right away, so the graph
    /// follows as the user types. Text that is not a number yet is kept in
    /// the box and the graph keeps its last value.
    fn apply_param_edit(&mut self) {
        let Some(edit) = self.param_edit.clone() else {
            return;
        };
        let Ok(v) = edit.text.trim().parse::<f64>() else {
            return;
        };
        if !v.is_finite() {
            return;
        }
        let mut changed = false;
        if let Some(Row::Graph(g)) = self.results.get_mut(edit.row) {
            g.set_param(edit.param, v);
            changed = true;
        }
        if changed {
            self.refresh_inline_graph();
            self.update_preview();
        }
    }

    fn build_preview(&self, row: Row, key: String) -> PreviewData {
        let now = self.now_ms;
        let clip_dir = Settings::clip_dir();
        let th = crate::ui::theme_by_id(&self.settings.theme);
        match row {
            Row::Math { text, .. } => {
                // Facts card only: the result row above already shows the
                // calculator icon and the result, so the preview does not
                // draw them a second time.
                PreviewData {
                    title: "Result".to_string(),
                    meta: "Math result · Enter to copy".to_string(),
                    body_text: Some(text.clone()),
                    icon_asset: "textT",
                    badge: ("=", th.accent),
                    actions: vec![PreviewAction {
                        id: 0,
                        icon: "copy",
                        label: "Copy result".to_string(),
                        key: "Enter".to_string(),
                    }],
                    info: math_facts(&text),
                    ..preview_defaults(key, PreviewKind::Text)
                }
            }
            Row::MathError(e) => PreviewData {
                title: e.message().to_string(),
                meta: "Math error · check the expression".to_string(),
                body_text: Some(format!(
                    "{}\n\nNothing was copied. Change the expression and try again. Examples that work: sqrt(16), sin(pi/2), 2^10, cbrt(-8), root(3, -27), |x - 1|.",
                    e.help()
                )),
                icon_asset: "textT",
                badge: ("!", th.red),
                ..preview_defaults(key, PreviewKind::Text)
            },
            Row::Graph(g) => {
                // Info only: the result list already shows the graph card, so
                // the preview does not draw the graph a second time.
                let info = match &self.inline_graph {
                    Some((k, img)) if *k == self.graph_view_key(&g) => img.info.clone(),
                    _ => g.render_info(&th, GRAPH_IMG_W, graph_img_h(&g), self.cam3d),
                };
                let (meta, action_label) = if g.implicit.is_some() {
                    (
                        if g.is_3d {
                            "3D implicit surface · shown in the result list"
                        } else {
                            "2D implicit curve · shown in the result list"
                        },
                        "Copy equation",
                    )
                } else if g.is_3d {
                    ("3D surface · shown in the result list", "Copy expression")
                } else {
                    ("2D curve · shown in the result list", "Copy expression")
                };
                PreviewData {
                    title: g.title.clone(),
                    meta: meta.to_string(),
                    body_text: Some(g.title.clone()),
                    icon_asset: "textT",
                    badge: ("GRAPH", th.accent),
                    actions: vec![PreviewAction {
                        id: 1,
                        icon: "copy",
                        label: action_label.to_string(),
                        key: "Ctrl+Enter".to_string(),
                    }],
                    info,
                    params: g.params.clone(),
                    ..preview_defaults(key, PreviewKind::Text)
                }
            }
            Row::Color(c) => {
                // Facts card only: the colour bar above already shows the
                // colour. The card lists the colour in other types.
                PreviewData {
                    title: c.input.clone(),
                    meta: "Color · Enter copies hex".to_string(),
                    body_text: Some(c.color.hex()),
                    icon_asset: "textT",
                    badge: ("COLOR", th.accent),
                    actions: vec![
                        PreviewAction {
                            id: 0,
                            icon: "copy",
                            label: "Copy hex".to_string(),
                            key: "Enter".to_string(),
                        },
                        PreviewAction {
                            id: 1,
                            icon: "copy",
                            label: "Copy rgb".to_string(),
                            key: "Ctrl+Enter".to_string(),
                        },
                    ],
                    info: c.color.facts(),
                    swatch: Some((c.color.r, c.color.g, c.color.b, c.color.a)),
                    ..preview_defaults(key, PreviewKind::Text)
                }
            }
            Row::Wiki(w) => {
                let meta = if w.description.is_empty() {
                    "Wikipedia · en.wikipedia.org".to_string()
                } else {
                    format!("Wikipedia · {}", w.description)
                };
                PreviewData {
                    title: w.title.clone(),
                    meta,
                    body_text: Some(w.extract.clone()),
                    icon_asset: "wikipedia",
                    badge: ("WIKI", th.accent),
                    actions: vec![
                        PreviewAction {
                            id: 0,
                            icon: "wikipedia",
                            label: "Open on Wikipedia".to_string(),
                            key: "Enter".to_string(),
                        },
                        PreviewAction {
                            id: 1,
                            icon: "copy",
                            label: "Copy link".to_string(),
                            key: "Ctrl+Enter".to_string(),
                        },
                    ],
                    ..preview_defaults(key, PreviewKind::Text)
                }
            }
            Row::Command(cmd) => {
                let (title, desc) = match cmd {
                    Cmd::Settings => ("Open Settings", "Change shortcuts, startup and Everything options."),
                    Cmd::Clipboard => (
                        "Search History",
                        "Search everything you copied: the clipboard history of the OS.",
                    ),
                    Cmd::ClearHistory => (
                        "Clear History",
                        "Remove all clipboard history and saved clipboard images.",
                    ),
                    Cmd::Screenshot => (
                        "Entire Screen Capture",
                        "Capture the whole screen and copy the image to the clipboard.",
                    ),
                    Cmd::ColorPicker => (
                        "Pick a Color from Screen",
                        "Click any pixel on the screen to copy its hex colour.",
                    ),
                    Cmd::Quit => ("Quit Celox", "Stop the background app and remove the tray icon."),
                };
                // Facts card: Tab shows which command this is and what it does.
                PreviewData {
                    title: title.to_string(),
                    meta: "Command".to_string(),
                    body_text: Some(desc.to_string()),
                    icon_asset: "gearSix",
                    badge: ("CMD", 0xBB9AF7),
                    actions: vec![PreviewAction {
                        id: 0,
                        icon: "run",
                        label: "Run".to_string(),
                        key: "Enter".to_string(),
                    }],
                    info: vec![format!("Command: {title}"), format!("What it does: {desc}")],
                    ..preview_defaults(key, PreviewKind::Text)
                }
            }
            Row::Web { url, native, title, detail } => {
                let (body, copy_label) = match &native {
                    Some(q) => (q.clone(), "Copy search text"),
                    None => (url, "Copy link"),
                };
                PreviewData {
                    title,
                    meta: detail,
                    body_text: Some(body),
                    icon_asset: "globe",
                    badge: ("WEB", th.accent),
                    actions: vec![
                        PreviewAction {
                            id: 0,
                            icon: "globe",
                            label: "Open in browser".to_string(),
                            key: "Enter".to_string(),
                        },
                        PreviewAction {
                            id: 1,
                            icon: "copy",
                            label: copy_label.to_string(),
                            key: "Ctrl+Enter".to_string(),
                        },
                    ],
                    ..preview_defaults(key, PreviewKind::Text)
                }
            }
            Row::File(hit) | Row::Pinned(hit) => {
                let kind = format::file_kind(&hit.name, hit.is_dir);
                let words = kind_words(kind.label);
                let mut meta_parts: Vec<String> = vec![words.to_string()];
                let mut mod_ms: Option<u64> = None;
                if let Ok(md) = std::fs::metadata(&hit.full_path) {
                    if !hit.is_dir {
                        meta_parts.push(format::human_size(md.len()));
                    }
                    if let Ok(t) = md.modified() {
                        if let Ok(d) = t.duration_since(std::time::UNIX_EPOCH) {
                            mod_ms = Some(d.as_millis() as u64);
                        }
                    }
                }
                // Folders: the size is walked in the background and cached,
                // so the preview never waits for a big folder.
                if hit.is_dir {
                    if let Some(fs) = fsize::cached(&hit.full_path) {
                        meta_parts.push(format!(
                            "{}{}",
                            format::human_size(fs.bytes),
                            if fs.capped { "+" } else { "" }
                        ));
                    } else if fsize::known(&hit.full_path) {
                        // Cached "not a folder" answer: no size.
                    } else {
                        fsize::request(&hit.full_path);
                        meta_parts.push("calculating size…".to_string());
                    }
                }
                if let Some(ms) = mod_ms {
                    meta_parts.push(format::age(now, ms));
                }
                let path = std::path::Path::new(&hit.full_path);
                // Images: thumbnails are decoded in the background. Until the
                // big one is ready the small row thumbnail (if ready) shows.
                let is_image = !hit.is_dir && format::is_image_name(&hit.name) && !thumbs::failed(path);
                let thumb: Option<Rc<Thumb>> = if is_image {
                    thumbs::preview_thumb(path).or_else(|| thumbs::cached_row(path))
                } else {
                    None
                };
                let explore = PreviewAction {
                    id: 1,
                    icon: "doc",
                    label: "Show in Explorer".to_string(),
                    key: "Ctrl+E".to_string(),
                };
                let copy_path = PreviewAction {
                    id: 0,
                    icon: "copy",
                    label: "Copy path".to_string(),
                    key: "Ctrl+Enter".to_string(),
                };
                if is_image {
                    // Image preview: only the image, its dimensions line and
                    // the copy / show-in-Explorer actions. No title, path or
                    // frame.
                    let dims = thumb.as_ref().map(|t| (t.orig_w, t.orig_h)).unwrap_or((0, 0));
                    return PreviewData {
                        thumb,
                        dims,
                        source: hit.full_path.to_lowercase(),
                        icon_asset: "image",
                        badge: ("image", th.green),
                        actions: vec![copy_path, explore],
                        ..preview_defaults(key, PreviewKind::Image)
                    };
                }
                PreviewData {
                    title: hit.name.clone(),
                    meta: meta_parts.join(" · "),
                    path: hit.full_path.clone(),
                    icon_asset: "",
                    icon_path: Some((hit.full_path.clone(), hit.is_dir)),
                    badge: (kind.label, kind.color),
                    actions: vec![copy_path, explore],
                    thumb,
                    ..preview_defaults(key, PreviewKind::Thumb)
                }
            }
            Row::Clip(id) => {
                let Some(entry) = self.clip.get(id) else {
                    return preview_defaults(key, PreviewKind::Text);
                };
                let age = format::age(now, entry.ts);
                let badge = entry.body.badge();
                match &entry.body {
                    ClipBody::Text(text) | ClipBody::Link(text) => {
                        let is_link = matches!(entry.body, ClipBody::Link(_));
                        let chars = text.chars().count();
                        let meta = format!(
                            "{} · {} characters · {}",
                            if is_link { "Link" } else { "Text" },
                            chars,
                            age
                        );
                        let mut actions = vec![PreviewAction {
                            id: 0,
                            icon: "copy",
                            label: if is_link { "Copy link".to_string() } else { "Copy text".to_string() },
                            key: "Enter".to_string(),
                        }];
                        if is_link {
                            actions.push(PreviewAction {
                                id: 1,
                                icon: "link",
                                label: "Open link".to_string(),
                                key: "Ctrl+E".to_string(),
                            });
                        }
                        PreviewData {
                            title: format::first_line(text, 46),
                            meta,
                            body_text: Some(text.chars().take(6000).collect()),
                            icon_asset: if is_link { "link" } else { "textT" },
                            badge,
                            actions,
                            ..preview_defaults(key, PreviewKind::Text)
                        }
                    }
                    ClipBody::Files(paths) => {
                        let first = paths.first().cloned().unwrap_or_default();
                        let first_name = format::base_name(&first).to_string();
                        let title = if paths.len() > 1 {
                            format!("{}  +{} more", first_name, paths.len() - 1)
                        } else {
                            first_name.clone()
                        };
                        let meta = format!(
                            "{} · {} file{} · {}",
                            "Files",
                            paths.len(),
                            if paths.len() == 1 { "" } else { "s" },
                            age
                        );
                        PreviewData {
                            title,
                            meta,
                            path: first.clone(),
                            body_text: Some(paths.join("\n")),
                            badge,
                            actions: vec![
                                PreviewAction {
                                    id: 0,
                                    icon: "copy",
                                    label: "Copy files".to_string(),
                                    key: "Enter".to_string(),
                                },
                                PreviewAction {
                                    id: 1,
                                    icon: "doc",
                                    label: "Show in Explorer".to_string(),
                                    key: "Ctrl+E".to_string(),
                                },
                            ],
                            ..preview_defaults(key, PreviewKind::Text)
                        }
                    }
                    ClipBody::Image { file, w, h, .. } => {
                        let path = clip_dir.join(file);
                        let ok = !thumbs::failed(&path);
                        let thumb: Option<Rc<Thumb>> = if ok {
                            thumbs::preview_thumb(&path).or_else(|| thumbs::cached_row(&path))
                        } else {
                            None
                        };
                        let actions = vec![
                            PreviewAction {
                                id: 0,
                                icon: "copy",
                                label: "Copy image".to_string(),
                                key: "Enter".to_string(),
                            },
                            PreviewAction {
                                id: 1,
                                icon: "doc",
                                label: "Show in Explorer".to_string(),
                                key: "Ctrl+E".to_string(),
                            },
                        ];
                        if ok {
                            PreviewData {
                                thumb,
                                dims: (*w, *h),
                                source: path.to_string_lossy().to_lowercase(),
                                icon_asset: "image",
                                badge,
                                actions,
                                ..preview_defaults(key, PreviewKind::Image)
                            }
                        } else {
                            PreviewData {
                                title: "Image".to_string(),
                                meta: format!("Image · {}×{} · {}", w, h, age),
                                path: path.to_string_lossy().to_string(),
                                icon_asset: "image",
                                badge,
                                actions,
                                ..preview_defaults(key, PreviewKind::Thumb)
                            }
                        }
                    }
                }
            }
        }
    }

    /// True when the preview pane shows an image (zoom applies).
    pub(crate) fn preview_is_image(&self) -> bool {
        self.preview.as_ref().map(|p| p.kind == PreviewKind::Image).unwrap_or(false)
    }

    /// Sets the image zoom (1 = the whole image fits the card) and repaints.
    fn set_image_zoom(&mut self, zoom: f32) {
        let z = zoom.clamp(IMG_ZOOM_MIN, IMG_ZOOM_MAX);
        if (z - self.img_zoom).abs() < 0.001 {
            return;
        }
        self.img_zoom = z;
        if z <= IMG_ZOOM_MIN + 0.001 {
            self.img_pan = (0.0, 0.0);
        }
        self.clamp_image_pan();
        self.paint();
    }

    /// Keeps the zoomed image inside its card.
    fn clamp_image_pan(&mut self) {
        let Some(v) = self.img_view else {
            self.img_pan = (0.0, 0.0);
            return;
        };
        let z = self.img_zoom.max(IMG_ZOOM_MIN);
        let max_x = ((v.base_w * z - v.w) * 0.5).max(0.0);
        let max_y = ((v.base_h * z - v.h) * 0.5).max(0.0);
        self.img_pan.0 = self.img_pan.0.clamp(-max_x, max_x);
        self.img_pan.1 = self.img_pan.1.clamp(-max_y, max_y);
    }

    // ------------------------------------------------------------------
    // Actions
    // ------------------------------------------------------------------

    fn flash(&mut self, text: &str) {
        self.now_ms = clipboard::now_ms();
        self.flash = Some(Flash {
            text: text.to_string(),
            until_ms: self.now_ms + 1800,
        });
        unsafe {
            SetTimer(self.hwnd, TIMER_FLASH, 60, None);
        }
        self.paint();
    }

    /// Starts the short green "copied" animation on `target` and repaints.
    fn copy_feedback(&mut self, target: CopyFxTarget, msg: &str) {
        self.now_ms = clipboard::now_ms();
        self.flash = None;
        self.copy_fx = Some(CopyFx { target, start_ms: self.now_ms });
        let _ = msg;
        unsafe {
            SetTimer(self.hwnd, TIMER_COPY, 30, None);
        }
        self.paint();
    }

    fn copy_clip(&self, id: u64) -> bool {
        let Some(entry) = self.clip.get(id) else {
            return false;
        };
        clipboard::write_body(&entry.body, &Settings::clip_dir())
    }

    /// Opens the preview pane for a graph row (Enter on the graph row).
    fn open_graph_preview(&mut self) {
        if !self.preview_open {
            self.preview_open = true;
            self.update_preview();
            self.paint();
        }
    }

    fn activate_selected(&mut self) {
        let Some(row) = self.selected_row() else {
            return;
        };
        match row {
            Row::Math { text, .. } => {
                if clipboard::write_body(&ClipBody::Text(text), &Settings::clip_dir()) {
                    let target = CopyFxTarget::Row(self.selected);
                    self.copy_feedback(target, "Copied result");
                }
            }
            Row::MathError(_) => self.open_graph_preview(),
            Row::Graph(_) => self.open_graph_preview(),
            Row::Color(c) => {
                if clipboard::write_body(&ClipBody::Text(c.color.hex()), &Settings::clip_dir()) {
                    let target = CopyFxTarget::Row(self.selected);
                    self.copy_feedback(target, "Copied hex");
                }
            }
            Row::Wiki(w) => {
                if shell::open_url(&w.url) {
                    self.hide_window();
                } else {
                    self.flash("Could not open the browser");
                }
            }
            Row::Command(cmd) => match cmd {
                Cmd::Settings => self.open_settings(),
                Cmd::Clipboard => self.switch_view(View::Clipboard),
                Cmd::ClearHistory => self.clear_all_history(),
                Cmd::Screenshot => self.take_screenshot(),
                Cmd::ColorPicker => self.pick_screen_color(),
                Cmd::Quit => self.quit(),
            },
            Row::File(hit) | Row::Pinned(hit) => {
                if shell::open_path(&hit.full_path) {
                    self.hide_window();
                } else {
                    self.flash("Could not open this item");
                }
            }
            Row::Web { url, native, .. } => {
                let opened = match native {
                    Some(q) => browser::search(&q),
                    None => shell::open_url(&url),
                };
                if opened {
                    self.hide_window();
                } else {
                    self.flash("Could not open the browser");
                }
            }
            Row::Clip(id) => {
                if self.copy_clip(id) {
                    // In the history view the copied item moves to the top row.
                    let row_idx = if self.view == View::Clipboard { 0 } else { self.selected };
                    self.copy_feedback(CopyFxTarget::Row(row_idx), "Copied to clipboard");
                }
            }
        }
    }

    fn copy_selected(&mut self) {
        let Some(row) = self.selected_row() else {
            return;
        };
        let clip_dir = Settings::clip_dir();
        let mut target_row = self.selected;
        let done = match row {
            Row::Math { text, .. } => {
                clipboard::write_body(&ClipBody::Text(text), &clip_dir).then_some("Copied result")
            }
            Row::Graph(g) => {
                clipboard::write_body(&ClipBody::Text(g.title.clone()), &clip_dir).then_some("Copied expression")
            }
            Row::Color(c) => {
                clipboard::write_body(&ClipBody::Text(c.color.rgb_text()), &clip_dir).then_some("Copied rgb")
            }
            Row::Wiki(w) => {
                clipboard::write_body(&ClipBody::Text(w.url.clone()), &clip_dir).then_some("Copied link")
            }
            Row::File(hit) | Row::Pinned(hit) => {
                clipboard::write_body(&ClipBody::Text(hit.full_path), &clip_dir).then_some("Copied path")
            }
            Row::Web { url, native, .. } => {
                let (text, msg) = match native {
                    Some(q) => (q, "Copied search text"),
                    None => (url, "Copied link"),
                };
                clipboard::write_body(&ClipBody::Text(text), &clip_dir).then_some(msg)
            }
            Row::Clip(id) => {
                if self.view == View::Clipboard {
                    // The copied item moves to the top row of the history.
                    target_row = 0;
                }
                self.copy_clip(id).then_some("Copied to clipboard")
            }
            Row::MathError(_) | Row::Command(_) => None,
        };
        if let Some(msg) = done {
            self.copy_feedback(CopyFxTarget::Row(target_row), msg);
        }
    }

    fn reveal_selected(&mut self) {
        let Some(row) = self.selected_row() else {
            return;
        };
        let clip_dir = Settings::clip_dir();
        let clip_body = match &row {
            Row::Clip(id) => self.clip.get(*id).map(|e| e.body.clone()),
            _ => None,
        };
        if let Some(ClipBody::Link(text)) = &clip_body {
            if shell::open_url(text) {
                self.hide_window();
            } else {
                self.flash("Could not open the link");
            }
            return;
        }
        let target: Option<String> = match &row {
            Row::File(hit) | Row::Pinned(hit) => Some(hit.full_path.clone()),
            Row::Clip(_) => match clip_body {
                Some(ClipBody::Files(paths)) => paths.first().cloned(),
                Some(ClipBody::Image { file, .. }) => {
                    Some(clip_dir.join(file).to_string_lossy().to_string())
                }
                _ => None,
            },
            _ => None,
        };
        if let Some(path) = target {
            if shell::reveal_in_explorer(&path) {
                self.hide_window();
            } else {
                self.flash("Could not open File Explorer");
            }
        }
    }

    fn delete_clip_selected(&mut self) {
        let Some(Row::Clip(id)) = self.selected_row() else {
            return;
        };
        if self.clip.remove(id).is_some() {
            self.save_clipboard();
            self.gc_images();
            self.rebuild_rows();
            self.update_preview();
            self.flash("Removed from history");
        }
    }

    fn run_preview_action(&mut self, id: u8) {
        let Some(row) = self.selected_row() else {
            return;
        };
        match id {
            0 => match row {
                Row::Graph(_) | Row::MathError(_) => self.open_graph_preview(),
                Row::File(_) | Row::Pinned(_) | Row::Math { .. } | Row::Clip(_) => self.copy_selected(),
                Row::Web { .. } | Row::Wiki(_) | Row::Color(_) | Row::Command(_) => {
                    self.activate_selected()
                }
            },
            1 => match row {
                Row::Graph(_) | Row::Color(_) | Row::Wiki(_) => self.copy_selected(),
                Row::File(_) | Row::Pinned(_) | Row::Clip(_) => self.reveal_selected(),
                Row::Web { .. } => self.copy_selected(),
                _ => {}
            },
            _ => {}
        }
    }

    fn save_clipboard(&self) {
        self.clip.save(&Settings::clip_history_path());
    }

    fn gc_images(&self) {
        let keep_owned: Vec<String> = self.clip.image_files().into_iter().map(str::to_string).collect();
        let keep: Vec<&str> = keep_owned.iter().map(String::as_str).collect();
        clipboard::cleanup_images(&Settings::clip_dir(), &keep);
    }

    fn clear_clipboard(&mut self) {
        let old = self.clip.clear(self.settings.clipboard_limit);
        self.save_clipboard();
        clipboard::cleanup_images(&Settings::clip_dir(), &[]);
        self.rebuild_rows();
        self.update_preview();
        let msg = format!("Cleared {} clipboard items", old.len());
        self.flash(&msg);
    }

    /// The "Clear History" command: empties the clipboard history (and the
    /// saved clipboard images) without opening Settings. The old search
    /// history file of earlier versions is removed too.
    fn clear_all_history(&mut self) {
        let old = self.clip.clear(self.settings.clipboard_limit);
        self.save_clipboard();
        clipboard::cleanup_images(&Settings::clip_dir(), &[]);
        let _ = std::fs::remove_file(Settings::data_dir().join("history.json"));
        self.rebuild_rows();
        self.update_preview();
        let msg = if old.is_empty() {
            "History is already empty".to_string()
        } else {
            format!("Cleared history ({} items)", old.len())
        };
        self.flash(&msg);
    }

    fn open_settings(&mut self) {
        if self.view != View::Settings {
            self.prev_view = self.view;
        }
        self.view = View::Settings;
        self.query.clear();
        self.cursor = 0;
        self.pending_hi = None;
        self.capturing = None;
        self.hotkey_err = None;
        self.preview = None;
        self.param_edit = None;
        self.preview_wrap = None;
        self.preview_pending = false;
        self.wiki = None;
        self.preview_open = false;
        self.hover = None;
        self.drag = None;
        self.custom_edit = None;
        self.sliders = [None; 3];
        self.sel_anchor = None;
        self.moving = false;
        self.kbd_nav = false;
        self.settings_scroll = 0.0;
        self.settings_scrollbar = None;
        self.gen += 1;
        self.rebuild_rows();
        self.probe_backend();
        self.restart_caret();
        self.paint();
    }

    fn close_settings(&mut self) {
        self.gen += 1;
        self.view = self.prev_view;
        self.prev_view = View::Search;
        self.capturing = None;
        self.hotkey_err = None;
        self.custom_edit = None;
        self.sliders = [None; 3];
        self.sel_anchor = None;
        self.moving = false;
        self.kbd_nav = false;
        self.param_edit = None;
        self.wiki = None;
        self.query.clear();
        self.cursor = 0;
        self.pending_hi = None;
        self.selected = 0;
        self.scroll_px = 0.0;
        self.hover = None;
        self.drag = None;
        self.settings_scroll = 0.0;
        self.settings_scrollbar = None;
        self.rebuild_rows();
        self.update_preview();
        self.restart_caret();
        self.paint();
        if self.view == View::Search {
            self.request_search(true);
        }
    }

    /// Opens the format editor for the Custom priority category. A new
    /// Custom category starts with an empty list.
    fn open_custom_edit(&mut self, index: usize) {
        let Some(kind) = self.settings.priority_order.get(index) else {
            return;
        };
        if !kind.is_custom() {
            return;
        }
        let text = match kind {
            PriorityKind::Extensions { extensions, .. } => extensions.join(", "),
            _ => String::new(),
        };
        self.custom_edit = Some(CustomEdit { index, text });
        self.paint();
    }

    /// Saves the typed formats into the Custom priority category.
    fn commit_custom_edit(&mut self) {
        let Some(edit) = self.custom_edit.take() else {
            return;
        };
        let exts = parse_ext_list(&edit.text);
        if let Some(kind) = self.settings.priority_order.get_mut(edit.index) {
            if kind.is_custom() {
                *kind = PriorityKind::Extensions {
                    name: "Custom".to_string(),
                    extensions: exts,
                };
                self.settings.save();
            }
        }
        self.reapply_priority();
    }

    fn scroll_settings(&mut self, delta: f32) {
        let next = (self.settings_scroll + delta).clamp(0.0, self.settings_max_scroll.max(0.0));
        if (next - self.settings_scroll).abs() > 0.01 {
            self.settings_scroll = next;
            self.paint();
        }
    }

    fn quit(&mut self) {
        self.tray_remove();
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }

    // ------------------------------------------------------------------
    // Hotkeys
    // ------------------------------------------------------------------

    fn register_hotkeys(&mut self) {
        unsafe {
            UnregisterHotKey(self.hwnd, shell::HOTKEY_OPEN_ID);
            UnregisterHotKey(self.hwnd, shell::HOTKEY_CLIP_ID);
        }
        let mut msg: Option<String> = None;
        // Open hotkey: configured value first, then safe fallbacks so the
        // app can always be opened.
        let configured = self.settings.hotkey_open.clone();
        let mut candidates = vec![configured.clone()];
        for fb in ["Alt+Space", "Ctrl+Space", "Alt+Shift+Space", "Ctrl+Alt+Space"] {
            if !candidates.iter().any(|c| c == fb) {
                candidates.push(fb.to_string());
            }
        }
        let mut open_ok = false;
        for cand in &candidates {
            if let Some((m, v)) = shell::hotkey_parse(cand) {
                let ok = unsafe { RegisterHotKey(self.hwnd, shell::HOTKEY_OPEN_ID, m | MOD_NOREPEAT, v) } != 0;
                if ok {
                    if *cand != configured {
                        self.settings.hotkey_open = cand.clone();
                        self.settings.save();
                        msg = Some(format!("{configured} is in use by another app. Now using {cand}."));
                    }
                    open_ok = true;
                    break;
                }
            }
        }
        if !open_ok {
            msg = Some("No shortcut could be registered. Pick another in Settings.".to_string());
        }
        // Clipboard hotkey: configured value, then one fallback.
        let configured_clip = self.settings.hotkey_clipboard.clone();
        let mut clip_candidates = vec![configured_clip.clone()];
        for fb in ["Alt+Shift+Space", "Ctrl+Shift+Space"] {
            if !clip_candidates.iter().any(|c| c == fb) {
                clip_candidates.push(fb.to_string());
            }
        }
        for cand in &clip_candidates {
            if let Some((m, v)) = shell::hotkey_parse(cand) {
                let ok = unsafe { RegisterHotKey(self.hwnd, shell::HOTKEY_CLIP_ID, m | MOD_NOREPEAT, v) } != 0;
                if ok {
                    if *cand != configured_clip {
                        self.settings.hotkey_clipboard = cand.clone();
                        self.settings.save();
                        msg = Some(match msg {
                            Some(prev) => format!("{prev} Clipboard shortcut is now {cand}."),
                            None => format!("{configured_clip} is in use. Clipboard shortcut is now {cand}."),
                        });
                    }
                    break;
                }
            }
        }
        self.hotkey_err = msg;
    }

    fn apply_hotkey(&mut self, slot: HotkeySlot, combo: String) {
        let Some((mods, vk)) = shell::hotkey_parse(&combo) else {
            self.hotkey_err = Some("Could not understand that shortcut.".to_string());
            self.paint();
            return;
        };
        let other = match slot {
            HotkeySlot::Open => &self.settings.hotkey_clipboard,
            HotkeySlot::Clipboard => &self.settings.hotkey_open,
        };
        if let Some((om, ov)) = shell::hotkey_parse(other) {
            if om == mods && ov == vk {
                self.hotkey_err = Some("That shortcut is already used for the other action.".to_string());
                self.paint();
                return;
            }
        }
        let id = match slot {
            HotkeySlot::Open => shell::HOTKEY_OPEN_ID,
            HotkeySlot::Clipboard => shell::HOTKEY_CLIP_ID,
        };
        let old = match slot {
            HotkeySlot::Open => self.settings.hotkey_open.clone(),
            HotkeySlot::Clipboard => self.settings.hotkey_clipboard.clone(),
        };
        unsafe {
            UnregisterHotKey(self.hwnd, id);
        }
        let ok = unsafe { RegisterHotKey(self.hwnd, id, mods | MOD_NOREPEAT, vk) } != 0;
        if ok {
            match slot {
                HotkeySlot::Open => self.settings.hotkey_open = combo,
                HotkeySlot::Clipboard => self.settings.hotkey_clipboard = combo,
            }
            self.settings.save();
            self.capturing = None;
            self.hotkey_err = None;
        } else {
            if let Some((om, ov)) = shell::hotkey_parse(&old) {
                unsafe {
                    RegisterHotKey(self.hwnd, id, om | MOD_NOREPEAT, ov);
                }
            }
            self.hotkey_err = Some(format!("{combo} is already used by another app."));
        }
        self.paint();
    }

    fn on_hotkey(&mut self, id: i32) {
        // While the user records a new shortcut in Settings, do not let the
        // old shortcut toggle the window away.
        if self.capturing.is_some() {
            return;
        }
        match id {
            shell::HOTKEY_OPEN_ID => {
                if self.visible && self.view == View::Search {
                    self.hide_window();
                } else if self.visible && self.view == View::Welcome {
                    self.hide_window();
                } else if self.visible {
                    self.switch_view(View::Search);
                } else {
                    self.show_launcher();
                }
            }
            shell::HOTKEY_CLIP_ID => {
                if self.visible && self.view == View::Clipboard {
                    self.hide_window();
                } else if self.visible {
                    self.switch_view(View::Clipboard);
                } else {
                    self.show_window(View::Clipboard);
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------------
    // Keyboard
    // ------------------------------------------------------------------

    fn restart_caret(&mut self) {
        self.caret_on = true;
        if self.visible {
            unsafe {
                SetTimer(self.hwnd, TIMER_CARET, 530, None);
            }
        }
    }

    fn on_char(&mut self, ch: u16) {
        if self.capturing.is_some() {
            return;
        }
        // A graph parameter box has the keyboard: digits, `.` and a leading
        // `-` go into the box and the graph follows at once.
        if self.param_edit.is_some() {
            if (0x20..0x7F).contains(&ch) {
                let c = ch as u8 as char;
                let take = c.is_ascii_digit() || c == '.' || c == '-';
                if take {
                    if let Some(edit) = &mut self.param_edit {
                        if edit.text.len() < 14 && (c != '-' || edit.fresh || edit.text.is_empty()) {
                            if edit.fresh {
                                edit.text.clear();
                                edit.fresh = false;
                            }
                            edit.text.push(c);
                        }
                    }
                    self.apply_param_edit();
                    self.paint();
                }
            }
            return;
        }
        if self.view == View::Settings {
            if self.custom_edit.is_some() {
                // Typing formats for the Custom priority category.
                if (0x20..0x7F).contains(&ch) && ch != 0x7F {
                    let c = (ch as u8 as char).to_ascii_lowercase();
                    if c.is_ascii_alphanumeric() || matches!(c, '.' | ',' | ' ' | '-' | '_' | '+' | '*' | ';') {
                        let full = self
                            .custom_edit
                            .as_ref()
                            .map(|e| e.text.len() >= 160)
                            .unwrap_or(true);
                        if !full {
                            if let Some(edit) = &mut self.custom_edit {
                                edit.text.push(c);
                            }
                            self.paint();
                        }
                    }
                }
                return;
            }
            // Settings has no text field: typing does nothing there.
            return;
        }
        if ch < 0x20 || ch == 0x7F {
            return;
        }
        // Typing on the welcome screen starts a search right away.
        if self.view == View::Welcome {
            self.complete_welcome(true);
        }
        let c = if (0xD800..=0xDBFF).contains(&ch) {
            self.pending_hi = Some(ch);
            return;
        } else if (0xDC00..=0xDFFF).contains(&ch) {
            match self.pending_hi.take() {
                Some(hi) => {
                    let cp = 0x10000 + (((hi as u32 - 0xD800) << 10) | (ch as u32 - 0xDC00));
                    char::from_u32(cp)
                }
                None => None,
            }
        } else {
            self.pending_hi = None;
            char::from_u32(ch as u32)
        };
        if let Some(c) = c {
            if !c.is_control() {
                let mut buf = [0u8; 4];
                self.insert_text(c.encode_utf8(&mut buf));
            }
        }
    }

    fn on_key(&mut self, vk: u32) {
        let ctrl = unsafe { GetKeyState(VK_CONTROL as i32) < 0 };
        let shift = unsafe { GetKeyState(VK_SHIFT as i32) < 0 };
        let alt = unsafe { GetKeyState(VK_MENU as i32) < 0 };
        if let Some(slot) = self.capturing {
            self.capture_key(slot, vk, ctrl, shift, alt);
            return;
        }
        if self.param_edit.is_some() {
            match vk {
                v if v == VK_ESCAPE as u32 || v == VK_RETURN as u32 => {
                    self.param_edit = None;
                    self.paint();
                }
                v if v == VK_BACK as u32 => {
                    if let Some(edit) = &mut self.param_edit {
                        edit.text.pop();
                        edit.fresh = false;
                    }
                    self.apply_param_edit();
                    self.paint();
                }
                v if v == VK_TAB as u32 => {
                    self.param_edit = None;
                    self.toggle_preview();
                }
                _ => {}
            }
            return;
        }
        if self.view == View::Settings {
            self.settings_key(vk, ctrl, shift, alt);
            return;
        }
        if self.view == View::Welcome {
            if vk == VK_RETURN as u32 {
                self.complete_welcome(true);
            } else if vk == VK_ESCAPE as u32 {
                self.hide_window();
            }
            return;
        }
        match vk {
            v if v == VK_ESCAPE as u32 => self.hide_window(),
            v if v == VK_UP as u32 => self.move_selection(-1),
            v if v == VK_DOWN as u32 => self.move_selection(1),
            v if v == VK_PRIOR as u32 => {
                let n = self.visible_rows() as isize;
                self.move_selection(-n);
            }
            v if v == VK_NEXT as u32 => {
                let n = self.visible_rows() as isize;
                self.move_selection(n);
            }
            v if v == VK_TAB as u32 => self.toggle_preview(),
            v if v == VK_RETURN as u32 => {
                if ctrl {
                    self.copy_selected();
                } else {
                    self.activate_selected();
                }
            }
            v if ctrl && v == 0x45 => self.reveal_selected(),
            v if ctrl && v == VK_DELETE as u32 => self.delete_clip_selected(),
            v if ctrl && v == 0x41 => self.select_all(),
            v if ctrl && v == 0x43 => self.copy_selection(),
            v if ctrl && v == 0x58 => self.cut_selection(),
            v if ctrl && v == 0x56 => self.paste_text(),
            v if v == VK_LEFT as u32 => self.sel_move_left(ctrl, shift),
            v if v == VK_RIGHT as u32 => self.sel_move_right(ctrl, shift),
            v if v == VK_HOME as u32 => self.move_cursor_select(0, shift),
            v if v == VK_END as u32 => {
                let len = self.query.len();
                self.move_cursor_select(len, shift);
            }
            v if v == VK_BACK as u32 => {
                // Backspace on an empty history filter leaves the history view.
                if self.view == View::Clipboard && self.query.is_empty() {
                    self.switch_view(View::Search);
                } else {
                    self.backspace(ctrl);
                }
            }
            v if v == VK_DELETE as u32 => self.delete_forward(ctrl),
            _ => {}
        }
    }

    /// Keys while recording a new shortcut (Settings or welcome screen).
    fn capture_key(&mut self, slot: HotkeySlot, vk: u32, ctrl: bool, shift: bool, alt: bool) {
        // Pure modifier keys are ignored while waiting for a shortcut.
        if matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5) {
            return;
        }
        if vk == VK_ESCAPE as u32 && !ctrl && !shift && !alt {
            self.capturing = None;
            self.hotkey_err = None;
            self.paint();
            return;
        }
        let mods = (if ctrl { 0x2 } else { 0 }) | (if alt { 0x1 } else { 0 }) | (if shift { 0x4 } else { 0 });
        let Some(combo) = shell::hotkey_format(mods, vk) else {
            self.hotkey_err = Some("Add Ctrl, Alt or Shift, or use an F-key.".to_string());
            self.paint();
            return;
        };
        self.apply_hotkey(slot, combo);
    }

    fn settings_key(&mut self, vk: u32, ctrl: bool, shift: bool, alt: bool) {
        if self.moving {
            // While the page is being moved, Enter or Esc ends the move.
            if vk == VK_ESCAPE as u32 || vk == VK_RETURN as u32 {
                self.finish_move();
            }
            return;
        }
        // Typing formats for the Custom priority category.
        if self.custom_edit.is_some() {
            if vk == VK_ESCAPE as u32 {
                self.custom_edit = None;
                self.paint();
            } else if vk == VK_RETURN as u32 {
                self.commit_custom_edit();
            } else if vk == VK_BACK as u32 {
                if let Some(edit) = &mut self.custom_edit {
                    edit.text.pop();
                }
                self.paint();
            } else if ctrl && vk == 0x56 {
                if let Some(t) = clipboard::read_text() {
                    let clean: String = t
                        .chars()
                        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ',' | ' ' | '-' | '_' | '+' | ';'))
                        .collect();
                    if let Some(edit) = &mut self.custom_edit {
                        let room = 160usize.saturating_sub(edit.text.len());
                        let add: String = clean.chars().take(room).collect();
                        edit.text.push_str(&add.to_ascii_lowercase());
                    }
                    self.paint();
                }
            }
            return;
        }
        match vk {
            v if v == VK_ESCAPE as u32 && !ctrl && !shift && !alt => self.close_settings(),
            v if v == VK_DOWN as u32 => self.scroll_settings(ROW_H * 2.0),
            v if v == VK_UP as u32 => self.scroll_settings(-ROW_H * 2.0),
            v if v == VK_NEXT as u32 => self.scroll_settings(ROW_H * 2.0 * 3.0),
            v if v == VK_PRIOR as u32 => self.scroll_settings(-ROW_H * 2.0 * 3.0),
            _ => {}
        }
    }

    fn complete_welcome(&mut self, to_search: bool) {
        self.settings.welcome_done = true;
        self.settings.save();
        if to_search {
            self.switch_view(View::Search);
        } else {
            self.hide_window();
        }
    }

    fn insert_text(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        self.delete_selection();
        self.query.insert_str(self.cursor, s);
        self.cursor += s.len();
        self.query_changed();
    }

    fn backspace(&mut self, word: bool) {
        if self.delete_selection() {
            self.query_changed();
            return;
        }
        if self.cursor == 0 {
            return;
        }
        let start = if word { self.word_left(self.cursor) } else { self.prev_boundary(self.cursor) };
        self.query.replace_range(start..self.cursor, "");
        self.cursor = start;
        self.query_changed();
    }

    fn delete_forward(&mut self, word: bool) {
        if self.delete_selection() {
            self.query_changed();
            return;
        }
        if self.cursor >= self.query.len() {
            return;
        }
        let end = if word { self.word_right(self.cursor) } else { self.next_boundary(self.cursor) };
        self.query.replace_range(self.cursor..end, "");
        self.query_changed();
    }

    /// The selected byte range of the search text, if there is one.
    pub(crate) fn sel_range(&self) -> Option<(usize, usize)> {
        let a = self.sel_anchor?;
        let (s, e) = if a <= self.cursor { (a, self.cursor) } else { (self.cursor, a) };
        let len = self.query.len();
        let (s, e) = (s.min(len), e.min(len));
        if s < e && self.query.is_char_boundary(s) && self.query.is_char_boundary(e) {
            Some((s, e))
        } else {
            None
        }
    }

    /// Removes the selected text (if any). Returns true when text was removed.
    fn delete_selection(&mut self) -> bool {
        let Some((s, e)) = self.sel_range() else {
            self.sel_anchor = None;
            return false;
        };
        self.query.replace_range(s..e, "");
        self.cursor = s;
        self.sel_anchor = None;
        true
    }

    fn select_all(&mut self) {
        if self.query.is_empty() {
            self.sel_anchor = None;
            return;
        }
        self.sel_anchor = Some(0);
        self.cursor = self.query.len();
        self.restart_caret();
        self.paint();
    }

    fn copy_selection(&mut self) {
        let Some((s, e)) = self.sel_range() else {
            return;
        };
        let text = self.query[s..e].to_string();
        if clipboard::write_body(&ClipBody::Text(text), &Settings::clip_dir()) {
            self.copy_feedback(CopyFxTarget::Bar, "Copied");
        }
    }

    fn cut_selection(&mut self) {
        if self.sel_range().is_none() {
            return;
        }
        self.copy_selection();
        self.delete_selection();
        self.query_changed();
    }

    fn paste_text(&mut self) {
        if let Some(t) = clipboard::read_text() {
            let one_line = t.replace(['\r', '\n'], " ");
            let trimmed = one_line.trim().to_string();
            if !trimmed.is_empty() {
                self.insert_text(&trimmed);
            }
        }
    }

    /// Moves the caret to `target`; with `extend` it keeps the selection
    /// anchor (Shift+arrows, Shift+Home/End).
    fn move_cursor_select(&mut self, target: usize, extend: bool) {
        let target = target.min(self.query.len());
        let target = if self.query.is_char_boundary(target) {
            target
        } else {
            floor_char_boundary(&self.query, target)
        };
        if extend {
            if self.sel_anchor.is_none() {
                self.sel_anchor = Some(self.cursor);
            }
            self.cursor = target;
            if self.sel_anchor == Some(self.cursor) {
                self.sel_anchor = None;
            }
        } else {
            self.sel_anchor = None;
            self.cursor = target;
        }
        self.after_cursor_move();
    }

    fn sel_move_left(&mut self, word: bool, extend: bool) {
        if !extend {
            if let Some((s, _)) = self.sel_range() {
                self.move_cursor_select(s, false);
                return;
            }
            self.sel_anchor = None;
            self.move_cursor_left(word);
            return;
        }
        let target = if word { self.word_left(self.cursor) } else { self.prev_boundary(self.cursor) };
        self.move_cursor_select(target, true);
    }

    fn sel_move_right(&mut self, word: bool, extend: bool) {
        if !extend {
            if let Some((_, e)) = self.sel_range() {
                self.move_cursor_select(e, false);
                return;
            }
            self.sel_anchor = None;
            self.move_cursor_right(word);
            return;
        }
        let target = if word { self.word_right(self.cursor) } else { self.next_boundary(self.cursor) };
        self.move_cursor_select(target, true);
    }

    fn move_cursor_left(&mut self, word: bool) {
        self.cursor = if word { self.word_left(self.cursor) } else { self.prev_boundary(self.cursor) };
        self.after_cursor_move();
    }

    fn move_cursor_right(&mut self, word: bool) {
        self.cursor = if word { self.word_right(self.cursor) } else { self.next_boundary(self.cursor) };
        self.after_cursor_move();
    }

    fn after_cursor_move(&mut self) {
        self.restart_caret();
        self.paint();
    }

    fn prev_boundary(&self, at: usize) -> usize {
        let mut i = at.min(self.query.len());
        if i == 0 {
            return 0;
        }
        i -= 1;
        while i > 0 && !self.query.is_char_boundary(i) {
            i -= 1;
        }
        i
    }

    fn next_boundary(&self, at: usize) -> usize {
        let len = self.query.len();
        let mut i = at.min(len);
        if i >= len {
            return len;
        }
        i += 1;
        while i < len && !self.query.is_char_boundary(i) {
            i += 1;
        }
        i
    }

    fn word_left(&self, at: usize) -> usize {
        let mut i = self.prev_boundary(at);
        let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '-' || c == '.';
        while i > 0 {
            let c = self.query[..i].chars().next_back().unwrap_or(' ');
            if is_word(c) {
                break;
            }
            i = self.prev_boundary(i);
        }
        while i > 0 {
            let prev = self.prev_boundary(i);
            let c = self.query[prev..i].chars().next().unwrap_or(' ');
            if !is_word(c) {
                break;
            }
            i = prev;
        }
        i
    }

    fn word_right(&self, at: usize) -> usize {
        let len = self.query.len();
        let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '-' || c == '.';
        let mut i = at.min(len);
        while i < len {
            let c = self.query[i..].chars().next().unwrap_or(' ');
            if is_word(c) {
                break;
            }
            i = self.next_boundary(i);
        }
        while i < len {
            let next = self.next_boundary(i);
            let c = self.query[i..next].chars().next().unwrap_or(' ');
            if !is_word(c) {
                break;
            }
            i = next;
        }
        i
    }

    // ------------------------------------------------------------------
    // Mouse
    // ------------------------------------------------------------------

    fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        self.hits
            .iter()
            .rev()
            .find(|(rx, ry, rw, rh, _)| x >= *rx && x <= *rx + *rw && y >= *ry && y <= *ry + *rh)
            .map(|(_, _, _, _, h)| h.clone())
    }

    fn on_mouse_move(&mut self, px: f32, py: f32) {
        if !self.visible {
            return;
        }
        let x = px / self.scale - crate::ui::SHADOW;
        let y = py / self.scale - crate::ui::SHADOW;
        if self.drag.is_some() {
            match self.drag {
                Some(Drag::Slider(kind)) => self.slider_set(kind, x),
                Some(Drag::MovePanel { grab_x, grab_y }) => self.drag_move_panel(grab_x, grab_y),
                Some(Drag::SelectText) => self.drag_select_text(x),
                Some(Drag::RotateGraph { last_x, last_y }) => {
                    if let Some(Drag::RotateGraph { last_x: lx, last_y: ly }) = self.drag.as_mut() {
                        *lx = x;
                        *ly = y;
                    }
                    let (dx, dy) = (x - last_x, y - last_y);
                    if dx != 0.0 || dy != 0.0 {
                        self.rotate_graph(dx, dy);
                    }
                }
                Some(Drag::PanImage { last_x, last_y }) => {
                    if let Some(Drag::PanImage { last_x: lx, last_y: ly }) = self.drag.as_mut() {
                        *lx = x;
                        *ly = y;
                    }
                    let (dx, dy) = (x - last_x, y - last_y);
                    if dx != 0.0 || dy != 0.0 {
                        self.img_pan.0 += dx;
                        self.img_pan.1 += dy;
                        self.clamp_image_pan();
                        self.paint();
                    }
                }
                _ => self.drag_scroll(x, y),
            }
            return;
        }
        if !self.mouse_tracking {
            unsafe {
                let mut tme: TRACKMOUSEEVENT = std::mem::zeroed();
                tme.cbSize = std::mem::size_of::<TRACKMOUSEEVENT>() as u32;
                tme.dwFlags = TME_LEAVE;
                tme.hwndTrack = self.hwnd;
                TrackMouseEvent(&mut tme);
            }
            self.mouse_tracking = true;
        }
        let hit = self.hit_at(x, y);
        let mut changed = false;
        if hit != self.hover {
            // The mouse moved to another item: it takes over from the
            // keyboard again.
            self.hover = hit.clone();
            self.kbd_nav = false;
            changed = true;
        }
        if !self.kbd_nav {
            if let Some(Hit::Row(i)) = hit {
                if i != self.selected && i < self.results.len() {
                    self.selected = i;
                    self.param_edit = None;
                    self.ensure_visible();
                    self.preview_soon();
                    changed = true;
                }
            }
        }
        if changed {
            self.paint();
        }
    }

    fn on_mouse_leave(&mut self) {
        self.mouse_tracking = false;
        if self.hover.is_some() {
            self.hover = None;
            self.paint();
        }
    }

    fn on_mouse_up(&mut self) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        match drag {
            // The new popup position is saved when the mouse is released.
            Drag::MovePanel { .. } => {
                self.settings.save();
            }
            Drag::SelectText => {
                if self.sel_anchor == Some(self.cursor) {
                    self.sel_anchor = None;
                }
            }
            _ => {}
        }
        unsafe {
            ReleaseCapture();
        }
        self.paint();
    }

    /// Starts a scrollbar drag on the result list (`list = true`) or on the
    /// settings page. A click on the track jumps the thumb to the cursor.
    fn begin_scroll_drag(&mut self, list: bool, x: f32, y: f32) {
        let geo = if list { self.list_scrollbar } else { self.settings_scrollbar };
        let Some(geo) = geo else {
            return;
        };
        let max = geo.max_scroll.max(0.0);
        let cur = if list { self.scroll_px } else { self.settings_scroll };
        let span = (geo.track_h - geo.thumb_h).max(0.0);
        let t = if max > 0.0 { (cur / max).clamp(0.0, 1.0) } else { 0.0 };
        let thumb_y = geo.track_y + span * t;
        let grab = if y >= thumb_y && y <= thumb_y + geo.thumb_h {
            y - thumb_y
        } else {
            geo.thumb_h * 0.5
        };
        self.drag = Some(if list { Drag::List { grab } } else { Drag::Settings { grab } });
        self.drag_scroll(x, y);
        unsafe {
            SetCapture(self.hwnd);
        }
    }

    /// Moves the dragged scrollbar to the mouse position.
    fn drag_scroll(&mut self, x: f32, y: f32) {
        let _ = x;
        let Some(drag) = self.drag else {
            return;
        };
        match drag {
            Drag::List { grab } => {
                if let Some(geo) = self.list_scrollbar {
                    let span = (geo.track_h - geo.thumb_h).max(0.0);
                    let t = if span > 0.0 {
                        ((y - geo.track_y - grab) / span).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let next = (t * geo.max_scroll).clamp(0.0, geo.max_scroll);
                    if (next - self.scroll_px).abs() > 0.01 {
                        self.scroll_px = next;
                        self.paint();
                    }
                }
            }
            Drag::Settings { grab } => {
                if let Some(geo) = self.settings_scrollbar {
                    let span = (geo.track_h - geo.thumb_h).max(0.0);
                    let t = if span > 0.0 {
                        ((y - geo.track_y - grab) / span).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let next = (t * geo.max_scroll).clamp(0.0, geo.max_scroll);
                    if (next - self.settings_scroll).abs() > 0.01 {
                        self.settings_scroll = next;
                        self.paint();
                    }
                }
            }
            Drag::Slider(_)
            | Drag::MovePanel { .. }
            | Drag::SelectText
            | Drag::RotateGraph { .. }
            | Drag::PanImage { .. } => {}
        }
    }

    /// Cancels a drag that was interrupted (for example when the window
    /// loses the mouse capture).
    fn cancel_drag(&mut self) {
        if let Some(drag) = self.drag.take() {
            if matches!(drag, Drag::MovePanel { .. }) {
                self.settings.save();
            }
        }
    }

    /// Range of a Settings slider: lowest value, highest value and step.
    fn slider_spec(kind: SliderKind) -> (usize, usize, usize) {
        match kind {
            SliderKind::Rows => (VISIBLE_ROWS_MIN, VISIBLE_ROWS_MAX, 1),
            SliderKind::Max | SliderKind::Clip => (10, 200, 10),
        }
    }

    /// Starts dragging a Settings slider at mouse x.
    fn begin_slider(&mut self, kind: SliderKind, mx: f32) {
        self.drag = Some(Drag::Slider(kind));
        self.slider_set(kind, mx);
        unsafe {
            SetCapture(self.hwnd);
        }
    }

    /// Sets a Settings slider from the mouse x position.
    fn slider_set(&mut self, kind: SliderKind, mx: f32) {
        let Some((x0, x1)) = self.sliders[kind.idx()] else {
            return;
        };
        if x1 <= x0 {
            return;
        }
        let t = ((mx - x0) / (x1 - x0)).clamp(0.0, 1.0);
        let (lo, hi, step) = Self::slider_spec(kind);
        let steps = ((hi - lo) / step) as f32;
        let v = lo + ((t * steps).round() as usize) * step;
        let v = v.clamp(lo, hi);
        match kind {
            SliderKind::Rows => {
                if v != self.settings.visible_rows {
                    self.settings.visible_rows = v;
                    self.settings.save();
                    self.paint();
                }
            }
            SliderKind::Max => {
                if v != self.settings.max_results {
                    self.settings.max_results = v;
                    self.settings.save();
                    if self.view == View::Search && !self.query.trim().is_empty() {
                        self.gen += 1;
                        self.request_search(false);
                    }
                    self.paint();
                }
            }
            SliderKind::Clip => {
                if v != self.settings.clipboard_limit {
                    self.settings.clipboard_limit = v;
                    self.settings.save();
                    self.paint();
                }
            }
        }
    }

    /// Maps a click x (dp) in the search bar to the nearest text boundary.
    fn caret_at_x(&self, x: f32) -> usize {
        if self.bar_carets.is_empty() {
            return self.query.len();
        }
        let mut best = self.bar_carets[0].0;
        let mut best_d = f32::MAX;
        for &(idx, cx) in &self.bar_carets {
            let d = (cx - x).abs();
            if d < best_d {
                best_d = d;
                best = idx;
            }
        }
        best
    }

    fn begin_text_click(&mut self, x: f32) {
        // Clicking the settings search bar closes the Custom format editor.
        if self.view == View::Settings {
            self.custom_edit = None;
        }
        let idx = self.caret_at_x(x);
        self.cursor = idx;
        self.sel_anchor = Some(idx);
        self.drag = Some(Drag::SelectText);
        self.kbd_nav = false;
        self.restart_caret();
        self.paint();
        unsafe {
            SetCapture(self.hwnd);
        }
    }

    fn drag_select_text(&mut self, x: f32) {
        let idx = self.caret_at_x(x);
        if idx != self.cursor {
            self.cursor = idx;
            self.restart_caret();
            self.paint();
        }
    }

    /// Turns the Move button on/off. While moving, the window is only the
    /// search-box handle at the bar's real place, so dragging moves the
    /// search box and not the settings page.
    fn begin_move(&mut self) {
        self.moving = !self.moving;
        if self.moving {
            self.capturing = None;
            self.custom_edit = None;
            self.drag = None;
            self.hover = None;
            self.kbd_nav = false;
        } else {
            self.settings.save();
        }
        self.paint();
    }

    fn finish_move(&mut self) {
        self.moving = false;
        self.drag = None;
        self.settings.save();
        unsafe {
            ReleaseCapture();
        }
        self.paint();
    }

    /// Starts dragging the search-box handle from the current cursor position.
    fn begin_panel_drag(&mut self) {
        let mut pt = POINT { x: 0, y: 0 };
        unsafe {
            GetCursorPos(&mut pt);
        }
        let (lw, _) = self.logical_size();
        let (px0, py0) = self.panel_origin(lw, BAR_H);
        self.drag = Some(Drag::MovePanel {
            grab_x: pt.x as f32 - px0 as f32,
            grab_y: pt.y as f32 - py0 as f32,
        });
        unsafe {
            SetCapture(self.hwnd);
        }
    }

    /// Moves the search box with the mouse: its centre sets the new popup
    /// position (percent of the work area), applied at once. While moving,
    /// the window is the search box itself, so `panel_h` is the bar height.
    fn drag_move_panel(&mut self, grab_x: f32, grab_y: f32) {
        let mut pt = POINT { x: 0, y: 0 };
        unsafe {
            GetCursorPos(&mut pt);
        }
        let (lw, _) = self.logical_size();
        let panel_w = lw * self.scale;
        let ox = pt.x as f32 - grab_x;
        let oy = pt.y as f32 - grab_y;
        let work = self.work;
        let work_w = (work.right - work.left) as f32;
        let work_h = (work.bottom - work.top) as f32;
        if work_w <= 0.0 || work_h <= 0.0 {
            return;
        }
        // While moving, the window is the search box: the centre of that
        // box is the saved search bar anchor.
        let anchor_x = ox + panel_w / 2.0;
        let anchor_y = oy + (BAR_H * self.scale) / 2.0;
        let px = ((anchor_x - work.left as f32) / work_w * 100.0).clamp(0.0, 100.0);
        let py = ((anchor_y - work.top as f32) / work_h * 100.0).clamp(0.0, 100.0);
        if (px - self.settings.popup_x).abs() > 0.001 || (py - self.settings.popup_y).abs() > 0.001 {
            self.settings.popup_x = px;
            self.settings.popup_y = py;
            self.paint();
        }
    }

    pub(crate) fn is_pinned(&self, path: &str) -> bool {
        self.settings.pins.iter().any(|p| p.path.eq_ignore_ascii_case(path))
    }

    /// Click on the pin icon of a result row: pin it, or unpin it when it is
    /// already pinned. No menu and no confirmation: the icon fills or clears
    /// at once. A new pin goes to the top of the pinned list.
    fn toggle_pin_row(&mut self, row_idx: usize) {
        if !self.settings.pins_on_open {
            return;
        }
        let Some(row) = self.results.get(row_idx).cloned() else {
            return;
        };
        let hit = match row {
            Row::File(h) | Row::Pinned(h) => h,
            _ => return,
        };
        if self.is_pinned(&hit.full_path) {
            self.settings.pins.retain(|p| !p.path.eq_ignore_ascii_case(&hit.full_path));
        } else {
            self.settings.pins.insert(
                0,
                Pin { name: hit.name.clone(), path: hit.full_path.clone(), is_dir: hit.is_dir },
            );
            if self.settings.pins.len() > 60 {
                self.settings.pins.truncate(60);
            }
        }
        self.settings.save();
        self.rebuild_rows();
        // Row indices changed: drop the stale hover (it is rebuilt on the
        // next mouse move).
        self.hover = None;
        // Keep the toggled result selected at its new place in the list.
        let key = hit.full_path.to_lowercase();
        let found = self.results.iter().position(|r| match r {
            Row::File(h) | Row::Pinned(h) => h.full_path.to_lowercase() == key,
            _ => false,
        });
        self.selected = match found {
            Some(i) => i,
            None => row_idx.min(self.results.len().saturating_sub(1)),
        };
        self.ensure_visible();
        self.update_preview();
        self.paint();
    }

    fn on_click(&mut self, px: f32, py: f32) {
        // While moving the settings page, any click starts a new drag.
        if self.view == View::Settings && self.moving {
            self.begin_panel_drag();
            return;
        }
        let x = px / self.scale - crate::ui::SHADOW;
        let y = py / self.scale - crate::ui::SHADOW;
        let hit = self.hit_at(x, y);
        // A click on anything else ends the parameter input.
        if self.param_edit.is_some() && !matches!(hit.as_ref(), Some(Hit::ParamField(_))) {
            self.param_edit = None;
            self.paint();
        }
        let Some(hit) = hit else {
            return;
        };
        match hit {
            Hit::Row(i) => {
                if i < self.results.len() {
                    self.kbd_nav = false;
                    self.selected = i;
                    self.ensure_visible();
                    self.update_preview();
                    self.activate_selected();
                }
            }
            Hit::RotateInline(i) => {
                if matches!(self.results.get(i), Some(Row::Graph(g)) if g.is_3d) {
                    self.kbd_nav = false;
                    self.selected = i;
                    self.ensure_visible();
                    self.drag = Some(Drag::RotateGraph { last_x: x, last_y: y });
                    self.update_preview();
                    unsafe {
                        SetCapture(self.hwnd);
                    }
                    self.paint();
                }
            }
            Hit::ImageArea => {
                if self.preview_is_image() {
                    self.kbd_nav = false;
                    self.drag = Some(Drag::PanImage { last_x: x, last_y: y });
                    unsafe {
                        SetCapture(self.hwnd);
                    }
                    self.paint();
                }
            }
            Hit::ParamField(i) => self.begin_param_edit(i),
            Hit::Gear => self.open_settings(),
            Hit::PvAction(id) => self.run_preview_action(id),
            Hit::Back => self.close_settings(),
            Hit::ScrollList => self.begin_scroll_drag(true, x, y),
            Hit::ScrollSettings => self.begin_scroll_drag(false, x, y),
            Hit::Pin(i) => self.toggle_pin_row(i),
            Hit::SearchBar => self.begin_text_click(x),
            Hit::MovePopup => self.begin_move(),
            Hit::MoveBar => self.begin_panel_drag(),
            Hit::SliderRows => self.begin_slider(SliderKind::Rows, x),
            Hit::SliderMax => self.begin_slider(SliderKind::Max, x),
            Hit::SliderClip => self.begin_slider(SliderKind::Clip, x),
            Hit::TogglePinsOpen => {
                self.settings.pins_on_open = !self.settings.pins_on_open;
                self.settings.save();
                self.paint();
            }
            Hit::PrioEdit(i) => self.open_custom_edit(i),
            Hit::CustomSave => self.commit_custom_edit(),
            Hit::CustomCancel => {
                self.custom_edit = None;
                self.paint();
            }
            Hit::SetTheme(i) => {
                if let Some(t) = crate::ui::themes().get(i).copied() {
                    if self.settings.theme != t.id {
                        self.settings.theme = t.id.to_string();
                        self.settings.save();
                        self.paint();
                    }
                }
            }
            Hit::ToggleStartup => {
                let enable = !shell::startup_enabled();
                if shell::set_startup(enable) {
                    self.flash(if enable { "Starts with Windows" } else { "Removed from startup" });
                } else {
                    self.flash("Could not change the startup setting");
                }
            }
            Hit::ToggleClipboard => {
                self.settings.clipboard_enabled = !self.settings.clipboard_enabled;
                self.settings.save();
                self.paint();
            }
            Hit::ClrClip => self.clear_clipboard(),
            Hit::HotOpen => {
                self.capturing = Some(HotkeySlot::Open);
                self.hotkey_err = None;
                self.paint();
            }
            Hit::HotClip => {
                self.capturing = Some(HotkeySlot::Clipboard);
                self.hotkey_err = None;
                self.paint();
            }
            Hit::RetryEv => {
                self.probe_backend();
                self.flash("Checking Everything...");
            }
            Hit::DownloadEv => {
                shell::open_url("https://www.voidtools.com/");
            }
            Hit::StartEv => {
                if shell::start_everything() {
                    unsafe {
                        SetTimer(self.hwnd, TIMER_EV, 1800, None);
                    }
                    self.flash("Starting Everything...");
                } else {
                    self.flash("Could not start Everything");
                }
            }
            Hit::GetStarted => self.complete_welcome(true),
            Hit::ShowWelcome => {
                self.settings.welcome_done = false;
                self.settings.save();
                self.show_window(View::Welcome);
            }
            Hit::PrioUp(i) => {
                if i > 0 && i < self.settings.priority_order.len() {
                    self.settings.priority_order.swap(i - 1, i);
                    self.custom_edit = None;
                    self.settings.save();
                    self.reapply_priority();
                }
            }
            Hit::PrioDown(i) => {
                if i + 1 < self.settings.priority_order.len() {
                    self.settings.priority_order.swap(i, i + 1);
                    self.custom_edit = None;
                    self.settings.save();
                    self.reapply_priority();
                }
            }
            Hit::PrioRemove(i) => {
                if i < self.settings.priority_order.len() && self.settings.priority_order[i].removable() {
                    self.settings.priority_order.remove(i);
                    self.custom_edit = None;
                    self.settings.save();
                    self.reapply_priority();
                }
            }
            Hit::PrioAdd(i) => {
                if let Some(p) = priority::presets().get(i).cloned() {
                    if !self.settings.priority_order.iter().any(|k| k.same_kind(&p)) {
                        let custom = p.is_custom();
                        self.settings.priority_order.push(p);
                        self.settings.save();
                        if custom {
                            // A new Custom category starts with its format editor open.
                            let idx = self.settings.priority_order.len() - 1;
                            self.reapply_priority();
                            self.open_custom_edit(idx);
                        } else {
                            self.reapply_priority();
                        }
                    }
                }
            }
        }
    }

    fn on_wheel(&mut self, delta: i32, screen_x: f32, screen_y: f32) {
        if self.view == View::Settings {
            if self.moving {
                return;
            }
            // Same feel as the result list: two rows per wheel notch.
            let notches = (delta as f32 / 120.0).clamp(-6.0, 6.0);
            self.scroll_settings(-notches * ROW_H * 2.0);
            return;
        }
        if self.view == View::Welcome || delta == 0 {
            return;
        }
        let notches = (delta as f32 / 120.0).clamp(-6.0, 6.0);
        // Wheel over an image preview zooms the image instead of scrolling
        // the result list.
        if self.preview_is_image() && self.drag.is_none() {
            let x = screen_x / self.scale - crate::ui::SHADOW;
            let y = screen_y / self.scale - crate::ui::SHADOW;
            if matches!(self.hit_at(x, y), Some(Hit::ImageArea)) {
                let z = self.img_zoom * 1.15f32.powf(notches);
                self.set_image_zoom(z);
                return;
            }
        }
        if self.drag.is_some() {
            return;
        }
        // Scroll the list itself. The selected row stays where it is; the
        // arrow keys move the selection and bring it back into view.
        let max = self.list_max_scroll();
        if max <= 0.0 {
            return;
        }
        let next = (self.scroll_px - notches * ROW_H * 2.0).clamp(0.0, max);
        if (next - self.scroll_px).abs() > 0.01 {
            self.scroll_px = next;
            self.paint();
        }
    }

    // ------------------------------------------------------------------
    // Timers, clipboard listener, tray
    // ------------------------------------------------------------------

    fn on_timer(&mut self, id: usize) {
        match id {
            TIMER_CARET => {
                if self.visible {
                    self.caret_on = !self.caret_on;
                    if self.view != View::Welcome {
                        self.paint();
                    }
                }
            }
            TIMER_FLASH => {
                self.now_ms = clipboard::now_ms();
                let expired = self.flash.as_ref().map(|f| self.now_ms >= f.until_ms).unwrap_or(true);
                if expired {
                    self.flash = None;
                    unsafe {
                        KillTimer(self.hwnd, TIMER_FLASH);
                    }
                    if self.visible {
                        self.paint();
                    }
                }
            }
            TIMER_COPY => {
                self.now_ms = clipboard::now_ms();
                let expired = self
                    .copy_fx
                    .map(|c| self.now_ms >= c.start_ms + COPY_FX_MS)
                    .unwrap_or(true);
                if expired {
                    self.copy_fx = None;
                    unsafe {
                        KillTimer(self.hwnd, TIMER_COPY);
                    }
                }
                if self.visible {
                    self.paint();
                }
            }
            TIMER_EV => {
                unsafe {
                    KillTimer(self.hwnd, TIMER_EV);
                }
                self.probe_backend();
            }
            TIMER_WARM => {
                if !self.visible
                    || self.view != View::Search
                    || !self.warming
                    || self.query.trim().is_empty()
                {
                    self.warming = false;
                    unsafe {
                        KillTimer(self.hwnd, TIMER_WARM);
                    }
                } else {
                    // The fallback index has more entries now: ask again.
                    self.request_search(false);
                }
            }
            TIMER_CLIP => {
                unsafe {
                    KillTimer(self.hwnd, TIMER_CLIP);
                }
                // Another app held the clipboard open during the copy: read
                // it now.
                self.capture_clipboard();
            }
            TIMER_PREVIEW => {
                unsafe {
                    KillTimer(self.hwnd, TIMER_PREVIEW);
                }
                if self.preview_pending {
                    self.preview_pending = false;
                    self.update_preview();
                    if self.visible {
                        self.paint();
                    }
                }
            }
            TIMER_WIKI => {
                unsafe {
                    KillTimer(self.hwnd, TIMER_WIKI);
                }
                if !self.visible || self.view != View::Search {
                    return;
                }
                let q = self.query.trim().to_string();
                if q.is_empty() || !self.wiki_query_ok(&q) {
                    return;
                }
                if self.wiki.as_ref().map(|w| w.query.eq_ignore_ascii_case(&q)).unwrap_or(false) {
                    return;
                }
                self.wiki = Some(WikiState { query: q.clone(), summary: None });
                crate::net::spawn_wiki_fetch(self.hwnd as isize, q);
            }
            _ => {}
        }
    }

    /// Every clipboard change is recorded, including copies made by
    /// Celox itself (math results, paths, links, clipboard items and
    /// Ctrl+C in the search bar).
    fn on_clipboard_update(&mut self) {
        self.clip_retry = 4;
        self.capture_clipboard();
    }

    /// Reads the OS clipboard and adds it to the history. When the clipboard
    /// is busy (another app still holds it open), a timer retries a few times
    /// instead of blocking the window.
    fn capture_clipboard(&mut self) {
        if !self.settings.clipboard_enabled {
            return;
        }
        let clip_dir = Settings::clip_dir();
        let image_name = if self.visible {
            format!("clip_{}.png", self.clip.peek_id())
        } else {
            let store = ClipStore::load(&Settings::clip_history_path());
            format!("clip_{}.png", store.peek_id())
        };
        match clipboard::capture(&clip_dir, &image_name) {
            clipboard::Capture::Body(body) => {
                self.clip_retry = 0;
                let ts = clipboard::now_ms();
                if !self.visible {
                    // The history is not in memory while hidden: update it on disk.
                    let mut store = ClipStore::load(&Settings::clip_history_path());
                    let _ = store.record(body, ts, self.settings.clipboard_limit);
                    store.save(&Settings::clip_history_path());
                    let keep_owned: Vec<String> =
                        store.image_files().into_iter().map(str::to_string).collect();
                    let keep: Vec<&str> = keep_owned.iter().map(String::as_str).collect();
                    clipboard::cleanup_images(&clip_dir, &keep);
                    return;
                }
                let _ = self.clip.record(body, ts, self.settings.clipboard_limit);
                self.save_clipboard();
                self.gc_images();
                if self.view == View::Clipboard {
                    self.selected = 0;
                    self.scroll_px = 0.0;
                    self.rebuild_rows();
                    self.update_preview();
                    self.paint();
                }
            }
            clipboard::Capture::Nothing => {
                self.clip_retry = 0;
            }
            clipboard::Capture::Busy => {
                if self.clip_retry > 0 {
                    self.clip_retry -= 1;
                    unsafe {
                        SetTimer(self.hwnd, TIMER_CLIP, 110, None);
                    }
                }
            }
        }
    }

    fn on_destroy(&mut self) {
        unsafe {
            RemoveClipboardFormatListener(self.hwnd);
            KillTimer(self.hwnd, TIMER_CARET);
            KillTimer(self.hwnd, TIMER_FLASH);
            KillTimer(self.hwnd, TIMER_CLIP);
            KillTimer(self.hwnd, TIMER_COPY);
            PostQuitMessage(0);
        }
        self.visible = false;
    }

    fn tray_add(&mut self) {
        if self.tray_icon.is_null() {
            self.tray_icon = make_tray_icon();
        }
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = TRAY_ID;
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        nid.uCallbackMessage = WM_APP_TRAY;
        nid.hIcon = self.tray_icon;
        let tip: Vec<u16> = "Celox".encode_utf16().take(127).collect();
        for (i, u) in tip.iter().enumerate() {
            nid.szTip[i] = *u;
        }
        unsafe {
            Shell_NotifyIconW(NIM_ADD, &nid);
        }
    }

    fn tray_remove(&mut self) {
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = TRAY_ID;
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }

    fn on_tray(&mut self, event: u32) {
        const WM_LBUTTONUP: u32 = 0x0202;
        const WM_LBUTTONDBLCLK: u32 = 0x0203;
        const WM_RBUTTONUP: u32 = 0x0205;
        match event {
            WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                if self.visible {
                    self.hide_window();
                } else {
                    self.show_launcher();
                }
            }
            WM_RBUTTONUP => {
                let menu = unsafe { CreatePopupMenu() };
                if menu.is_null() {
                    return;
                }
                let open = wide("Open Celox");
                let clip = wide("Search History");
                let settings = wide("Settings");
                let quit = wide("Quit");
                unsafe {
                    AppendMenuW(menu, MF_STRING, 1, open.as_ptr());
                    AppendMenuW(menu, MF_STRING, 2, clip.as_ptr());
                    AppendMenuW(menu, MF_STRING, 3, settings.as_ptr());
                    AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                    AppendMenuW(menu, MF_STRING, 4, quit.as_ptr());
                    let mut pt = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut pt);
                    SetForegroundWindow(self.hwnd);
                    let cmd = TrackPopupMenu(
                        menu,
                        TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_RETURNCMD,
                        pt.x,
                        pt.y,
                        0,
                        self.hwnd,
                        std::ptr::null(),
                    );
                    PostMessageW(self.hwnd, WM_NULL, 0, 0);
                    DestroyMenu(menu);
                    match cmd {
                        1 => self.show_launcher(),
                        2 => self.show_window(View::Clipboard),
                        3 => {
                            self.show_window(View::Search);
                            self.open_settings();
                        }
                        4 => self.quit(),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

/// Turns a stored pin into the file hit the row draws and opens.
fn pin_hit(p: &Pin) -> FileHit {
    FileHit { name: p.name.clone(), full_path: p.path.clone(), is_dir: p.is_dir }
}

/// Parses the text typed in the Custom format editor: formats separated by
/// commas, semicolons or spaces, without dots or `*`, lower case, unique.
fn parse_ext_list(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in text.split(|c: char| c == ',' || c == ';' || c.is_whitespace()) {
        let e = part.trim().trim_start_matches(['.', '*']).to_ascii_lowercase();
        if !e.is_empty() && e.len() <= 16 && !out.contains(&e) && out.len() < 40 {
            out.push(e);
        }
    }
    out
}

/// Asks Windows to trim this process's working set (lower idle RAM).
fn trim_working_set() {
    unsafe {
        SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

/// Default fields of a preview. Each arm fills what it needs.
fn preview_defaults(key: String, kind: PreviewKind) -> PreviewData {
    PreviewData {
        key,
        kind,
        title: String::new(),
        meta: String::new(),
        path: String::new(),
        body_text: None,
        icon_asset: "",
        icon_path: None,
        badge: ("", 0),
        actions: Vec::new(),
        thumb: None,
        source: String::new(),
        params: Vec::new(),
        info: Vec::new(),
        swatch: None,
        dims: (0, 0),
    }
}

/// Facts about a math result shown under its typeset equation in the Tab
/// preview: the value, a rounded form, a simple fraction, the percentage and
/// scientific notation when they apply.
fn math_facts(text: &str) -> Vec<String> {
    let Ok(v) = text.parse::<f64>() else {
        return vec![format!("Value: {text}")];
    };
    if !v.is_finite() {
        return vec![format!("Value: {text}")];
    }
    let mut out: Vec<String> = Vec::new();
    let a = v.abs();
    // A whole number that fits an i64 exactly (below 2^53).
    let int = a < 9.0e15 && v.fract().abs() < 1e-12;
    if a >= 0.01 && a < 1e9 {
        let rounded = trim_dec(v, 2);
        if rounded != text {
            out.push(format!("Rounded: {rounded}"));
        }
    }
    if let Some((p, q)) = simple_fraction(v) {
        out.push(format!("Fraction: {p}/{q}"));
    }
    if !int && a < 1e9 {
        out.push(format!("Percent: {}%", trim_dec(v * 100.0, 4)));
    }
    if v > 0.0 && a < 1e9 {
        out.push(format!("Square root: {}", trim_dec(v.sqrt(), 6)));
    }
    if v != 0.0 && (a >= 100_000.0 || a < 0.001) {
        out.push(format!("Scientific: {}", sci_text(v)));
    }
    if int {
        let n = v as i64;
        let m = n.unsigned_abs();
        if (2..=1_000_000_000).contains(&m) {
            let f = factorize(m);
            if f.len() == 1 && f[0].1 == 1 {
                out.push("Prime number: yes".to_string());
                out.push("Divisors: 2".to_string());
            } else {
                let body = f
                    .iter()
                    .map(|(p, e)| if *e == 1 { p.to_string() } else { format!("{p}^{e}") })
                    .collect::<Vec<_>>()
                    .join(" × ");
                let sign = if n < 0 { "-" } else { "" };
                out.push(format!("Prime factors: {sign}{body}"));
                let divs: u64 = f.iter().map(|(_, e)| (*e as u64) + 1).product();
                out.push(format!("Divisors: {divs}"));
            }
        }
        // Base conversions are short enough for the facts card up to 2^32.
        if n >= 0 && m < 0x1_0000_0000 {
            out.push(format!("Binary: 0b{m:b}"));
            out.push(format!("Hex: 0x{m:X}"));
        }
    }
    if out.is_empty() {
        out.push(format!("Value: {text}"));
    }
    out
}

/// Prime factors of `n` (n >= 2) as `(prime, exponent)` pairs. Small
/// numbers only (up to 1e9): trial division is fast enough for that.
fn factorize(mut n: u64) -> Vec<(u64, u32)> {
    let mut out = Vec::new();
    let mut d = 2u64;
    while d * d <= n {
        if n % d == 0 {
            let mut e = 0u32;
            while n % d == 0 {
                n /= d;
                e += 1;
            }
            out.push((d, e));
        }
        d = if d == 2 { 3 } else { d + 2 };
    }
    if n > 1 {
        out.push((n, 1));
    }
    out
}

/// Number text rounded to `decimals` places without trailing zeros.
fn trim_dec(v: f64, decimals: usize) -> String {
    let s = format!("{v:.decimals$}");
    if !s.contains('.') {
        return if s == "-0" { "0".to_string() } else { s };
    }
    let t = s.trim_end_matches('0').trim_end_matches('.');
    if t.is_empty() || t == "-0" {
        "0".to_string()
    } else {
        t.to_string()
    }
}

/// A simple fraction `p/q` (q <= 64) that equals `v` to 1e-9, or `None` for
/// whole numbers and values without a small exact fraction (pi, sqrt(2)).
fn simple_fraction(v: f64) -> Option<(i64, i64)> {
    if !v.is_finite() || v.abs() > 1e6 || v.fract().abs() < 1e-12 {
        return None;
    }
    let (mut x, mut h1, mut h0, mut k1, mut k0) = (v, 1i64, 0i64, 0i64, 1i64);
    for _ in 0..24 {
        let f = x.floor();
        if !f.is_finite() || f.abs() > 1e9 {
            break;
        }
        let n = f as i64;
        let h2 = n.saturating_mul(h1).saturating_add(h0);
        let k2 = n.saturating_mul(k1).saturating_add(k0);
        if k2 == 0 || k2.abs() > 64 {
            break;
        }
        if (h2 as f64 / k2 as f64 - v).abs() <= 1e-9 * v.abs().max(1.0) {
            let (mut p, mut q) = (h2, k2);
            if q < 0 {
                p = -p;
                q = -q;
            }
            let g = gcd_i64(p.abs(), q).max(1);
            p /= g;
            q /= g;
            return if q > 1 { Some((p, q)) } else { None };
        }
        let frac = x - f;
        if frac.abs() < 1e-12 {
            break;
        }
        x = 1.0 / frac;
        h0 = h1;
        h1 = h2;
        k0 = k1;
        k1 = k2;
    }
    None
}

fn gcd_i64(mut a: i64, mut b: i64) -> i64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

/// `1.267651 × 10^30` for very large or very small values.
fn sci_text(v: f64) -> String {
    let e = v.abs().log10().floor() as i32;
    let m = v / 10f64.powi(e);
    format!("{} × 10^{e}", trim_dec(m, 6))
}

fn format_math(v: f64) -> String {
    if v == 0.0 {
        return "0".to_string();
    }
    if v.fract() == 0.0 && v.abs() < 1e15 {
        return format!("{v:.0}");
    }
    let a = v.abs();
    if a >= 1e15 || a < 1e-9 {
        // Very large or small numbers: scientific notation with 8 digits.
        let s = format!("{v:.8e}");
        if let Some((m, ex)) = s.split_once('e') {
            let m = m.trim_end_matches('0').trim_end_matches('.');
            return format!("{m}e{ex}");
        }
        return s;
    }
    let s = format!("{v:.10}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

fn mix_rgb(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |sh: u32| {
        let x = ((a >> sh) & 0xFF) as f32;
        let y = ((b >> sh) & 0xFF) as f32;
        (x + (y - x) * t).round().clamp(0.0, 255.0) as u32
    };
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

/// Graph colours taken from the active theme.
fn graph_colors(th: &crate::ui::Theme) -> graph::GraphColors {
    let rgb3 = |h: u32| [((h >> 16) & 0xFF) as u8, ((h >> 8) & 0xFF) as u8, (h & 0xFF) as u8];
    graph::GraphColors {
        bg: rgb3(mix_rgb(th.panel_top, th.panel_bot, 0.4)),
        grid: rgb3(mix_rgb(th.panel_bot, th.text, 0.15)),
        axis: rgb3(mix_rgb(th.panel_bot, th.text, 0.36)),
        curve: rgb3(th.accent),
        // Readable on dark and light themes: red x, green y, blue z.
        axis_x: [0xE8, 0x5A, 0x5A],
        axis_y: [0x4F, 0xC2, 0x6A],
        axis_z: [0x5A, 0x8C, 0xE8],
    }
}

fn floor_char_boundary(s: &str, mut i: usize) -> usize {
    i = i.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn kind_words(label: &str) -> &'static str {
    match label {
        "APP" => "Application",
        "IMG" => "Image",
        "VID" => "Video",
        "AUD" => "Audio",
        "PDF" => "PDF document",
        "DOC" => "Document",
        "XLS" => "Spreadsheet",
        "PPT" => "Presentation",
        "ZIP" => "Archive",
        "TXT" => "Text file",
        "CODE" => "Source file",
        "DIR" => "Folder",
        _ => "File",
    }
}

/// Draws the tray icon (accent tile with a white magnifier) and converts it
/// to an HICON. Falls back to the stock application icon.
fn make_tray_icon() -> HICON {
    let size = 32i32;
    let mut buf = vec![0u8; (size as usize) * (size as usize) * 4];
    let made = (|| -> Option<HICON> {
        let (g, bmp) = Gfx::new_layer(buf.as_mut_ptr() as *mut c_void, size, size)?;
        g.fill_round(1.0, 1.0, 30.0, 30.0, 8.0, gfx::rgb(0x3B5BDB, 1.0));
        g.draw_icon("magnifyingGlass", 7.0, 7.0, 18.0, 0xFFFFFF, 0.98);
        drop(g);
        let mut out: HICON = std::ptr::null_mut();
        let st = unsafe {
            GdipCreateHICONFromBitmap(bmp as *mut windows_sys::Win32::Graphics::GdiPlus::GpBitmap, &mut out)
        };
        gfx::free_bitmap(bmp);
        if st == 0 && !out.is_null() {
            Some(out)
        } else {
            None
        }
    })();
    made.unwrap_or_else(|| unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) })
}
