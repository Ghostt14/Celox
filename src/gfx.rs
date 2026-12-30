//! Thin GDI+ drawing layer used by the UI: embedded fonts (Poppins-style
//! Plus Jakarta Sans + JetBrains Mono), vector icons rasterised from the
//! Phosphor set, antialiased rounded shapes, gradients, clipping and text.


use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use windows_sys::Win32::Graphics::GdiPlus::*;

pub const ARGB32: i32 = 0x0026_200A; // PixelFormat32bppARGB
const PARGB32: i32 = 0x000E_200B; // PixelFormat32bppPARGB (premultiplied, for layered windows)
const R: u8 = 0;
const C: u8 = 1;
const F: u8 = 2;

// ---------------------------------------------------------------------------
// Assets

const FONT_SANS_400: &[u8] = include_bytes!("../assets/fonts/PJS-400.ttf");
const FONT_SANS_500: &[u8] = include_bytes!("../assets/fonts/PJS-500.ttf");
const FONT_SANS_600: &[u8] = include_bytes!("../assets/fonts/PJS-600.ttf");
const FONT_MONO_400: &[u8] = include_bytes!("../assets/fonts/JBM-400.ttf");
const FONT_MONO_600: &[u8] = include_bytes!("../assets/fonts/JBM-600.ttf");

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Face {
    R,
    M,
    SB,
    Mono,
    MonoB,
}

impl Face {
    fn idx(self) -> u8 {
        match self {
            Face::R => 0,
            Face::M => 1,
            Face::SB => 2,
            Face::Mono => 3,
            Face::MonoB => 4,
        }
    }
    fn is_mono(self) -> bool {
        matches!(self, Face::Mono | Face::MonoB)
    }
    fn is_bold(self) -> bool {
        matches!(self, Face::SB | Face::MonoB)
    }
}

/// Embedded SVG icons (Phosphor, 256x256 view box). Each one is parsed once
/// into a GDI+ vector path and filled with the current colour, so it is
/// crisp at any size and needs no bitmap cache.
const ICON_SVGS: &[(&str, &str)] = &[
    ("caretDown", include_str!("../assets/icons/caret-down.svg")),
    ("clockCounterClockwise", include_str!("../assets/icons/clock-counter-clockwise.svg")),
    ("copy", include_str!("../assets/icons/copy.svg")),
    ("files", include_str!("../assets/icons/files.svg")),
    ("gearSix", include_str!("../assets/icons/gear-six.svg")),
    ("globe", include_str!("../assets/icons/globe.svg")),
    ("image", include_str!("../assets/icons/image.svg")),
    ("link", include_str!("../assets/icons/link.svg")),
    ("magnifyingGlass", include_str!("../assets/icons/magnifying-glass.svg")),
    ("pushPin", include_str!("../assets/icons/push-pin.svg")),
    ("pushPin_fill", include_str!("../assets/icons/push-pin-fill.svg")),
    ("textT", include_str!("../assets/icons/text-t.svg")),
    ("trash", include_str!("../assets/icons/trash.svg")),
    ("x", include_str!("../assets/icons/x.svg")),
    ("calculator", include_str!("../assets/icons/calculator.svg")),
    ("imageScan", include_str!("../assets/icons/image-scan.svg")),
    ("palette", include_str!("../assets/icons/palette.svg")),
    ("wikipedia", include_str!("../assets/icons/wikipedia.svg")),
];

fn icon_svg(name: &str) -> Option<&'static str> {
    ICON_SVGS.iter().find(|(n, _)| *n == name).map(|(_, s)| *s)
}

struct Globals {
    _token: usize,
    // private font collections: 0..3 sans 400/500/600, 3..5 mono 400/600
    _fonts: Vec<*mut GpFontCollection>,
    families: [*mut GpFontFamily; 5],
    sys_families: HashMap<u8, *mut GpFontFamily>,
    font_cache: HashMap<(u8, u8, i32), *mut GpFont>,
    brushes: HashMap<u32, *mut GpSolidFill>,
    pens: HashMap<(u32, i32), *mut GpPen>,
    text_fmts: HashMap<(u8, u8, bool), *mut GpStringFormat>,
    measure_cache: HashMap<(u8, i32), HashMap<String, f32>>,
    typo_cache: HashMap<(u8, i32), HashMap<String, f32>>,
    /// Cell ascent as a fraction of the em height, per (font family, style).
    /// Cell ascent and descent as fractions of the em height, per (font
    /// family, style).
    ascent_cache: HashMap<(usize, i32), (f32, f32)>,
    /// Vector path of each embedded SVG icon, built on first use.
    icon_paths: HashMap<String, Option<usize>>,
    fmt_l: *mut GpStringFormat,
    fmt_c: *mut GpStringFormat,
    fmt_r: *mut GpStringFormat,
    fmt_typo_l: *mut GpStringFormat,
    fmt_typo_c: *mut GpStringFormat,
}

thread_local! {
    static GLOBALS: RefCell<Option<Globals>> = RefCell::new(None);
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

unsafe fn create_fmt(align: StringAlignment) -> *mut GpStringFormat {
    let mut fmt: *mut GpStringFormat = null_mut();
    if GdipCreateStringFormat(0, 0, &mut fmt) != 0 {
        return null_mut();
    }
    GdipSetStringFormatAlign(fmt, align);
    GdipSetStringFormatLineAlign(fmt, StringAlignmentNear);
    GdipSetStringFormatFlags(fmt, StringFormatFlagsNoWrap | StringFormatFlagsNoClip);
    GdipSetStringFormatTrimming(fmt, StringTrimmingNone);
    fmt
}

/// Typographic string format: no GDI+ layout padding, so measured widths
/// match the drawn glyph advances and caret positions land on the glyphs.
unsafe fn create_typo_fmt(valign: StringAlignment) -> *mut GpStringFormat {
    let mut fmt: *mut GpStringFormat = null_mut();
    if GdipStringFormatGetGenericTypographic(&mut fmt) != 0 || fmt.is_null() {
        return null_mut();
    }
    GdipSetStringFormatAlign(fmt, StringAlignmentNear);
    GdipSetStringFormatLineAlign(fmt, valign);
    GdipSetStringFormatFlags(
        fmt,
        StringFormatFlagsNoWrap | StringFormatFlagsNoClip | StringFormatFlagsMeasureTrailingSpaces,
    );
    GdipSetStringFormatTrimming(fmt, StringTrimmingNone);
    fmt
}

fn init_globals() -> Globals {
    unsafe {
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: 0,
            SuppressExternalCodecs: 0,
        };
        let mut token: usize = 0;
        let mut output: GdiplusStartupOutput = std::mem::zeroed();
        if GdiplusStartup(&mut token, &input, &mut output) != 0 {
            // GDI+ missing: try anyway with a null token; drawing calls will be no-ops.
            token = 0;
        }
        let mut families: [*mut GpFontFamily; 5] = [null_mut(); 5];
        let mut fonts: Vec<*mut GpFontCollection> = Vec::new();
        let sources: [&[u8]; 5] = [
            FONT_SANS_400,
            FONT_SANS_500,
            FONT_SANS_600,
            FONT_MONO_400,
            FONT_MONO_600,
        ];
        for (i, src) in sources.iter().enumerate() {
            let mut coll: *mut GpFontCollection = null_mut();
            if GdipNewPrivateFontCollection(&mut coll) == 0 && !coll.is_null() {
                let ok = GdipPrivateAddMemoryFont(coll, src.as_ptr() as *const c_void, src.len() as i32) == 0;
                if ok {
                    let mut count: i32 = 0;
                    GdipGetFontCollectionFamilyCount(coll, &mut count);
                    if count > 0 {
                        let mut list: [*mut GpFontFamily; 1] = [null_mut(); 1];
                        let mut found: i32 = 0;
                        if GdipGetFontCollectionFamilyList(coll, 1, list.as_mut_ptr(), &mut found) == 0 && found > 0 {
                            families[i] = list[0];
                        }
                    }
                }
                fonts.push(coll);
            }
        }
        Globals {
            _token: token,
            _fonts: fonts,
            families,
            sys_families: HashMap::new(),
            font_cache: HashMap::new(),
            brushes: HashMap::new(),
            pens: HashMap::new(),
            text_fmts: HashMap::new(),
            measure_cache: HashMap::new(),
            typo_cache: HashMap::new(),
            ascent_cache: HashMap::new(),
            icon_paths: HashMap::new(),
            fmt_l: create_fmt(StringAlignmentNear),
            fmt_c: create_fmt(StringAlignmentCenter),
            fmt_r: create_fmt(StringAlignmentFar),
            fmt_typo_l: create_typo_fmt(StringAlignmentNear),
            fmt_typo_c: create_typo_fmt(StringAlignmentCenter),
        }
    }
}

fn with_globals<T>(f: impl FnOnce(&mut Globals) -> T) -> T {
    GLOBALS.with(|cell| {
        let mut b = cell.borrow_mut();
        if b.is_none() {
            *b = Some(init_globals());
        }
        f(b.as_mut().unwrap())
    })
}

/// Starts GDI+ and loads the embedded fonts ahead of the first paint
/// (needed before creating a bitmap, e.g. for an inline graph).
pub fn ensure_started() {
    with_globals(|_| {});
}

/// Shared solid brush for a colour. Brushes are immutable, so one per colour
/// can be reused for every shape and text call.
fn solid_brush(color: u32) -> *mut GpSolidFill {
    with_globals(|g| {
        if let Some(b) = g.brushes.get(&color) {
            return *b;
        }
        if g.brushes.len() >= 512 {
            unsafe {
                let old: Vec<*mut GpSolidFill> = g.brushes.drain().map(|(_, b)| b).collect();
                for b in old {
                    GdipDeleteBrush(b as *mut GpBrush);
                }
            }
        }
        let mut b: *mut GpSolidFill = null_mut();
        if unsafe { GdipCreateSolidFill(color, &mut b) } != 0 {
            return null_mut();
        }
        g.brushes.insert(color, b);
        b
    })
}

/// Shared pen for a colour and width. Pens are immutable, so one per
/// (colour, width) is reused for every stroke instead of being created and
/// deleted each frame.
fn solid_pen(color: u32, width: f32) -> *mut GpPen {
    let wk = (width * 100.0).round() as i32;
    with_globals(|g| {
        if let Some(p) = g.pens.get(&(color, wk)) {
            return *p;
        }
        if g.pens.len() >= 128 {
            unsafe {
                let old: Vec<*mut GpPen> = g.pens.drain().map(|(_, p)| p).collect();
                for p in old {
                    GdipDeletePen(p);
                }
            }
        }
        let mut pen: *mut GpPen = null_mut();
        if unsafe { GdipCreatePen1(color, width.max(0.5), UnitPixel, &mut pen) } != 0 {
            return null_mut();
        }
        g.pens.insert((color, wk), pen);
        pen
    })
}

/// Builds the GDI+ vector path of an SVG icon in its 256x256 view box.
/// Points and path types are filled per SVG segment: a start point, line
/// points, three Bezier points per curve, and the close-subpath bit on the
/// last point of a closed figure. The winding fill mode matches the SVG
/// default (nonzero), so inner contours and overlapping parts stay correct.
fn build_icon_path(src: &str) -> Option<*mut GpPath> {
    let segs = crate::svg::parse_svg(src);
    if segs.is_empty() {
        return None;
    }
    let mut pts: Vec<PointF> = Vec::new();
    let mut types: Vec<u8> = Vec::new();
    for seg in &segs {
        match *seg {
            crate::svg::Seg::Move(x, y) => {
                pts.push(PointF { X: x, Y: y });
                types.push(0); // PathPointTypeStart
            }
            crate::svg::Seg::Line(x, y) => {
                pts.push(PointF { X: x, Y: y });
                types.push(1); // PathPointTypeLine
            }
            crate::svg::Seg::Cubic(x1, y1, x2, y2, x, y) => {
                pts.push(PointF { X: x1, Y: y1 });
                types.push(3); // PathPointTypeBezier
                pts.push(PointF { X: x2, Y: y2 });
                types.push(3);
                pts.push(PointF { X: x, Y: y });
                types.push(3);
            }
            crate::svg::Seg::Close => {
                if let Some(t) = types.last_mut() {
                    *t |= 0x80; // PathPointTypeCloseSubpath
                }
            }
        }
    }
    if pts.is_empty() || pts.len() != types.len() {
        return None;
    }
    unsafe {
        let mut p: *mut GpPath = null_mut();
        if GdipCreatePath2(pts.as_ptr(), types.as_ptr(), pts.len() as i32, FillModeWinding, &mut p) != 0
            || p.is_null()
        {
            return None;
        }
        Some(p)
    }
}

/// Returns the cached vector path of an embedded icon, building it on first
/// use. The path stays valid for the lifetime of the thread.
fn icon_path(name: &str) -> Option<*mut GpPath> {
    with_globals(|g| {
        if let Some(cached) = g.icon_paths.get(name) {
            return cached.map(|p| p as *mut GpPath);
        }
        let built = icon_svg(name).and_then(build_icon_path);
        g.icon_paths.insert(name.to_string(), built.map(|p| p as usize));
        built
    })
}

/// Shared string format for (horizontal align, vertical align, ellipsis).
fn text_format(align: u8, valign: u8, ellipsis: bool) -> *mut GpStringFormat {
    with_globals(|g| {
        let key = (align, valign, ellipsis);
        if let Some(f) = g.text_fmts.get(&key) {
            return *f;
        }
        unsafe {
            let mut fmt: *mut GpStringFormat = null_mut();
            if GdipCreateStringFormat(0, 0, &mut fmt) != 0 || fmt.is_null() {
                return null_mut();
            }
            let a = match align {
                C => StringAlignmentCenter,
                F => StringAlignmentFar,
                _ => StringAlignmentNear,
            };
            let v = match valign {
                C => StringAlignmentCenter,
                F => StringAlignmentFar,
                _ => StringAlignmentNear,
            };
            GdipSetStringFormatAlign(fmt, a);
            GdipSetStringFormatLineAlign(fmt, v);
            if ellipsis {
                GdipSetStringFormatTrimming(fmt, StringTrimmingEllipsisCharacter);
                GdipSetStringFormatFlags(fmt, StringFormatFlagsNoWrap);
            } else {
                GdipSetStringFormatTrimming(fmt, StringTrimmingNone);
                GdipSetStringFormatFlags(fmt, StringFormatFlagsNoWrap | StringFormatFlagsNoClip);
            }
            g.text_fmts.insert(key, fmt);
            fmt
        }
    })
}

/// Script class used to choose a fallback system font when the embedded
/// Latin fonts have no glyphs for the text.
fn script_of(text: &str) -> u8 {
    let mut has_cjk = false;
    let mut has_kana = false;
    let mut has_hangul = false;
    let mut has_rtl = false;
    let mut has_indic = false;
    let mut has_thai = false;
    let mut other = false;
    for ch in text.chars() {
        let c = ch as u32;
        if c < 0x0250 || (0x2010..=0x2027).contains(&c) {
            continue;
        }
        if (0x3040..=0x30FF).contains(&c) {
            has_kana = true;
        } else if (0x4E00..=0x9FFF).contains(&c) || (0x3400..=0x4DBF).contains(&c) {
            has_cjk = true;
        } else if (0xAC00..=0xD7AF).contains(&c) || (0x1100..=0x11FF).contains(&c) {
            has_hangul = true;
        } else if (0x0590..=0x06FF).contains(&c) || (0x0750..=0x077F).contains(&c) {
            has_rtl = true;
        } else if (0x0900..=0x0DFF).contains(&c) {
            has_indic = true;
        } else if (0x0E00..=0x0E7F).contains(&c) {
            has_thai = true;
        } else if (0x2000..=0x2BFF).contains(&c) || (0x1F000..=0x1FAFF).contains(&c) {
            // punctuation, arrows, symbols, emoji: Segoe UI / Segoe UI Emoji
            other = true;
        } else if c >= 0x2E80 && c <= 0x9FFF {
            has_cjk = true;
        } else {
            other = true;
        }
    }
    if has_kana {
        return 2;
    }
    if has_cjk {
        return 1;
    }
    if has_hangul {
        return 3;
    }
    if has_rtl {
        return 4;
    }
    if has_indic {
        return 5;
    }
    if has_thai {
        return 6;
    }
    if other {
        return 7;
    }
    0
}

unsafe fn system_family(g: &mut Globals, script: u8, mono: bool) -> *mut GpFontFamily {
    if let Some(f) = g.sys_families.get(&script) {
        return *f;
    }
    let names: &[&str] = if mono {
        &["Consolas", "Cascadia Mono", "Courier New"]
    } else {
        match script {
            2 => &["Yu Gothic UI", "Meiryo UI", "MS UI Gothic", "Segoe UI"],
            1 => &["Microsoft YaHei UI", "Microsoft YaHei", "SimSun", "Segoe UI"],
            3 => &["Malgun Gothic", "Segoe UI"],
            4 => &["Tahoma", "Segoe UI", "Arial"],
            5 => &["Nirmala UI", "Segoe UI"],
            6 => &["Leelawadee UI", "Tahoma", "Segoe UI"],
            7 => &["Segoe UI Symbol", "Segoe UI", "Arial"],
            _ => &["Segoe UI", "Tahoma", "Arial"],
        }
    };
    let mut fam: *mut GpFontFamily = null_mut();
    for name in names {
        let w = wide(name);
        let mut f: *mut GpFontFamily = null_mut();
        if GdipCreateFontFamilyFromName(w.as_ptr(), null_mut(), &mut f) == 0 && !f.is_null() {
            fam = f;
            break;
        }
    }
    g.sys_families.insert(script, fam);
    fam
}

unsafe fn font_for(g: &mut Globals, face: Face, px: f32, text: &str) -> *mut GpFont {
    let px_key = (px * 100.0).round() as i32;
    let script = script_of(text);
    let key = (face.idx(), script, px_key);
    if let Some(f) = g.font_cache.get(&key) {
        return *f;
    }
    let mut font: *mut GpFont = null_mut();
    if script == 0 {
        let fam = g.families[face.idx() as usize];
        if !fam.is_null() {
            GdipCreateFont(fam, px, 0, UnitPixel, &mut font);
        }
    }
    if font.is_null() {
        let fam = system_family(g, if script == 0 { 7 } else { script }, face.is_mono());
        if !fam.is_null() {
            let style = if face.is_bold() { FontStyleBold } else { 0 };
            let size = if face.is_mono() { px * 0.94 } else { px };
            GdipCreateFont(fam, size, style, UnitPixel, &mut font);
        }
    }
    g.font_cache.insert(key, font);
    font
}

// ---------------------------------------------------------------------------
// Colour helpers
// ---------------------------------------------------------------------------

#[inline]
pub fn rgb(rgb: u32, alpha: f32) -> u32 {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    (a << 24) | (rgb & 0x00FF_FFFF)
}

#[inline]
pub fn white(alpha: f32) -> u32 {
    rgb(0xFFFFFF, alpha)
}

#[inline]
pub fn black(alpha: f32) -> u32 {
    rgb(0x000000, alpha)
}

/// Creates a GDI+ bitmap that borrows BGRA pixels. The caller must keep the
/// buffer alive for as long as the bitmap exists and free it with `free_bitmap`.
pub fn make_bgra_bitmap(w: u32, h: u32, bgra: &[u8]) -> *mut c_void {
    if w == 0 || h == 0 || bgra.len() < (w * h * 4) as usize {
        return null_mut();
    }
    let mut bmp: *mut GpBitmap = null_mut();
    unsafe {
        if GdipCreateBitmapFromScan0(
            w as i32,
            h as i32,
            (w * 4) as i32,
            ARGB32,
            bgra.as_ptr(),
            &mut bmp,
        ) != 0
        {
            return null_mut();
        }
    }
    bmp as *mut c_void
}

/// Frees a bitmap made by `make_bgra_bitmap`.
pub fn free_bitmap(bmp: *mut c_void) {
    if !bmp.is_null() {
        unsafe {
            GdipDisposeImage(bmp as *mut GpImage);
        }
    }
}

/// Drops the text-measure caches. Fonts, brushes, pens and the tiny vector
/// icon paths stay so the next show is still fast. Called when the window
/// hides to keep idle memory low.
pub fn release_caches() {
    GLOBALS.with(|cell| {
        if let std::result::Result::Ok(mut b) = cell.try_borrow_mut() {
            if let Some(gl) = b.as_mut() {
                gl.measure_cache.clear();
                gl.typo_cache.clear();
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Gfx
// ---------------------------------------------------------------------------

pub struct Gfx {
    g: *mut GpGraphics,
}

impl Drop for Gfx {
    fn drop(&mut self) {
        unsafe {
            if !self.g.is_null() {
                GdipDeleteGraphics(self.g);
            }
        }
    }
}

impl Gfx {
    /// Creates a context that draws into caller-owned 32 bpp premultiplied
    /// BGRA pixels (for `UpdateLayeredWindow`). Pair with `free_bitmap`.
    pub fn new_layer(pixels: *mut c_void, w: i32, h: i32) -> Option<(Gfx, *mut c_void)> {
        if pixels.is_null() || w <= 0 || h <= 0 {
            return None;
        }
        with_globals(|_| {});
        unsafe {
            let mut bmp: *mut GpBitmap = null_mut();
            if GdipCreateBitmapFromScan0(w, h, w * 4, PARGB32, pixels as *const u8, &mut bmp) != 0
                || bmp.is_null()
            {
                return None;
            }
            let mut gp: *mut GpGraphics = null_mut();
            if GdipGetImageGraphicsContext(bmp as *mut GpImage, &mut gp) != 0 || gp.is_null() {
                GdipDisposeImage(bmp as *mut GpImage);
                return None;
            }
            GdipSetSmoothingMode(gp, SmoothingModeAntiAlias);
            GdipSetTextRenderingHint(gp, TextRenderingHintAntiAliasGridFit);
            GdipSetInterpolationMode(gp, InterpolationModeHighQualityBilinear);
            GdipSetPixelOffsetMode(gp, PixelOffsetModeHighQuality);
            Some((Gfx { g: gp }, bmp as *mut c_void))
        }
    }

    pub fn clear(&self, color: u32) {
        if !self.g.is_null() {
            unsafe {
                GdipGraphicsClear(self.g, color);
            }
        }
    }

    /// True: unhinted text (used only for the search bar, where measured
    /// prefix widths must equal the drawn glyph advances). False: the fast
    /// hinted GridFit mode used everywhere else.
    pub fn set_text_aa(&self, on: bool) {
        if !self.g.is_null() {
            unsafe {
                GdipSetTextRenderingHint(
                    self.g,
                    if on { TextRenderingHintAntiAlias } else { TextRenderingHintAntiAliasGridFit },
                );
            }
        }
    }

    fn save(&self) -> u32 {
        let mut st: u32 = 0;
        unsafe {
            GdipSaveGraphics(self.g, &mut st);
        }
        st
    }
    fn restore(&self, st: u32) {
        unsafe {
            GdipRestoreGraphics(self.g, st);
        }
    }

    pub fn clip_rect(&self, x: f32, y: f32, w: f32, h: f32) {
        if !self.g.is_null() {
            unsafe {
                GdipSetClipRect(self.g, x, y, w, h, CombineModeIntersect);
            }
        }
    }

    /// Intersects the current clip with a rounded rectangle.
    pub fn clip_corners(&self, x: f32, y: f32, w: f32, h: f32, tl: f32, tr: f32, br: f32, bl: f32) {
        if self.g.is_null() {
            return;
        }
        unsafe {
            let p = self.make_round_path(x, y, w, h, tl, tr, br, bl);
            if !p.is_null() {
                GdipSetClipPath(self.g, p, CombineModeIntersect);
                GdipDeletePath(p);
            }
        }
    }

    // ---- shapes -------------------------------------------------------------

    pub fn fill_rect(&self, x: f32, y: f32, w: f32, h: f32, color: u32) {
        if self.g.is_null() || w <= 0.0 || h <= 0.0 {
            return;
        }
        let b = solid_brush(color);
        if !b.is_null() {
            unsafe {
                GdipFillRectangle(self.g, b as *mut GpBrush, x, y, w, h);
            }
        }
    }

    fn make_round_path(&self, x: f32, y: f32, w: f32, h: f32, tl: f32, tr: f32, br: f32, bl: f32) -> *mut GpPath {
        unsafe {
            let mut p: *mut GpPath = null_mut();
            if GdipCreatePath(FillModeAlternate, &mut p) != 0 || p.is_null() {
                return null_mut();
            }
            let r = |v: f32, lim: f32| v.max(0.0).min(lim);
            let tl = r(tl, w / 2.0).min(h / 2.0);
            let tr = r(tr, w / 2.0).min(h / 2.0);
            let br = r(br, w / 2.0).min(h / 2.0);
            let bl = r(bl, w / 2.0).min(h / 2.0);
            // top edge
            GdipAddPathLine(p, x + tl, y, x + w - tr, y);
            if tr > 0.0 {
                GdipAddPathArc(p, x + w - 2.0 * tr, y, 2.0 * tr, 2.0 * tr, 270.0, 90.0);
            }
            // right edge
            GdipAddPathLine(p, x + w, y + tr, x + w, y + h - br);
            if br > 0.0 {
                GdipAddPathArc(p, x + w - 2.0 * br, y + h - 2.0 * br, 2.0 * br, 2.0 * br, 0.0, 90.0);
            }
            // bottom edge
            GdipAddPathLine(p, x + w - br, y + h, x + bl, y + h);
            if bl > 0.0 {
                GdipAddPathArc(p, x, y + h - 2.0 * bl, 2.0 * bl, 2.0 * bl, 90.0, 90.0);
            }
            // left edge
            GdipAddPathLine(p, x, y + h - bl, x, y + tl);
            if tl > 0.0 {
                GdipAddPathArc(p, x, y, 2.0 * tl, 2.0 * tl, 180.0, 90.0);
            }
            p
        }
    }

    pub fn fill_round(&self, x: f32, y: f32, w: f32, h: f32, r: f32, color: u32) {
        self.fill_corners(x, y, w, h, r, r, r, r, color);
    }

    pub fn fill_corners(&self, x: f32, y: f32, w: f32, h: f32, tl: f32, tr: f32, br: f32, bl: f32, color: u32) {
        if self.g.is_null() || w <= 0.0 || h <= 0.0 {
            return;
        }
        unsafe {
            let p = self.make_round_path(x, y, w, h, tl, tr, br, bl);
            if p.is_null() {
                return;
            }
            let b = solid_brush(color);
            if !b.is_null() {
                GdipFillPath(self.g, b as *mut GpBrush, p);
            }
            GdipDeletePath(p);
        }
    }

    pub fn stroke_round(&self, x: f32, y: f32, w: f32, h: f32, r: f32, color: u32, width: f32) {
        if self.g.is_null() || w <= 0.0 || h <= 0.0 {
            return;
        }
        unsafe {
            let inset = width / 2.0;
            let p = self.make_round_path(x + inset, y + inset, w - width, h - width, r, r, r, r);
            if p.is_null() {
                return;
            }
            let pen = solid_pen(color, width);
            if !pen.is_null() {
                GdipDrawPath(self.g, pen, p);
            }
            GdipDeletePath(p);
        }
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, r: f32, color: u32) {
        if self.g.is_null() {
            return;
        }
        let b = solid_brush(color);
        if !b.is_null() {
            unsafe {
                GdipFillEllipse(self.g, b as *mut GpBrush, cx - r, cy - r, r * 2.0, r * 2.0);
            }
        }
    }

    /// Strokes the first `progress` (0..1) of a polyline with round caps.
    /// Used for the animated copy checkmark.
    pub fn stroke_polyline_round(&self, pts: &[(f32, f32)], color: u32, width: f32, progress: f32) {
        if self.g.is_null() || pts.len() < 2 || progress <= 0.0 || width <= 0.0 {
            return;
        }
        let mut total = 0.0f32;
        for w in pts.windows(2) {
            total += ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt();
        }
        if total <= 0.0 {
            return;
        }
        let mut remain = total * progress.clamp(0.0, 1.0);
        let mut out: Vec<(f32, f32)> = Vec::with_capacity(pts.len());
        out.push(pts[0]);
        for w in pts.windows(2) {
            let (x0, y0) = w[0];
            let (x1, y1) = w[1];
            let seg = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
            if remain >= seg {
                out.push((x1, y1));
                remain -= seg;
            } else {
                let t = remain / seg.max(1e-5);
                out.push((x0 + (x1 - x0) * t, y0 + (y1 - y0) * t));
                break;
            }
        }
        unsafe {
            let mut pen: *mut GpPen = null_mut();
            if GdipCreatePen1(color, width, UnitPixel, &mut pen) == 0 {
                GdipSetPenStartCap(pen, LineCapRound);
                GdipSetPenEndCap(pen, LineCapRound);
                GdipSetPenLineJoin(pen, LineJoinRound);
                for w in out.windows(2) {
                    GdipDrawLine(self.g, pen, w[0].0, w[0].1, w[1].0, w[1].1);
                }
                GdipDeletePen(pen);
            }
        }
    }

    /// Vertical linear gradient.
    pub fn gradient_v(&self, x: f32, y: f32, w: f32, h: f32, top: u32, bottom: u32) {
        if self.g.is_null() || w <= 0.0 || h <= 0.0 {
            return;
        }
        unsafe {
            let p1 = PointF { X: x, Y: y };
            let p2 = PointF { X: x, Y: y + h };
            let mut brush: *mut GpLineGradient = null_mut();
            if GdipCreateLineBrush(&p1, &p2, top, bottom, WrapModeTile, &mut brush) == 0 {
                GdipFillRectangle(self.g, brush as *mut GpBrush, x, y, w, h);
                GdipDeleteBrush(brush as *mut GpBrush);
            }
        }
    }

    /// Soft drop shadow behind a rounded rectangle (a few stacked translucent layers).
    pub fn soft_shadow(&self, x: f32, y: f32, w: f32, h: f32, r: f32, spread: f32, alpha: f32) {
        for i in (1..=4).rev() {
            let t = i as f32 / 4.0;
            let e = spread * t;
            self.fill_round(x - e, y - e + 2.0, w + 2.0 * e, h + 2.0 * e, r + e, black(alpha * 0.28 * (1.0 - t * 0.65)));
        }
    }

    // ---- transforms (for the fanned folder stacks) -----------------------

    pub fn save_state(&self) -> u32 {
        self.save()
    }
    pub fn restore_state(&self, st: u32) {
        self.restore(st);
    }
    pub fn translate(&self, dx: f32, dy: f32) {
        unsafe {
            GdipTranslateWorldTransform(self.g, dx, dy, MatrixOrderPrepend);
        }
    }
    pub fn scale_world(&self, sc: f32) {
        unsafe {
            GdipScaleWorldTransform(self.g, sc, sc, MatrixOrderPrepend);
        }
    }
    /// Translation in output pixels, applied after the current world
    /// transform. Used for the panel offset of the DPI-scaled layer.
    pub fn translate_after(&self, dx: f32, dy: f32) {
        unsafe {
            GdipTranslateWorldTransform(self.g, dx, dy, MatrixOrderAppend);
        }
    }

    // ---- bitmaps / icons -----------------------------------------------------

    /// Switches between fast bilinear filtering (for scaled thumbnails and
    /// images) and the high-quality mode used for everything else.
    fn fast_image_mode(&self, on: bool) {
        if self.g.is_null() {
            return;
        }
        unsafe {
            GdipSetInterpolationMode(
                self.g,
                if on { InterpolationModeBilinear } else { InterpolationModeHighQualityBilinear },
            );
        }
    }

    /// Draws a bitmap that is owned by the globals cache (no copy, no dispose).
    fn draw_bitmap(&self, bmp: *mut GpBitmap, iw: u32, ih: u32, x: f32, y: f32, dw: f32, dh: f32) {
        if self.g.is_null() || bmp.is_null() || dw <= 0.0 || dh <= 0.0 {
            return;
        }
        self.fast_image_mode(true);
        unsafe {
            GdipDrawImageRectRect(
                self.g,
                bmp as *mut GpImage,
                x,
                y,
                dw,
                dh,
                0.0,
                0.0,
                iw as f32,
                ih as f32,
                UnitPixel,
                std::ptr::null(),
                0,
                null_mut(),
            );
        }
        self.fast_image_mode(false);
    }

    /// Draws a BGRA bitmap owned by a thumbnail, clipped to a rounded rect
    /// and cropped to cover the rect (no distortion).
    pub fn draw_bitmap_cover_round(&self, bmp: *mut c_void, w: u32, h: u32, x: f32, y: f32, dw: f32, dh: f32, r: f32) {
        if self.g.is_null() || bmp.is_null() || w == 0 || h == 0 || dw <= 0.0 || dh <= 0.0 {
            return;
        }
        self.fast_image_mode(true);
        unsafe {
            let st = self.save();
            let p = self.make_round_path(x, y, dw, dh, r, r, r, r);
            if !p.is_null() {
                GdipSetClipPath(self.g, p, CombineModeIntersect);
                GdipDeletePath(p);
                let src_aspect = w as f32 / h as f32;
                let dst_aspect = dw / dh;
                let (sx, sy, sw, sh) = if src_aspect > dst_aspect {
                    let cw = h as f32 * dst_aspect;
                    ((w as f32 - cw) / 2.0, 0.0, cw, h as f32)
                } else {
                    let ch = w as f32 / dst_aspect;
                    (0.0, (h as f32 - ch) / 2.0, w as f32, ch)
                };
                GdipDrawImageRectRect(
                    self.g,
                    bmp as *mut GpImage,
                    x,
                    y,
                    dw,
                    dh,
                    sx,
                    sy,
                    sw,
                    sh,
                    UnitPixel,
                    std::ptr::null(),
                    0,
                    null_mut(),
                );
            }
            self.restore(st);
        }
        self.fast_image_mode(false);
    }

    /// Draws an externally owned bitmap (a shell icon or a row thumbnail)
    /// scaled into a box. The bitmap must stay alive during the call.
    pub fn draw_sys_icon(&self, bmp: *mut c_void, iw: u32, ih: u32, x: f32, y: f32, dw: f32, dh: f32) {
        self.draw_bitmap(bmp as *mut GpBitmap, iw, ih, x, y, dw, dh);
    }

    /// Draws a BGRA bitmap owned by a thumbnail, clipped to a rounded rect.
    pub fn draw_bitmap_round(&self, bmp: *mut c_void, w: u32, h: u32, x: f32, y: f32, dw: f32, dh: f32, r: f32) {
        if self.g.is_null() || bmp.is_null() || dw <= 0.0 || dh <= 0.0 {
            return;
        }
        self.fast_image_mode(true);
        unsafe {
            let st = self.save();
            let p = self.make_round_path(x, y, dw, dh, r, r, r, r);
            if !p.is_null() {
                GdipSetClipPath(self.g, p, CombineModeIntersect);
                GdipDeletePath(p);
                GdipDrawImageRectRect(
                    self.g,
                    bmp as *mut GpImage,
                    x,
                    y,
                    dw,
                    dh,
                    0.0,
                    0.0,
                    w as f32,
                    h as f32,
                    UnitPixel,
                    std::ptr::null(),
                    0,
                    null_mut(),
                );
            }
            self.restore(st);
        }
        self.fast_image_mode(false);
    }

    /// Draws one of the embedded SVG icons tinted with `color_rgb`, inside a
    /// `size` x `size` box at `(x, y)`.
    pub fn draw_icon(&self, name: &str, x: f32, y: f32, size: f32, color_rgb: u32, alpha: f32) {
        self.draw_icon_rot(name, x, y, size, color_rgb, alpha, 0.0);
    }

    /// Like `draw_icon`, but rotated clockwise by `degrees` around the icon
    /// centre. The down caret is reused as the up and left caret this way.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_icon_rot(
        &self,
        name: &str,
        x: f32,
        y: f32,
        size: f32,
        color_rgb: u32,
        alpha: f32,
        degrees: f32,
    ) {
        if self.g.is_null() || size <= 0.0 || alpha <= 0.0 {
            return;
        }
        // The calculator is drawn from filled GDI+ shapes only (rounded
        // bars for the body and display frame, six key dots). Filled shapes
        // are known to show on every theme and size.
        if name == "calculator" {
            self.draw_calc_glyph(x, y, size, color_rgb, alpha);
            return;
        }
        let Some(path) = icon_path(name) else { return };
        let brush = solid_brush(rgb(color_rgb, alpha));
        if brush.is_null() {
            return;
        }
        unsafe {
            let st = self.save();
            let s = size / 256.0;
            // Prepend: each call goes on the left of the world transform, so
            // the last call is applied first. The icon is rotated around its
            // centre (128,128), scaled and then moved to logical `(x, y)`.
            GdipTranslateWorldTransform(self.g, x, y, MatrixOrderPrepend);
            GdipScaleWorldTransform(self.g, s, s, MatrixOrderPrepend);
            if degrees.abs() > 0.01 {
                GdipTranslateWorldTransform(self.g, 128.0, 128.0, MatrixOrderPrepend);
                GdipRotateWorldTransform(self.g, degrees, MatrixOrderPrepend);
                GdipTranslateWorldTransform(self.g, -128.0, -128.0, MatrixOrderPrepend);
            }
            GdipFillPath(self.g, brush as *mut GpBrush, path);
            self.restore(st);
        }
    }

    /// Vector calculator icon in a `size` box: rounded body outline, display
    /// frame and two rows of three key dots (same shape as calculator.svg).
    /// Only filled shapes are used (rounded bars and circles): no strokes and
    /// no path with holes, so it shows at every size.
    pub fn draw_calc_glyph(&self, x: f32, y: f32, size: f32, color_rgb: u32, alpha: f32) {
        let u = size / 256.0;
        let c = rgb(color_rgb, alpha);
        let bar = |x0: f32, y0: f32, w: f32, h: f32, r: f32| {
            self.fill_round(x + x0 * u, y + y0 * u, w * u, h * u, r * u, c);
        };
        // Body outline: 40..216 x 24..232, 16 units thick.
        bar(40.0, 24.0, 176.0, 16.0, 8.0);
        bar(40.0, 216.0, 176.0, 16.0, 8.0);
        bar(40.0, 24.0, 16.0, 208.0, 8.0);
        bar(200.0, 24.0, 16.0, 208.0, 8.0);
        // Display frame: 72..184 x 56..120, 16 units thick.
        bar(72.0, 56.0, 112.0, 16.0, 8.0);
        bar(72.0, 104.0, 112.0, 16.0, 8.0);
        bar(72.0, 56.0, 16.0, 64.0, 8.0);
        bar(168.0, 56.0, 16.0, 64.0, 8.0);
        // Six round keys.
        for ky in [148.0f32, 188.0] {
            for kx in [88.0f32, 128.0, 168.0] {
                self.fill_circle(x + kx * u, y + ky * u, 12.0 * u, c);
            }
        }
    }

    // ---- text ----------------------------------------------------------------

    fn fmt_for(&self, align: u8) -> *mut GpStringFormat {
        with_globals(|g| match align {
            C => g.fmt_c,
            F => g.fmt_r,
            _ => g.fmt_l,
        })
    }

    /// Width of a single line of text in logical pixels.
    pub fn measure(&self, text: &str, face: Face, px: f32) -> f32 {
        if self.g.is_null() || text.is_empty() {
            return 0.0;
        }
        let bucket = (face.idx(), (px * 100.0).round() as i32);
        if let Some(w) = with_globals(|g| g.measure_cache.get(&bucket).and_then(|m| m.get(text)).copied()) {
            return w;
        }
        let w16 = wide(text);
        let width = unsafe {
            let font = with_globals(|g| font_for(g, face, px, text));
            if font.is_null() {
                return 0.0;
            }
            let rect = RectF { X: 0.0, Y: 0.0, Width: 100000.0, Height: 100000.0 };
            let mut bounds: RectF = std::mem::zeroed();
            let fmt = self.fmt_for(R);
            if GdipMeasureString(self.g, w16.as_ptr(), w16.len() as i32, font, &rect, fmt, &mut bounds, null_mut(), null_mut()) == 0 {
                (bounds.Width + 0.4).ceil()
            } else {
                0.0
            }
        };
        with_globals(|g| {
            if g.measure_cache.len() > 64 {
                g.measure_cache.clear();
            }
            let m = g.measure_cache.entry(bucket).or_default();
            if m.len() > 800 {
                m.clear();
            }
            m.insert(text.to_string(), width);
        });
        width
    }

    /// Draws one line of text inside the box. `valign`: 0 top, 1 middle, 2 bottom.
    pub fn text(
        &self,
        text: &str,
        face: Face,
        px: f32,
        color: u32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        align: u8,
        valign: u8,
        ellipsis: bool,
    ) {
        if self.g.is_null() || text.is_empty() || w <= 0.0 {
            return;
        }
        let w16 = wide(text);
        let fmt = text_format(align, valign, ellipsis);
        if fmt.is_null() {
            return;
        }
        let brush = solid_brush(color);
        if brush.is_null() {
            return;
        }
        unsafe {
            let font = with_globals(|g| font_for(g, face, px, text));
            if font.is_null() {
                return;
            }
            let rect = RectF { X: x, Y: y, Width: w, Height: h };
            GdipDrawString(self.g, w16.as_ptr(), w16.len() as i32, font, &rect, fmt, brush as *const GpBrush);
        }
    }

    /// Advance width of one line using the typographic string format (no
    /// layout padding). Used for search caret geometry.
    pub fn typo_width(&self, text: &str, face: Face, px: f32) -> f32 {
        if self.g.is_null() || text.is_empty() {
            return 0.0;
        }
        let bucket = (face.idx(), (px * 100.0).round() as i32);
        if let Some(w) = with_globals(|g| g.typo_cache.get(&bucket).and_then(|m| m.get(text)).copied()) {
            return w;
        }
        let w16 = wide(text);
        let width = unsafe {
            let font = with_globals(|g| font_for(g, face, px, text));
            let fmt = with_globals(|g| g.fmt_typo_l);
            if font.is_null() || fmt.is_null() {
                return 0.0;
            }
            let rect = RectF { X: 0.0, Y: 0.0, Width: 100000.0, Height: 100000.0 };
            let mut bounds: RectF = std::mem::zeroed();
            if GdipMeasureString(self.g, w16.as_ptr(), w16.len() as i32, font, &rect, fmt, &mut bounds, null_mut(), null_mut()) == 0 {
                bounds.Width.max(0.0)
            } else {
                0.0
            }
        };
        with_globals(|g| {
            if g.typo_cache.len() > 64 {
                g.typo_cache.clear();
            }
            let m = g.typo_cache.entry(bucket).or_default();
            if m.len() > 800 {
                m.clear();
            }
            m.insert(text.to_string(), width);
        });
        width
    }

    /// Cell ascent and descent in pixels for `text` in the given face and
    /// size. The font family is looked up directly (the same family and
    /// style that `font_for` picks) and is never freed: the family behind a
    /// font belongs to that font, and the embedded families are shared by
    /// every size.
    fn font_vmetrics(&self, text: &str, face: Face, px: f32) -> (f32, f32) {
        let fallback = (px * 0.8, px * 0.22);
        if self.g.is_null() || px <= 0.0 {
            return fallback;
        }
        let script = script_of(text);
        let (fam, style) = with_globals(|g| {
            if script == 0 {
                let f = g.families[face.idx() as usize];
                if !f.is_null() {
                    return (f as usize, 0i32);
                }
            }
            let sc = if script == 0 { 7 } else { script };
            let f = unsafe { system_family(g, sc, face.is_mono()) };
            let st = if face.is_bold() { FontStyleBold } else { 0 };
            (f as usize, st)
        });
        if fam == 0 {
            return fallback;
        }
        let key = (fam, style);
        if let Some(r) = with_globals(|g| g.ascent_cache.get(&key).copied()) {
            return (px * r.0, px * r.1);
        }
        let ratio = unsafe {
            let mut em: u16 = 0;
            let mut asc: u16 = 0;
            let mut desc: u16 = 0;
            let ok_em = GdipGetEmHeight(fam as *mut GpFontFamily, style, &mut em) == 0;
            let ok_asc = ok_em && GdipGetCellAscent(fam as *mut GpFontFamily, style, &mut asc) == 0;
            let ok_desc = ok_em && GdipGetCellDescent(fam as *mut GpFontFamily, style, &mut desc) == 0;
            if ok_em && ok_asc && ok_desc && em > 0 && asc > 0 && desc > 0 {
                (asc as f32 / em as f32, desc as f32 / em as f32)
            } else {
                (0.8, 0.22)
            }
        };
        with_globals(|g| {
            if g.ascent_cache.len() > 96 {
                g.ascent_cache.clear();
            }
            g.ascent_cache.insert(key, ratio);
        });
        (px * ratio.0, px * ratio.1)
    }

    /// Distance from the top of a single-line text box to the baseline for
    /// `text` in the given face and size (used by the math layout).
    pub fn text_ascent(&self, text: &str, face: Face, px: f32) -> f32 {
        self.font_vmetrics(text, face, px).0
    }

    /// Draws one line so that its baseline sits at `baseline_y`. The layout
    /// rect is as tall as the font's own line height, so the glyph sits on
    /// the baseline whichever line alignment GDI+ applies to the format.
    #[allow(clippy::too_many_arguments)]
    pub fn text_at_baseline(
        &self,
        text: &str,
        face: Face,
        px: f32,
        color: u32,
        x: f32,
        baseline_y: f32,
        w: f32,
    ) -> bool {
        if self.g.is_null() || text.is_empty() || w <= 0.0 {
            return false;
        }
        let (asc, desc) = self.font_vmetrics(text, face, px);
        let w16 = wide(text);
        let fmt = with_globals(|g| g.fmt_typo_l);
        if fmt.is_null() {
            return false;
        }
        let brush = solid_brush(color);
        if brush.is_null() {
            return false;
        }
        unsafe {
            let font = with_globals(|g| font_for(g, face, px, text));
            if font.is_null() {
                return false;
            }
            let mut lh: f32 = 0.0;
            let got = GdipGetFontHeight(font, self.g, &mut lh) == 0 && lh > 0.0;
            let h = if got { lh } else { asc + desc };
            let rect = RectF { X: x, Y: baseline_y - asc, Width: w, Height: h };
            GdipDrawString(self.g, w16.as_ptr(), w16.len() as i32, font, &rect, fmt, brush as *const GpBrush);
        }
        true
    }

    /// Draws one line with the typographic format, left aligned at `x`. No
    /// horizontal padding is added, so glyphs start exactly at `x`.
    #[allow(clippy::too_many_arguments)]
    pub fn text_typo(
        &self,
        text: &str,
        face: Face,
        px: f32,
        color: u32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        valign: u8,
    ) {
        if self.g.is_null() || text.is_empty() || w <= 0.0 {
            return;
        }
        let w16 = wide(text);
        let fmt = with_globals(|g| if valign == 1 { g.fmt_typo_c } else { g.fmt_typo_l });
        if fmt.is_null() {
            return;
        }
        let brush = solid_brush(color);
        if brush.is_null() {
            return;
        }
        unsafe {
            let font = with_globals(|g| font_for(g, face, px, text));
            if font.is_null() {
                return;
            }
            let rect = RectF { X: x, Y: y, Width: w, Height: h };
            GdipDrawString(self.g, w16.as_ptr(), w16.len() as i32, font, &rect, fmt, brush as *const GpBrush);
        }
    }

    /// Breaks text into lines that fit `max_w`; appends an ellipsis when the
    /// text needs more than `max_lines` lines.
    pub fn wrap(&self, text: &str, face: Face, px: f32, max_w: f32, max_lines: usize) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        if max_w <= 1.0 {
            return lines;
        }
        let max_lines = max_lines.max(1);
        let mut overflow = false;
        'outer: for para in text.split('\n') {
            let words: Vec<&str> = para.split(' ').filter(|w| !w.is_empty()).collect();
            if words.is_empty() {
                if lines.len() < max_lines {
                    lines.push(String::new());
                } else {
                    overflow = true;
                    break;
                }
                continue;
            }
            let mut cur = String::new();
            for word in words {
                let candidate = if cur.is_empty() { word.to_string() } else { format!("{} {}", cur, word) };
                if self.measure(&candidate, face, px) <= max_w {
                    cur = candidate;
                    continue;
                }
                if !cur.is_empty() {
                    lines.push(std::mem::take(&mut cur));
                    if lines.len() >= max_lines {
                        overflow = true;
                        break 'outer;
                    }
                }
                // Word alone too wide: hard-break by characters.
                if self.measure(word, face, px) > max_w {
                    let mut piece = String::new();
                    for ch in word.chars() {
                        let test = format!("{}{}", piece, ch);
                        if self.measure(&test, face, px) > max_w && !piece.is_empty() {
                            lines.push(std::mem::take(&mut piece));
                            if lines.len() >= max_lines {
                                overflow = true;
                                break 'outer;
                            }
                        }
                        piece.push(ch);
                    }
                    cur = piece;
                } else {
                    cur = word.to_string();
                }
            }
            if !cur.is_empty() {
                if lines.len() < max_lines {
                    lines.push(cur);
                } else {
                    overflow = true;
                    break;
                }
            } else if lines.len() >= max_lines {
                overflow = true;
                break;
            }
        }
        if overflow {
            lines.truncate(max_lines);
            if let Some(last) = lines.last_mut() {
                let mut base = std::mem::take(last);
                loop {
                    let test = format!("{}…", base.trim_end());
                    if self.measure(&test, face, px) <= max_w || base.is_empty() {
                        *last = test;
                        break;
                    }
                    if let Some(pos) = base.rfind(' ') {
                        base.truncate(pos);
                    } else {
                        base.pop();
                    }
                }
            }
        }
        lines
    }
}
