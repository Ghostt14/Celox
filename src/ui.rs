//! Drawing code: turns app state into pixels with `gfx` primitives and
//! records clickable regions in `app.hits` (logical dp coordinates).
//!
//! All colours come from one of four themes (see `themes()`), picked in
//! Settings. The default theme is a near-black launcher in the style of
//! Raycast.

use crate::app::*;
use crate::format;
use crate::gfx::{self, Face, Gfx};
use crate::graph;
use crate::history::ClipBody;
use crate::icons;
use crate::ipc::BackendStatus;
use crate::mathview;
use crate::priority;
use crate::settings::{Settings, VISIBLE_ROWS_MAX, VISIBLE_ROWS_MIN};
use crate::thumbs;

/// Margin in dp reserved around the panel for the soft drop shadow.
pub(crate) const SHADOW: f32 = 22.0;

// Card heights (dp).
const THEME_H: f32 = 96.0;
/// One slider row in Settings: title + value, explanation, track and knob.
const SLIDER_ROW_H: f32 = 76.0;
const POS_ROW_H: f32 = 56.0;
const POP_H: f32 = 8.0 + SLIDER_ROW_H + POS_ROW_H;
const CUSTOM_EDIT_H: f32 = 100.0;
const PIN_H: f32 = 56.0;
const CLIP_H: f32 = 208.0;
const GEN_H: f32 = 148.0;
const EV_H: f32 = 76.0;
const CTRL_H: f32 = 354.0;
const PRIO_TOP: f32 = 60.0;
const PRIO_ROW: f32 = 36.0;
const PRIO_ROW_H: f32 = 30.0;

type HitRect = (f32, f32, f32, f32, Hit);

// ---------------------------------------------------------------------------
// Themes
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub(crate) struct Theme {
    pub id: &'static str,
    pub name: &'static str,
    pub light: bool,
    pub panel_top: u32,
    pub panel_bot: u32,
    pub text: u32,
    pub text2: u32,
    pub muted: u32,
    pub accent: u32,
    /// Text and icons drawn on top of an accent-coloured background.
    pub on_accent: u32,
    pub green: u32,
    pub red: u32,
    pub yellow: u32,
    /// Alpha of the accent tint behind the selected row.
    pub sel_alpha: f32,
}

static THEMES: [Theme; 4] = [
    Theme {
        id: "raycast",
        name: "Raycast",
        light: false,
        panel_top: 0x111113,
        panel_bot: 0x09090B,
        text: 0xF5F5F7,
        text2: 0xA1A1AA,
        muted: 0x6B6B74,
        accent: 0xFF6363,
        on_accent: 0xFFFFFF,
        green: 0x4ADE80,
        red: 0xF87171,
        yellow: 0xFBBF24,
        sel_alpha: 0.18,
    },
    Theme {
        id: "midnight",
        name: "Midnight",
        light: false,
        panel_top: 0x181D2A,
        panel_bot: 0x0F131C,
        text: 0xE9EDF8,
        text2: 0xA8B3CA,
        muted: 0x6E7A94,
        accent: 0x7AA2F7,
        on_accent: 0x0B1220,
        green: 0x9ECE6A,
        red: 0xF7768E,
        yellow: 0xE0AF68,
        sel_alpha: 0.18,
    },
    Theme {
        id: "graphite",
        name: "Graphite",
        light: false,
        panel_top: 0x1C1C1F,
        panel_bot: 0x131315,
        text: 0xF2F2F4,
        text2: 0xB0B0B8,
        muted: 0x78787F,
        accent: 0xE7E7EC,
        on_accent: 0x141416,
        green: 0x4ADE80,
        red: 0xF87171,
        yellow: 0xFBBF24,
        sel_alpha: 0.13,
    },
    Theme {
        id: "light",
        name: "Light",
        light: true,
        panel_top: 0xFFFFFF,
        panel_bot: 0xF2F2F4,
        text: 0x18181B,
        text2: 0x4B4B54,
        muted: 0x85858E,
        accent: 0xE5484D,
        on_accent: 0xFFFFFF,
        green: 0x16A34A,
        red: 0xDC2626,
        yellow: 0xB45309,
        sel_alpha: 0.12,
    },
];

pub(crate) fn themes() -> &'static [Theme] {
    &THEMES
}

pub(crate) fn theme_by_id(id: &str) -> Theme {
    THEMES.iter().copied().find(|t| t.id == id).unwrap_or(THEMES[0])
}

fn col(hex: u32, a: f32) -> u32 {
    gfx::rgb(hex, a)
}

/// Overlay colour for subtle fills, dividers and borders: light on dark
/// themes, dark on light themes.
fn ink(th: &Theme, a: f32) -> u32 {
    if th.light {
        gfx::black(a)
    } else {
        gfx::white(a)
    }
}

fn mix(c1: u32, c2: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |sh: u32| {
        let a = ((c1 >> sh) & 0xFF) as f32;
        let b = ((c2 >> sh) & 0xFF) as f32;
        (a + (b - a) * t).round().clamp(0.0, 255.0) as u32
    };
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

/// Bright accent text for labels on an accent-tinted background.
fn accent_text(th: &Theme) -> u32 {
    if th.light {
        mix(th.accent, 0x000000, 0.18)
    } else {
        mix(th.accent, 0xFFFFFF, 0.36)
    }
}

/// Darkens bright content colours (badges) on the light theme so they stay
/// readable.
fn tone(th: &Theme, c: u32) -> u32 {
    if th.light {
        mix(c, 0x000000, 0.32)
    } else {
        c
    }
}

fn draw_card(g: &Gfx, th: &Theme, x: f32, y: f32, w: f32, h: f32) {
    g.fill_round(x, y, w, h, 14.0, ink(th, 0.035));
    g.stroke_round(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 14.0, ink(th, 0.07), 1.0);
}

fn card_line(g: &Gfx, th: &Theme, x: f32, y: f32, w: f32) {
    g.fill_rect(x, y, w, 1.0, ink(th, 0.05));
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// Paints the window background (shadow, rounded panel, gradient and
/// border) into a cleared buffer. The app caches the result, so scrolling
/// and hovering never pay for it again.
pub fn draw_background(g: &Gfx, lw: f32, lh: f32, scale: f32, th: &Theme) {
    if (scale - 1.0).abs() > 0.001 {
        g.scale_world(scale);
    }
    let m = SHADOW * scale;
    g.translate_after(m, m);
    // Soft shadow, then the rounded panel and its subtle border.
    g.soft_shadow(0.0, 0.0, lw, lh, PANEL_RADIUS, 16.0, if th.light { 0.30 } else { 0.62 });
    g.fill_round(0.0, 0.0, lw, lh, PANEL_RADIUS, col(th.panel_bot, 1.0));
    {
        let st = g.save_state();
        g.clip_corners(0.0, 0.0, lw, lh, PANEL_RADIUS, PANEL_RADIUS, PANEL_RADIUS, PANEL_RADIUS);
        g.gradient_v(0.0, 0.0, lw, lh, col(th.panel_top, 1.0), col(th.panel_bot, 1.0));
        g.restore_state(st);
    }
    g.stroke_round(0.5, 0.5, lw - 1.0, lh - 1.0, PANEL_RADIUS - 0.5, ink(th, 0.10), 1.0);
}

/// Draws the current view on top of the cached background.
pub fn draw_content(app: &mut App, g: &Gfx, lw: f32, lh: f32) {
    if (app.scale - 1.0).abs() > 0.001 {
        g.scale_world(app.scale);
    }
    let m = SHADOW * app.scale;
    g.translate_after(m, m);
    let th = theme_by_id(&app.settings.theme);
    if app.view == View::Settings && app.moving {
        // While moving, the window is only the search box handle, placed at
        // the search box's real position. Dragging it moves the search box;
        // the settings page returns when the move ends.
        app.hits.clear();
        draw_move_bar(app, g, &th, lw);
        return;
    }
    match app.view {
        View::Settings => draw_settings(app, g, &th, lw, lh),
        View::Welcome => draw_welcome(app, g, &th, lw),
        _ => draw_main(app, g, &th, lw, lh),
    }
}

/// The search box handle shown while the popup is moved. The window itself
/// is resized to this bar and placed at the saved search box position, so
/// dragging the handle moves only the search box. The settings page is
/// hidden until Enter or Esc ends the move.
fn draw_move_bar(app: &mut App, g: &Gfx, th: &Theme, lw: f32) {
    // Accent outline: a clear grab handle around the whole bar.
    g.stroke_round(1.25, 1.25, lw - 2.5, BAR_H - 2.5, 14.75, col(th.accent, 0.90), 2.0);
    // Grip dots on the left.
    let (gx, gy) = (20.0, BAR_H / 2.0);
    for row in -1..=1 {
        for col_i in 0..2 {
            g.fill_circle(gx + col_i as f32 * 6.0, gy + row as f32 * 6.0, 1.9, col(th.accent, 0.80));
        }
    }
    g.draw_icon("magnifyingGlass", 46.0, (BAR_H - 20.0) / 2.0, 20.0, th.accent, 0.95);
    g.text(
        "Drag to move the search box",
        Face::SB,
        15.5,
        col(th.text, 0.95),
        78.0,
        0.0,
        260.0,
        BAR_H,
        0,
        1,
        false,
    );
    let hint = "Enter or Esc when done";
    let hw = 196.0;
    g.text(hint, Face::M, 11.5, col(th.text2, 0.92), lw - 22.0 - hw, 0.0, hw, BAR_H, 2, 1, false);
    app.hits.push((0.0, 0.0, lw, BAR_H, Hit::MoveBar));
}

/// Floating square back button in the top-left corner of Settings.
fn draw_back_button(app: &mut App, g: &Gfx, th: &Theme) {
    let (bx, by, bs) = (14.0, 12.0, 38.0);
    let hovered = app.hover == Some(Hit::Back);
    let bg = if hovered {
        mix(th.panel_top, th.text, 0.16)
    } else {
        mix(th.panel_top, th.panel_bot, 0.35)
    };
    g.fill_round(bx, by, bs, bs, 10.0, gfx::rgb(bg, 1.0));
    g.stroke_round(
        bx + 0.5,
        by + 0.5,
        bs - 1.0,
        bs - 1.0,
        10.0,
        if hovered { col(th.accent, 0.60) } else { ink(th, 0.16) },
        1.0,
    );
    g.draw_icon_rot(
        "caretDown",
        bx + 11.0,
        by + 11.0,
        16.0,
        if hovered { th.text } else { th.text2 },
        0.95,
        90.0,
    );
    app.hits.push((bx, by, bs, bs, Hit::Back));
}

/// Small orange warning badge: a rounded square with a warning triangle.
/// Shown at the top right of Settings while Everything is not connected.
fn draw_ev_badge(g: &Gfx, th: &Theme, bx: f32, by: f32) {
    let bs = 38.0;
    let bg = mix(th.panel_top, th.panel_bot, 0.35);
    g.fill_round(bx, by, bs, bs, 10.0, gfx::rgb(bg, 1.0));
    g.stroke_round(bx + 0.5, by + 0.5, bs - 1.0, bs - 1.0, 10.0, col(0xF59E0B, 0.60), 1.0);
    let orange = col(0xF59E0B, 1.0);
    let cx = bx + bs / 2.0;
    let cy = by + bs / 2.0;
    // Rounded warning triangle outline.
    let tri = [(cx, cy - 10.5), (cx + 10.5, cy + 8.0), (cx - 10.5, cy + 8.0), (cx, cy - 10.5)];
    g.stroke_polyline_round(&tri, orange, 2.2, 1.0);
    // Exclamation mark: bar and dot.
    g.fill_round(cx - 1.2, cy - 4.6, 2.4, 7.0, 1.2, orange);
    g.fill_circle(cx, cy + 5.2, 1.5, orange);
}

/// Fixed items in the top header bar of Settings: the show-welcome button,
/// the version text and (while Everything is not connected) the orange
/// warning badge. The bar itself is drawn by `draw_settings`.
fn draw_settings_top(app: &mut App, g: &Gfx, th: &Theme, lw: f32) {
    let mut right = lw - 14.0;
    if !app.status.connected {
        draw_ev_badge(g, th, right - 38.0, 10.0);
        right -= 38.0 + 12.0;
    }
    let ver = format!("Celox v{}", VERSION);
    let vw = g.typo_width(&ver, Face::R, 11.5);
    g.text(&ver, Face::R, 11.5, col(th.muted, 1.0), right - vw - 4.0, 10.0, vw + 4.0, 38.0, 2, 1, false);
    right -= vw + 4.0 + 14.0;
    let label = "Show welcome";
    let bw = g.typo_width(label, Face::M, 12.0) + 26.0;
    let bx = right - bw;
    let hov = app.hover == Some(Hit::ShowWelcome);
    let (hx, hy, hw, hh) = draw_button(g, th, bx, 29.0, label, BtnStyle::Normal, hov);
    app.hits.push((hx, hy, hw, hh, Hit::ShowWelcome));
}

// ---------------------------------------------------------------------------
// Main views: search, clipboard, preview pane, toast
// ---------------------------------------------------------------------------

fn draw_main(app: &mut App, g: &Gfx, th: &Theme, lw: f32, lh: f32) {
    draw_bar(app, g, th, lw);
    let body_y = BAR_H;
    let body_h = (lh - BAR_H).max(0.0);
    let show_preview = app.preview_open && !app.results.is_empty();
    let pane_w = app.preview_pane_w();
    let list_w = if show_preview { LIST_W } else { lw };
    if body_h > 0.0 {
        draw_list(app, g, th, body_y, body_h, list_w);
        if show_preview {
            draw_preview(app, g, th, LIST_W, body_y, pane_w, body_h);
        }
    }
}

fn draw_bar(app: &mut App, g: &Gfx, th: &Theme, lw: f32) {
    app.bar_carets.clear();
    if app.view == View::Clipboard {
        g.draw_icon("clockCounterClockwise", 20.0, 21.0, 20.0, th.text2, 0.9);
    } else {
        g.draw_icon("magnifyingGlass", 20.0, 21.0, 20.0, th.text2, 0.9);
    }
    // Active quick-search command: a plain neutral box with the exact typed
    // command (`!yt`) replaces the `!trigger ` prefix. It appears only after
    // the space that activates the bang. No colour, no icon, no animation.
    let mut text_x = 52.0;
    let mut placeholder = if app.view == View::Clipboard {
        "Search history…".to_string()
    } else {
        "Search files, apps and the web…".to_string()
    };
    let mut hidden_prefix: Option<usize> = None;
    let mut box_rect: Option<(f32, f32, f32, f32)> = None;
    if let Some(b) = &app.bang {
        let cursor = app.cursor.min(app.query.len());
        let sel_start = app.sel_range().map(|(s, _)| s);
        let visible = match sel_start {
            Some(s) => s >= b.prefix_len,
            None => cursor >= b.prefix_len,
        };
        if visible && app.query.len() >= b.prefix_len && app.query.is_char_boundary(b.prefix_len) {
            hidden_prefix = Some(b.prefix_len);
            text_x = draw_bang_box(g, th, &b.command, 48.0, &mut box_rect);
            placeholder = "Type your search…".to_string();
        }
    }
    // Clicking the command box puts the caret right after the hidden prefix.
    if let Some((cx, _cy, cw, _ch)) = box_rect {
        app.hits.push((cx - 4.0, 6.0, cw + 8.0, BAR_H - 12.0, Hit::SearchBar));
    }
    let right = lw - 56.0;
    draw_bar_text(app, g, th, text_x, 0.0, right, BAR_H, 18.0, &placeholder, hidden_prefix);
    // Short notice (error or setting change) inside the bar, right aligned:
    // no pop-up in the corner of the window.
    if let Some(f) = &app.flash {
        let notice_w = 230.0;
        g.text(&f.text, Face::M, 11.5, col(th.text2, 0.92), right - notice_w, 0.0, notice_w, BAR_H, 2, 1, false);
    }
    // Green copy animation for the search bar (Ctrl+C / Ctrl+X).
    if let Some(fx) = &app.copy_fx {
        if fx.target == CopyFxTarget::Bar {
            let t = copy_fx_progress(app, fx);
            draw_copy_icon(g, lw - 76.0, BAR_H / 2.0, 11.0, t, th.green);
        }
    }
    // Gear button
    let (gx, gy, gs) = (lw - 46.0, 13.0, 36.0);
    let hovered = app.hover == Some(Hit::Gear);
    if hovered {
        g.fill_round(gx, gy, gs, gs, 10.0, ink(th, 0.09));
    }
    g.draw_icon("gearSix", gx + 9.0, gy + 9.0, 18.0, if hovered { th.text } else { th.text2 }, 0.9);
    app.hits.push((gx, gy, gs, gs, Hit::Gear));
}

/// Plain command box of the active quick-search bang at `x`: a neutral
/// rounded box with the exact command (`!yt`). Fills `rect` with its box and
/// returns the x position where the search text starts after it.
fn draw_bang_box(
    g: &Gfx,
    th: &Theme,
    command: &str,
    x: f32,
    rect: &mut Option<(f32, f32, f32, f32)>,
) -> f32 {
    let tw = g.typo_width(command, Face::Mono, 13.5);
    let w = (tw + 22.0).max(44.0);
    let h = 28.0;
    let y = (BAR_H - h) * 0.5;
    g.fill_round(x, y, w, h, 8.0, ink(th, 0.075));
    g.stroke_round(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 7.5, ink(th, 0.16), 1.0);
    g.text(command, Face::Mono, 13.5, col(th.text, 0.92), x, y, w, h, 1, 1, false);
    *rect = Some((x, y, w, h));
    x + w + 10.0
}

/// Draws the editable search text (or the placeholder) with selection
/// highlight and caret, and records the x of every text boundary so mouse
/// clicks and drags can select text. `size` 18 is the main bar; smaller
/// sizes are the boxed settings field.
#[allow(clippy::too_many_arguments)]
fn draw_bar_text(
    app: &mut App,
    g: &Gfx,
    th: &Theme,
    text_x: f32,
    y: f32,
    right: f32,
    h: f32,
    size: f32,
    placeholder: &str,
    hidden_prefix: Option<usize>,
) {
    // Unhinted text for the search box only: measured prefix widths then
    // match the drawn glyphs exactly (accurate caret). The rest of the UI
    // uses the fast hinted mode.
    g.set_text_aa(true);
    let field_w = (right - text_x).max(10.0);
    let boxed = size < 17.0;
    let text_y = if boxed { y + (h - 22.0) / 2.0 - 1.0 } else { 16.0 };
    let text_h = if boxed { 22.0 } else { 32.0 };
    let q = app.query.clone();
    let mut cursor = app.cursor.min(q.len());
    while cursor > 0 && !q.is_char_boundary(cursor) {
        cursor -= 1;
    }
    // Bytes of the query that are hidden behind the command box (`!yt `).
    let base = hidden_prefix.unwrap_or(0).min(q.len());
    let base = if q.is_char_boundary(base) { base } else { 0 };
    let vq = &q[base..];
    // Scripts that join letters (Arabic, Indic, Thai, ...) are shaped by
    // GDI+ and have to be drawn as one run. Everything else is drawn and
    // measured one character at a time, so the glyphs and the caret /
    // selection positions use exactly the same advances.
    let shaped = needs_shaping(vq);
    let mut xs: Vec<(usize, f32)> = Vec::with_capacity(vq.len() + 2);
    xs.push((0, 0.0));
    if base > 0 {
        xs.push((base, 0.0));
    }
    if shaped {
        for (i, ch) in vq.char_indices() {
            let end = i + ch.len_utf8();
            xs.push((base + end, g.typo_width(&vq[..end], Face::M, size)));
        }
    } else {
        let mut acc = 0.0f32;
        for (i, ch) in vq.char_indices() {
            let mut buf = [0u8; 4];
            let s: &str = ch.encode_utf8(&mut buf);
            acc += g.typo_width(s, Face::M, size);
            xs.push((base + i + ch.len_utf8(), acc));
        }
    }
    let total_w = xs.last().map(|p| p.1).unwrap_or(0.0);
    let caret_prefix_w = xs.iter().find(|(b, _)| *b == cursor).map(|p| p.1).unwrap_or(total_w);
    let over = (text_x + caret_prefix_w - (right - 4.0)).clamp(0.0, total_w.max(0.0));
    if base > 0 {
        app.bar_carets.push((base, text_x - over));
    }
    for &(b, x) in xs.iter().skip(if base > 0 { 2 } else { 0 }) {
        app.bar_carets.push((b, text_x + x - over));
    }
    let st = g.save_state();
    if boxed {
        g.clip_rect(text_x - 6.0, y + 2.0, field_w + 12.0, (h - 4.0).max(1.0));
    } else {
        g.clip_rect(text_x - 6.0, 0.0, field_w + 12.0, BAR_H);
    }
    if let Some((s, e)) = app.sel_range() {
        let xs_ = caret_x_of(app, s, text_x);
        let xe = caret_x_of(app, e, text_x);
        if xe > xs_ {
            g.fill_round(xs_, text_y + 1.0, xe - xs_, text_h - 4.0, 5.0, col(th.accent, 0.30));
        }
    }
    if vq.is_empty() {
        g.text_typo(placeholder, Face::M, size, ink(th, 0.30), text_x, text_y, 4000.0, text_h, 0);
    } else if shaped {
        g.text_typo(vq, Face::M, size, col(th.text, 1.0), text_x - over, text_y, 8000.0, text_h, 0);
    } else {
        for (ci, ch) in vq.chars().enumerate() {
            let mut buf = [0u8; 4];
            let s: &str = ch.encode_utf8(&mut buf);
            let x = if base > 0 { xs[ci + 1].1 } else { xs[ci].1 };
            g.text_typo(s, Face::M, size, col(th.text, 1.0), text_x + x - over, text_y, 64.0, text_h, 0);
        }
    }
    if app.caret_on && app.capturing.is_none() && app.sel_range().is_none() {
        let cx = text_x + caret_prefix_w - over;
        if boxed {
            g.fill_round(cx - 0.5, text_y + 3.0, 2.0, text_h - 6.0, 1.0, col(th.accent, 0.95));
        } else {
            g.fill_round(cx - 0.5, 19.0, 2.0, 24.0, 1.0, col(th.accent, 0.95));
        }
    }
    g.restore_state(st);
    g.set_text_aa(false);
    app.hits.push((
        text_x - 8.0,
        if boxed { y } else { 6.0 },
        field_w + 14.0,
        if boxed { h } else { BAR_H - 12.0 },
        Hit::SearchBar,
    ));
}

/// True for scripts whose letters join and need whole-run shaping.
fn needs_shaping(s: &str) -> bool {
    s.chars().any(|c| {
        let u = c as u32;
        (0x0590..=0x06FF).contains(&u)
            || (0x0750..=0x077F).contains(&u)
            || (0x0900..=0x0DFF).contains(&u)
            || (0x0E00..=0x0E7F).contains(&u)
            || (0x1100..=0x11FF).contains(&u)
            || (0xFB50..=0xFDFF).contains(&u)
            || (0xFE70..=0xFEFF).contains(&u)
    })
}

/// Recorded x position of a text boundary (byte offset) in the search bar.
fn caret_x_of(app: &App, byte: usize, fallback: f32) -> f32 {
    app.bar_carets
        .iter()
        .find(|(b, _)| *b == byte)
        .map(|(_, x)| *x)
        .unwrap_or(fallback)
}

fn draw_list(app: &mut App, g: &Gfx, th: &Theme, body_y: f32, body_h: f32, lw: f32) {
    app.list_scrollbar = None;
    if app.results.is_empty() {
        draw_empty(app, g, th, lw, body_y, body_h);
        return;
    }
    let view_h = app.list_view_h().min(body_h);
    let total_h = app.list_content_h();
    let max_scroll = (total_h - app.list_view_h()).max(0.0);
    let scroll = app.scroll_px.clamp(0.0, max_scroll);
    app.scroll_px = scroll;
    let bottom = body_y + view_h;

    let st = g.save_state();
    g.clip_rect(0.0, body_y, lw, body_h);
    let mut y = body_y - scroll;
    for i in 0..app.results.len() {
        let rh = row_height(&app.results[i]);
        let row_y = y;
        y += rh;
        if row_y + rh <= body_y {
            continue;
        }
        if row_y >= bottom {
            break;
        }
        let selected = i == app.selected;
        // Keyboard navigation hides the mouse hover highlight.
        let hovered = !app.kbd_nav && app.hover == Some(Hit::Row(i));
        let is_card = matches!(&app.results[i], Row::Graph(_) | Row::Wiki(_));
        let is_color = matches!(&app.results[i], Row::Color(_));
        if is_color {
            // A colour row is only the colour bar: no icon, no title, no text.
            if let Row::Color(c) = &app.results[i] {
                let (bx, by, bw, bh) = (10.0, row_y + 4.0, lw - 20.0, rh - 8.0);
                g.fill_round(bx, by, bw, bh, 12.0, gfx::rgb(c.color.rgb_u32(), c.color.a.max(0.05)));
                let border = if selected {
                    col(th.accent, 0.95)
                } else if hovered {
                    ink(th, 0.30)
                } else {
                    ink(th, 0.14)
                };
                g.stroke_round(
                    bx + 0.5,
                    by + 0.5,
                    bw - 1.0,
                    bh - 1.0,
                    11.5,
                    border,
                    if selected { 2.0 } else { 1.0 },
                );
            }
        } else if is_card {
            // One card holds the graph header and image, or the Wikipedia
            // header and summary.
            let card_h = rh - 4.0;
            let fill = if selected {
                col(th.accent, th.sel_alpha * 0.75)
            } else if hovered {
                ink(th, 0.055)
            } else {
                ink(th, 0.035)
            };
            let border = if selected { col(th.accent, 0.45) } else { ink(th, 0.08) };
            g.fill_round(10.0, row_y + 2.0, lw - 20.0, card_h, 12.0, fill);
            g.stroke_round(10.5, row_y + 2.5, lw - 21.0, card_h - 1.0, 11.5, border, 1.0);
        } else {
            if selected {
                g.fill_round(10.0, row_y + 2.0, lw - 20.0, ROW_H - 4.0, 11.0, col(th.accent, th.sel_alpha));
            } else if hovered {
                g.fill_round(10.0, row_y + 2.0, lw - 20.0, ROW_H - 4.0, 11.0, ink(th, 0.05));
            }
        }
        if !is_color {
            draw_row(app, g, th, &app.results[i], 10.0, row_y, lw - 20.0, selected, i, hovered);
        }
        if let Row::Graph(gr) = &app.results[i] {
            draw_graph_stage(app, g, th, gr, row_y + GRAPH_HEAD_H, lw);
        }
        if let Row::Wiki(w) = &app.results[i] {
            draw_wiki_stage(g, th, w, row_y, lw);
        }
        // Green copy animation on the row that was just copied.
        if let Some(fx) = &app.copy_fx {
            if fx.target == CopyFxTarget::Row(i) {
                let t = copy_fx_progress(app, fx);
                let fade = (1.0 - t).clamp(0.0, 1.0);
                // A soft green tint on the row and the popping copy icon.
                // No border line and no check mark.
                if is_color {
                    g.fill_round(10.0, row_y + 4.0, lw - 20.0, rh - 8.0, 12.0, col(th.green, 0.20 * fade));
                    draw_copy_icon(g, lw - 36.0, row_y + rh / 2.0, 13.0, t, th.green);
                } else if is_card {
                    g.fill_round(10.0, row_y + 2.0, lw - 20.0, rh - 4.0, 12.0, col(th.green, 0.16 * fade));
                    draw_copy_icon(g, lw - 36.0, row_y + GRAPH_HEAD_H / 2.0, 13.0, t, th.green);
                } else {
                    g.fill_round(10.0, row_y + 2.0, lw - 20.0, ROW_H - 4.0, 11.0, col(th.green, 0.20 * fade));
                    draw_copy_icon(g, lw - 36.0, row_y + ROW_H / 2.0, 13.0, t, th.green);
                }
            }
        }
        let y0 = row_y.max(body_y);
        let y1 = (row_y + rh).min(bottom);
        if y1 > y0 {
            app.hits.push((0.0, y0, lw, y1 - y0, Hit::Row(i)));
            // Dragging inside a 3D graph rotates it; its header still opens
            // the preview. Later hits win in `hit_at`.
            if let Row::Graph(gr) = &app.results[i] {
                if gr.is_3d {
                    let gy0 = (row_y + GRAPH_HEAD_H).max(body_y);
                    if y1 > gy0 {
                        app.hits.push((10.0, gy0, lw - 20.0, y1 - gy0, Hit::RotateInline(i)));
                    }
                }
            }
            // The pin button on the right of file and folder rows wins over
            // the row hit (later hits win in `hit_at`). It only exists while
            // the pin feature is on.
            if app.settings.pins_on_open && matches!(app.results[i], Row::File(_) | Row::Pinned(_)) {
                let py0 = (row_y + 6.0).max(body_y);
                let py1 = (row_y + ROW_H - 6.0).min(bottom);
                if py1 > py0 {
                    app.hits.push((lw - 38.0, py0, 28.0, py1 - py0, Hit::Pin(i)));
                }
            }
        }
    }
    g.restore_state(st);

    // Scrollbar: draggable, and wider hit area than the visible bar.
    if max_scroll > 0.0 && view_h > 30.0 {
        let track_x = lw - 9.0;
        let track_y = body_y + 8.0;
        let track_h = view_h - 16.0;
        let thumb_h = (track_h * view_h / total_h).max(28.0).min(track_h);
        let t = (scroll / max_scroll).clamp(0.0, 1.0);
        let ty = track_y + (track_h - thumb_h) * t;
        g.fill_round(track_x, track_y, 4.0, track_h, 2.0, ink(th, 0.06));
        let dragging = matches!(app.drag, Some(Drag::List { .. }));
        g.fill_round(
            track_x,
            ty,
            4.0,
            thumb_h,
            2.0,
            if dragging { col(th.accent, 0.90) } else { ink(th, 0.26) },
        );
        app.list_scrollbar = Some(ScrollbarGeom { track_y, track_h, thumb_h, max_scroll });
        app.hits.push((lw - 16.0, body_y, 16.0, view_h, Hit::ScrollList));
    }
}

/// Draws the graph image inside the unified graph card: the card background
/// and the equation header are already drawn by `draw_list` / `draw_row`.
/// A 3D graph still turns when it is dragged; no hint pill or icon sits on
/// the image.
fn draw_graph_stage(app: &App, g: &Gfx, th: &Theme, row: &GraphRow, top: f32, lw: f32) {
    let bx = 10.0 + GRAPH_PAD;
    let bw = lw - 20.0 - 2.0 * GRAPH_PAD;
    let by = top;
    let bh = graph_img_h(row) as f32;
    // Subtle inset behind the graph bitmap inside the same card.
    g.fill_round(bx, by, bw, bh, 10.0, ink(th, 0.045));
    g.stroke_round(bx + 0.5, by + 0.5, bw - 1.0, bh - 1.0, 10.0, ink(th, 0.05), 1.0);
    let key = format!(
        "{}:{}:{:.3}:{:.3}",
        app.settings.theme,
        row.key(),
        app.cam3d.yaw,
        app.cam3d.pitch
    );
    let shown = match &app.inline_graph {
        Some((k, img)) if *k == key => {
            g.draw_bitmap_round(img.bmp, img.w, img.h, bx, by, bw, bh, 9.0);
            draw_graph_labels(g, img, bx, by, bw, bh);
            true
        }
        _ => false,
    };
    if !shown {
        let msg = match (&row.implicit, row.is_3d) {
            (Some(_), true) => "No surface in view for this equation",
            (Some(_), false) => "No curve in view for this equation",
            (None, true) => "No surface to show for this expression",
            (None, false) => "No graph to show for this expression",
        };
        g.text(msg, Face::R, 12.5, col(th.muted, 1.0), bx, by, bw, bh, 1, 1, false);
    }
}

/// Draws the summary text inside a Wikipedia card: up to three lines under
/// the title header, so the article start shows in the list without Tab.
fn draw_wiki_stage(g: &Gfx, th: &Theme, row: &crate::wiki::WikiSummary, top: f32, lw: f32) {
    if row.extract.is_empty() {
        return;
    }
    let tx = 10.0 + 58.0;
    let tw = (lw - 20.0 - 58.0 - 14.0).max(60.0);
    let lines = g.wrap(&row.extract, Face::R, 12.0, tw, 3);
    let mut y = top + 59.0;
    for line in &lines {
        g.text(line, Face::R, 12.0, col(th.text2, 0.92), tx, y, tw, 17.0, 0, 1, false);
        y += 17.0;
    }
}

/// Draws the axis letters (x, y, z) and the numeric tick labels over a graph
/// bitmap scaled into the box `(bx, by, bw, bh)`.
fn draw_graph_labels(g: &Gfx, img: &GraphImage, bx: f32, by: f32, bw: f32, bh: f32) {
    let sx = bw / img.w as f32;
    let sy = bh / img.h as f32;
    let bg = ((img.bg[0] as u32) << 16) | ((img.bg[1] as u32) << 8) | img.bg[2] as u32;
    for lab in &img.labels {
        let rgb = ((lab.color[0] as u32) << 16) | ((lab.color[1] as u32) << 8) | lab.color[2] as u32;
        let c = gfx::rgb(rgb, 1.0);
        let cx = bx + lab.x * sx;
        let cy = by + lab.y * sy;
        match lab.kind {
            graph::LabelKind::Axis => {
                // Small contrast pill behind the letter so it stays readable on
                // any surface colour, then the letter itself.
                g.fill_circle(cx, cy, 7.5, gfx::rgb(0x000000, 0.35));
                g.text(&lab.text, Face::MonoB, 10.5, c, cx - 10.0, cy - 8.0, 20.0, 16.0, 1, 1, false);
            }
            graph::LabelKind::Tick => {
                // Small number with a soft pill in the graph colour.
                let w = lab.text.chars().count() as f32 * 5.0 + 6.0;
                g.fill_round(cx - w / 2.0, cy - 6.5, w, 13.0, 4.0, gfx::rgb(bg, 0.80));
                g.text(&lab.text, Face::Mono, 8.0, gfx::rgb(rgb, 0.95), cx - 24.0, cy - 6.5, 48.0, 13.0, 1, 1, false);
            }
        }
    }
}

/// Draws the real Windows shell icon for a file/folder (or a thumbnail for
/// image files). Returns false when no icon could be loaded.
fn draw_file_icon(g: &Gfx, path: &str, name: &str, is_dir: bool, x: f32, y: f32, size: f32) -> bool {
    if !is_dir && format::is_image_name(name) {
        if let Some(t) = thumbs::row_thumb(std::path::Path::new(path)) {
            g.draw_bitmap_cover_round(t.bmp as *mut std::ffi::c_void, t.w, t.h, x, y, size, size, size * 0.24);
            return true;
        }
    }
    let key = icons::key_for(path, name, is_dir);
    if let Some((bmp, w, h)) = icons::get(&key, path, is_dir) {
        let s = size.min(32.0) - 2.0;
        let off = (size - s) / 2.0;
        g.draw_sys_icon(bmp, w, h, x + off, y + off, s, s);
        true
    } else {
        false
    }
}

fn draw_row(
    app: &App,
    g: &Gfx,
    th: &Theme,
    row: &Row,
    x: f32,
    y: f32,
    w: f32,
    selected: bool,
    row_index: usize,
    row_hovered: bool,
) {
    // Graph and Wikipedia rows have a taller header (the graph image or the
    // article summary sits under it in the same card). Math results keep
    // the normal row height: their equation is typeset inside the normal
    // title line and scaled down to fit.
    let tall = matches!(row, Row::Graph(_) | Row::Wiki(_));
    let head_h = if tall { GRAPH_HEAD_H } else { ROW_H };
    let yc = y + head_h / 2.0;
    let tx = x + 58.0;
    let right = x + w - 12.0;
    let title_color = col(th.text, 1.0);
    let (ix, iy) = (x + 12.0, y + (head_h - 34.0) / 2.0);
    let title_y = y + if tall { 2.0 } else { 6.0 };
    let title_h = if tall { 35.0 } else { 22.0 };
    let sub_y = y + if tall { 37.0 } else { 26.0 };
    let mut math_title: Option<String> = None;

    let pin_row = match row {
        Row::File(h) | Row::Pinned(h) => Some(h.full_path.as_str()),
        _ => None,
    };
    let pin_enabled = pin_row.is_some() && app.settings.pins_on_open;
    // The pin button (when on) keeps its place at the right edge; the title
    // and subtitle use the rest of the row.
    let right_limit = if pin_enabled { right - 28.0 } else { right };
    let title_w = (right_limit - tx).max(20.0);
    let sub_w = (right_limit - tx).max(20.0);

    let (title, subtitle): (String, String) = match row {
        // Colour rows are drawn as a plain colour bar by `draw_list`.
        Row::Color(_) => return,
        Row::Math { text, input } => {
            g.fill_round(ix, iy, 34.0, 34.0, 10.0, col(th.accent, 0.18));
            g.draw_calc_glyph(ix + 6.0, iy + 6.0, 22.0, th.accent, 1.0);
            // `1/2 = 0.5`, `2^10 = 1024`, ... drawn with typeset math.
            let src = match input {
                Some(i) if i != text => format!("{i} = {text}"),
                _ => text.clone(),
            };
            math_title = Some(src.clone());
            (src, "Tab for more Info".to_string())
        }
        Row::MathError(e) => {
            g.fill_round(ix, iy, 34.0, 34.0, 10.0, col(th.red, 0.16));
            g.text("!", Face::MonoB, 19.0, col(th.red, 1.0), ix, iy - 1.0, 34.0, 34.0, 1, 1, false);
            (e.message().to_string(), "Math error · Tab for help".to_string())
        }
        Row::Graph(gr) => {
            g.fill_round(ix, iy, 34.0, 34.0, 10.0, col(th.accent, 0.16));
            // Same calculator glyph as math result rows, so it shows on
            // every machine and every theme.
            g.draw_calc_glyph(ix + 6.0, iy + 6.0, 22.0, th.accent, 1.0);
            let mut parts: Vec<String> = Vec::new();
            parts.push(if gr.is_3d { "3D graph".to_string() } else { "2D graph".to_string() });
            let assumed = gr.assumed_text();
            if !assumed.is_empty() {
                parts.push(format!("assumes {assumed}"));
            }
            parts.push("Tab for more Info".to_string());
            math_title = Some(gr.title.clone());
            (gr.title.clone(), parts.join(" · "))
        }
        Row::Wiki(w) => {
            g.fill_round(ix, iy, 34.0, 34.0, 10.0, col(th.accent, 0.16));
            g.draw_icon("wikipedia", ix + 8.0, iy + 8.0, 18.0, th.accent, 0.95);
            let sub = if w.description.is_empty() {
                "Wikipedia".to_string()
            } else {
                format!("Wikipedia · {}", format::first_line(&w.description, 64))
            };
            (w.title.clone(), sub)
        }
        Row::Command(cmd) => {
            let (icon, title) = match cmd {
                Cmd::Settings => ("gearSix", "Open Settings"),
                Cmd::Clipboard => ("clockCounterClockwise", "Search History"),
                Cmd::ClearHistory => ("trash", "Clear History"),
                Cmd::Screenshot => ("imageScan", "Entire Screen Capture"),
                Cmd::ColorPicker => ("palette", "Pick a Color from Screen"),
                Cmd::Quit => ("x", "Quit Celox"),
            };
            g.fill_round(ix, iy, 34.0, 34.0, 10.0, ink(th, 0.06));
            g.draw_icon(icon, ix + 8.0, iy + 8.0, 18.0, th.text2, 0.95);
            (title.to_string(), "Command".to_string())
        }
        Row::File(hit) | Row::Pinned(hit) => {
            if !draw_file_icon(g, &hit.full_path, &hit.name, hit.is_dir, ix, iy, 34.0) {
                // No shell icon: draw the vector page or folder glyph.
                g.fill_round(ix, iy, 34.0, 34.0, 10.0, ink(th, 0.06));
                let (gx, gy) = (ix + 7.0, iy + 7.0);
                if hit.is_dir {
                    draw_folder_glyph(g, gx, gy, 20.0, col(th.text2, 0.9));
                } else {
                    draw_file_glyph(g, gx, gy, 20.0, col(th.text2, 0.9));
                }
            }
            (hit.name.clone(), format::parent_path(&hit.full_path).to_string())
        }
        Row::Web { title, detail, .. } => {
            g.fill_round(ix, iy, 34.0, 34.0, 10.0, col(th.accent, 0.16));
            g.draw_icon("globe", ix + 8.0, iy + 8.0, 18.0, th.accent, 0.95);
            (title.clone(), detail.clone())
        }
        Row::Clip(id) => {
            let Some(entry) = app.clip.get(*id) else {
                return;
            };
            let (icon, color) = match &entry.body {
                ClipBody::Text(_) => ("textT", th.text2),
                ClipBody::Link(_) => ("link", th.accent),
                ClipBody::Files(_) => ("files", th.yellow),
                ClipBody::Image { .. } => ("image", th.green),
            };
            let mut drew = false;
            if let ClipBody::Image { file, .. } = &entry.body {
                let p = Settings::clip_dir().join(file);
                if let Some(t) = thumbs::row_thumb(&p) {
                    g.draw_bitmap_cover_round(t.bmp as *mut std::ffi::c_void, t.w, t.h, ix, iy, 34.0, 34.0, 8.0);
                    drew = true;
                }
            }
            if !drew {
                g.fill_round(ix, iy, 34.0, 34.0, 10.0, ink(th, 0.06));
                g.draw_icon(icon, ix + 9.0, iy + 9.0, 16.0, color, 0.95);
            }
            let age = format::age(app.now_ms, entry.ts);
            match &entry.body {
                ClipBody::Text(t) => (format::first_line(t, 140), format!("Text · {age}")),
                ClipBody::Link(t) => (format::first_line(t, 140), format!("Link · {age}")),
                ClipBody::Files(paths) => {
                    let first = paths.first().map(|p| format::base_name(p)).unwrap_or("Files");
                    let title = if paths.len() > 1 {
                        format!("{first}  +{} more", paths.len() - 1)
                    } else {
                        first.to_string()
                    };
                    let sub = format!(
                        "{} file{} · {age}",
                        paths.len(),
                        if paths.len() == 1 { "" } else { "s" }
                    );
                    (title, sub)
                }
                ClipBody::Image { w, h, .. } => {
                    (format!("Image {w}×{h}"), format!("Image · {age}"))
                }
            }
        }
    };

    let title_color = if matches!(row, Row::MathError(_)) { col(th.red, 0.98) } else { title_color };
    // Equations (math results and graph titles) are typeset with raised
    // exponents, stacked fractions and radicals; plain text is the fallback.
    let mut title_drawn = false;
    if let Some(src) = &math_title {
        let base = if tall { 17.0 } else { 15.0 };
        title_drawn = mathview::draw(g, src, base, title_color, tx, title_y, title_w, title_h, 0);
    }
    if !title_drawn {
        g.text(&title, Face::M, 15.0, title_color, tx, title_y, title_w, if tall { 26.0 } else { 22.0 }, 0, 1, true);
    }
    let sub_alpha = if th.light { 0.80 } else { 0.68 };
    g.text(&subtitle, Face::R, 12.0, col(th.text2, sub_alpha), tx, sub_y, sub_w, 18.0, 0, 1, true);

    // Pin button (only while the pin feature is on): always visible when the
    // result is pinned (a click unpins it); for other results it appears
    // while the row is hovered (a click pins it). No menu, no confirmation.
    if let (Some(path), true) = (pin_row, pin_enabled) {
        let pinned = app.is_pinned(path);
        let pin_hover = !app.kbd_nav && app.hover == Some(Hit::Pin(row_index));
        if pinned || row_hovered || pin_hover {
            let (bx, by, bs) = (right - 28.0, yc - 12.0, 24.0);
            if pin_hover {
                g.fill_round(bx, by, bs, bs, 7.0, ink(th, 0.10));
            }
            if pinned {
                g.draw_icon("pushPin_fill", bx + 4.0, by + 4.0, 16.0, th.accent, 1.0);
            } else {
                g.draw_icon(
                    "pushPin",
                    bx + 4.0,
                    by + 4.0,
                    16.0,
                    if pin_hover { th.text } else { th.text2 },
                    if pin_hover { 1.0 } else { 0.82 },
                );
            }
        }
    }
    let _ = selected;
}

fn draw_empty(app: &App, g: &Gfx, th: &Theme, lw: f32, body_y: f32, body_h: f32) {
    let q = app.query.trim();
    let (icon, title, sub) = if app.view == View::Clipboard {
        if !app.settings.clipboard_enabled {
            (
                "clockCounterClockwise",
                "Search History is off".to_string(),
                "Turn it on in Settings to keep what you copy.".to_string(),
            )
        } else if q.is_empty() {
            // Empty history: one plain line, no icon and no second line.
            g.text(
                "Empty History",
                Face::SB,
                14.5,
                col(th.text, 0.95),
                0.0,
                body_y + body_h * 0.5 - 11.0,
                lw,
                22.0,
                1,
                1,
                true,
            );
            return;
        } else {
            (
                "magnifyingGlass",
                format!("No history items match \"{}\"", truncate_chars(q, 32)),
                "Try a different word.".to_string(),
            )
        }
    } else {
        (
            "magnifyingGlass",
            "No results".to_string(),
            "Type to search files, apps and the web.".to_string(),
        )
    };
    let cx = lw / 2.0;
    let cy = body_y + body_h * 0.40;
    g.fill_circle(cx, cy, 27.0, ink(th, 0.05));
    g.stroke_round(cx - 27.0, cy - 27.0, 54.0, 54.0, 27.0, ink(th, 0.07), 1.0);
    g.draw_icon(icon, cx - 11.0, cy - 11.0, 22.0, th.text2, 0.75);
    g.text(&title, Face::SB, 14.5, col(th.text, 0.95), 0.0, cy + 38.0, lw, 22.0, 1, 1, true);
    g.text(&sub, Face::R, 12.5, col(th.muted, 1.0), 0.0, cy + 60.0, lw, 20.0, 1, 1, true);
}

/// Progress 0..1 of the short green copy animation.
fn copy_fx_progress(app: &App, fx: &CopyFx) -> f32 {
    ((app.now_ms.saturating_sub(fx.start_ms)) as f32 / COPY_FX_MS as f32).clamp(0.0, 1.0)
}

/// Scale of the popping copy badge: quick ease-out pop in, short hold, fade
/// out.
fn copy_fx_scale(t: f32) -> f32 {
    if t < 0.22 {
        let k = t / 0.22;
        1.0 - (1.0 - k) * (1.0 - k)
    } else if t > 0.78 {
        let k = (t - 0.78) / 0.22;
        (1.0 - k * k).max(0.0)
    } else {
        1.0
    }
}

/// The green copy icon that pops in when something is copied. It replaces
/// the old check mark: no circle and no border line. `t` is the animation
/// progress from 0 to 1: quick pop in with a small rise, short hold, fade.
fn draw_copy_icon(g: &Gfx, cx: f32, cy: f32, r: f32, t: f32, base: u32) {
    let s = copy_fx_scale(t);
    if s <= 0.02 {
        return;
    }
    let fade = if t > 0.80 { (1.0 - (t - 0.80) / 0.20).clamp(0.0, 1.0) } else { 1.0 };
    let size = r * 1.75 * s;
    let rise = (1.0 - s) * 4.0;
    g.draw_icon("copy", cx - size / 2.0, cy - size / 2.0 + rise, size, base, 0.98 * fade);
}

fn status_text(status: &BackendStatus, th: &Theme) -> (String, u32) {
    if status.connected {
        if status.via_es {
            ("Everything · es.exe".to_string(), th.green)
        } else if let Some((a, b, c, d)) = status.version {
            (format!("Everything {a}.{b}.{c}.{d}"), th.green)
        } else {
            ("Everything connected".to_string(), th.green)
        }
    } else if status.running {
        ("Everything not answering".to_string(), th.yellow)
    } else {
        ("Everything offline".to_string(), th.yellow)
    }
}

// ---------------------------------------------------------------------------
// Preview pane
// ---------------------------------------------------------------------------

fn draw_preview(app: &mut App, g: &Gfx, th: &Theme, px: f32, py: f32, pw: f32, ph: f32) {
    g.fill_rect(px, py, 1.0, ph, ink(th, 0.07));
    app.img_view = None;
    let mut hits: Vec<HitRect> = Vec::new();
    let mut text_max_h = 176.0f32;
    // Wrap the preview text once per preview: wrapping measures every word
    // and is far too slow to redo on every paint while scrolling. The number
    // of lines follows the free pane height, so a taller window shows more.
    if let Some(pv) = app.preview.as_ref() {
        if pv.kind == PreviewKind::Text && pv.info.is_empty() && pv.badge.0 != "WEB" {
            let mono = pv.badge.0 == "WEB";
            let face = if mono { Face::Mono } else { Face::R };
            let size = if mono { 11.0 } else { 12.5 };
            let line_h = if mono { 16.0 } else { 18.5 };
            let pad: f32 = 12.0;
            let iw = pw - 40.0;
            let title_h = g.wrap(&pv.title, Face::SB, 16.0, iw, 2).len().max(1) as f32 * 22.0;
            let path_h = if pv.path.is_empty() {
                0.0
            } else {
                g.wrap(&pv.path, Face::Mono, 10.0, iw, 2).len().max(1) as f32 * 14.0 + 4.0
            };
            let act_h = (pv.actions.len() as f32 * 36.0 - 4.0).max(0.0);
            let other = 16.0 + title_h + 24.0 + 10.0 + path_h + 6.0 + act_h + 14.0;
            let max_h = (ph - other).max(pad * 2.0 + line_h).min(520.0);
            let max_lines = (((max_h - pad * 2.0) / line_h).floor() as usize).max(1).min(60);
            text_max_h = max_h;
            let wrap_key = format!("{}:{}", pv.key, max_lines);
            let fresh = app.preview_wrap.as_ref().map(|(k, _)| k == &wrap_key).unwrap_or(false);
            if !fresh {
                let body = pv.body_text.as_deref().unwrap_or("");
                let lines = g.wrap(body, face, size, iw - pad * 2.0, max_lines);
                app.preview_wrap = Some((wrap_key, lines));
            }
        }
    }
    {
        let Some(pv) = app.preview.as_ref() else {
            let cy = py + ph / 2.0;
            g.text("Select an item to preview", Face::R, 13.0, col(th.muted, 1.0), px, cy - 12.0, pw, 24.0, 1, 1, false);
            return;
        };
        let ix = px + 20.0;
        let iw = pw - 40.0;
        let mut y = py + 16.0;
        let n_act = pv.actions.len() as f32;
        let act_h = if n_act > 0.0 { n_act * 36.0 - 4.0 } else { 0.0 };

        if pv.kind == PreviewKind::Image {
            // Image preview: a small header line with the pixel size and
            // resolution sits above the image, which fills the wider pane
            // above the actions. No card, no frame. Scroll to zoom around
            // the centre; drag a zoomed image to move it.
            let top0 = py + 10.0;
            let dims = pv
                .thumb
                .as_ref()
                .map(|t| (t.orig_w, t.orig_h, t.dpi))
                .filter(|(w, h, _)| *w > 0 && *h > 0)
                .or_else(|| {
                    if pv.dims.0 > 0 && pv.dims.1 > 0 {
                        Some((pv.dims.0, pv.dims.1, 0))
                    } else {
                        None
                    }
                });
            if let Some((w, h, dpi)) = dims {
                let line = image_dims_text(w, h, dpi);
                g.text(&line, Face::M, 11.5, col(th.text2, 0.92), px + 16.0, top0, pw - 32.0, 20.0, 1, 1, false);
            }
            let top = top0 + 26.0;
            let bottom = (py + ph - 10.0 - act_h - 10.0).max(top + 60.0);
            let ch = bottom - top;
            let area_x = px + 10.0;
            let area_w = (pw - 20.0).max(20.0);
            let mut base_w = 0.0f32;
            let mut base_h = 0.0f32;
            if let Some(t) = &pv.thumb {
                let box_w = (area_w - 2.0).max(10.0);
                let box_h = (ch - 2.0).max(10.0);
                let sc = (box_w / t.w as f32).min(box_h / t.h as f32).max(0.001);
                base_w = (t.w as f32 * sc).max(1.0);
                base_h = (t.h as f32 * sc).max(1.0);
                let z = app.img_zoom.max(IMG_ZOOM_MIN);
                let dw = base_w * z;
                let dh = base_h * z;
                let dx = area_x + (area_w - dw) * 0.5 + app.img_pan.0;
                let dy = top + (ch - dh) * 0.5 + app.img_pan.1;
                let st = g.save_state();
                g.clip_rect(area_x, top, area_w, ch);
                g.draw_bitmap_round(t.bmp as *mut std::ffi::c_void, t.w, t.h, dx, dy, dw, dh, 8.0);
                g.restore_state(st);
            } else {
                // Decoding in the background: the image icon shows meanwhile.
                g.draw_icon(
                    pv.icon_asset,
                    area_x + (area_w - 60.0) * 0.5,
                    top + (ch - 60.0) * 0.5,
                    60.0,
                    tone(th, pv.badge.1),
                    0.95,
                );
            }
            hits.push((area_x, top, area_w, ch, Hit::ImageArea));
            app.img_view = Some(ImageView { w: area_w, h: ch, base_w, base_h });
            y = top + ch;
        } else if pv.badge.0 == "WEB" {
            // Web search results: the Tab pane shows only the quick command
            // hints (the action buttons with their keys).
            y = py + 12.0;
        } else if !pv.info.is_empty() {
            // Facts card (math result, graph or colour): the result row
            // already shows the equation or the colour, so the pane lists
            // facts only. Labels sit in a muted left column and values in a
            // bright right column, which keeps long ranges easy to read. A
            // colour swatch and graph parameter boxes sit in the same card.
            let sw_h = if pv.swatch.is_some() { 48.0 } else { 0.0 };
            // Width of the label column: the widest label plus a gap.
            let mut label_w = 0.0f32;
            for line in &pv.info {
                if let Some((lab, _)) = line.split_once(": ") {
                    label_w = label_w.max(g.typo_width(&format!("{lab}:"), Face::R, 12.0));
                }
            }
            let label_col = if label_w > 0.0 { (label_w + 12.0).min(iw * 0.45) } else { 0.0 };
            let val_w = (iw - 32.0 - label_col).max(40.0);
            // One entry per fact: label, value lines (wrapped to at most two
            // lines); a plain note has no label.
            let mut rows: Vec<(Option<String>, Vec<String>)> = Vec::new();
            for line in &pv.info {
                if let Some((lab, val)) = line.split_once(": ") {
                    let wrapped = g.wrap(val, Face::R, 12.0, val_w, 3);
                    rows.push((
                        Some(format!("{lab}:")),
                        if wrapped.is_empty() { vec![val.to_string()] } else { wrapped },
                    ));
                } else {
                    let wrapped = g.wrap(line, Face::R, 12.0, iw - 32.0, 3);
                    rows.push((None, if wrapped.is_empty() { vec![line.clone()] } else { wrapped }));
                }
            }
            let rows_h: f32 = rows.iter().map(|(_, l)| l.len() as f32 * 22.0).sum();
            // Input boxes for the parameters of a graph, two per line. A
            // parameter without a value shows its assumed stand-in value;
            // the user types the value to use.
            let mut pfields: Vec<(usize, char, f64, f32, f32)> = Vec::new();
            let mut plines = 0.0f32;
            if !pv.params.is_empty() {
                let fx0 = ix + 26.0;
                let fmax = ix + iw - 24.0;
                let box_w = 64.0f32;
                let box_h = 24.0f32;
                let mut fx = fx0;
                let mut fy = 0.0f32;
                for (i, (c, v)) in pv.params.iter().enumerate() {
                    let lw = g.typo_width(&format!("{c} ="), Face::M, 11.5) + 6.0;
                    let item_w = lw + box_w;
                    if fx > fx0 && fx + item_w > fmax {
                        fx = fx0;
                        fy += box_h + 6.0;
                    }
                    pfields.push((i, *c, *v, fx + lw, fy));
                    fx += item_w + 14.0;
                }
                plines = fy + box_h;
            }
            let params_h = if pfields.is_empty() { 0.0 } else { plines + 10.0 };
            let ch = 12.0 + sw_h + rows_h + params_h + 12.0;
            g.fill_round(ix, y, iw, ch, 12.0, ink(th, 0.04));
            g.stroke_round(ix + 0.5, y + 0.5, iw - 1.0, ch - 1.0, 12.0, ink(th, 0.08), 1.0);
            let mut cy = y + 12.0;
            if let Some((r, gg, b, a)) = pv.swatch {
                let hex = ((r as u32) << 16) | ((gg as u32) << 8) | (b as u32);
                g.fill_round(ix + 14.0, cy, iw - 28.0, 36.0, 8.0, ink(th, 0.05));
                g.fill_round(ix + 14.0, cy, iw - 28.0, 36.0, 8.0, gfx::rgb(hex, a.max(0.05)));
                g.stroke_round(ix + 14.5, cy + 0.5, iw - 29.0, 35.0, 7.5, ink(th, 0.16), 1.0);
                cy += 48.0;
            }
            for (label, lines) in &rows {
                for (k, line) in lines.iter().enumerate() {
                    match label {
                        Some(lab) => {
                            if k == 0 {
                                g.text(
                                    lab,
                                    Face::R,
                                    12.0,
                                    col(th.muted, 1.0),
                                    ix + 16.0,
                                    cy,
                                    (label_col - 6.0).max(10.0),
                                    22.0,
                                    0,
                                    1,
                                    false,
                                );
                            }
                            g.text(
                                line,
                                Face::M,
                                12.0,
                                col(th.text, 1.0),
                                ix + 16.0 + label_col,
                                cy,
                                val_w,
                                22.0,
                                0,
                                1,
                                false,
                            );
                        }
                        None => {
                            g.text(line, Face::R, 12.0, col(th.text2, 0.95), ix + 16.0, cy, iw - 32.0, 22.0, 0, 1, false);
                        }
                    }
                    cy += 22.0;
                }
            }
            if !pfields.is_empty() {
                let base_y = cy + 10.0;
                for (i, c, v, fxx, fy) in &pfields {
                    let label = format!("{c} =");
                    let lw = g.typo_width(&label, Face::M, 11.5) + 6.0;
                    let bx = *fxx;
                    let by = base_y + *fy;
                    let editing = app
                        .param_edit
                        .as_ref()
                        .map(|e| e.row == app.selected && e.param == *c)
                        .unwrap_or(false);
                    g.text(&label, Face::M, 11.5, col(th.text2, 0.95), bx - lw, by, lw - 2.0, 24.0, 0, 1, false);
                    g.fill_round(bx, by, 64.0, 24.0, 7.0, ink(th, if editing { 0.11 } else { 0.05 }));
                    g.stroke_round(
                        bx + 0.5,
                        by + 0.5,
                        63.0,
                        23.0,
                        6.5,
                        if editing { col(th.accent, 0.75) } else { ink(th, 0.14) },
                        1.0,
                    );
                    let shown = match &app.param_edit {
                        Some(e) if e.row == app.selected && e.param == *c => e.text.clone(),
                        _ => crate::app::trim_num(*v),
                    };
                    g.text(
                        &shown,
                        Face::Mono,
                        11.5,
                        if editing { col(th.text, 1.0) } else { col(th.text, 0.95) },
                        bx + 8.0,
                        by,
                        46.0,
                        24.0,
                        0,
                        1,
                        true,
                    );
                    if editing {
                        let cw = g.typo_width(&shown, Face::Mono, 11.5).min(46.0);
                        let cx = (bx + 8.0 + cw + 1.0).min(bx + 55.0);
                        g.fill_rect(cx, by + 5.0, 1.5, 14.0, col(th.accent, 0.95));
                    }
                    hits.push((bx, by, 64.0, 24.0, Hit::ParamField(*i)));
                }
            }
            y += ch + 10.0;
            if !pv.meta.is_empty() {
                g.text(&pv.meta, Face::R, 11.5, col(th.muted, 1.0), ix, y, iw, 16.0, 0, 1, true);
                y += 20.0;
            }
        } else {
            // Title: up to two lines.
            let title_lines = g.wrap(&pv.title, Face::SB, 16.0, iw, 2);
            for line in &title_lines {
                g.text(line, Face::SB, 16.0, col(th.text, 1.0), ix, y, iw, 22.0, 0, 1, true);
                y += 22.0;
            }
            // Meta line.
            g.text(&pv.meta, Face::R, 12.0, col(th.muted, 1.0), ix, y, iw, 18.0, 0, 1, true);
            y += 24.0;

            // Media card or text card.
            match pv.kind {
                PreviewKind::Thumb => {
                    let ch = 156.0;
                    g.fill_round(ix, y, iw, ch, 12.0, ink(th, 0.04));
                    g.stroke_round(ix + 0.5, y + 0.5, iw - 1.0, ch - 1.0, 12.0, ink(th, 0.06), 1.0);
                    if let Some(t) = &pv.thumb {
                        let box_w = iw - 16.0;
                        let box_h = ch - 16.0;
                        let sc = (box_w / t.w as f32).min(box_h / t.h as f32);
                        let dw = (t.w as f32 * sc).max(1.0);
                        let dh = (t.h as f32 * sc).max(1.0);
                        let dx = ix + 8.0 + (box_w - dw) / 2.0;
                        let dy = y + 8.0 + (box_h - dh) / 2.0;
                        g.draw_bitmap_round(t.bmp as *mut std::ffi::c_void, t.w, t.h, dx, dy, dw, dh, 6.0);
                    } else {
                        let mut drew = false;
                        if let Some((path, is_dir)) = &pv.icon_path {
                            let name = format::base_name(path);
                            let key = icons::key_for(path, name, *is_dir);
                            if let Some((bmp, w, h)) = icons::get(&key, path, *is_dir) {
                                let s = 72.0;
                                g.draw_sys_icon(bmp, w, h, ix + (iw - s) / 2.0, y + (ch - s) / 2.0, s, s);
                                drew = true;
                            }
                        }
                        if !drew {
                            let (cx, cy) = (ix + iw / 2.0, y + ch / 2.0);
                            if let Some((_, is_dir)) = &pv.icon_path {
                                // No shell icon: draw the vector page or
                                // folder glyph.
                                if *is_dir {
                                    draw_folder_glyph(g, cx - 32.0, cy - 32.0, 64.0, col(th.accent, 0.9));
                                } else {
                                    draw_file_glyph(g, cx - 32.0, cy - 32.0, 64.0, col(th.accent, 0.9));
                                }
                            } else {
                                g.draw_icon(
                                    pv.icon_asset,
                                    cx - 30.0,
                                    cy - 30.0,
                                    60.0,
                                    tone(th, pv.badge.1),
                                    0.95,
                                );
                            }
                        }
                    }
                    y += ch + 10.0;
                }
                PreviewKind::Text => {
                    let mono = pv.badge.0 == "WEB";
                    let line_h = if mono { 16.0 } else { 18.5 };
                    let pad: f32 = 12.0;
                    let max_h = text_max_h;
                    let lines: &[String] = app.preview_wrap.as_ref().map(|(_, l)| l.as_slice()).unwrap_or(&[]);
                    let ch = (lines.len().max(1) as f32 * line_h + pad * 2.0).min(max_h);
                    g.fill_round(ix, y, iw, ch, 12.0, ink(th, 0.04));
                    g.stroke_round(ix + 0.5, y + 0.5, iw - 1.0, ch - 1.0, 12.0, ink(th, 0.06), 1.0);
                    let st = g.save_state();
                    g.clip_rect(ix + 4.0, y + 4.0, iw - 8.0, ch - 8.0);
                    let face = if mono { Face::Mono } else { Face::R };
                    let size = if mono { 11.0 } else { 12.5 };
                    let text_color = if mono || pv.badge.0 == "LINK" {
                        col(th.accent, 0.92)
                    } else {
                        col(th.text2, 0.95)
                    };
                    let mut ly = y + pad - 1.0;
                    for line in lines {
                        g.text_typo(line, face, size, text_color, ix + pad, ly, iw - pad * 2.0, line_h, 0);
                        ly += line_h;
                    }
                    g.restore_state(st);
                    y += ch + 10.0;
                }
                PreviewKind::Image => {}
            }
            // Full path for files and folders.
            if !pv.path.is_empty() {
                let plines = g.wrap(&pv.path, Face::Mono, 10.0, iw, 2);
                for line in &plines {
                    g.text_typo(line, Face::Mono, 10.0, col(th.muted, 1.0), ix, y, iw, 14.0, 0);
                    y += 14.0;
                }
                y += 4.0;
            }
        }

        // Action buttons, anchored to the bottom of the pane.
        if n_act > 0.0 {
            let ah = n_act * 36.0 - 4.0;
            // Web search hints sit at the top of the pane; all other
            // actions are anchored to the bottom.
            let mut ay = if pv.badge.0 == "WEB" {
                y + 6.0
            } else {
                (y + 6.0).max(py + ph - 14.0 - ah)
            };
            for act in &pv.actions {
                let hovered = app.hover == Some(Hit::PvAction(act.id));
                g.fill_round(ix, ay, iw, 32.0, 9.0, ink(th, if hovered { 0.10 } else { 0.045 }));
                g.stroke_round(ix + 0.5, ay + 0.5, iw - 1.0, 31.0, 9.0, ink(th, if hovered { 0.16 } else { 0.08 }), 1.0);
                if act.icon == "doc" {
                    draw_file_glyph(g, ix + 10.0, ay + 8.0, 16.0, col(th.accent, 0.95));
                } else if act.icon == "run" {
                    // Reuse the down caret, rotated to point right.
                    g.draw_icon_rot("caretDown", ix + 10.0, ay + 8.0, 16.0, th.accent, 0.95, 270.0);
                } else {
                    g.draw_icon(act.icon, ix + 10.0, ay + 8.0, 16.0, th.accent, 0.95);
                }
                let key_w = keycap_width(g, &act.key);
                let label_w = (iw - 40.0 - key_w - 10.0).max(20.0);
                g.text(&act.label, Face::M, 12.5, col(th.text, 0.95), ix + 32.0, ay, label_w, 32.0, 0, 1, true);
                draw_keycap_right(g, th, ix + iw - 8.0, ay + 16.0, &act.key);
                hits.push((ix, ay, iw, 32.0, Hit::PvAction(act.id)));
                ay += 36.0;
            }
        }
    }
    app.hits.extend(hits);
}

/// A file (page with a folded corner and two text lines) drawn with vector
/// strokes. It replaces the folder picture on "Show in Explorer".
fn draw_file_glyph(g: &Gfx, x: f32, y: f32, s: f32, color: u32) {
    let p = |fx: f32, fy: f32| (x + fx * s, y + fy * s);
    let lw = (s * 0.11).max(1.2);
    let outline = [p(0.22, 0.10), p(0.60, 0.10), p(0.82, 0.32), p(0.82, 0.90), p(0.22, 0.90), p(0.22, 0.10)];
    g.stroke_polyline_round(&outline, color, lw, 1.0);
    let fold = [p(0.60, 0.10), p(0.60, 0.32), p(0.82, 0.32)];
    g.stroke_polyline_round(&fold, color, lw, 1.0);
    g.stroke_polyline_round(&[p(0.36, 0.54), p(0.68, 0.54)], color, lw * 0.85, 1.0);
    g.stroke_polyline_round(&[p(0.36, 0.70), p(0.68, 0.70)], color, lw * 0.85, 1.0);
}

/// A folder (tab and rounded body) drawn with vector strokes. It is the
/// fallback when Windows has no shell icon for a folder.
fn draw_folder_glyph(g: &Gfx, x: f32, y: f32, s: f32, color: u32) {
    let p = |fx: f32, fy: f32| (x + fx * s, y + fy * s);
    let lw = (s * 0.11).max(1.2);
    let outline = [
        p(0.12, 0.30),
        p(0.40, 0.30),
        p(0.50, 0.40),
        p(0.88, 0.40),
        p(0.88, 0.82),
        p(0.12, 0.82),
        p(0.12, 0.30),
    ];
    g.stroke_polyline_round(&outline, color, lw, 1.0);
}

fn keycap_width(g: &Gfx, key: &str) -> f32 {
    let mut w = 0.0;
    for (i, part) in key.split('+').enumerate() {
        if i > 0 {
            w += 3.0;
        }
        w += g.typo_width(part, Face::Mono, 9.5) + 10.0;
    }
    w
}

fn draw_keycap_right(g: &Gfx, th: &Theme, right: f32, cy: f32, key: &str) {
    let parts: Vec<&str> = key.split('+').collect();
    let mut x = right;
    for part in parts.iter().rev() {
        let kw = g.typo_width(part, Face::Mono, 9.5) + 10.0;
        let kh = 18.0;
        x -= kw;
        let ky = cy - kh / 2.0;
        g.fill_round(x, ky, kw, kh, 5.0, ink(th, 0.085));
        g.stroke_round(x + 0.5, ky + 0.5, kw - 1.0, kh - 1.0, 5.0, ink(th, 0.12), 1.0);
        g.text(part, Face::Mono, 9.5, col(th.text2, 0.95), x, ky, kw, kh, 1, 1, false);
        x -= 3.0;
    }
}

/// Left-aligned keycap sequence (`Ctrl+Enter` draws two keycaps).
/// Returns the x position after the last keycap.
fn draw_keycap_left(g: &Gfx, th: &Theme, mut x: f32, cy: f32, key: &str, accent: bool) -> f32 {
    for part in key.split('+') {
        let kw = g.typo_width(part, Face::Mono, 9.5) + 10.0;
        let kh = 18.0;
        let ky = cy - kh / 2.0;
        if accent {
            g.fill_round(x, ky, kw, kh, 5.0, col(th.accent, 0.18));
            g.stroke_round(x + 0.5, ky + 0.5, kw - 1.0, kh - 1.0, 5.0, col(th.accent, 0.50), 1.0);
            g.text(part, Face::Mono, 9.5, col(accent_text(th), 1.0), x, ky, kw, kh, 1, 1, false);
        } else {
            g.fill_round(x, ky, kw, kh, 5.0, ink(th, 0.085));
            g.stroke_round(x + 0.5, ky + 0.5, kw - 1.0, kh - 1.0, 5.0, ink(th, 0.12), 1.0);
            g.text(part, Face::Mono, 9.5, col(th.text2, 0.95), x, ky, kw, kh, 1, 1, false);
        }
        x += kw + 3.0;
    }
    x - 3.0
}

// ---------------------------------------------------------------------------
// Welcome screen (first launch)
// ---------------------------------------------------------------------------

const CONTROLS: &[(&str, &str)] = &[
    ("↑ ↓", "Move through results"),
    ("Enter", "Open a file or run a command"),
    ("Ctrl+Enter", "Copy the file path or clipboard item"),
    ("Ctrl+E", "Show in File Explorer"),
    ("Tab", "Open or close the preview pane"),
    ("Ctrl+Del", "Remove a clipboard item"),
    ("Ctrl+A", "Select all text in the search box"),
    ("Ctrl+C/X", "Copy or cut the selected text"),
    ("Ctrl+V", "Paste text into the search box"),
    ("Pin icon", "Pin or unpin a result"),
    ("Esc", "Close the window or go back"),
];

/// Short key hints on the welcome screen, in two columns.
const WELCOME_HINTS: &[(&str, &str)] = &[
    ("↑ ↓", "Move through results"),
    ("Enter", "Open the selected item"),
    ("Ctrl+Enter", "Copy path or text"),
    ("Tab", "Open the preview pane"),
    ("Ctrl+A", "Select all text"),
    ("Ctrl+C/X", "Copy or cut text"),
    ("Ctrl+V", "Paste text"),
    ("Ctrl+E", "Show in File Explorer"),
    ("Esc", "Close or go back"),
];

fn draw_controls(g: &Gfx, th: &Theme, x: f32, y: f32, w: f32) {
    let row_h = 26.0;
    for (i, (key, label)) in CONTROLS.iter().enumerate() {
        let ry = y + i as f32 * row_h;
        let cy = ry + row_h / 2.0;
        draw_keycap_left(g, th, x, cy, key, false);
        g.text(label, Face::R, 12.5, col(th.text2, 0.92), x + 104.0, ry, (w - 104.0).max(20.0), row_h, 0, 1, true);
    }
}

fn draw_welcome(app: &mut App, g: &Gfx, th: &Theme, lw: f32) {
    let mut hits: Vec<HitRect> = Vec::new();

    // Accent tile with a magnifier.
    let (lx, ly, ls) = (lw / 2.0 - 27.0, 22.0, 54.0);
    g.fill_round(lx, ly, ls, ls, 15.0, col(th.accent, 1.0));
    g.draw_icon("magnifyingGlass", lx + 14.0, ly + 14.0, 26.0, th.on_accent, 0.98);
    g.text("Welcome to Celox", Face::SB, 24.0, col(th.text, 1.0), 0.0, 86.0, lw, 32.0, 1, 1, false);
    g.text(
        "Search files, the web and your clipboard from one small bar.",
        Face::R,
        13.0,
        col(th.text2, 0.82),
        0.0,
        120.0,
        lw,
        20.0,
        1,
        1,
        true,
    );

    // Quick command card: the global shortcuts, editable right here.
    let x = 24.0;
    let w = lw - 48.0;
    let row_x = x + 16.0;
    let row_w = w - 32.0;
    let control_right = x + w - 16.0;
    let qy = 152.0;
    let qh = 154.0;
    draw_card(g, th, x, qy, w, qh);
    g.text("Quick command", Face::M, 14.0, col(th.text, 1.0), row_x, qy + 10.0, row_w - 200.0, 22.0, 0, 1, false);
    if let Some(err) = &app.hotkey_err {
        g.text(err, Face::R, 11.5, col(th.red, 0.95), row_x, qy + 31.0, row_w, 18.0, 0, 1, true);
    } else {
        g.text(
            "Click a shortcut to change the keys that open the launcher or the clipboard",
            Face::R,
            12.0,
            col(th.muted, 1.0),
            row_x,
            qy + 31.0,
            row_w,
            18.0,
            0,
            1,
            true,
        );
    }
    let r1 = qy + 54.0;
    g.text("Open Celox", Face::M, 13.5, col(th.text, 0.98), row_x, r1, row_w - 200.0, 22.0, 0, 1, false);
    g.text(
        "Show or hide the search bar from any app",
        Face::R,
        11.5,
        col(th.muted, 1.0),
        row_x,
        r1 + 21.0,
        row_w - 200.0,
        18.0,
        0,
        1,
        true,
    );
    draw_hotkey_button(app, g, th, control_right, r1 + 22.0, HotkeySlot::Open, &mut hits);
    card_line(g, th, row_x, qy + 102.0, row_w);
    let r2 = qy + 106.0;
            g.text("Search history", Face::M, 13.5, col(th.text, 0.98), row_x, r2, row_w - 200.0, 22.0, 0, 1, false);
    g.text(
        "Open the clipboard history directly",
        Face::R,
        11.5,
        col(th.muted, 1.0),
        row_x,
        r2 + 21.0,
        row_w - 200.0,
        18.0,
        0,
        1,
        true,
    );
    draw_hotkey_button(app, g, th, control_right, r2 + 22.0, HotkeySlot::Clipboard, &mut hits);

    // Controls card: short key hints in two columns.
    let cy0 = 318.0;
    let cols = 2usize;
    let per_col = (WELCOME_HINTS.len() + cols - 1) / cols;
    let ctl_h = per_col as f32 * 26.0 + 58.0;
    draw_card(g, th, x, cy0, w, ctl_h);
    g.text("Controls", Face::M, 14.0, col(th.text, 1.0), row_x, cy0 + 12.0, 220.0, 22.0, 0, 1, false);
    let col_w = row_w / 2.0;
    for (i, (key, label)) in WELCOME_HINTS.iter().enumerate() {
        let ci = i / per_col;
        let row = i % per_col;
        let cx = row_x + ci as f32 * col_w;
        let ry = cy0 + 42.0 + row as f32 * 26.0;
        let cy = ry + 13.0;
        draw_keycap_left(g, th, cx, cy, key, false);
        g.text(
            label,
            Face::R,
            12.0,
            col(th.text2, 0.92),
            cx + 98.0,
            ry,
            (col_w - 102.0).max(20.0),
            26.0,
            0,
            1,
            true,
        );
    }

    // Buttons: Get started and Settings.
    let by = cy0 + ctl_h + 14.0;
    let bw = 176.0;
    let bh = 38.0;
    let sw = 124.0;
    let gap = 10.0;
    let total = bw + gap + sw;
    let bx = ((lw - total) / 2.0).round();
    let hov = app.hover == Some(Hit::GetStarted);
    g.fill_round(bx, by, bw, bh, 11.0, col(th.accent, if hov { 1.0 } else { 0.92 }));
    g.text("Get started", Face::SB, 14.0, col(th.on_accent, 0.98), bx, by, bw, bh, 1, 1, false);
    hits.push((bx, by, bw, bh, Hit::GetStarted));
    let sx = bx + bw + gap;
    let shov = app.hover == Some(Hit::Gear);
    g.fill_round(sx, by, sw, bh, 11.0, ink(th, if shov { 0.12 } else { 0.06 }));
    g.stroke_round(sx + 0.5, by + 0.5, sw - 1.0, bh - 1.0, 11.0, ink(th, 0.12), 1.0);
    g.text("Settings", Face::M, 13.5, col(th.text, 0.95), sx, by, sw, bh, 1, 1, false);
    hits.push((sx, by, sw, bh, Hit::Gear));
    g.text(
        "You can change shortcuts, themes, pins and the result order any time in Settings.",
        Face::R,
        11.5,
        col(th.muted, 1.0),
        0.0,
        by + bh + 10.0,
        lw,
        18.0,
        1,
        1,
        true,
    );

    app.hits.extend(hits);
}

// ---------------------------------------------------------------------------
// Settings view (scrollable, no footer bar)
// ---------------------------------------------------------------------------

fn shortcuts_h(app: &App) -> f32 {
    if app.hotkey_err.is_some() {
        142.0
    } else {
        114.0
    }
}

/// Width of an "Add:" chip for a category name. A fixed estimate, so the
/// height calculation and the drawing always agree.
fn chip_w(name: &str) -> f32 {
    (name.chars().count() as f32 * 7.0 + 18.0).max(40.0)
}

const CHIP_LINE_H: f32 = 29.0;
const CHIP_ROW_W: f32 = SETTINGS_W - 64.0;

/// Number of lines the "Add:" chips need (they wrap onto new lines).
fn chip_lines(app: &App) -> usize {
    let avail = priority::available_presets(&app.settings.priority_order);
    if avail.is_empty() {
        return 1;
    }
    let presets = priority::presets();
    let mut lines = 1usize;
    let mut ax = 34.0f32;
    let mut any = false;
    for &pi in &avail {
        let w = chip_w(&presets[pi].label());
        if any && ax + w > CHIP_ROW_W {
            lines += 1;
            ax = 0.0;
        }
        ax += w + 5.0;
        any = true;
    }
    lines
}

fn prio_h(app: &App) -> f32 {
    let chips = chip_lines(app) as f32 * CHIP_LINE_H;
    let editor = if app.custom_edit.is_some() { CUSTOM_EDIT_H } else { 0.0 };
    PRIO_TOP + app.settings.priority_order.len() as f32 * PRIO_ROW + 4.0 + chips + editor
}

fn settings_content_height(app: &App) -> f32 {
    let mut h = 58.0; // top space for the floating back button
    h += THEME_H + 12.0;
    h += shortcuts_h(app) + 12.0;
    h += POP_H + 12.0;
    h += prio_h(app) + 12.0;
    h += PIN_H + 12.0;
    h += CLIP_H + 12.0;
    h += GEN_H + 12.0;
    h += EV_H + 12.0;
    h += CTRL_H + 12.0;
    h + 8.0
}

fn draw_settings(app: &mut App, g: &Gfx, th: &Theme, lw: f32, lh: f32) {
    app.settings_scrollbar = None;
    app.sliders = [None; 3];
    let body_y = 0.0;
    let body_h = lh;
    let total = settings_content_height(app);
    let max_scroll = (total - body_h).max(0.0);
    app.settings_max_scroll = max_scroll;
    if app.settings_scroll > max_scroll {
        app.settings_scroll = max_scroll;
    }
    let scroll = app.settings_scroll;

    let mut hits: Vec<HitRect> = Vec::new();
    {
        let st = g.save_state();
        g.clip_corners(0.0, 0.0, lw, lh, PANEL_RADIUS, PANEL_RADIUS, PANEL_RADIUS, PANEL_RADIUS);
        g.translate(0.0, -scroll);

        let x = 16.0;
        let w = lw - 32.0;
        let row_x = x + 16.0;
        let row_w = w - 32.0;
        let control_right = x + w - 16.0;
        // Top space leaves room for the floating back button.
        let mut y = 58.0;

        // ---- Theme card ----
        let th_h = THEME_H;
        draw_card(g, th, x, y, w, th_h);
        g.text("Theme", Face::M, 14.0, col(th.text, 1.0), row_x, y + 10.0, row_w - 200.0, 22.0, 0, 1, false);
        g.text(
            "Colors for the whole window",
            Face::R,
            12.0,
            col(th.muted, 1.0),
            row_x,
            y + 30.0,
            row_w,
            18.0,
            0,
            1,
            true,
        );
        {
            let list = themes();
            let gap = 8.0;
            let sw = ((row_w - gap * 3.0) / 4.0).floor();
            let sy = y + th_h - 8.0 - 40.0;
            for (i, t) in list.iter().enumerate() {
                let sx = row_x + i as f32 * (sw + gap);
                let selected = app.settings.theme == t.id;
                let hov = app.hover == Some(Hit::SetTheme(i));
                g.fill_round(sx, sy, sw, 40.0, 10.0, col(t.panel_top, 1.0));
                let border = if selected {
                    col(t.accent, 1.0)
                } else if hov {
                    col(t.accent, 0.55)
                } else {
                    ink(th, 0.12)
                };
                g.stroke_round(sx + 0.5, sy + 0.5, sw - 1.0, 39.0, 9.5, border, if selected { 2.0 } else { 1.0 });
                g.fill_circle(sx + 17.0, sy + 20.0, 5.5, col(t.accent, 1.0));
                g.text(t.name, Face::M, 12.0, col(t.text, 1.0), sx + 29.0, sy, sw - 42.0, 40.0, 0, 1, true);
                hits.push((sx, sy, sw, 40.0, Hit::SetTheme(i)));
            }
        }
        y += th_h + 12.0;

        // ---- Shortcuts card ----
        let sc_h = shortcuts_h(app);
        draw_card(g, th, x, y, w, sc_h);
        let r1 = y + 8.0;
        g.text("Open Celox", Face::M, 14.0, col(th.text, 1.0), row_x, r1, row_w - 200.0, 22.0, 0, 1, false);
        g.text(
            "Show or hide the search window from any app",
            Face::R,
            12.0,
            col(th.muted, 1.0),
            row_x,
            r1 + 21.0,
            row_w - 200.0,
            18.0,
            0,
            1,
            true,
        );
        draw_hotkey_button(app, g, th, control_right, r1 + 20.0, HotkeySlot::Open, &mut hits);
        card_line(g, th, row_x, y + 60.0, row_w);
        let r2 = y + 66.0;
        g.text("Search history", Face::M, 14.0, col(th.text, 1.0), row_x, r2, row_w - 200.0, 22.0, 0, 1, false);
        g.text(
            "Open the clipboard history directly",
            Face::R,
            12.0,
            col(th.muted, 1.0),
            row_x,
            r2 + 21.0,
            row_w - 200.0,
            18.0,
            0,
            1,
            true,
        );
        draw_hotkey_button(app, g, th, control_right, r2 + 20.0, HotkeySlot::Clipboard, &mut hits);
        if let Some(err) = &app.hotkey_err {
            g.text(err, Face::R, 11.5, col(th.red, 0.95), row_x, y + 114.0, row_w, 22.0, 0, 1, true);
        }
        y += sc_h + 12.0;

        // ---- Popup card: visible rows slider and the Move button ----
        let pop_h = POP_H;
        draw_card(g, th, x, y, w, pop_h);
        {
            let rows_v = app.settings.visible_rows.clamp(VISIBLE_ROWS_MIN, VISIBLE_ROWS_MAX);
            let rows_on = !app.moving
                && (app.hover == Some(Hit::SliderRows)
                    || app.drag == Some(Drag::Slider(SliderKind::Rows)));
            let frac = (rows_v - VISIBLE_ROWS_MIN) as f32
                / (VISIBLE_ROWS_MAX - VISIBLE_ROWS_MIN) as f32;
            let geo = draw_slider_row(
                g,
                th,
                row_x,
                y + 8.0,
                row_w,
                "Visible results",
                "Result rows shown at once",
                &format!("{rows_v} rows"),
                frac,
                rows_on,
                Hit::SliderRows,
                &mut hits,
            );
            app.sliders[SliderKind::Rows.idx()] = Some(geo);
            let py = y + 8.0 + SLIDER_ROW_H;
            card_line(g, th, row_x, py, row_w);
            let btn_label = "Move…";
            let bw = g.typo_width(btn_label, Face::M, 12.0) + 36.0;
            let bh = 30.0;
            let bx = control_right - bw;
            let cy = py + 29.0;
            g.text(
                "Window position",
                Face::M,
                14.0,
                col(th.text, 1.0),
                row_x,
                py + 9.0,
                (row_w - bw - 16.0).max(60.0),
                22.0,
                0,
                1,
                false,
            );
            g.text(
                "Click Move, then drag the search box to its new place.",
                Face::R,
                12.0,
                col(th.muted, 1.0),
                row_x,
                py + 30.0,
                (bx - row_x - 12.0).max(80.0),
                18.0,
                0,
                1,
                true,
            );
            let hov = !app.moving && app.hover == Some(Hit::MovePopup);
            let (bg, border, fg) = if app.moving {
                (col(th.accent, 0.92), col(th.accent, 1.0), col(th.on_accent, 0.98))
            } else if hov {
                (col(th.accent, 0.30), col(th.accent, 0.65), col(accent_text(th), 1.0))
            } else {
                (col(th.accent, 0.16), col(th.accent, 0.45), col(accent_text(th), 1.0))
            };
            g.fill_round(bx, cy - bh / 2.0, bw, bh, 9.0, bg);
            g.stroke_round(bx + 0.5, cy - bh / 2.0 + 0.5, bw - 1.0, bh - 1.0, 9.0, border, 1.0);
            g.text(btn_label, Face::M, 12.0, fg, bx, cy - bh / 2.0, bw, bh, 1, 1, false);
            if !app.moving {
                hits.push((bx, cy - bh / 2.0, bw, bh, Hit::MovePopup));
            }
        }
        y += pop_h + 12.0;

        // ---- Result priority card ----
        let ph = prio_h(app);
        draw_card(g, th, x, y, w, ph);
        g.text("Result priority", Face::M, 14.0, col(th.text, 1.0), row_x, y + 10.0, row_w, 22.0, 0, 1, false);
        g.text(
            "Items near the top show first. Use the arrows to change the order.",
            Face::R,
            12.0,
            col(th.muted, 1.0),
            row_x,
            y + 32.0,
            row_w,
            18.0,
            0,
            1,
            true,
        );
        let mut ry = y + PRIO_TOP;
        let n = app.settings.priority_order.len();
        for i in 0..n {
            let kind = app.settings.priority_order[i].clone();
            let label = kind.label();
            let ext = kind.ext_text();
            let custom = kind.is_custom();
            g.fill_round(row_x, ry, row_w, PRIO_ROW_H, 8.0, ink(th, 0.04));
            g.text(&label, Face::M, 12.5, col(th.text, 0.98), row_x + 12.0, ry, 190.0, PRIO_ROW_H, 0, 1, true);
            let right_pad = if custom { 136.0 } else { 90.0 };
            let ext_w = (row_w - 206.0 - right_pad).max(20.0);
            match ext {
                Some(ref e) if !e.is_empty() => {
                    g.text(e, Face::Mono, 9.0, col(th.muted, 1.0), row_x + 206.0, ry, ext_w, PRIO_ROW_H, 0, 1, true);
                }
                _ if custom => {
                    g.text(
                        "No formats yet — click Edit",
                        Face::R,
                        11.0,
                        col(th.accent, 0.75),
                        row_x + 206.0,
                        ry,
                        ext_w,
                        PRIO_ROW_H,
                        0,
                        1,
                        true,
                    );
                }
                _ => {}
            }
            let btn = 26.0;
            let by = ry + (PRIO_ROW_H - btn) / 2.0;
            let mut bx = row_x + row_w - 4.0 - btn;
            if custom {
                let ew = 44.0;
                let eh = 22.0;
                let ey = ry + (PRIO_ROW_H - eh) / 2.0;
                let ex = bx - ew - 2.0;
                let hov_e = app.hover == Some(Hit::PrioEdit(i));
                g.fill_round(ex, ey, ew, eh, 7.0, if hov_e { col(th.accent, 0.24) } else { col(th.accent, 0.12) });
                g.stroke_round(
                    ex + 0.5,
                    ey + 0.5,
                    ew - 1.0,
                    eh - 1.0,
                    6.5,
                    col(th.accent, if hov_e { 0.7 } else { 0.4 }),
                    1.0,
                );
                g.text("Edit", Face::M, 10.5, col(accent_text(th), 1.0), ex, ey, ew, eh, 1, 1, false);
                hits.push((ex, ey, ew, eh, Hit::PrioEdit(i)));
                bx = ex - 2.0;
            }
            if kind.removable() {
                let hov = app.hover == Some(Hit::PrioRemove(i));
                if hov {
                    g.fill_round(bx, by, btn, btn, 7.0, ink(th, 0.10));
                }
                g.draw_icon("x", bx + 7.0, by + 7.0, 12.0, if hov { th.red } else { th.text2 }, 0.9);
                hits.push((bx, by, btn, btn, Hit::PrioRemove(i)));
                bx -= btn + 2.0;
            }
            let down_enabled = i + 1 < n;
            let hov_d = app.hover == Some(Hit::PrioDown(i));
            if hov_d && down_enabled {
                g.fill_round(bx, by, btn, btn, 7.0, ink(th, 0.10));
            }
            g.draw_icon(
                "caretDown",
                bx + 7.0,
                by + 7.0,
                12.0,
                if down_enabled { th.text2 } else { th.muted },
                if down_enabled { 0.95 } else { 0.35 },
            );
            hits.push((bx, by, btn, btn, Hit::PrioDown(i)));
            bx -= btn + 2.0;
            let up_enabled = i > 0;
            let hov_u = app.hover == Some(Hit::PrioUp(i));
            if hov_u && up_enabled {
                g.fill_round(bx, by, btn, btn, 7.0, ink(th, 0.10));
            }
            g.draw_icon_rot(
                "caretDown",
                bx + 7.0,
                by + 7.0,
                12.0,
                if up_enabled { th.text2 } else { th.muted },
                if up_enabled { 0.95 } else { 0.35 },
                180.0,
            );
            hits.push((bx, by, btn, btn, Hit::PrioUp(i)));
            ry += PRIO_ROW;
        }
        // Add-category chips
        let add_y = y + PRIO_TOP + n as f32 * PRIO_ROW + 4.0;
        let avail = priority::available_presets(&app.settings.priority_order);
        if avail.is_empty() {
            g.text(
                "All categories are in the list.",
                Face::R,
                11.5,
                col(th.muted, 0.9),
                row_x,
                add_y,
                row_w,
                24.0,
                0,
                1,
                true,
            );
        } else {
            let presets = priority::presets();
            g.text("Add:", Face::R, 11.5, col(th.muted, 1.0), row_x, add_y, 32.0, 24.0, 0, 1, false);
            let mut ax = row_x + 34.0;
            let mut ay = add_y;
            let mut any = false;
            for &pi in &avail {
                let name = presets[pi].label();
                let cw = chip_w(&name);
                if any && ax - row_x + cw > row_w {
                    ay += CHIP_LINE_H;
                    ax = row_x;
                }
                let hov = app.hover == Some(Hit::PrioAdd(pi));
                g.fill_round(ax, ay, cw, 24.0, 7.0, if hov { col(th.accent, 0.20) } else { ink(th, 0.055) });
                g.stroke_round(
                    ax + 0.5,
                    ay + 0.5,
                    cw - 1.0,
                    23.0,
                    7.0,
                    if hov { col(th.accent, 0.60) } else { ink(th, 0.10) },
                    1.0,
                );
                g.text(
                    &name,
                    Face::M,
                    11.0,
                    if hov { col(accent_text(th), 1.0) } else { col(th.text2, 0.95) },
                    ax,
                    ay,
                    cw,
                    24.0,
                    1,
                    1,
                    false,
                );
                hits.push((ax, ay, cw, 24.0, Hit::PrioAdd(pi)));
                ax += cw + 5.0;
                any = true;
            }
        }
        // Custom format editor (shown while typing formats for Custom).
        if let Some(edit) = &app.custom_edit {
            let base = y + PRIO_TOP + n as f32 * PRIO_ROW + 4.0 + chip_lines(app) as f32 * CHIP_LINE_H + 6.0;
            let eh = 92.0;
            g.fill_round(row_x, base, row_w, eh, 10.0, ink(th, 0.045));
            g.stroke_round(row_x + 0.5, base + 0.5, row_w - 1.0, eh - 1.0, 9.5, col(th.accent, 0.45), 1.0);
            g.text("Custom formats", Face::M, 12.0, col(th.text, 1.0), row_x + 12.0, base + 8.0, 150.0, 18.0, 0, 1, false);
            g.text(
                "Comma or space separated, e.g. psd, blend, ai",
                Face::R,
                11.0,
                col(th.muted, 1.0),
                row_x + 150.0,
                base + 8.0,
                row_w - 162.0,
                18.0,
                2,
                1,
                true,
            );
            let (fx, fy, fw, fh) = (row_x + 12.0, base + 30.0, row_w - 24.0, 28.0);
            g.fill_round(fx, fy, fw, fh, 8.0, ink(th, 0.06));
            g.stroke_round(fx + 0.5, fy + 0.5, fw - 1.0, fh - 1.0, 7.5, col(th.accent, 0.55), 1.0);
            {
                let st = g.save_state();
                g.clip_rect(fx + 8.0, fy, fw - 16.0, fh);
                if edit.text.is_empty() {
                    g.text_typo("mp3, flac, wav", Face::Mono, 12.0, ink(th, 0.30), fx + 10.0, fy + 6.0, fw - 20.0, 18.0, 0);
                } else {
                    g.text_typo(&edit.text, Face::Mono, 12.0, col(th.text, 1.0), fx + 10.0, fy + 6.0, 8000.0, 18.0, 0);
                }
                let tw = g.typo_width(&edit.text, Face::Mono, 12.0);
                let cx = (fx + 10.0 + tw + 1.0).min(fx + fw - 8.0);
                g.fill_rect(cx, fy + 6.0, 2.0, 16.0, col(th.accent, 0.95));
                g.restore_state(st);
            }
            let bw = 54.0;
            let bh = 22.0;
            let byy = base + 64.0;
            let save_hov = app.hover == Some(Hit::CustomSave);
            let sx = row_x + row_w - 12.0 - bw;
            g.fill_round(sx, byy, bw, bh, 7.0, col(th.accent, if save_hov { 1.0 } else { 0.9 }));
            g.text("Save", Face::M, 11.0, col(th.on_accent, 0.98), sx, byy, bw, bh, 1, 1, false);
            hits.push((sx, byy, bw, bh, Hit::CustomSave));
            let cancel_hov = app.hover == Some(Hit::CustomCancel);
            let cx0 = sx - 6.0 - bw;
            g.fill_round(cx0, byy, bw, bh, 7.0, ink(th, if cancel_hov { 0.12 } else { 0.06 }));
            g.text("Cancel", Face::M, 11.0, col(th.text2, 0.95), cx0, byy, bw, bh, 1, 1, false);
            hits.push((cx0, byy, bw, bh, Hit::CustomCancel));
            g.text("Enter saves, Esc cancels", Face::R, 11.0, col(th.muted, 1.0), row_x + 14.0, byy, 200.0, bh, 0, 1, true);
        }
        y += ph + 12.0;

        // ---- Pins card: one row with the master toggle ----
        let pin_h = PIN_H;
        draw_card(g, th, x, y, w, pin_h);
        g.text("Pinned results", Face::M, 14.0, col(th.text, 1.0), row_x, y + 9.0, row_w - 64.0, 22.0, 0, 1, false);
        g.text(
            "Click the pin icon on a result to pin or unpin it. Off hides all pins.",
            Face::R,
            12.0,
            col(th.muted, 1.0),
            row_x,
            y + 30.0,
            row_w - 64.0,
            18.0,
            0,
            1,
            true,
        );
        {
            let hovered = app.hover == Some(Hit::TogglePinsOpen);
            let cy = y + 28.5;
            let on = app.settings.pins_on_open;
            let (tx0, ty0, tw, tht) = draw_toggle(g, th, control_right, cy, on, hovered);
            hits.push((tx0 - 4.0, ty0 - 4.0, tw + 8.0, tht + 8.0, Hit::TogglePinsOpen));
        }
        y += pin_h + 12.0;

        // ---- Search history (clipboard) card ----
        let cl_h = CLIP_H;
        draw_card(g, th, x, y, w, cl_h);
        let a = y + 10.0;
        g.text("Search history", Face::M, 14.0, col(th.text, 1.0), row_x, a, row_w - 64.0, 22.0, 0, 1, false);
        g.text(
            "Keep copied text, links, files and images",
            Face::R,
            12.0,
            col(th.muted, 1.0),
            row_x,
            a + 21.0,
            row_w - 64.0,
            18.0,
            0,
            1,
            true,
        );
        {
            let hovered = app.hover == Some(Hit::ToggleClipboard);
            let cy = a + 19.5;
            let on = app.settings.clipboard_enabled;
            let (tx0, ty0, tw, tht) = draw_toggle(g, th, control_right, cy, on, hovered);
            hits.push((tx0 - 4.0, ty0 - 4.0, tw + 8.0, tht + 8.0, Hit::ToggleClipboard));
        }
        card_line(g, th, row_x, y + 58.0, row_w);
        {
            let lim = app.settings.clipboard_limit.clamp(10, 200);
            let frac = (lim - 10) as f32 / 190.0;
            let active = app.hover == Some(Hit::SliderClip)
                || app.drag == Some(Drag::Slider(SliderKind::Clip));
            let geo = draw_slider_row(
                g,
                th,
                row_x,
                y + 66.0,
                row_w,
                "History size",
                "Maximum number of saved items",
                &format!("{lim} items"),
                frac,
                active,
                Hit::SliderClip,
                &mut hits,
            );
            app.sliders[SliderKind::Clip.idx()] = Some(geo);
        }
        card_line(g, th, row_x, y + 146.0, row_w);
        let c = y + 146.0;
        g.text("Clear history", Face::M, 14.0, col(th.text, 1.0), row_x, c + 9.0, row_w - 160.0, 22.0, 0, 1, false);
        g.text(
            "Remove all saved clipboard items and images",
            Face::R,
            12.0,
            col(th.muted, 1.0),
            row_x,
            c + 30.0,
            row_w - 160.0,
            18.0,
            0,
            1,
            true,
        );
        {
            let hovered = app.hover == Some(Hit::ClrClip);
            let tw = g.typo_width("Clear", Face::M, 12.0) + 26.0;
            let (bx, by, bw, bh) = draw_button(g, th, control_right - tw, c + 28.5, "Clear", BtnStyle::Danger, hovered);
            hits.push((bx, by, bw, bh, Hit::ClrClip));
        }
        y += cl_h + 12.0;

        // ---- General card: start with Windows + results per search ----
        let ge_h = GEN_H;
        draw_card(g, th, x, y, w, ge_h);
        let d = y + 10.0;
        g.text("Start with Windows", Face::M, 14.0, col(th.text, 1.0), row_x, d, row_w - 64.0, 22.0, 0, 1, false);
        g.text(
            "Open Celox in the tray when you sign in",
            Face::R,
            12.0,
            col(th.muted, 1.0),
            row_x,
            d + 21.0,
            row_w - 64.0,
            18.0,
            0,
            1,
            true,
        );
        {
            let hovered = app.hover == Some(Hit::ToggleStartup);
            let cy = d + 19.5;
            let on = crate::shell::startup_enabled();
            let (tx0, ty0, tw, tht) = draw_toggle(g, th, control_right, cy, on, hovered);
            hits.push((tx0 - 4.0, ty0 - 4.0, tw + 8.0, tht + 8.0, Hit::ToggleStartup));
        }
        card_line(g, th, row_x, y + 58.0, row_w);
        {
            let lim = app.settings.max_results.clamp(10, 200);
            let frac = (lim - 10) as f32 / 190.0;
            let active = app.hover == Some(Hit::SliderMax)
                || app.drag == Some(Drag::Slider(SliderKind::Max));
            let geo = draw_slider_row(
                g,
                th,
                row_x,
                y + 66.0,
                row_w,
                "Results per search",
                "Maximum number of file results shown",
                &format!("{lim} results"),
                frac,
                active,
                Hit::SliderMax,
                &mut hits,
            );
            app.sliders[SliderKind::Max.idx()] = Some(geo);
        }
        y += ge_h + 12.0;

        // ---- Everything card: "Connection to EverythingSearch by VoidTools"
        // with Check Again on the title row, status line, detail and (when
        // offline) a Start / Get Everything button on the status row.
        let ev_h = EV_H;
        draw_card(g, th, x, y, w, ev_h);
        {
            let cy = y + 21.0;
            let h_check = app.hover == Some(Hit::RetryEv);
            let tw = g.typo_width("Check Again", Face::M, 12.0) + 26.0;
            let bx = control_right - tw;
            let (r_x, r_y, r_w, r_h) = draw_button(g, th, bx, cy, "Check Again", BtnStyle::Normal, h_check);
            hits.push((r_x, r_y, r_w, r_h, Hit::RetryEv));
            let title_w = (bx - row_x - 16.0).max(90.0);
            g.text(
                "Connection to EverythingSearch by VoidTools",
                Face::M,
                14.0,
                col(th.text, 1.0),
                row_x,
                y + 10.0,
                title_w,
                22.0,
                0,
                1,
                true,
            );
        }
        let mut status_w = row_w - 14.0;
        if !app.status.connected {
            let has_exe = crate::shell::find_everything_exe().is_some();
            let label = if has_exe { "Start Everything" } else { "Get Everything" };
            let (h_btn, hit) = if has_exe {
                (app.hover == Some(Hit::StartEv), Hit::StartEv)
            } else {
                (app.hover == Some(Hit::DownloadEv), Hit::DownloadEv)
            };
            let tw2 = g.typo_width(label, Face::M, 12.0) + 26.0;
            let bx2 = control_right - tw2;
            let (g_x, g_y, g_w, g_h) = draw_button(g, th, bx2, y + 49.0, label, BtnStyle::Accent, h_btn);
            hits.push((g_x, g_y, g_w, g_h, hit));
            status_w = (bx2 - (row_x + 14.0) - 10.0).max(60.0);
        }
        let (status_label, scolor) = status_text(&app.status, th);
        g.fill_circle(row_x + 4.0, y + 49.0, 3.5, col(scolor, 0.95));
        g.text(
            &status_label,
            Face::M,
            12.5,
            col(scolor, 0.98),
            row_x + 14.0,
            y + 40.0,
            status_w,
            18.0,
            0,
            1,
            true,
        );
        y += ev_h + 12.0;

        // ---- Keyboard card ----
        let ctl_h = CTRL_H;
        draw_card(g, th, x, y, w, ctl_h);
        g.text("Keyboard", Face::M, 14.0, col(th.text, 1.0), row_x, y + 12.0, row_w - 200.0, 22.0, 0, 1, false);
        g.text(
            "Keys you can use in the launcher",
            Face::R,
            12.0,
            col(th.muted, 1.0),
            row_x,
            y + 34.0,
            row_w,
            18.0,
            0,
            1,
            true,
        );
        draw_controls(g, th, row_x, y + 58.0, row_w);
        y += ctl_h + 12.0;

        g.restore_state(st);
        let _ = y;
    }

    // Scrollbar (draggable), below the fixed header bar.
    let head_h = 58.0;
    if max_scroll > 0.0 && body_h > head_h + 30.0 && total > 0.0 {
        // Same geometry as the result list scrollbar.
        let track_x = lw - 9.0;
        let track_y = head_h + 8.0;
        let track_h = (body_h - head_h - 16.0).max(10.0);
        let thumb_h = (track_h * ((body_h - head_h) / total)).max(28.0).min(track_h);
        let t = (scroll / max_scroll).clamp(0.0, 1.0);
        let ty = track_y + (track_h - thumb_h) * t;
        g.fill_round(track_x, track_y, 4.0, track_h, 2.0, ink(th, 0.06));
        let dragging = matches!(app.drag, Some(Drag::Settings { .. }));
        g.fill_round(
            track_x,
            ty,
            4.0,
            thumb_h,
            2.0,
            if dragging { col(th.accent, 0.90) } else { ink(th, 0.26) },
        );
        app.settings_scrollbar = Some(ScrollbarGeom { track_y, track_h, thumb_h, max_scroll });
        app.hits.push((lw - 16.0, head_h, 16.0, (body_h - head_h).max(0.0), Hit::ScrollSettings));
    }

    // Fixed header bar: the version and Show welcome stay in place while the
    // settings cards scroll below them. Only the back button floats over
    // the bar.
    g.fill_corners(
        1.0,
        1.0,
        lw - 2.0,
        head_h - 1.0,
        PANEL_RADIUS - 1.0,
        PANEL_RADIUS - 1.0,
        0.0,
        0.0,
        col(th.panel_top, 1.0),
    );
    g.fill_rect(0.0, head_h - 1.0, lw, 1.0, ink(th, 0.08));

    // Hits are in content coordinates: shift by the scroll offset and keep
    // only the part inside the visible body.
    let body_bottom = body_y + body_h;
    for (hx, hy, hw, hh, hit) in hits {
        // Nothing under the fixed header bar can be clicked.
        let y0 = (hy - scroll).max(head_h);
        let y1 = (hy + hh - scroll).min(body_bottom);
        if y1 > y0 {
            app.hits.push((hx, y0, hw, y1 - y0, hit));
        }
    }

    // Short notices (e.g. startup setting changed) at the top, right
    // aligned, instead of a pop-up in the corner.
    if let Some(f) = &app.flash {
        g.text(&f.text, Face::M, 11.5, col(th.text2, 0.92), 64.0, 16.0, 220.0, 24.0, 0, 1, false);
    }
    draw_settings_top(app, g, th, lw);
    draw_back_button(app, g, th);
}

fn draw_hotkey_button(
    app: &App,
    g: &Gfx,
    th: &Theme,
    right: f32,
    cy: f32,
    slot: HotkeySlot,
    hits: &mut Vec<HitRect>,
) {
    let active = app.capturing == Some(slot);
    let hit = match slot {
        HotkeySlot::Open => Hit::HotOpen,
        HotkeySlot::Clipboard => Hit::HotClip,
    };
    let hovered = app.hover == Some(hit.clone());
    let text = if active {
        "Press keys…".to_string()
    } else {
        match slot {
            HotkeySlot::Open => app.settings.hotkey_open.clone(),
            HotkeySlot::Clipboard => app.settings.hotkey_clipboard.clone(),
        }
    };
    let w = 180.0;
    let h = 34.0;
    let x = right - w;
    let y = cy - h / 2.0;
    let border = if active {
        col(th.accent, 0.9)
    } else if hovered {
        ink(th, 0.24)
    } else {
        ink(th, 0.12)
    };
    let bg = if active {
        col(th.accent, 0.16)
    } else if hovered {
        ink(th, 0.08)
    } else {
        ink(th, 0.04)
    };
    g.fill_round(x, y, w, h, 9.0, bg);
    g.stroke_round(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 9.0, border, 1.0);
    let fg = if active { col(th.accent, 0.95) } else { col(th.text, 0.95) };
    g.text(&text, Face::Mono, 11.5, fg, x, y, w, h, 1, 1, false);
    hits.push((x, y, w, h, hit));
}

/// A Settings slider row: title and current value on the first line, a short
/// explanation under it, then a rounded track with an accent knob. `frac` is
/// the current value as 0..1 of its range. Returns the knob travel (x0, x1)
/// in panel coordinates.
#[allow(clippy::too_many_arguments)]
fn draw_slider_row(
    g: &Gfx,
    th: &Theme,
    x: f32,
    y: f32,
    w: f32,
    title: &str,
    subtitle: &str,
    value: &str,
    frac: f32,
    active: bool,
    hit: Hit,
    hits: &mut Vec<HitRect>,
) -> (f32, f32) {
    let yc = y + 58.0;
    g.text(title, Face::M, 14.0, col(th.text, 1.0), x, y, (w - 140.0).max(60.0), 22.0, 0, 1, false);
    g.text(value, Face::Mono, 11.5, col(th.text2, 0.95), x + w - 140.0, y, 140.0, 22.0, 2, 1, false);
    g.text(subtitle, Face::R, 12.0, col(th.muted, 1.0), x, y + 21.0, w, 18.0, 0, 1, true);
    let x0 = x + 9.0;
    let x1 = x + w - 9.0;
    let kx = x0 + (x1 - x0) * frac.clamp(0.0, 1.0);
    g.fill_round(x0, yc - 3.0, x1 - x0, 6.0, 3.0, ink(th, if active { 0.14 } else { 0.10 }));
    if kx > x0 + 0.5 {
        g.fill_round(x0, yc - 3.0, kx - x0, 6.0, 3.0, col(th.accent, 0.85));
    }
    let r = if active { 9.0 } else { 8.0 };
    g.fill_circle(kx, yc, r, col(th.accent, 1.0));
    if active {
        g.fill_circle(kx, yc, 3.0, col(th.on_accent, 0.95));
    }
    hits.push((x, y, w, SLIDER_ROW_H, hit));
    (x0, x1)
}

fn draw_toggle(g: &Gfx, th: &Theme, right: f32, cy: f32, on: bool, hovered: bool) -> (f32, f32, f32, f32) {
    let w = 42.0;
    let h = 24.0;
    let x = right - w;
    let y = cy - h / 2.0;
    if on {
        g.fill_round(x, y, w, h, h / 2.0, col(th.accent, if hovered { 1.0 } else { 0.92 }));
        g.fill_circle(x + w - h / 2.0, cy, 8.0, col(th.on_accent, 0.98));
    } else {
        g.fill_round(x, y, w, h, h / 2.0, ink(th, if hovered { 0.17 } else { 0.11 }));
        let knob = if th.light { 0xFFFFFF } else { 0xB8C0D4 };
        g.fill_circle(x + h / 2.0, cy, 8.0, col(knob, 0.95));
    }
    (x, y, w, h)
}

#[derive(Clone, Copy)]
enum BtnStyle {
    Normal,
    Accent,
    Danger,
}

fn draw_button(
    g: &Gfx,
    th: &Theme,
    x: f32,
    cy: f32,
    label: &str,
    style: BtnStyle,
    hovered: bool,
) -> (f32, f32, f32, f32) {
    let tw = g.typo_width(label, Face::M, 12.0);
    let w = tw + 26.0;
    let h = 30.0;
    let y = cy - h / 2.0;
    let (bg, border, fg) = match style {
        BtnStyle::Normal => (
            ink(th, if hovered { 0.12 } else { 0.06 }),
            ink(th, 0.10),
            col(th.text, 0.95),
        ),
        BtnStyle::Accent => (
            col(th.accent, if hovered { 0.30 } else { 0.18 }),
            col(th.accent, 0.55),
            col(accent_text(th), 1.0),
        ),
        BtnStyle::Danger => (
            col(th.red, if hovered { 0.28 } else { 0.15 }),
            col(th.red, 0.45),
            col(th.red, 0.95),
        ),
    };
    g.fill_round(x, y, w, h, 9.0, bg);
    g.stroke_round(x + 0.5, y + 0.5, w - 1.0, h - 1.0, 9.0, border, 1.0);
    g.text(label, Face::M, 12.0, fg, x, y, w, h, 1, 1, false);
    (x, y, w, h)
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// Text above an image preview: pixel size, megapixels and DPI.
fn image_dims_text(w: u32, h: u32, dpi: u32) -> String {
    let mp = (w as f64 * h as f64) / 1_000_000.0;
    let mp = if mp >= 10.0 { format!("{mp:.1}") } else { format!("{mp:.2}") };
    let mp = mp.trim_end_matches('0').trim_end_matches('.').to_string();
    let mut out = format!("{w} × {h} px · {mp} MP");
    if dpi > 0 {
        out.push_str(&format!(" · {dpi} DPI"));
    }
    out
}
