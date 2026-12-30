//! Software renderer for 2D curves (`y = f(x)`), 3D surfaces (`z = f(x, y)`),
//! 2D implicit curves (`lhs = rhs`) and 3D implicit surfaces. Pure Rust so it
//! is unit tested on any OS; the UI turns the pixels into a GDI+ bitmap for
//! the result list and the preview pane.
//!
//! Everything is drawn at twice the output size and then averaged down, which
//! gives clean anti-aliased curves and surface edges.
//!
//! 2D views pick a readable vertical window (very large values are clipped
//! instead of flattening the curve) and break the line at asymptotes. 2D
//! implicit graphs fit their view to the curve: closed curves get a centred,
//! equal-scale view, unbounded curves use the full plot width with one scale
//! per axis. 3D graphs use an orbit camera (`Camera3d`): the scene is shaded,
//! drawn over a floor grid and can be turned around the x/y axes. Axis
//! letters and numeric tick labels are returned as `GraphLabel` values, which
//! the UI draws over the bitmap.

use crate::mathexpr::Expr;

#[derive(Debug, Clone, Copy)]
pub struct GraphColors {
    pub bg: [u8; 3],
    pub grid: [u8; 3],
    pub axis: [u8; 3],
    pub curve: [u8; 3],
    /// The x, y and z axes of 3D graphs and the axis letters of 2D graphs.
    pub axis_x: [u8; 3],
    pub axis_y: [u8; 3],
    pub axis_z: [u8; 3],
}

/// Orbit camera of a 3D graph: `yaw` turns around the vertical z axis
/// (radians), `pitch` is the height of the camera above the x/y plane
/// (radians, 0 = side view, pi/2 = top view).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera3d {
    pub yaw: f32,
    pub pitch: f32,
}

impl Default for Camera3d {
    fn default() -> Self {
        Self { yaw: 0.68, pitch: 0.34 }
    }
}

impl Camera3d {
    /// Keeps the camera inside the allowed range: yaw wraps around the
    /// vertical axis, pitch stays between a low side view and a near top view.
    pub fn clamped(self) -> Self {
        let tau = std::f32::consts::TAU;
        let mut yaw = self.yaw.rem_euclid(tau);
        if yaw > std::f32::consts::PI {
            yaw -= tau;
        }
        let pitch = self.pitch.clamp(0.08, 1.45);
        Self { yaw, pitch }
    }
}

/// An axis letter or a numeric tick label drawn over the graph bitmap by the
/// UI. Positions are the label centre in output pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelKind {
    Axis,
    Tick,
}

#[derive(Debug, Clone)]
pub struct GraphLabel {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub color: [u8; 3],
    pub kind: LabelKind,
}

pub struct GraphImageData {
    pub w: u32,
    pub h: u32,
    /// BGRA bytes, 4 per pixel, alpha 255 (straight alpha).
    pub bgra: Vec<u8>,
    /// Background colour of the drawing (for tick label backdrops).
    pub bg: [u8; 3],
    /// Axis letters (x, y, z) and numeric tick labels.
    pub labels: Vec<GraphLabel>,
    /// Visible ranges of the axes (used by the preview info).
    pub x_range: Option<(f64, f64)>,
    pub y_range: Option<(f64, f64)>,
    pub z_range: Option<(f64, f64)>,
    /// Bounding box of the drawn curve or surface.
    pub x_extent: Option<(f64, f64)>,
    pub y_extent: Option<(f64, f64)>,
    pub z_extent: Option<(f64, f64)>,
}

const SS: usize = 2;

/// 2D plot padding in output pixels: room for the y tick numbers on the
/// left and the x tick numbers below the plot.
const PAD_L: f32 = 34.0;
const PAD_R: f32 = 12.0;
const PAD_T: f32 = 12.0;
const PAD_B: f32 = 20.0;

struct Canvas {
    w: usize,
    h: usize,
    px: Vec<[u8; 3]>,
}

impl Canvas {
    fn new(w: usize, h: usize, bg: [u8; 3]) -> Self {
        Self { w, h, px: vec![bg; w * h] }
    }

    #[inline]
    fn set(&mut self, x: i32, y: i32, c: [u8; 3]) {
        if x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h {
            self.px[y as usize * self.w + x as usize] = c;
        }
    }

    fn dot(&mut self, x: i32, y: i32, c: [u8; 3], thick: i32) {
        if thick <= 1 {
            self.set(x, y, c);
        } else {
            let o = thick / 2;
            for dy in 0..thick {
                for dx in 0..thick {
                    self.set(x + dx - o, y + dy - o, c);
                }
            }
        }
    }

    fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, c: [u8; 3], thick: i32) {
        if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
            return;
        }
        let dx = x1 - x0;
        let dy = y1 - y0;
        let steps = dx.abs().max(dy.abs()).ceil();
        if !steps.is_finite() || steps > 20_000.0 {
            return;
        }
        let steps = steps as i32;
        if steps <= 0 {
            self.dot(x0.round() as i32, y0.round() as i32, c, thick);
            return;
        }
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let x = (x0 + dx * t).round() as i32;
            let y = (y0 + dy * t).round() as i32;
            self.dot(x, y, c, thick);
        }
    }

    /// Draws the part of a line inside `clip` (left, top, right, bottom).
    /// Keeps curves out of the label margins around the plot.
    #[allow(clippy::too_many_arguments)]
    fn line_clipped(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        clip: (f32, f32, f32, f32),
        c: [u8; 3],
        thick: i32,
    ) {
        if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
            return;
        }
        let (cx0, cy0, cx1, cy1) = clip;
        let dx = x1 - x0;
        let dy = y1 - y0;
        let mut t0 = 0.0f32;
        let mut t1 = 1.0f32;
        let p = [-dx, dx, -dy, dy];
        let q = [x0 - cx0, cx1 - x0, y0 - cy0, cy1 - y0];
        for i in 0..4 {
            if p[i].abs() < 1e-9 {
                if q[i] < 0.0 {
                    return;
                }
            } else {
                let t = q[i] / p[i];
                if p[i] < 0.0 {
                    if t > t1 {
                        return;
                    }
                    if t > t0 {
                        t0 = t;
                    }
                } else {
                    if t < t0 {
                        return;
                    }
                    if t < t1 {
                        t1 = t;
                    }
                }
            }
        }
        self.line(x0 + dx * t0, y0 + dy * t0, x0 + dx * t1, y0 + dy * t1, c, thick);
    }

    fn rect_v(&mut self, x: f32, y0: f32, y1: f32, c: [u8; 3], thick: i32) {
        self.line(x, y0, x, y1, c, thick);
    }

    fn rect_h(&mut self, x0: f32, x1: f32, y: f32, c: [u8; 3], thick: i32) {
        self.line(x0, y, x1, y, c, thick);
    }

    fn fill_tri(&mut self, p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), c: [u8; 3]) {
        let edge = |a: (f32, f32), b: (f32, f32), p: (f32, f32)| -> f32 {
            (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)
        };
        let area = edge(p0, p1, p2);
        if !area.is_finite() || area.abs() < 1e-4 {
            return;
        }
        let s = if area > 0.0 { 1.0 } else { -1.0 };
        let min_x = p0.0.min(p1.0).min(p2.0).floor().max(0.0) as i32;
        let max_x = p0.0.max(p1.0).max(p2.0).ceil().min(self.w as f32 - 1.0) as i32;
        let min_y = p0.1.min(p1.1).min(p2.1).floor().max(0.0) as i32;
        let max_y = p0.1.max(p1.1).max(p2.1).ceil().min(self.h as f32 - 1.0) as i32;
        if max_x < min_x || max_y < min_y {
            return;
        }
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let p = (x as f32 + 0.5, y as f32 + 0.5);
                let w0 = edge(p1, p2, p) * s;
                let w1 = edge(p2, p0, p) * s;
                let w2 = edge(p0, p1, p) * s;
                if w0 >= -0.01 && w1 >= -0.01 && w2 >= -0.01 {
                    self.set(x, y, c);
                }
            }
        }
    }

    /// Averages the 2x2 blocks to the output size and returns BGRA pixels.
    fn finish(&self, out_w: u32, out_h: u32, bg: [u8; 3]) -> GraphImageData {
        let ow = out_w as usize;
        let oh = out_h as usize;
        let mut bgra = vec![0u8; ow * oh * 4];
        for y in 0..oh {
            for x in 0..ow {
                let mut sum = [0u32; 3];
                let mut n = 0u32;
                for sy in 0..SS {
                    let yy = y * SS + sy;
                    if yy >= self.h {
                        continue;
                    }
                    for sx in 0..SS {
                        let xx = x * SS + sx;
                        if xx >= self.w {
                            continue;
                        }
                        let p = self.px[yy * self.w + xx];
                        sum[0] += p[0] as u32;
                        sum[1] += p[1] as u32;
                        sum[2] += p[2] as u32;
                        n += 1;
                    }
                }
                let n = n.max(1);
                let o = (y * ow + x) * 4;
                bgra[o] = (sum[2] / n) as u8;
                bgra[o + 1] = (sum[1] / n) as u8;
                bgra[o + 2] = (sum[0] / n) as u8;
                bgra[o + 3] = 255;
            }
        }
        GraphImageData {
            w: out_w,
            h: out_h,
            bgra,
            bg,
            labels: Vec::new(),
            x_range: None,
            y_range: None,
            z_range: None,
            x_extent: None,
            y_extent: None,
            z_extent: None,
        }
    }
}

fn blend(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t).round() as u8,
        (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t).round() as u8,
        (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t).round() as u8,
    ]
}

fn nice_step(raw: f64) -> f64 {
    if !raw.is_finite() || raw <= 0.0 {
        return 1.0;
    }
    let mag = 10f64.powf(raw.log10().floor());
    let norm = raw / mag;
    let m = if norm <= 1.0 {
        1.0
    } else if norm <= 2.0 {
        2.0
    } else if norm <= 5.0 {
        5.0
    } else {
        10.0
    };
    m * mag
}

/// Rounds a view half-size up to a friendly value (1, 1.2, 1.5, 2, 2.5, 3,
/// 4, 5, 6, 8 or 10 times a power of ten).
fn nice_bound(raw: f64) -> f64 {
    if !raw.is_finite() || raw <= 0.0 {
        return 1.0;
    }
    const NICE: [f64; 11] = [1.0, 1.2, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0];
    let mag = 10f64.powf(raw.log10().floor());
    let n = raw / mag;
    for c in NICE {
        if n <= c + 1e-9 {
            return c * mag;
        }
    }
    10.0 * mag
}

fn tick_step(lo: f64, hi: f64, intervals: f64) -> f64 {
    nice_step((hi - lo).abs() / intervals.max(1.0))
}

/// Tick values inside `lo..=hi` that are multiples of `step`. Zero is left
/// out (the axes meet there); with `skip_edges` the two ends are left out too
/// so tick numbers do not crowd the axis letters.
fn tick_values(lo: f64, hi: f64, step: f64, skip_edges: bool) -> Vec<f64> {
    let mut out = Vec::new();
    if !(lo < hi) || !step.is_finite() || step <= 0.0 {
        return out;
    }
    let k0 = (lo / step - 1e-9).ceil() as i64;
    let k1 = (hi / step + 1e-9).floor() as i64;
    if k1 - k0 > 60 {
        return out;
    }
    for k in k0..=k1 {
        let v = k as f64 * step;
        if v.abs() < step * 1e-6 {
            continue;
        }
        if skip_edges && ((v - lo).abs() < step * 1e-6 || (hi - v).abs() < step * 1e-6) {
            continue;
        }
        out.push(v);
    }
    out
}

/// Text of a tick value, with only as many decimals as its step needs.
fn fmt_tick(v: f64, step: f64) -> String {
    let mut v = v;
    if v.abs() < step * 1e-9 {
        v = 0.0;
    }
    let step = if step.is_finite() && step > 0.0 { step } else { 1.0 };
    let mut decimals = 0usize;
    if step < 1.0 {
        for d in 1..=6 {
            let p = 10f64.powi(d as i32);
            if ((step * p) - (step * p).round()).abs() < 1e-6 {
                decimals = d;
                break;
            }
        }
    }
    let mut s = format!("{:.*}", decimals, v);
    if s.contains('.') {
        s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    }
    if s == "-0" {
        s = "0".to_string();
    }
    s
}

fn axis_label(text: &str, x_ss: f32, y_ss: f32, color: [u8; 3]) -> GraphLabel {
    GraphLabel {
        text: text.to_string(),
        x: x_ss / SS as f32,
        y: y_ss / SS as f32,
        color,
        kind: LabelKind::Axis,
    }
}

fn tick_label(text: String, x_ss: f32, y_ss: f32, color: [u8; 3]) -> GraphLabel {
    GraphLabel {
        text,
        x: x_ss / SS as f32,
        y: y_ss / SS as f32,
        color,
        kind: LabelKind::Tick,
    }
}

/// Plot box of a 2D graph in supersampled pixels: left, right, top, bottom.
fn plot_box(cw: usize, ch: usize) -> (f32, f32, f32, f32) {
    let s = SS as f32;
    let cw = cw as f32;
    let ch = ch as f32;
    let lp = (PAD_L * s).min(cw / 4.0);
    let rp = (PAD_R * s).min(cw / 6.0);
    let tp = (PAD_T * s).min(ch / 5.0);
    let bp = (PAD_B * s).min(ch / 4.0);
    (lp, cw - rp, tp, ch - bp)
}

// ---------------------------------------------------------------------------
// 2D curves: y = f(x)
// ---------------------------------------------------------------------------

/// Picks the vertical window of a 2D curve. Huge values (asymptotes, fast
/// growth) are clipped around the curve instead of scaling the whole plot
/// down to a flat line.
fn fit_y_2d(mut lo: f64, mut hi: f64) -> (f64, f64) {
    if !lo.is_finite() || !hi.is_finite() {
        return (-10.0, 10.0);
    }
    if hi - lo < 1e-9 {
        let c = (lo + hi) / 2.0;
        let p = 1.0_f64.max(c.abs() * 0.12);
        return (c - p, c + p);
    }
    const HALF: f64 = 20.0;
    if hi - lo > 2.0 * HALF {
        if lo < 0.0 && hi > 0.0 {
            lo = -HALF;
            hi = HALF;
        } else if lo >= 0.0 {
            hi = lo + 2.0 * HALF;
        } else {
            lo = hi - 2.0 * HALF;
        }
    }
    let span = hi - lo;
    let pad = span * 0.07;
    (lo - pad, hi + pad)
}

/// Renders a 2D curve `y = f(x)` for `x` from -10 to 10. The y axis is scaled
/// to fit the finite values of the curve, with a cap for very large values,
/// and the curve breaks at gaps, infinities and asymptote jumps.
pub fn render_2d(expr: &Expr, out_w: u32, out_h: u32, colors: GraphColors) -> Option<GraphImageData> {
    if out_w < 8 || out_h < 8 {
        return None;
    }
    let cw = out_w as usize * SS;
    let ch = out_h as usize * SS;
    let mut cv = Canvas::new(cw, ch, colors.bg);
    let (x0, x1, y0, y1) = plot_box(cw, ch);
    let plot_w = (x1 - x0).max(1.0);
    let plot_h = (y1 - y0).max(1.0);

    const X_MIN: f64 = -10.0;
    const X_MAX: f64 = 10.0;
    let n = (plot_w as usize * 2).clamp(400, 4000);
    let mut xs: Vec<f64> = Vec::with_capacity(n + 1);
    let mut ys: Vec<f64> = Vec::with_capacity(n + 1);
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    let mut count = 0usize;
    for i in 0..=n {
        let x = X_MIN + (X_MAX - X_MIN) * i as f64 / n as f64;
        let y = expr.eval(x, 0.0);
        xs.push(x);
        if y.is_finite() && y.abs() <= 1e6 {
            ys.push(y);
            lo = lo.min(y);
            hi = hi.max(y);
            count += 1;
        } else {
            ys.push(f64::NAN);
        }
    }
    let data_ext = if count >= 2 { Some((lo, hi)) } else { None };
    let (ymin, ymax) = if count >= 2 { fit_y_2d(lo, hi) } else { (-10.0, 10.0) };
    let y_span = (ymax - ymin).max(1e-12);

    let map_x = |x: f64| x0 + ((x - X_MIN) / (X_MAX - X_MIN)) as f32 * plot_w;
    let map_y = |y: f64| y0 + ((ymax - y) / y_span) as f32 * plot_h;

    // Grid at the tick positions of both axes.
    let xstep = tick_step(X_MIN, X_MAX, 5.0);
    let xticks = tick_values(X_MIN, X_MAX, xstep, false);
    let ystep = tick_step(ymin, ymax, 5.0);
    let yticks = tick_values(ymin, ymax, ystep, false);
    for v in &xticks {
        let gx = map_x(*v);
        if gx > x0 + 1.0 && gx < x1 - 1.0 {
            cv.rect_v(gx, y0, y1, colors.grid, 1);
        }
    }
    for v in &yticks {
        let gy = map_y(*v);
        if gy > y0 + 1.0 && gy < y1 - 1.0 {
            cv.rect_h(x0, x1, gy, colors.grid, 1);
        }
    }
    // Axes.
    let x_axis_visible = ymin <= 0.0 && ymax >= 0.0;
    let ay = map_y(0.0);
    if x_axis_visible {
        cv.rect_h(x0, x1, ay, colors.axis, SS as i32 + 1);
    }
    let ax = map_x(0.0);
    cv.rect_v(ax, y0, y1, colors.axis, SS as i32 + 1);

    // Collect the curve as line pieces, breaking at gaps, infinities and
    // asymptote jumps, then draw glow and main line in two passes so the
    // glow never covers a joint of the main line.
    let clip = (x0 - 2.0, y0 - 2.0, x1 + 2.0, y1 + 2.0);
    let jump = y_span * 0.55;
    let mut segs: Vec<(f32, f32, f32, f32)> = Vec::with_capacity(n);
    let mut prev: Option<(f64, f32, f32)> = None;
    for i in 0..=n {
        let y = ys[i];
        if !y.is_finite() || y.abs() > 1e9 {
            prev = None;
            continue;
        }
        let sx = map_x(xs[i]);
        let sy = map_y(y);
        if !sy.is_finite() {
            prev = None;
            continue;
        }
        if let Some((py, px, psy)) = prev {
            if (y - py).abs() <= jump {
                segs.push((px, psy, sx, sy));
            }
        }
        prev = Some((y, sx, sy));
    }
    let glow = blend(colors.curve, colors.bg, 0.42);
    for &(a, b, c, d) in &segs {
        cv.line_clipped(a, b, c, d, clip, glow, SS as i32 + 5);
    }
    for &(a, b, c, d) in &segs {
        cv.line_clipped(a, b, c, d, clip, colors.curve, SS as i32 + 2);
    }

    let mut out = cv.finish(out_w, out_h, colors.bg);
    // Numeric tick labels: x just below the plot, y along the left strip.
    let xlab_y = (y1 + 11.0 * SS as f32).min(ch as f32 - 8.0 * SS as f32);
    let ylab_x = (x0 - 20.0 * SS as f32).max(12.0 * SS as f32);
    for v in &xticks {
        out.labels.push(tick_label(fmt_tick(*v, xstep), map_x(*v), xlab_y, colors.axis));
    }
    for v in &yticks {
        out.labels.push(tick_label(fmt_tick(*v, ystep), ylab_x, map_y(*v), colors.axis));
    }
    // Axis letters: x at the right end of the x axis (or near the plot bottom
    // when y = 0 is out of view), y at the top of the y axis.
    let xlab = if x_axis_visible { ay - 20.0 } else { y1 - 22.0 };
    out.labels.push(axis_label("x", x1 - 18.0, xlab.max(y0 + 16.0), colors.axis_x));
    out.labels.push(axis_label("y", ax + 20.0, y0 + 20.0, colors.axis_y));
    out.x_range = Some((X_MIN, X_MAX));
    out.y_range = Some((ymin, ymax));
    out.x_extent = Some((X_MIN, X_MAX));
    out.y_extent = data_ext;
    Some(out)
}

// ---------------------------------------------------------------------------
// 3D camera and mesh rendering
// ---------------------------------------------------------------------------

/// Rotation of a normalised cube point into camera coordinates:
/// `(right, up, depth)` where larger depth is closer to the viewer.
struct Rot3 {
    sin_yaw: f64,
    cos_yaw: f64,
    sin_pitch: f64,
    cos_pitch: f64,
}

impl Rot3 {
    fn new(cam: Camera3d) -> Self {
        let cam = cam.clamped();
        let (sy, cy) = cam.yaw.sin_cos();
        let (sp, cp) = cam.pitch.sin_cos();
        Self { sin_yaw: sy as f64, cos_yaw: cy as f64, sin_pitch: sp as f64, cos_pitch: cp as f64 }
    }

    #[inline]
    fn rot(&self, nx: f64, ny: f64, nz: f64) -> (f64, f64, f64) {
        let rx = nx * self.cos_yaw + ny * self.sin_yaw;
        let up = -nx * self.sin_pitch * self.sin_yaw
            + ny * self.sin_pitch * self.cos_yaw
            + nz * self.cos_pitch;
        let depth = nx * self.cos_pitch * self.sin_yaw
            - ny * self.cos_pitch * self.cos_yaw
            + nz * self.sin_pitch;
        (rx, up, depth)
    }
}

/// Maps the normalised cube [-1, 1]^3 of a 3D graph to the image. `stretch`
/// widens the projection a little in wide images so the graph uses the room.
struct View3d {
    rot: Rot3,
    xr: (f64, f64),
    yr: (f64, f64),
    zr: (f64, f64),
    stretch: f64,
    scale: f64,
    ox: f64,
    oy: f64,
}

impl View3d {
    fn new(cw: usize, ch: usize, xr: (f64, f64), yr: (f64, f64), zr: (f64, f64), cam: Camera3d) -> Self {
        let rot = Rot3::new(cam);
        let sy = rot.sin_yaw.abs();
        let cy = rot.cos_yaw.abs();
        let sp = rot.sin_pitch.abs();
        let cp = rot.cos_pitch.abs();
        let base_w = 2.0 * (cy + sy);
        let base_h = 2.0 * (sp * (cy + sy) + cp);
        let pad = (cw.min(ch) as f64) * 0.035;
        let avail_w = (cw as f64 - 2.0 * pad).max(8.0);
        let avail_h = (ch as f64 - 2.0 * pad).max(8.0);
        let base_aspect = (base_w / base_h.max(1e-6)).max(1e-6);
        let stretch = ((avail_w / avail_h) / base_aspect).clamp(1.0, 1.12);
        // Bounds from a slightly larger cube so axis letters stay inside.
        let m = 1.22f64;
        let (mut min_x, mut max_x, mut min_u, mut max_u) =
            (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
        for &nx in &[-m, m] {
            for &ny in &[-m, m] {
                for &nz in &[-m, m] {
                    let (rx, up, _) = rot.rot(nx, ny, nz);
                    min_x = min_x.min(rx * stretch);
                    max_x = max_x.max(rx * stretch);
                    min_u = min_u.min(up);
                    max_u = max_u.max(up);
                }
            }
        }
        let scale = (avail_w / (max_x - min_x).max(1e-9))
            .min(avail_h / (max_u - min_u).max(1e-9));
        let ox = (cw as f64 - (max_x - min_x) * scale) / 2.0 - min_x * scale;
        let oy = (ch as f64 + (max_u - min_u) * scale) / 2.0 + min_u * scale;
        Self { rot, xr, yr, zr, stretch, scale, ox, oy }
    }

    #[inline]
    fn project(&self, nx: f64, ny: f64, nz: f64) -> (f32, f32, f64) {
        let (rx, up, depth) = self.rot.rot(nx, ny, nz);
        (
            (self.ox + rx * self.stretch * self.scale) as f32,
            (self.oy - up * self.scale) as f32,
            depth,
        )
    }

    fn half(r: (f64, f64)) -> f64 {
        let h = (r.1 - r.0) / 2.0;
        if h.abs() < 1e-12 {
            0.0
        } else {
            h
        }
    }

    fn norm_x(&self, x: f64) -> f64 {
        let h = Self::half(self.xr);
        if h == 0.0 {
            0.0
        } else {
            (x - (self.xr.0 + self.xr.1) / 2.0) / h
        }
    }

    fn norm_y(&self, y: f64) -> f64 {
        let h = Self::half(self.yr);
        if h == 0.0 {
            0.0
        } else {
            (y - (self.yr.0 + self.yr.1) / 2.0) / h
        }
    }

    fn norm_z(&self, z: f64) -> f64 {
        let h = Self::half(self.zr);
        if h == 0.0 {
            0.0
        } else {
            (z - (self.zr.0 + self.zr.1) / 2.0) / h
        }
    }

}

/// A 3D surface in normalised cube coordinates `[-1, 1]^3`, with vertex
/// normals in the same space. Normals keep their direction; lighting turns
/// them into camera space when the mesh is drawn.
struct Mesh3d {
    verts: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    quads: Vec<[u32; 4]>,
}

fn norm3(v: [f64; 3]) -> [f64; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if !len.is_finite() || len < 1e-12 {
        [0.0, 0.0, 1.0]
    } else {
        [v[0] / len, v[1] / len, v[2] / len]
    }
}

/// Draws a surface mesh with flat-shaded quads (two-sided lighting plus a
/// small highlight) and a subtle wireframe, sorted far to near.
fn draw_mesh(cv: &mut Canvas, mesh: &Mesh3d, view: &View3d, colors: GraphColors) {
    if mesh.quads.is_empty() {
        return;
    }
    let proj: Vec<(f32, f32, f32)> = mesh
        .verts
        .iter()
        .map(|v| {
            let (x, y, d) = view.project(v[0] as f64, v[1] as f64, v[2] as f64);
            (x, y, d as f32)
        })
        .collect();
    let mut order: Vec<(f32, usize)> = mesh
        .quads
        .iter()
        .enumerate()
        .map(|(qi, q)| {
            let d = (proj[q[0] as usize].2 + proj[q[1] as usize].2 + proj[q[2] as usize].2 + proj[q[3] as usize].2) * 0.25;
            (d, qi)
        })
        .collect();
    order.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

    let light = norm3([-0.38, 0.55, 0.74]);
    let half = norm3([light[0], light[1], light[2] + 1.0]);
    let base = colors.curve;
    let mesh_line = blend(base, colors.bg, 0.45);
    for (_, qi) in order {
        let q = mesh.quads[qi];
        let (i0, i1, i2, i3) = (q[0] as usize, q[1] as usize, q[2] as usize, q[3] as usize);
        let p0 = (proj[i0].0, proj[i0].1);
        let p1 = (proj[i1].0, proj[i1].1);
        let p2 = (proj[i2].0, proj[i2].1);
        let p3 = (proj[i3].0, proj[i3].1);
        let mut n = [0.0f64; 3];
        for &k in &[i0, i1, i2, i3] {
            let v = mesh.normals[k];
            n[0] += v[0] as f64;
            n[1] += v[1] as f64;
            n[2] += v[2] as f64;
        }
        let n = norm3(n);
        let (rx, up, dp) = view.rot.rot(n[0], n[1], n[2]);
        let len = (rx * rx + up * up + dp * dp).sqrt().max(1e-9);
        let ndl = ((rx * light[0] + up * light[1] + dp * light[2]) / len).abs();
        let ndh = ((rx * half[0] + up * half[1] + dp * half[2]) / len).abs();
        let inten = 0.34 + 0.66 * ndl;
        let spec = ndh.powf(28.0) * 0.30;
        let c = [
            (base[0] as f64 * inten + 255.0 * spec).min(255.0) as u8,
            (base[1] as f64 * inten + 255.0 * spec).min(255.0) as u8,
            (base[2] as f64 * inten + 255.0 * spec).min(255.0) as u8,
        ];
        cv.fill_tri(p0, p1, p2, c);
        cv.fill_tri(p0, p2, p3, c);
        cv.line(p0.0, p0.1, p1.0, p1.1, mesh_line, 1);
        cv.line(p1.0, p1.1, p2.0, p2.1, mesh_line, 1);
        cv.line(p2.0, p2.1, p3.0, p3.1, mesh_line, 1);
        cv.line(p3.0, p3.1, p0.0, p0.1, mesh_line, 1);
    }
}

/// Tick values of all three axes of a 3D view.
struct Ticks3 {
    xt: Vec<f64>,
    yt: Vec<f64>,
    zt: Vec<f64>,
    xs: f64,
    ys: f64,
    zs: f64,
}

fn ticks3(view: &View3d) -> Ticks3 {
    let xs = tick_step(view.xr.0, view.xr.1, 4.0);
    let ys = tick_step(view.yr.0, view.yr.1, 4.0);
    let zs = tick_step(view.zr.0, view.zr.1, 4.0);
    Ticks3 {
        xt: tick_values(view.xr.0, view.xr.1, xs, true),
        yt: tick_values(view.yr.0, view.yr.1, ys, true),
        zt: tick_values(view.zr.0, view.zr.1, zs, true),
        xs,
        ys,
        zs,
    }
}

/// Floor grid under the surface: the base of the cube at z = -1, with lines
/// at the x and y tick positions.
fn draw_floor3d(cv: &mut Canvas, view: &View3d, colors: GraphColors, tk: &Ticks3) {
    let (cw, ch) = (cv.w as f32, cv.h as f32);
    let clip = (2.0, 2.0, cw - 2.0, ch - 2.0);
    let seg = |cv: &mut Canvas, a: (f64, f64, f64), b: (f64, f64, f64), c: [u8; 3], thick: i32| {
        let (x0, y0, _) = view.project(a.0, a.1, a.2);
        let (x1, y1, _) = view.project(b.0, b.1, b.2);
        cv.line_clipped(x0, y0, x1, y1, clip, c, thick);
    };
    // Grid lines at every x and y tick.
    for v in &tk.xt {
        let nx = view.norm_x(*v);
        seg(cv, (nx, -1.0, -1.0), (nx, 1.0, -1.0), colors.grid, 1);
    }
    for v in &tk.yt {
        let ny = view.norm_y(*v);
        seg(cv, (-1.0, ny, -1.0), (1.0, ny, -1.0), colors.grid, 1);
    }
    // A few mid lines keep the base readable when there are no ticks.
    for k in [-0.5f64, 0.5] {
        seg(cv, (k, -1.0, -1.0), (k, 1.0, -1.0), colors.grid, 1);
        seg(cv, (-1.0, k, -1.0), (1.0, k, -1.0), colors.grid, 1);
    }
    // Outline of the floor square, slightly stronger than the grid.
    let border = blend(colors.grid, colors.axis, 0.55);
    seg(cv, (-1.0, -1.0, -1.0), (1.0, -1.0, -1.0), border, 2);
    seg(cv, (1.0, -1.0, -1.0), (1.0, 1.0, -1.0), border, 2);
    seg(cv, (1.0, 1.0, -1.0), (-1.0, 1.0, -1.0), border, 2);
    seg(cv, (-1.0, 1.0, -1.0), (-1.0, -1.0, -1.0), border, 2);
}

/// Nearest normalised position of 0: the axis sits at the origin when it is
/// inside the view, otherwise on the nearest face of the cube.
fn norm_zero(r: (f64, f64)) -> f64 {
    if r.0 <= 0.0 && r.1 >= 0.0 {
        0.0
    } else if r.0 > 0.0 {
        -1.0
    } else {
        1.0
    }
}

/// Coloured x, y and z axes with tick marks, their letters and numeric tick
/// labels. The x and y axes sit at z = 0 when that is inside the z range,
/// otherwise on the nearest face of the cube.
fn draw_axes3d(cv: &mut Canvas, view: &View3d, colors: GraphColors, tk: &Ticks3) -> Vec<GraphLabel> {
    let (cw, ch) = (cv.w as f32, cv.h as f32);
    let clip = (2.0, 2.0, cw - 2.0, ch - 2.0);
    let thick = SS as i32 + 2;
    let seg = |cv: &mut Canvas, a: (f64, f64, f64), b: (f64, f64, f64), c: [u8; 3], t: i32| {
        let (x0, y0, _) = view.project(a.0, a.1, a.2);
        let (x1, y1, _) = view.project(b.0, b.1, b.2);
        cv.line_clipped(x0, y0, x1, y1, clip, c, t);
    };
    let nx0 = norm_zero(view.xr);
    let ny0 = norm_zero(view.yr);
    let nz0 = norm_zero(view.zr);
    seg(cv, (-1.0, ny0, nz0), (1.0, ny0, nz0), colors.axis_x, thick);
    seg(cv, (nx0, -1.0, nz0), (nx0, 1.0, nz0), colors.axis_y, thick);
    seg(cv, (nx0, ny0, -1.0), (nx0, ny0, 1.0), colors.axis_z, thick);

    let mut labels = Vec::new();
    let spot = |n: &str, x: f32, y: f32, c: [u8; 3]| axis_label(n, x, y, c);
    let (lx, ly, _) = view.project(1.16, ny0, nz0);
    labels.push(spot("x", lx, ly, colors.axis_x));
    let (lx, ly, _) = view.project(nx0, 1.16, nz0);
    labels.push(spot("y", lx, ly, colors.axis_y));
    let (lx, ly, _) = view.project(nx0, ny0, 1.16);
    labels.push(spot("z", lx, ly, colors.axis_z));

    let tick_thick = SS as i32;
    for v in &tk.xt {
        let nx = view.norm_x(*v);
        let (px, py, _) = view.project(nx, ny0, nz0);
        cv.line(px, py - 4.0, px, py + 4.0, colors.axis_x, tick_thick);
        labels.push(tick_label(fmt_tick(*v, tk.xs), px + 1.0, py + 21.0, colors.axis));
    }
    for v in &tk.yt {
        let ny = view.norm_y(*v);
        let (px, py, _) = view.project(nx0, ny, nz0);
        cv.line(px, py - 4.0, px, py + 4.0, colors.axis_y, tick_thick);
        labels.push(tick_label(fmt_tick(*v, tk.ys), px - 1.0, py + 21.0, colors.axis));
    }
    for v in &tk.zt {
        let nz = view.norm_z(*v);
        let (px, py, _) = view.project(nx0, ny0, nz);
        cv.line(px - 5.0, py, px + 5.0, py, colors.axis_z, tick_thick);
        labels.push(tick_label(fmt_tick(*v, tk.zs), px + 25.0, py, colors.axis));
    }
    labels
}

const R3: f64 = 4.0;
const N3: usize = 40;
const NI: usize = 32;

/// Builds the mesh of an explicit surface `z = f(x, y)` over x, y in -4..4.
/// Returns the mesh, the z view range and the finite z span of the samples.
fn mesh_explicit(expr: &Expr) -> Option<(Mesh3d, (f64, f64), (f64, f64))> {
    let dim = N3 + 1;
    let mut zs = vec![f64::NAN; dim * dim];
    let (mut zmin, mut zmax) = (f64::INFINITY, f64::NEG_INFINITY);
    let mut count = 0usize;
    for j in 0..dim {
        let y = -R3 + 2.0 * R3 * j as f64 / N3 as f64;
        for i in 0..dim {
            let x = -R3 + 2.0 * R3 * i as f64 / N3 as f64;
            let z = expr.eval(x, y);
            if z.is_finite() && z.abs() <= 1e6 {
                zs[j * dim + i] = z;
                zmin = zmin.min(z);
                zmax = zmax.max(z);
                count += 1;
            }
        }
    }
    if count < 4 {
        return None;
    }
    let (zlo, zhi) = if (zmax - zmin).abs() < 1e-9 {
        (zmin - 1.0, zmin + 1.0)
    } else {
        (zmin, zmax)
    };
    let zc = (zlo + zhi) / 2.0;
    let zr = ((zhi - zlo) / 2.0).max(1e-12);
    // Vertices for every finite sample.
    let mut vid = vec![u32::MAX; dim * dim];
    let mut verts: Vec<[f32; 3]> = Vec::with_capacity(dim * dim);
    for j in 0..dim {
        let ny = -1.0 + 2.0 * j as f64 / N3 as f64;
        for i in 0..dim {
            let idx = j * dim + i;
            if zs[idx].is_finite() {
                let nx = -1.0 + 2.0 * i as f64 / N3 as f64;
                let nz = (zs[idx] - zc) / zr;
                vid[idx] = verts.len() as u32;
                verts.push([nx as f32, ny as f32, nz as f32]);
            }
        }
    }
    // Vertex normals from the slopes of the normalised height, with one-sided
    // differences at the border and where neighbours are missing.
    let mut normals: Vec<[f32; 3]> = Vec::with_capacity(verts.len());
    let step = 2.0 / N3 as f64;
    let dz_at = |i: usize, j: usize, di: isize, dj: isize| -> Option<(f64, f64)> {
        let ni = i as isize + di;
        let nj = j as isize + dj;
        if ni < 0 || nj < 0 || ni >= dim as isize || nj >= dim as isize {
            return None;
        }
        let z = zs[nj as usize * dim + ni as usize];
        if z.is_finite() {
            Some((ni as f64 * step, (z - zc) / zr))
        } else {
            None
        }
    };
    for j in 0..dim {
        for i in 0..dim {
            let idx = j * dim + i;
            if vid[idx] == u32::MAX {
                continue;
            }
            let x = i as f64 * step;
            let z = (zs[idx] - zc) / zr;
            let sx = match (dz_at(i, j, -1, 0), dz_at(i, j, 1, 0)) {
                (Some((xa, za)), Some((xb, zb))) => (zb - za) / (xb - xa),
                (Some((xa, za)), None) => (z - za) / (x - xa),
                (None, Some((xb, zb))) => (zb - z) / (xb - x),
                _ => 0.0,
            };
            let sy = match (dz_at(i, j, 0, -1), dz_at(i, j, 0, 1)) {
                (Some((ya, za)), Some((yb, zb))) => (zb - za) / (yb - ya),
                (Some((ya, za)), None) => (z - za) / (j as f64 * step - ya),
                (None, Some((yb, zb))) => (zb - z) / (yb - j as f64 * step),
                _ => 0.0,
            };
            let n = norm3([-sx, -sy, 1.0]);
            normals.push([n[0] as f32, n[1] as f32, n[2] as f32]);
        }
    }
    // Quads for every cell whose four corners are finite.
    let mut quads: Vec<[u32; 4]> = Vec::with_capacity(N3 * N3);
    for j in 0..N3 {
        for i in 0..N3 {
            let a = vid[j * dim + i];
            let b = vid[j * dim + i + 1];
            let c = vid[(j + 1) * dim + i + 1];
            let d = vid[(j + 1) * dim + i];
            if a != u32::MAX && b != u32::MAX && c != u32::MAX && d != u32::MAX {
                quads.push([a, b, c, d]);
            }
        }
    }
    if quads.is_empty() {
        return None;
    }
    Some((Mesh3d { verts, normals, quads }, (zlo, zhi), (zmin, zmax)))
}

/// Renders a 3D surface `z = f(x, y)` over x, y in -4..4 with the given
/// camera: a shaded mesh over a floor grid, with labelled x, y and z axes.
pub fn render_3d_cam(
    expr: &Expr,
    out_w: u32,
    out_h: u32,
    colors: GraphColors,
    cam: Camera3d,
) -> Option<GraphImageData> {
    if out_w < 8 || out_h < 8 {
        return None;
    }
    let (mesh, (zlo, zhi), (zmin, zmax)) = mesh_explicit(expr)?;
    let cw = out_w as usize * SS;
    let ch = out_h as usize * SS;
    let mut cv = Canvas::new(cw, ch, colors.bg);
    let view = View3d::new(cw, ch, (-R3, R3), (-R3, R3), (zlo, zhi), cam);
    let tk = ticks3(&view);
    draw_floor3d(&mut cv, &view, colors, &tk);
    draw_mesh(&mut cv, &mesh, &view, colors);
    let labels = draw_axes3d(&mut cv, &view, colors, &tk);
    let mut out = cv.finish(out_w, out_h, colors.bg);
    out.labels = labels;
    out.x_range = Some((-R3, R3));
    out.y_range = Some((-R3, R3));
    out.z_range = Some((zlo, zhi));
    out.x_extent = Some((-R3, R3));
    out.y_extent = Some((-R3, R3));
    out.z_extent = Some((zmin, zmax));
    Some(out)
}

// ---------------------------------------------------------------------------
// 2D implicit curves: lhs = rhs
// ---------------------------------------------------------------------------

/// View chosen for an implicit 2D curve. Closed curves get a centred,
/// equal-scale view (`square`); unbounded curves use the full plot box with
/// one scale per axis.
struct Fit2d {
    xr: (f64, f64),
    yr: (f64, f64),
    square: bool,
}

struct Scan2d {
    minx: f64,
    maxx: f64,
    miny: f64,
    maxy: f64,
    crossings: usize,
    step: f64,
}

/// Looks for sign changes of F = lhs - rhs on a grid in the box [-r, r]^2 and
/// reports the bounding box of the crossing points.
fn scan_implicit_2d(lhs: &Expr, rhs: &Expr, r: f64, n: usize) -> Option<Scan2d> {
    let dim = n + 1;
    let step = 2.0 * r / n as f64;
    let coord = |i: usize| -r + step * i as f64;
    let mut vals = vec![f64::NAN; dim * dim];
    for j in 0..dim {
        let y = coord(j);
        for i in 0..dim {
            let x = coord(i);
            let v = lhs.eval(x, y) - rhs.eval(x, y);
            if v.is_finite() {
                vals[j * dim + i] = v;
            }
        }
    }
    let mut s = Scan2d {
        minx: f64::INFINITY,
        maxx: f64::NEG_INFINITY,
        miny: f64::INFINITY,
        maxy: f64::NEG_INFINITY,
        crossings: 0,
        step,
    };
    for j in 0..dim {
        for i in 0..dim {
            if i + 1 < dim {
                let a = vals[j * dim + i];
                let b = vals[j * dim + i + 1];
                if a.is_finite() && b.is_finite() && (a < 0.0) != (b < 0.0) {
                    let t = a / (a - b);
                    let wx = coord(i) + step * t;
                    let wy = coord(j);
                    s.minx = s.minx.min(wx);
                    s.maxx = s.maxx.max(wx);
                    s.miny = s.miny.min(wy);
                    s.maxy = s.maxy.max(wy);
                    s.crossings += 1;
                }
            }
            if j + 1 < dim {
                let a = vals[j * dim + i];
                let b = vals[(j + 1) * dim + i];
                if a.is_finite() && b.is_finite() && (a < 0.0) != (b < 0.0) {
                    let t = a / (a - b);
                    let wx = coord(i);
                    let wy = coord(j) + step * t;
                    s.minx = s.minx.min(wx);
                    s.maxx = s.maxx.max(wx);
                    s.miny = s.miny.min(wy);
                    s.maxy = s.maxy.max(wy);
                    s.crossings += 1;
                }
            }
        }
    }
    if s.crossings == 0 || !s.minx.is_finite() {
        None
    } else {
        Some(s)
    }
}

/// Finds a view that contains the implicit curve `lhs = rhs` in 2D. Tries
/// growing boxes until a closed curve fits fully inside one of them (with a
/// margin from the edges). If no box holds a closed curve, the curve is
/// treated as unbounded: the box at r = 10 (or the largest box with
/// crossings) gives a wide view that uses the full plot area.
fn fit_implicit_2d(lhs: &Expr, rhs: &Expr) -> Option<Fit2d> {
    const RS: [f64; 8] = [0.5, 1.0, 2.0, 5.0, 10.0, 25.0, 50.0, 100.0];
    let n = 32usize;
    let mut at_ten: Option<Scan2d> = None;
    let mut biggest: Option<(f64, Scan2d)> = None;
    for r in RS {
        let Some(sc) = scan_implicit_2d(lhs, rhs, r, n) else { continue };
        if sc.crossings < 6 {
            continue;
        }
        let edge = 2.5 * sc.step;
        let inside = sc.minx > -r + edge
            && sc.maxx < r - edge
            && sc.miny > -r + edge
            && sc.maxy < r - edge;
        if inside {
            let half = nice_bound(
                ((sc.maxx - sc.minx).max(sc.maxy - sc.miny) / 2.0 * 1.12).max(r * 0.01),
            );
            let cx = (sc.minx + sc.maxx) / 2.0;
            let cy = (sc.miny + sc.maxy) / 2.0;
            return Some(Fit2d {
                xr: (cx - half, cx + half),
                yr: (cy - half, cy + half),
                square: true,
            });
        }
        if (r - 10.0).abs() < 1e-9 {
            at_ten = Some(sc);
        } else {
            let replace = biggest.as_ref().map(|(br, _)| r >= *br).unwrap_or(true);
            if replace {
                biggest = Some((r, sc));
            }
        }
    }
    let (r, sc) = match at_ten {
        Some(sc) => (10.0, sc),
        None => biggest?,
    };
    let hx = nice_bound(((sc.maxx - sc.minx) / 2.0 * 1.12).max(r * 0.005));
    let hy = nice_bound(((sc.maxy - sc.miny) / 2.0 * 1.12).max(r * 0.005));
    let cx = (sc.minx + sc.maxx) / 2.0;
    let cy = (sc.miny + sc.maxy) / 2.0;
    Some(Fit2d { xr: (cx - hx, cx + hx), yr: (cy - hy, cy + hy), square: false })
}

/// Renders an implicit equation `lhs = rhs` in `x` and `y` as a 2D curve
/// (circles, ellipses, ...) using marching squares. Closed curves use an
/// equal-scale view; unbounded curves use the full plot box.
pub fn render_implicit(lhs: &Expr, rhs: &Expr, out_w: u32, out_h: u32, colors: GraphColors) -> Option<GraphImageData> {
    if out_w < 8 || out_h < 8 {
        return None;
    }
    let fit = fit_implicit_2d(lhs, rhs)?;
    let cw = out_w as usize * SS;
    let ch = out_h as usize * SS;
    let mut cv = Canvas::new(cw, ch, colors.bg);
    let (lx, rx, ty, by) = plot_box(cw, ch);
    let (x0, x1, y0, y1) = if fit.square {
        let side = ((rx - lx).min(by - ty)).max(8.0);
        let x0 = lx + ((rx - lx) - side) / 2.0;
        let y0 = ty + ((by - ty) - side) / 2.0;
        (x0, x0 + side, y0, y0 + side)
    } else {
        (lx, rx, ty, by)
    };
    let plot_w = (x1 - x0).max(1.0);
    let plot_h = (y1 - y0).max(1.0);
    let (xlo, xhi) = fit.xr;
    let (ylo, yhi) = fit.yr;
    let map_x = |x: f64| -> f32 { x0 + (((x - xlo) / (xhi - xlo)) as f32) * plot_w };
    let map_y = |y: f64| -> f32 { y0 + (((yhi - y) / (yhi - ylo)) as f32) * plot_h };

    // Grid at tick positions, then the axes where they fall in view.
    let xstep = tick_step(xlo, xhi, 5.0);
    let xticks = tick_values(xlo, xhi, xstep, true);
    let ystep = tick_step(ylo, yhi, 5.0);
    let yticks = tick_values(ylo, yhi, ystep, true);
    for v in &xticks {
        let gx = map_x(*v);
        if gx > x0 + 1.0 && gx < x1 - 1.0 {
            cv.rect_v(gx, y0, y1, colors.grid, 1);
        }
    }
    for v in &yticks {
        let gy = map_y(*v);
        if gy > y0 + 1.0 && gy < y1 - 1.0 {
            cv.rect_h(x0, x1, gy, colors.grid, 1);
        }
    }
    let x_axis = map_y(0.0);
    let x_axis_visible = ylo <= 0.0 && yhi >= 0.0;
    if x_axis_visible {
        cv.rect_h(x0, x1, x_axis, colors.axis, SS as i32 + 1);
    }
    let y_axis = map_x(0.0);
    let y_axis_visible = xlo <= 0.0 && xhi >= 0.0;
    if y_axis_visible {
        cv.rect_v(y_axis, y0, y1, colors.axis, SS as i32 + 1);
    }

    // Sample F = lhs - rhs on a grid, then trace the zero crossings.
    let nx = ((plot_w / 2.0).ceil() as usize).clamp(64, 400);
    let ny = ((plot_h / 2.0).ceil() as usize).clamp(48, 400);
    let dim = nx + 1;
    let mut vals = vec![f64::NAN; dim * (ny + 1)];
    let mut finite = 0usize;
    for j in 0..=ny {
        let y = yhi - (yhi - ylo) * j as f64 / ny as f64;
        for i in 0..=nx {
            let x = xlo + (xhi - xlo) * i as f64 / nx as f64;
            let d = lhs.eval(x, y) - rhs.eval(x, y);
            if d.is_finite() {
                vals[j * dim + i] = d;
                finite += 1;
            }
        }
    }
    if finite < 4 {
        return None;
    }
    let px = |i: usize| x0 + (i as f32 / nx as f32) * plot_w;
    let py = |j: usize| y0 + (j as f32 / ny as f32) * plot_h;
    let t_of = |a: f64, b: f64| -> f32 { (a / (a - b)).clamp(0.0, 1.0) as f32 };
    let mut segs: Vec<((f32, f32), (f32, f32))> = Vec::new();
    let mut minx = f64::INFINITY;
    let mut maxx = f64::NEG_INFINITY;
    let mut miny = f64::INFINITY;
    let mut maxy = f64::NEG_INFINITY;
    let note = |wx: f64, wy: f64, minx: &mut f64, maxx: &mut f64, miny: &mut f64, maxy: &mut f64| {
        *minx = minx.min(wx);
        *maxx = maxx.max(wx);
        *miny = miny.min(wy);
        *maxy = maxy.max(wy);
    };
    for j in 0..ny {
        for i in 0..nx {
            let k = j * dim + i;
            let tl = vals[k];
            let tr = vals[k + 1];
            let bl = vals[k + dim];
            let br = vals[k + dim + 1];
            if !(tl.is_finite() && tr.is_finite() && bl.is_finite() && br.is_finite()) {
                continue;
            }
            let (gx1, gx2) = (px(i), px(i + 1));
            let (gy1, gy2) = (py(j), py(j + 1));
            let mut pts: [Option<(f32, f32)>; 4] = [None; 4];
            if (tl < 0.0) != (tr < 0.0) {
                let t = t_of(tl, tr);
                pts[0] = Some((gx1 + (gx2 - gx1) * t, gy1));
            }
            if (tr < 0.0) != (br < 0.0) {
                let t = t_of(tr, br);
                pts[1] = Some((gx2, gy1 + (gy2 - gy1) * t));
            }
            if (bl < 0.0) != (br < 0.0) {
                let t = t_of(bl, br);
                pts[2] = Some((gx1 + (gx2 - gx1) * t, gy2));
            }
            if (tl < 0.0) != (bl < 0.0) {
                let t = t_of(tl, bl);
                pts[3] = Some((gx1, gy1 + (gy2 - gy1) * t));
            }
            let (mut p, mut q) = (None, None);
            let mut n = 0;
            for pt in pts {
                if let Some(v) = pt {
                    if n == 0 {
                        p = Some(v);
                    } else {
                        q = Some(v);
                    }
                    n += 1;
                }
            }
            let add = |a: (f32, f32), b: (f32, f32),
                           segs: &mut Vec<((f32, f32), (f32, f32))>,
                           minx: &mut f64,
                           maxx: &mut f64,
                           miny: &mut f64,
                           maxy: &mut f64| {
                segs.push((a, b));
                for (sx, sy) in [a, b] {
                    let wx = xlo + ((sx - x0) / plot_w) as f64 * (xhi - xlo);
                    let wy = yhi - ((sy - y0) / plot_h) as f64 * (yhi - ylo);
                    note(wx, wy, minx, maxx, miny, maxy);
                }
            };
            if n == 2 {
                add(p.unwrap(), q.unwrap(), &mut segs, &mut minx, &mut maxx, &mut miny, &mut maxy);
            } else if n == 4 {
                // Saddle: use the centre sign to pair the crossings.
                let (p0, p1, p2, p3) = (pts[0].unwrap(), pts[1].unwrap(), pts[2].unwrap(), pts[3].unwrap());
                let center = (tl + tr + bl + br) / 4.0;
                if (center < 0.0) == (tl < 0.0) {
                    add(p0, p3, &mut segs, &mut minx, &mut maxx, &mut miny, &mut maxy);
                    add(p1, p2, &mut segs, &mut minx, &mut maxx, &mut miny, &mut maxy);
                } else {
                    add(p0, p1, &mut segs, &mut minx, &mut maxx, &mut miny, &mut maxy);
                    add(p2, p3, &mut segs, &mut minx, &mut maxx, &mut miny, &mut maxy);
                }
            }
        }
    }
    if segs.is_empty() {
        return None;
    }
    let clip = (x0 - 2.0, y0 - 2.0, x1 + 2.0, y1 + 2.0);
    let glow = blend(colors.curve, colors.bg, 0.42);
    for &(a, b) in &segs {
        cv.line_clipped(a.0, a.1, b.0, b.1, clip, glow, SS as i32 + 5);
    }
    for &(a, b) in &segs {
        cv.line_clipped(a.0, a.1, b.0, b.1, clip, colors.curve, SS as i32 + 2);
    }

    let mut out = cv.finish(out_w, out_h, colors.bg);
    let xlab_y = (y1 + 11.0 * SS as f32).min(ch as f32 - 8.0 * SS as f32);
    let ylab_x = (x0 - 20.0 * SS as f32).max(12.0 * SS as f32);
    for v in &xticks {
        out.labels.push(tick_label(fmt_tick(*v, xstep), map_x(*v), xlab_y, colors.axis));
    }
    for v in &yticks {
        out.labels.push(tick_label(fmt_tick(*v, ystep), ylab_x, map_y(*v), colors.axis));
    }
    let xlab = if x_axis_visible { x_axis - 20.0 } else { y1 - 22.0 };
    out.labels.push(axis_label("x", x1 - 18.0, xlab.max(y0 + 16.0), colors.axis_x));
    let ylab_x_ss = if y_axis_visible { y_axis + 20.0 } else { x0 + 20.0 };
    out.labels.push(axis_label("y", ylab_x_ss, y0 + 20.0, colors.axis_y));
    out.x_range = Some((xlo, xhi));
    out.y_range = Some((ylo, yhi));
    if minx.is_finite() && maxx.is_finite() && miny.is_finite() && maxy.is_finite() {
        out.x_extent = Some((minx, maxx));
        out.y_extent = Some((miny, maxy));
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// 3D implicit surfaces: lhs = rhs
// ---------------------------------------------------------------------------

struct Fit3d {
    xr: (f64, f64),
    yr: (f64, f64),
    zr: (f64, f64),
}

/// Finds a cube range that contains the implicit surface `lhs = rhs` in 3D.
/// Closed surfaces get a cube around the origin that holds them fully; if no
/// box up to r = 100 holds the surface, it is treated as unbounded and drawn
/// in the fixed box x, y, z in -4..4 (like explicit 3D graphs).
fn fit_implicit_3d(lhs: &Expr, rhs: &Expr) -> Option<Fit3d> {
    const RS: [f64; 8] = [0.5, 1.0, 2.0, 5.0, 10.0, 25.0, 50.0, 100.0];
    let f = |x: f64, y: f64, z: f64| lhs.eval3(x, y, z) - rhs.eval3(x, y, z);
    let mut found = false;
    for r in RS {
        let n = 16usize;
        let dim = n + 1;
        let step = 2.0 * r / n as f64;
        let coord = |i: usize| -r + step * i as f64;
        let idx = |i: usize, j: usize, k: usize| (k * dim + j) * dim + i;
        let mut vals = vec![f64::NAN; dim * dim * dim];
        for k in 0..dim {
            let z = coord(k);
            for j in 0..dim {
                let y = coord(j);
                for i in 0..dim {
                    let v = f(coord(i), y, z);
                    if v.is_finite() {
                        vals[idx(i, j, k)] = v;
                    }
                }
            }
        }
        let mut crossings = 0usize;
        let mut max_abs = 0.0f64;
        let mut take = |x: f64, y: f64, z: f64| {
            crossings += 1;
            max_abs = max_abs.max(x.abs()).max(y.abs()).max(z.abs());
        };
        for k in 0..dim {
            let z = coord(k);
            for j in 0..dim {
                let y = coord(j);
                for i in 0..dim {
                    let va = vals[idx(i, j, k)];
                    if !va.is_finite() {
                        continue;
                    }
                    let neg = va < 0.0;
                    if i + 1 < dim {
                        let vb = vals[idx(i + 1, j, k)];
                        if vb.is_finite() && (vb < 0.0) != neg {
                            let t = va / (va - vb);
                            take(coord(i) + step * t, y, z);
                        }
                    }
                    if j + 1 < dim {
                        let vb = vals[idx(i, j + 1, k)];
                        if vb.is_finite() && (vb < 0.0) != neg {
                            let t = va / (va - vb);
                            take(coord(i), y + step * t, z);
                        }
                    }
                    if k + 1 < dim {
                        let vb = vals[idx(i, j, k + 1)];
                        if vb.is_finite() && (vb < 0.0) != neg {
                            let t = va / (va - vb);
                            take(coord(i), y, z + step * t);
                        }
                    }
                }
            }
        }
        if crossings >= 10 && max_abs > 0.0 && max_abs.is_finite() {
            found = true;
            let half = nice_bound((max_abs * 1.15).max(r * 0.1));
            let fit = Fit3d {
                xr: (-half, half),
                yr: (-half, half),
                zr: (-half, half),
            };
            if max_abs < r - 2.5 * step {
                return Some(fit);
            }
        }
    }
    if !found {
        return None;
    }
    // Unbounded surface: use the fixed -4..4 box instead of the tiny first
    // box with crossings (which made cones and cylinders look like dots).
    Some(Fit3d { xr: (-R3, R3), yr: (-R3, R3), zr: (-R3, R3) })
}

/// Builds a surface mesh from F = lhs - rhs with naive surface nets: one
/// vertex per cell that the surface passes through, and one quad per grid
/// edge with a sign change. Returns the mesh and the world-space extents.
fn mesh_implicit(
    lhs: &Expr,
    rhs: &Expr,
    fit: &Fit3d,
) -> Option<(Mesh3d, ((f64, f64), (f64, f64), (f64, f64)))> {
    let f = |x: f64, y: f64, z: f64| lhs.eval3(x, y, z) - rhs.eval3(x, y, z);
    let n = NI;
    let dim = n + 1;
    let (x0, x1) = fit.xr;
    let (y0, y1) = fit.yr;
    let (z0, z1) = fit.zr;
    let sx = (x1 - x0) / n as f64;
    let sy = (y1 - y0) / n as f64;
    let sz = (z1 - z0) / n as f64;
    let gx = |i: usize| x0 + sx * i as f64;
    let gy = |j: usize| y0 + sy * j as f64;
    let gz = |k: usize| z0 + sz * k as f64;
    let idx = |i: usize, j: usize, k: usize| (k * dim + j) * dim + i;
    let mut vals = vec![f64::NAN; dim * dim * dim];
    let mut finite = 0usize;
    for k in 0..dim {
        let z = gz(k);
        for j in 0..dim {
            let y = gy(j);
            for i in 0..dim {
                let v = f(gx(i), y, z);
                if v.is_finite() {
                    vals[idx(i, j, k)] = v;
                    finite += 1;
                }
            }
        }
    }
    if finite < 8 {
        return None;
    }
    let cx = (x0 + x1) / 2.0;
    let cy = (y0 + y1) / 2.0;
    let cz = (z0 + z1) / 2.0;
    let hx = ((x1 - x0) / 2.0).max(1e-12);
    let hy = ((y1 - y0) / 2.0).max(1e-12);
    let hz = ((z1 - z0) / 2.0).max(1e-12);
    let cell_id = |i: usize, j: usize, k: usize| (k * n + j) * n + i;
    let mut cell_vid = vec![u32::MAX; n * n * n];
    let mut verts: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    const EDGES: [((usize, usize, usize), (usize, usize, usize)); 12] = [
        ((0, 0, 0), (1, 0, 0)),
        ((0, 1, 0), (1, 1, 0)),
        ((0, 0, 1), (1, 0, 1)),
        ((0, 1, 1), (1, 1, 1)),
        ((0, 0, 0), (0, 1, 0)),
        ((1, 0, 0), (1, 1, 0)),
        ((0, 0, 1), (0, 1, 1)),
        ((1, 0, 1), (1, 1, 1)),
        ((0, 0, 0), (0, 0, 1)),
        ((1, 0, 0), (1, 0, 1)),
        ((0, 1, 0), (0, 1, 1)),
        ((1, 1, 0), (1, 1, 1)),
    ];
    for k in 0..n {
        for j in 0..n {
            for i in 0..n {
                let corner = |o: (usize, usize, usize)| vals[idx(i + o.0, j + o.1, k + o.2)];
                let mut sum = [0.0f64; 3];
                let mut cnt = 0usize;
                for (a, b) in EDGES {
                    let va = corner(a);
                    let vb = corner(b);
                    if va.is_finite() && vb.is_finite() && ((va < 0.0) != (vb < 0.0)) {
                        let t = va / (va - vb);
                        sum[0] += a.0 as f64 + (b.0 as f64 - a.0 as f64) * t;
                        sum[1] += a.1 as f64 + (b.1 as f64 - a.1 as f64) * t;
                        sum[2] += a.2 as f64 + (b.2 as f64 - a.2 as f64) * t;
                        cnt += 1;
                    }
                }
                if cnt == 0 {
                    continue;
                }
                let fx = i as f64 + sum[0] / cnt as f64;
                let fy = j as f64 + sum[1] / cnt as f64;
                let fz = k as f64 + sum[2] / cnt as f64;
                let wx = x0 + fx * sx;
                let wy = y0 + fy * sy;
                let wz = z0 + fz * sz;
                verts.push([
                    ((wx - cx) / hx) as f32,
                    ((wy - cy) / hy) as f32,
                    ((wz - cz) / hz) as f32,
                ]);
                // Normal from the gradient of F, scaled to normalised axes.
                let h = 0.5 * sx.min(sy).min(sz);
                let g = [
                    (f(wx + h, wy, wz) - f(wx - h, wy, wz)) * hx,
                    (f(wx, wy + h, wz) - f(wx, wy - h, wz)) * hy,
                    (f(wx, wy, wz + h) - f(wx, wy, wz - h)) * hz,
                ];
                let nn = norm3(g);
                normals.push([nn[0] as f32, nn[1] as f32, nn[2] as f32]);
                cell_vid[cell_id(i, j, k)] = (verts.len() - 1) as u32;
            }
        }
    }
    if verts.is_empty() {
        return None;
    }
    let cell = |i: isize, j: isize, k: isize| -> Option<u32> {
        if i < 0 || j < 0 || k < 0 || i >= n as isize || j >= n as isize || k >= n as isize {
            return None;
        }
        let v = cell_vid[cell_id(i as usize, j as usize, k as usize)];
        if v == u32::MAX {
            None
        } else {
            Some(v)
        }
    };
    let sign_at = |i: usize, j: usize, k: usize| -> Option<bool> {
        let v = vals[idx(i, j, k)];
        if v.is_finite() {
            Some(v < 0.0)
        } else {
            None
        }
    };
    let mut quads: Vec<[u32; 4]> = Vec::new();
    for k in 0..=n {
        for j in 0..=n {
            for i in 0..=n {
                // Edge along x: four cells (i, j-1..j, k-1..k) share it.
                if i < n && j >= 1 && j < n && k >= 1 && k < n {
                    if let (Some(a), Some(b)) = (sign_at(i, j, k), sign_at(i + 1, j, k)) {
                        if a != b {
                            if let (Some(v0), Some(v1), Some(v2), Some(v3)) = (
                                cell(i as isize, j as isize - 1, k as isize - 1),
                                cell(i as isize, j as isize, k as isize - 1),
                                cell(i as isize, j as isize, k as isize),
                                cell(i as isize, j as isize - 1, k as isize),
                            ) {
                                quads.push([v0, v1, v2, v3]);
                            }
                        }
                    }
                }
                // Edge along y: four cells (i-1..i, j, k-1..k) share it.
                if j < n && i >= 1 && i < n && k >= 1 && k < n {
                    if let (Some(a), Some(b)) = (sign_at(i, j, k), sign_at(i, j + 1, k)) {
                        if a != b {
                            if let (Some(v0), Some(v1), Some(v2), Some(v3)) = (
                                cell(i as isize - 1, j as isize, k as isize - 1),
                                cell(i as isize, j as isize, k as isize - 1),
                                cell(i as isize, j as isize, k as isize),
                                cell(i as isize - 1, j as isize, k as isize),
                            ) {
                                quads.push([v0, v1, v2, v3]);
                            }
                        }
                    }
                }
                // Edge along z: four cells (i-1..i, j-1..j, k) share it.
                if k < n && i >= 1 && i < n && j >= 1 && j < n {
                    if let (Some(a), Some(b)) = (sign_at(i, j, k), sign_at(i, j, k + 1)) {
                        if a != b {
                            if let (Some(v0), Some(v1), Some(v2), Some(v3)) = (
                                cell(i as isize - 1, j as isize - 1, k as isize),
                                cell(i as isize, j as isize - 1, k as isize),
                                cell(i as isize, j as isize, k as isize),
                                cell(i as isize - 1, j as isize, k as isize),
                            ) {
                                quads.push([v0, v1, v2, v3]);
                            }
                        }
                    }
                }
            }
        }
    }
    if quads.is_empty() {
        return None;
    }
    // World-space extents of the drawn surface.
    let mut ext = (
        (f64::INFINITY, f64::NEG_INFINITY),
        (f64::INFINITY, f64::NEG_INFINITY),
        (f64::INFINITY, f64::NEG_INFINITY),
    );
    for v in &verts {
        let wx = cx + v[0] as f64 * hx;
        let wy = cy + v[1] as f64 * hy;
        let wz = cz + v[2] as f64 * hz;
        ext.0 .0 = ext.0 .0.min(wx);
        ext.0 .1 = ext.0 .1.max(wx);
        ext.1 .0 = ext.1 .0.min(wy);
        ext.1 .1 = ext.1 .1.max(wy);
        ext.2 .0 = ext.2 .0.min(wz);
        ext.2 .1 = ext.2 .1.max(wz);
    }
    Some((Mesh3d { verts, normals, quads }, ext))
}

/// Renders a 3D implicit equation `lhs = rhs` (a sphere, cone, ...) with the
/// given camera: a shaded mesh with labelled axes and numeric ticks.
pub fn render_implicit_3d_cam(
    lhs: &Expr,
    rhs: &Expr,
    out_w: u32,
    out_h: u32,
    colors: GraphColors,
    cam: Camera3d,
) -> Option<GraphImageData> {
    if out_w < 8 || out_h < 8 {
        return None;
    }
    let fit = fit_implicit_3d(lhs, rhs)?;
    let (mesh, ext) = mesh_implicit(lhs, rhs, &fit)?;
    let cw = out_w as usize * SS;
    let ch = out_h as usize * SS;
    let mut cv = Canvas::new(cw, ch, colors.bg);
    let view = View3d::new(cw, ch, fit.xr, fit.yr, fit.zr, cam);
    let tk = ticks3(&view);
    draw_floor3d(&mut cv, &view, colors, &tk);
    draw_mesh(&mut cv, &mesh, &view, colors);
    let labels = draw_axes3d(&mut cv, &view, colors, &tk);
    let mut out = cv.finish(out_w, out_h, colors.bg);
    out.labels = labels;
    out.x_range = Some(fit.xr);
    out.y_range = Some(fit.yr);
    out.z_range = Some(fit.zr);
    if ext.0 .0.is_finite() && ext.0 .1.is_finite() {
        out.x_extent = Some(ext.0);
    }
    if ext.1 .0.is_finite() && ext.1 .1.is_finite() {
        out.y_extent = Some(ext.1);
    }
    if ext.2 .0.is_finite() && ext.2 .1.is_finite() {
        out.z_extent = Some(ext.2);
    }
    Some(out)
}

/// Renders the graph for `expr` (2D curve or 3D surface) with the default
/// camera.
pub fn render(expr: &Expr, is_3d: bool, out_w: u32, out_h: u32, colors: GraphColors) -> Option<GraphImageData> {
    render_cam(expr, is_3d, out_w, out_h, colors, Camera3d::default())
}

/// Renders the graph for `expr` with the given 3D camera (2D graphs ignore
/// the camera).
pub fn render_cam(
    expr: &Expr,
    is_3d: bool,
    out_w: u32,
    out_h: u32,
    colors: GraphColors,
    cam: Camera3d,
) -> Option<GraphImageData> {
    if is_3d {
        render_3d_cam(expr, out_w, out_h, colors, cam)
    } else {
        render_2d(expr, out_w, out_h, colors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mathexpr;

    const COLORS: GraphColors = GraphColors {
        bg: [16, 16, 20],
        grid: [44, 44, 52],
        axis: [110, 110, 124],
        curve: [255, 99, 99],
        axis_x: [80, 160, 255],
        axis_y: [110, 220, 110],
        axis_z: [140, 140, 240],
    };

    fn count_curve_pixels(img: &GraphImageData) -> usize {
        img.bgra
            .chunks_exact(4)
            .filter(|p| p[2] > 170 && p[1] < 150 && p[0] < 150)
            .count()
    }

    #[test]
    fn renders_a_2d_curve() {
        let e = mathexpr::parse_expression("sin(x)").unwrap();
        let img = render(&e, false, 280, 210, COLORS).expect("2d graph");
        assert_eq!(img.w, 280);
        assert_eq!(img.h, 210);
        assert_eq!(img.bgra.len(), 280 * 210 * 4);
        assert!(img.bgra.chunks_exact(4).all(|p| p[3] == 255));
        assert!(count_curve_pixels(&img) > 150);
        assert_eq!(img.x_range, Some((-10.0, 10.0)));
        let names: Vec<&str> = img.labels.iter().map(|l| l.text.as_str()).collect();
        assert!(names.contains(&"x") && names.contains(&"y"));
        assert!(img.labels.iter().any(|l| l.kind == LabelKind::Tick && l.text == "-5"));
        assert!(img.labels.iter().any(|l| l.kind == LabelKind::Tick && l.text == "5"));
    }

    #[test]
    fn huge_2d_values_are_clipped_to_a_readable_window() {
        // tan(x) and 1/x have poles: the view must stay readable and the
        // curve must not draw a full-height vertical line through a pole.
        for src in ["tan(x)", "1/x", "x^3 - 3x", "exp(x)"] {
            let e = mathexpr::parse_expression(src).unwrap();
            let img = render(&e, false, 280, 210, COLORS).expect(src);
            let (lo, hi) = img.y_range.unwrap();
            assert!(hi - lo <= 60.0, "{src}: y range {lo}..{hi} should be bounded");
        }
        // 1/x is split at x = 0: the centre column has no curve pixels.
        let e = mathexpr::parse_expression("1/x").unwrap();
        let img = render(&e, false, 280, 210, COLORS).unwrap();
        let mid = 280 / 2;
        let mut centre = 0;
        for y in 0..210u32 {
            let i = ((y * img.w + mid) * 4) as usize;
            let p = &img.bgra[i..i + 4];
            if p[2] > 170 && p[1] < 150 && p[0] < 150 {
                centre += 1;
            }
        }
        assert!(centre < 4, "pole line drawn at the centre: {centre} pixels");
    }

    #[test]
    fn renders_a_3d_surface() {
        let e = mathexpr::parse_expression("x^2 + y^2").unwrap();
        let img = render(&e, true, 280, 210, COLORS).expect("3d graph");
        let non_bg = img
            .bgra
            .chunks_exact(4)
            .filter(|p| p[0] != 16 || p[1] != 16 || p[2] != 20)
            .count();
        assert!(non_bg > 4000, "surface should cover a good part of the image");
        // The three axes are labelled and the z range is reported.
        let names: Vec<&str> = img.labels.iter().map(|l| l.text.as_str()).collect();
        assert!(names.contains(&"x") && names.contains(&"y") && names.contains(&"z"));
        assert!(img.labels.iter().any(|l| l.kind == LabelKind::Tick));
        assert_eq!(img.x_range, Some((-4.0, 4.0)));
        assert_eq!(img.y_range, Some((-4.0, 4.0)));
        assert!(img.z_range.map(|(lo, hi)| lo <= hi).unwrap_or(false));
    }

    #[test]
    fn rotating_the_camera_changes_the_3d_view() {
        let e = mathexpr::parse_expression("sin(x) * cos(y)").unwrap();
        let a = render_3d_cam(&e, 280, 210, COLORS, Camera3d::default()).unwrap();
        let b = render_3d_cam(&e, 280, 210, COLORS, Camera3d { yaw: -0.9, pitch: 0.9 }).unwrap();
        let diff = a
            .bgra
            .chunks_exact(4)
            .zip(b.bgra.chunks_exact(4))
            .filter(|(p, q)| p != q)
            .count();
        assert!(diff > 2000, "rotated view should differ clearly: {diff} pixels");
        for img in [&a, &b] {
            let names: Vec<&str> = img.labels.iter().map(|l| l.text.as_str()).collect();
            assert!(names.contains(&"x") && names.contains(&"y") && names.contains(&"z"));
        }
        // Extreme pitch values are clamped and still render.
        let c = render_3d_cam(&e, 280, 210, COLORS, Camera3d { yaw: 100.0, pitch: 99.0 }).unwrap();
        assert!(count_curve_pixels(&c) > 100);
    }

    fn curve_near(img: &GraphImageData, x: u32, y: u32) -> bool {
        for dy in -3i32..=3 {
            for dx in -3i32..=3 {
                let px = x as i32 + dx;
                let py = y as i32 + dy;
                if px < 0 || py < 0 || px as u32 >= img.w || py as u32 >= img.h {
                    continue;
                }
                let i = ((py as u32 * img.w + px as u32) * 4) as usize;
                let p = &img.bgra[i..i + 4];
                if p[2] > 150 && p[1] < 170 && p[0] < 170 {
                    return true;
                }
            }
        }
        false
    }

    /// Output pixel of a world point in a 2D implicit graph (mirrors the
    /// layout in `render_implicit`).
    fn implicit_2d_pixel(img: &GraphImageData, out_w: u32, out_h: u32, wx: f64, wy: f64) -> (u32, u32) {
        let (xr, yr) = (img.x_range.unwrap(), img.y_range.unwrap());
        let ss = SS as f32;
        let cw = out_w as f32 * ss;
        let ch = out_h as f32 * ss;
        let lp = (PAD_L * ss).min(cw / 4.0);
        let rp = (PAD_R * ss).min(cw / 6.0);
        let tp = (PAD_T * ss).min(ch / 5.0);
        let bp = (PAD_B * ss).min(ch / 4.0);
        let side = ((cw - lp - rp).min(ch - tp - bp)).max(8.0);
        let x0 = lp + ((cw - lp - rp) - side) / 2.0;
        let y0 = tp + ((ch - tp - bp) - side) / 2.0;
        let px = x0 + (((wx - xr.0) / (xr.1 - xr.0)) as f32) * side;
        let py = y0 + (((yr.1 - wy) / (yr.1 - yr.0)) as f32) * side;
        ((px / ss).round() as u32, (py / ss).round() as u32)
    }

    #[test]
    fn renders_an_implicit_circle() {
        // (x - 1)^2 + (y - 2)^2 = 4: a circle with radius 2 around (1, 2).
        let l = mathexpr::parse_expression("(x-1)^2+(y-2)^2").unwrap();
        let r = mathexpr::parse_expression("4").unwrap();
        let img = render_implicit(&l, &r, 280, 210, COLORS).expect("implicit graph");
        assert!(count_curve_pixels(&img) > 80);
        let names: Vec<&str> = img.labels.iter().map(|l| l.text.as_str()).collect();
        assert!(names.contains(&"x") && names.contains(&"y"));
        assert!(img.labels.iter().any(|l| l.kind == LabelKind::Tick));
        // The view was fitted to the circle, not fixed at -10..10.
        let (xlo, xhi) = img.x_range.unwrap();
        let (ylo, yhi) = img.y_range.unwrap();
        assert!(xhi - xlo < 10.0 && yhi - ylo < 10.0, "view should be fitted: {xlo}..{xhi}");
        // Rightmost point (3, 2) is on the curve.
        let (ex, ey) = implicit_2d_pixel(&img, 280, 210, 3.0, 2.0);
        assert!(curve_near(&img, ex, ey), "curve should pass through the rightmost point");
        // The centre of the circle is not on the curve.
        let (cx, cy) = implicit_2d_pixel(&img, 280, 210, 1.0, 2.0);
        assert!(!curve_near(&img, cx, cy));
        // The drawn span is reported for the preview info.
        let (elo, ehi) = img.x_extent.unwrap();
        assert!((elo + 1.0).abs() < 0.1 && (ehi - 3.0).abs() < 0.1, "x extent {elo}..{ehi}");
        let (elo, ehi) = img.y_extent.unwrap();
        assert!(elo.abs() < 0.1 && (ehi - 4.0).abs() < 0.1, "y extent {elo}..{ehi}");
    }

    #[test]
    fn renders_a_circle_equation_with_parameters() {
        let Some(mathexpr::MathResult::Implicit { lhs, rhs, is_3d: false, params }) =
            mathexpr::analyze("(x−h) 2+(y−k) 2=r ^2")
        else {
            panic!("circle equation should be implicit");
        };
        assert_eq!(params, vec![('h', 0.0), ('k', 0.0), ('r', 1.0)]);
        let l = mathexpr::parse_expression(&lhs).unwrap();
        let r = mathexpr::parse_expression(&rhs).unwrap();
        let img = render_implicit(&l, &r, 280, 210, COLORS).expect("unit circle");
        assert!(count_curve_pixels(&img) > 60);
        let (xlo, xhi) = img.x_range.unwrap();
        assert!(xlo < 0.0 && xhi > 0.0 && xhi < 2.0, "unit circle view {xlo}..{xhi}");
        // No real curve at all (x^2 + y^2 = -1).
        let l = mathexpr::parse_expression("x^2+y^2").unwrap();
        let r = mathexpr::parse_expression("-1").unwrap();
        assert!(render_implicit(&l, &r, 140, 105, COLORS).is_none());
    }

    #[test]
    fn unbounded_implicit_curves_use_the_full_width() {
        // sin(x) = y is not closed: the view must use x = -10..10, not a tiny
        // box around the origin, and it must use the full plot width.
        let l = mathexpr::parse_expression("sin(x)").unwrap();
        let r = mathexpr::parse_expression("y").unwrap();
        let img = render_implicit(&l, &r, 596, 196, COLORS).expect("sine wave");
        assert!(count_curve_pixels(&img) > 500);
        let (xlo, xhi) = img.x_range.unwrap();
        let (ylo, yhi) = img.y_range.unwrap();
        assert!(xhi - xlo >= 20.0, "x view should be wide: {xlo}..{xhi}");
        assert!(ylo <= -1.0 && yhi >= 1.0 && yhi - ylo < 5.0, "y view {ylo}..{yhi}");
        // The wave reaches near the left and right plot edges.
        let mut min_x = u32::MAX;
        let mut max_x = 0u32;
        for y in 0..img.h {
            for x in 0..img.w {
                let i = ((y * img.w + x) * 4) as usize;
                let p = &img.bgra[i..i + 4];
                if p[2] > 150 && p[1] < 170 && p[0] < 170 {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                }
            }
        }
        assert!(min_x < 60 && max_x > 520, "curve should span the plot: {min_x}..{max_x}");
        // A parabola y = x^2 (implicit) also gets a normal-sized view.
        let l = mathexpr::parse_expression("x^2").unwrap();
        let r = mathexpr::parse_expression("y").unwrap();
        let img = render_implicit(&l, &r, 596, 196, COLORS).expect("parabola");
        let (xlo, xhi) = img.x_range.unwrap();
        let (ylo, yhi) = img.y_range.unwrap();
        assert!(xhi - xlo >= 6.0, "parabola x view {xlo}..{xhi} should not be tiny");
        assert!(ylo <= 0.0 && yhi >= 10.0, "parabola y view {ylo}..{yhi}");
        let mut min_x = u32::MAX;
        let mut max_x = 0u32;
        for y in 0..img.h {
            for x in 0..img.w {
                let i = ((y * img.w + x) * 4) as usize;
                let p = &img.bgra[i..i + 4];
                if p[2] > 150 && p[1] < 170 && p[0] < 170 {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                }
            }
        }
        assert!(min_x < 110 && max_x > 490, "parabola should span the plot: {min_x}..{max_x}");
    }

    #[test]
    fn renders_a_large_circle_without_a_fixed_cutoff() {
        // Radius 25: the old fixed -10..10 view showed nothing.
        let l = mathexpr::parse_expression("x^2+y^2").unwrap();
        let r = mathexpr::parse_expression("625").unwrap();
        let img = render_implicit(&l, &r, 280, 210, COLORS).expect("large circle");
        assert!(count_curve_pixels(&img) > 60);
        let (xlo, xhi) = img.x_range.unwrap();
        assert!(xlo <= -25.0 && xhi >= 25.0, "view should contain radius 25: {xlo}..{xhi}");
    }

    #[test]
    fn renders_a_3d_implicit_sphere_with_axes() {
        let l = mathexpr::parse_expression("x^2+y^2+z^2").unwrap();
        let r = mathexpr::parse_expression("4").unwrap();
        let img = render_implicit_3d_cam(&l, &r, 280, 210, COLORS, Camera3d::default()).expect("sphere");
        assert!(count_curve_pixels(&img) > 300);
        let names: Vec<&str> = img.labels.iter().map(|l| l.text.as_str()).collect();
        assert!(names.contains(&"x") && names.contains(&"y") && names.contains(&"z"));
        assert!(img.labels.iter().any(|l| l.kind == LabelKind::Tick));
        // The view is fitted around the radius-2 sphere, not the old -4..4.
        let (xlo, xhi) = img.x_range.unwrap();
        let (zlo, zhi) = img.z_range.unwrap();
        assert!(xlo <= -2.0 && xhi >= 2.0 && xhi <= 4.0, "x view {xlo}..{xhi}");
        assert!(zlo <= -2.0 && zhi >= 2.0 && zhi <= 4.0, "z view {zlo}..{zhi}");
        // The drawn surface is reported for the preview info.
        let (lo, hi) = img.x_extent.unwrap();
        assert!((lo + 2.0).abs() < 0.08 && (hi - 2.0).abs() < 0.08, "x extent {lo}..{hi}");
        let (lo, hi) = img.z_extent.unwrap();
        assert!((lo + 2.0).abs() < 0.08 && (hi - 2.0).abs() < 0.08, "z extent {lo}..{hi}");
        // x^2 + y^2 + z^2 = -1 has no surface at all.
        let r = mathexpr::parse_expression("-1").unwrap();
        assert!(render_implicit_3d_cam(&l, &r, 140, 105, COLORS, Camera3d::default()).is_none());
        // The parameter sphere equation is a 3D implicit surface too; the
        // assumed values are reported so the UI can show them.
        let Some(mathexpr::MathResult::Implicit { lhs, rhs, is_3d: true, params }) =
            mathexpr::analyze("(x-a)^2+(y-b)^2+(z-c)^2=r^2")
        else {
            panic!("sphere equation should be a 3D implicit surface");
        };
        assert_eq!(params, vec![('a', 1.0), ('b', 0.0), ('c', 0.0), ('r', 1.0)]);
        let img = render_implicit_3d_cam(
            &mathexpr::parse_expression(&lhs).unwrap(),
            &mathexpr::parse_expression(&rhs).unwrap(),
            280,
            210,
            COLORS,
            Camera3d::default(),
        )
        .expect("parameter sphere");
        assert!(count_curve_pixels(&img) > 60);
        let (xlo, xhi) = img.x_range.unwrap();
        assert!(xlo <= 0.0 && xhi >= 2.0 && xhi <= 4.0, "parameter sphere view {xlo}..{xhi}");
        // The user's example expression (y and z with parameters) renders as
        // an implicit surface instead of treating z as a parameter.
        let Some(mathexpr::MathResult::Implicit { lhs, rhs, is_3d: true, params }) = mathexpr::analyze("(a)(y-b)2+(z-c)") else {
            panic!("expression in y and z should be a 3D implicit surface");
        };
        assert_eq!(params, vec![('a', 1.0), ('b', 0.0), ('c', 0.0)]);
        let img = render_implicit_3d_cam(
            &mathexpr::parse_expression(&lhs).unwrap(),
            &mathexpr::parse_expression(&rhs).unwrap(),
            280,
            210,
            COLORS,
            Camera3d::default(),
        )
        .expect("parabolic sheet");
        assert!(count_curve_pixels(&img) > 100);
    }

    #[test]
    fn unbounded_implicit_surfaces_use_a_usable_box() {
        // A cone z^2 = x^2 + y^2 and a cylinder x^2 + y^2 = 9 are unbounded:
        // the old fallback gave a tiny 0.6 box. Both must use the -4..4 box.
        let cone_l = mathexpr::parse_expression("z^2").unwrap();
        let cone_r = mathexpr::parse_expression("x^2+y^2").unwrap();
        let cone = render_implicit_3d_cam(&cone_l, &cone_r, 280, 210, COLORS, Camera3d::default()).expect("cone");
        assert_eq!(cone.x_range, Some((-4.0, 4.0)));
        assert_eq!(cone.z_range, Some((-4.0, 4.0)));
        assert!(count_curve_pixels(&cone) > 300);
        let l = mathexpr::parse_expression("x^2+y^2").unwrap();
        let r = mathexpr::parse_expression("9").unwrap();
        let cyl = render_implicit_3d_cam(&l, &r, 280, 210, COLORS, Camera3d::default()).expect("cylinder");
        assert_eq!(cyl.x_range, Some((-4.0, 4.0)));
        assert_eq!(cyl.z_range, Some((-4.0, 4.0)));
        let (xlo, xhi) = cyl.x_extent.unwrap();
        assert!(xlo <= -2.8 && xhi >= 2.8, "cylinder should fill the x view: {xlo}..{xhi}");
    }

    #[test]
    fn renders_a_large_sphere_without_a_fixed_cutoff() {
        // Radius 5: the old fixed -4..4 cube showed nothing.
        let l = mathexpr::parse_expression("x^2+y^2+z^2").unwrap();
        let r = mathexpr::parse_expression("25").unwrap();
        let img = render_implicit_3d_cam(&l, &r, 280, 210, COLORS, Camera3d::default()).expect("large sphere");
        assert!(count_curve_pixels(&img) > 200);
        let (xlo, xhi) = img.x_range.unwrap();
        assert!(xlo <= -5.0 && xhi >= 5.0, "x view {xlo}..{xhi}");
        let (lo, hi) = img.x_extent.unwrap();
        assert!((lo + 5.0).abs() < 0.08 && (hi - 5.0).abs() < 0.08, "x extent {lo}..{hi}");
    }

    #[test]
    fn flat_and_invalid_expressions() {
        let e = mathexpr::parse_expression("5").unwrap();
        assert!(render(&e, false, 120, 90, COLORS).is_some());
        assert!(render(&e, true, 120, 90, COLORS).is_some());
        // A function with no valid points gives no surface.
        let e = mathexpr::parse_expression("sqrt(-1 - x^2 - y^2)").unwrap();
        assert!(render(&e, true, 120, 90, COLORS).is_none());
    }
}
