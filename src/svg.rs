//! Tiny SVG path reader for the embedded icons.
//!
//! The icons use one `<path>` in a `0 0 256 256` viewBox, filled with
//! `currentColor`. This module turns the path commands into straight lines
//! and cubic Bezier curves, which the GDI+ layer fills as a vector path.
//! Arcs are converted to cubic curves with the usual SVG algorithm. Pure
//! Rust, no platform code, so it is unit tested on every host.

/// One drawing step of a path, in icon units (0..256).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    Move(f32, f32),
    Line(f32, f32),
    /// Cubic Bezier: two control points, then the end point.
    Cubic(f32, f32, f32, f32, f32, f32),
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Tok {
    Cmd(char),
    Num(f32),
}

fn tokenize(d: &str) -> Vec<Tok> {
    let b = d.as_bytes();
    let mut out: Vec<Tok> = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i] as char;
        if c.is_ascii_whitespace() || c == ',' {
            i += 1;
            continue;
        }
        if c.is_ascii_alphabetic() {
            out.push(Tok::Cmd(c));
            i += 1;
            continue;
        }
        // Number: optional sign, digits with optional decimal point, exponent.
        let start = i;
        if b[i] == b'+' || b[i] == b'-' {
            i += 1;
        }
        let mut seen_dot = false;
        while i < b.len() {
            let ch = b[i];
            if ch.is_ascii_digit() {
                i += 1;
            } else if ch == b'.' && !seen_dot {
                seen_dot = true;
                i += 1;
            } else {
                break;
            }
        }
        if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
            let mut j = i + 1;
            if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
                j += 1;
            }
            let ds = j;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            if j > ds {
                i = j;
            }
        }
        if i == start {
            i += 1;
            continue;
        }
        if let Ok(v) = d[start..i].parse::<f32>() {
            out.push(Tok::Num(v));
        }
    }
    out
}

/// Converts one SVG elliptical arc into cubic Bezier segments. Follows the
/// endpoint-to-centre conversion of the SVG 1.1 implementation notes (F.6).
#[allow(clippy::too_many_arguments)]
fn arc_to_cubics(
    mut x1: f32,
    mut y1: f32,
    mut rx: f32,
    mut ry: f32,
    rotation: f32,
    large: bool,
    sweep: bool,
    x2: f32,
    y2: f32,
    out: &mut Vec<Seg>,
) {
    if (x1 - x2).abs() < 1e-6 && (y1 - y2).abs() < 1e-6 {
        return;
    }
    rx = rx.abs();
    ry = ry.abs();
    if rx < 1e-6 || ry < 1e-6 {
        out.push(Seg::Line(x2, y2));
        return;
    }
    let phi = rotation.to_radians();
    let (sin_p, cos_p) = phi.sin_cos();
    let dx2 = (x1 - x2) * 0.5;
    let dy2 = (y1 - y2) * 0.5;
    let x1p = cos_p * dx2 + sin_p * dy2;
    let y1p = -sin_p * dx2 + cos_p * dy2;
    // Scale the radii up when they are too small to reach both points.
    let lam = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lam > 1.0 {
        let s = lam.sqrt();
        rx *= s;
        ry *= s;
    }
    let rx2 = rx * rx;
    let ry2 = ry * ry;
    let x1p2 = x1p * x1p;
    let y1p2 = y1p * y1p;
    let num = (rx2 * ry2 - rx2 * y1p2 - ry2 * x1p2).max(0.0);
    let den = (rx2 * y1p2 + ry2 * x1p2).max(1e-9);
    let coef = if large != sweep { 1.0 } else { -1.0 } * (num / den).sqrt();
    let cxp = coef * rx * y1p / ry;
    let cyp = -coef * ry * x1p / rx;
    let cx = cos_p * cxp - sin_p * cyp + (x1 + x2) * 0.5;
    let cy = sin_p * cxp + cos_p * cyp + (y1 + y2) * 0.5;
    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;
    let mut t1 = uy.atan2(ux);
    let mut dt = (ux * vy - uy * vx).atan2(ux * vx + uy * vy);
    if !sweep && dt > 0.0 {
        dt -= std::f32::consts::TAU;
    } else if sweep && dt < 0.0 {
        dt += std::f32::consts::TAU;
    }
    let n = ((dt.abs() / (std::f32::consts::FRAC_PI_2)).ceil() as usize).max(1);
    let step = dt / n as f32;
    let alpha = 4.0 / 3.0 * (step / 4.0).tan();
    // Point and derivative of the ellipse for parameter `t`.
    let pt = |t: f32| {
        let (s, c) = t.sin_cos();
        let ex = rx * c;
        let ey = ry * s;
        (cx + cos_p * ex - sin_p * ey, cy + sin_p * ex + cos_p * ey)
    };
    let der = |t: f32| {
        let (s, c) = t.sin_cos();
        let ex = -rx * s;
        let ey = ry * c;
        (cos_p * ex - sin_p * ey, sin_p * ex + cos_p * ey)
    };
    for _ in 0..n {
        let t0 = t1;
        let t2 = t1 + step;
        let p0 = pt(t0);
        let p3 = pt(t2);
        let d0 = der(t0);
        let d3 = der(t2);
        let c1 = (p0.0 + alpha * d0.0, p0.1 + alpha * d0.1);
        let c2 = (p3.0 - alpha * d3.0, p3.1 - alpha * d3.1);
        out.push(Seg::Cubic(c1.0, c1.1, c2.0, c2.1, p3.0, p3.1));
        t1 = t2;
    }
    // Keep the exact end point to avoid tiny rounding drift.
    if let Some(Seg::Cubic(_, _, _, _, ex, ey)) = out.last_mut() {
        *ex = x2;
        *ey = y2;
    }
    let _ = (&mut x1, &mut y1);
}

/// Parses one SVG path `d` string into line and cubic segments.
pub fn parse_path(d: &str) -> Vec<Seg> {
    let toks = tokenize(d);
    let mut out: Vec<Seg> = Vec::new();
    let mut i = 0usize;
    let mut cmd: Option<char> = None;
    let (mut cx, mut cy) = (0.0f32, 0.0f32);
    let (mut sx, mut sy) = (0.0f32, 0.0f32);
    let (mut last_cx, mut last_cy) = (0.0f32, 0.0f32);
    let mut last_cmd = '\0';
    let num = |i: &mut usize| -> Option<f32> {
        if let Some(Tok::Num(v)) = toks.get(*i) {
            *i += 1;
            Some(*v)
        } else {
            None
        }
    };
    while i < toks.len() {
        if let Tok::Cmd(c) = toks[i] {
            cmd = Some(c);
            i += 1;
        } else if cmd.is_none() {
            break;
        }
        let c = match cmd {
            Some(c) => c,
            None => break,
        };
        if matches!(c, 'Z' | 'z') {
            out.push(Seg::Close);
            cx = sx;
            cy = sy;
            last_cmd = c;
            continue;
        }
        let rel = c.is_ascii_lowercase();
        let up = c.to_ascii_uppercase();
        loop {
            if i >= toks.len() || matches!(toks[i], Tok::Cmd(_)) {
                break;
            }
            match up {
                'M' => {
                    let (Some(mut x), Some(mut y)) = (num(&mut i), num(&mut i)) else { break };
                    if rel {
                        x += cx;
                        y += cy;
                    }
                    out.push(Seg::Move(x, y));
                    cx = x;
                    cy = y;
                    sx = x;
                    sy = y;
                    last_cmd = c;
                    // Further pairs after M/m are L/l.
                    let line = if rel { 'l' } else { 'L' };
                    loop {
                        let Some(mut x) = num(&mut i) else { break };
                        let Some(mut y) = num(&mut i) else { break };
                        if line == 'l' {
                            x += cx;
                            y += cy;
                        }
                        out.push(Seg::Line(x, y));
                        cx = x;
                        cy = y;
                        last_cmd = line;
                    }
                    break;
                }
                'L' => {
                    let (Some(mut x), Some(mut y)) = (num(&mut i), num(&mut i)) else { break };
                    if rel {
                        x += cx;
                        y += cy;
                    }
                    out.push(Seg::Line(x, y));
                    cx = x;
                    cy = y;
                    last_cmd = c;
                }
                'H' => {
                    let Some(mut x) = num(&mut i) else { break };
                    if rel {
                        x += cx;
                    }
                    out.push(Seg::Line(x, cy));
                    cx = x;
                    last_cmd = c;
                }
                'V' => {
                    let Some(mut y) = num(&mut i) else { break };
                    if rel {
                        y += cy;
                    }
                    out.push(Seg::Line(cx, y));
                    cy = y;
                    last_cmd = c;
                }
                'C' => {
                    let (Some(mut x1), Some(mut y1), Some(mut x2), Some(mut y2), Some(mut x), Some(mut y)) =
                        (num(&mut i), num(&mut i), num(&mut i), num(&mut i), num(&mut i), num(&mut i))
                    else {
                        break;
                    };
                    if rel {
                        x1 += cx;
                        y1 += cy;
                        x2 += cx;
                        y2 += cy;
                        x += cx;
                        y += cy;
                    }
                    out.push(Seg::Cubic(x1, y1, x2, y2, x, y));
                    last_cx = x2;
                    last_cy = y2;
                    cx = x;
                    cy = y;
                    last_cmd = c;
                }
                'S' => {
                    let (Some(mut x2), Some(mut y2), Some(mut x), Some(mut y)) =
                        (num(&mut i), num(&mut i), num(&mut i), num(&mut i))
                    else {
                        break;
                    };
                    // First control point mirrors the previous cubic's second
                    // control point; otherwise it is the current point.
                    let (x1, y1) = if matches!(last_cmd, 'C' | 'c' | 'S' | 's') {
                        (2.0 * cx - last_cx, 2.0 * cy - last_cy)
                    } else {
                        (cx, cy)
                    };
                    if rel {
                        x2 += cx;
                        y2 += cy;
                        x += cx;
                        y += cy;
                    }
                    out.push(Seg::Cubic(x1, y1, x2, y2, x, y));
                    last_cx = x2;
                    last_cy = y2;
                    cx = x;
                    cy = y;
                    last_cmd = c;
                }
                'A' => {
                    let (Some(rx), Some(ry), Some(rot)) = (num(&mut i), num(&mut i), num(&mut i)) else {
                        break;
                    };
                    let (Some(large), Some(sweep)) = (num(&mut i), num(&mut i)) else { break };
                    let (Some(mut x), Some(mut y)) = (num(&mut i), num(&mut i)) else { break };
                    if rel {
                        x += cx;
                        y += cy;
                    }
                    arc_to_cubics(cx, cy, rx, ry, rot, large != 0.0, sweep != 0.0, x, y, &mut out);
                    cx = x;
                    cy = y;
                    last_cmd = c;
                }
                _ => break,
            }
        }
        // If the next token is a command, the outer loop consumes it. If it
        // is a number and the command was a move, it was handled above.
        if let Some(Tok::Num(_)) = toks.get(i) {
            // Unsupported command or missing arguments: skip to the next command.
            while i < toks.len() && matches!(toks[i], Tok::Num(_)) {
                i += 1;
            }
        }
    }
    out
}

/// Concatenates the `d` attributes of all `<path>` tags in one icon SVG.
pub fn parse_svg(src: &str) -> Vec<Seg> {
    let mut out: Vec<Seg> = Vec::new();
    let mut rest = src;
    while let Some(pos) = rest.find("<path") {
        rest = &rest[pos + 5..];
        let Some(end) = rest.find('>') else { break };
        let tag = &rest[..end];
        rest = &rest[end + 1..];
        let Some(dp) = tag.find(" d=\"") else { continue };
        let after = &tag[dp + 4..];
        let Some(q) = after.find('"') else { continue };
        out.extend(parse_path(&after[..q]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(segs: &[Seg]) -> (f32, f32, f32, f32) {
        let mut b = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        let mut add = |x: f32, y: f32| {
            b.0 = b.0.min(x);
            b.1 = b.1.min(y);
            b.2 = b.2.max(x);
            b.3 = b.3.max(y);
        };
        for s in segs {
            match *s {
                Seg::Move(x, y) | Seg::Line(x, y) => add(x, y),
                Seg::Cubic(a, c, e, g, x, y) => {
                    add(a, c);
                    add(e, g);
                    add(x, y);
                }
                Seg::Close => {}
            }
        }
        b
    }

    #[test]
    fn parses_lines_and_close() {
        let segs = parse_path("M10 20 L30,40 h5 v-10 Z");
        assert_eq!(segs[0], Seg::Move(10.0, 20.0));
        assert_eq!(segs[1], Seg::Line(30.0, 40.0));
        assert_eq!(segs[2], Seg::Line(35.0, 40.0));
        assert_eq!(segs[3], Seg::Line(35.0, 30.0));
        assert_eq!(segs[4], Seg::Close);
    }

    #[test]
    fn parses_relative_curves_and_smooth_s() {
        let segs = parse_path("M0,0 c10,0 20,10 20,20 s-10,20-20,20");
        assert_eq!(segs.len(), 3);
        assert_eq!(segs[1], Seg::Cubic(10.0, 0.0, 20.0, 10.0, 20.0, 20.0));
        // Smooth reflection: 2*current - previous control = (20,20).
        assert_eq!(segs[2], Seg::Cubic(20.0, 30.0, 10.0, 40.0, 0.0, 40.0));
    }

    #[test]
    fn arc_hits_its_end_point() {
        // A full quadrant arc from (0,100) to (100,0) with radius 100.
        let segs = parse_path("M0,100 A100,100 0 0 1 100,0");
        assert!(segs.len() >= 2, "arc becomes cubic segments: {segs:?}");
        let Some(Seg::Cubic(_, _, _, _, ex, ey)) = segs.last() else {
            panic!("arc must end in a cubic: {segs:?}");
        };
        assert!((*ex - 100.0).abs() < 0.01 && ey.abs() < 0.01, "end point {ex},{ey}");
        let b = bounds(&segs);
        assert!(b.0 >= -0.1 && b.1 >= -0.1 && b.2 <= 100.1 && b.3 <= 100.1, "arc bounds {b:?}");
    }

    #[test]
    fn arc_large_flag_takes_the_long_way() {
        // Gear-like circle segment: start and end 90 degrees apart, large=1.
        let segs = parse_path("M128,80a48,48,0,1,0,48,48");
        assert!(segs.len() >= 4, "large arc has several cubics: {}", segs.len());
        let Some(Seg::Cubic(_, _, _, _, ex, ey)) = segs.last() else {
            panic!();
        };
        assert!((*ex - 176.0).abs() < 0.01 && (*ey - 128.0).abs() < 0.01);
    }

    #[test]
    fn embedded_icons_parse_inside_the_view_box() {
        let icons: &[(&str, &str)] = &[
            ("caretDown", include_str!("../assets/icons/caret-down.svg")),
            ("clock", include_str!("../assets/icons/clock-counter-clockwise.svg")),
            ("copy", include_str!("../assets/icons/copy.svg")),
            ("files", include_str!("../assets/icons/files.svg")),
            ("gear", include_str!("../assets/icons/gear-six.svg")),
            ("globe", include_str!("../assets/icons/globe.svg")),
            ("image", include_str!("../assets/icons/image.svg")),
            ("link", include_str!("../assets/icons/link.svg")),
            ("glass", include_str!("../assets/icons/magnifying-glass.svg")),
            ("pin", include_str!("../assets/icons/push-pin.svg")),
            ("pinFill", include_str!("../assets/icons/push-pin-fill.svg")),
            ("text", include_str!("../assets/icons/text-t.svg")),
            ("trash", include_str!("../assets/icons/trash.svg")),
            ("x", include_str!("../assets/icons/x.svg")),
            ("calculator", include_str!("../assets/icons/calculator.svg")),
            ("imageScan", include_str!("../assets/icons/image-scan.svg")),
            ("palette", include_str!("../assets/icons/palette.svg")),
            ("wikipedia", include_str!("../assets/icons/wikipedia.svg")),
        ];
        for (name, src) in icons {
            let segs = parse_svg(src);
            assert!(segs.len() >= 3, "{name} has segments: {}", segs.len());
            assert!(
                segs.iter().any(|s| matches!(s, Seg::Line(..) | Seg::Cubic(..))),
                "{name} has drawn shapes"
            );
            let b = bounds(&segs);
            assert!(
                b.0 >= -2.0 && b.1 >= -2.0 && b.2 <= 258.0 && b.3 <= 258.0,
                "{name} stays in the 256 view box: {b:?}"
            );
            assert!(b.2 - b.0 > 80.0 && b.3 - b.1 > 80.0, "{name} fills the view box: {b:?}");
        }
    }
}
