//! CSS colour parsing and conversion for the colour result feature.
//!
//! Supported inputs: `#RGB`, `#RGBA`, `#RRGGBB`, `#RRGGBBAA` (also `0x...`),
//! `rgb(...)`, `rgba(...)`, `hsl(...)`, `hsla(...)`, `hsv(...)`, `hsva(...)`.
//! The Tab preview lists the same colour as hex, RGB, HSL and HSV, plus the
//! CSS colour name when one matches. Pure logic, unit tested.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorValue {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    /// Alpha from 0 (clear) to 1 (opaque).
    pub a: f32,
}

/// CSS colour names shown in the Tab preview when a colour matches exactly.
const NAMES: &[(&str, u32)] = &[
    ("Black", 0x000000),
    ("White", 0xFFFFFF),
    ("Red", 0xFF0000),
    ("Lime", 0x00FF00),
    ("Blue", 0x0000FF),
    ("Yellow", 0xFFFF00),
    ("Aqua", 0x00FFFF),
    ("Magenta", 0xFF00FF),
    ("Silver", 0xC0C0C0),
    ("Gray", 0x808080),
    ("Maroon", 0x800000),
    ("Olive", 0x808000),
    ("Green", 0x008000),
    ("Purple", 0x800080),
    ("Teal", 0x008080),
    ("Navy", 0x000080),
    ("Orange", 0xFFA500),
    ("Gold", 0xFFD700),
    ("Pink", 0xFFC0CB),
    ("Brown", 0xA52A2A),
    ("Coral", 0xFF7F50),
    ("Tomato", 0xFF6347),
    ("Crimson", 0xDC143C),
    ("Indigo", 0x4B0082),
    ("Violet", 0xEE82EE),
    ("Turquoise", 0x40E0D0),
    ("Sky blue", 0x87CEEB),
    ("Chocolate", 0xD2691E),
    ("Khaki", 0xF0E68C),
    ("Salmon", 0xFA8072),
    ("Beige", 0xF5F5DC),
    ("Lavender", 0xE6E6FA),
    ("Ivory", 0xFFFFF0),
    ("Tan", 0xD2B48C),
    ("Plum", 0xDDA0DD),
];

fn round3(v: f64) -> f32 {
    ((v * 1000.0).round() / 1000.0) as f32
}

/// Number text with up to `decimals` places and no trailing zeros.
fn trim(v: f64, decimals: usize) -> String {
    let s = format!("{:.*}", decimals, v);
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

fn parse_num(s: &str) -> Option<f64> {
    let v: f64 = s.trim().parse().ok()?;
    if v.is_finite() {
        Some(v)
    } else {
        None
    }
}

fn parse_hex(body: &str) -> Option<ColorValue> {
    if body.is_empty() || !body.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let d: Vec<u8> = body
        .bytes()
        .map(|b| (b as char).to_digit(16).unwrap_or(0) as u8)
        .collect();
    let a8 = |v: u8| round3(v as f64 / 255.0);
    match d.len() {
        3 => Some(ColorValue { r: d[0] * 17, g: d[1] * 17, b: d[2] * 17, a: 1.0 }),
        4 => Some(ColorValue { r: d[0] * 17, g: d[1] * 17, b: d[2] * 17, a: a8(d[3] * 17) }),
        6 => Some(ColorValue {
            r: d[0] * 16 + d[1],
            g: d[2] * 16 + d[3],
            b: d[4] * 16 + d[5],
            a: 1.0,
        }),
        8 => Some(ColorValue {
            r: d[0] * 16 + d[1],
            g: d[2] * 16 + d[3],
            b: d[4] * 16 + d[5],
            a: a8(d[6] * 16 + d[7]),
        }),
        _ => None,
    }
}

fn parse_rgb_channel(s: &str) -> Option<u8> {
    if let Some(p) = s.strip_suffix('%') {
        let v = parse_num(p)?.clamp(0.0, 100.0);
        Some((v / 100.0 * 255.0).round() as u8)
    } else {
        Some(parse_num(s)?.clamp(0.0, 255.0).round() as u8)
    }
}

fn parse_alpha(s: &str) -> Option<f32> {
    let a = if let Some(p) = s.strip_suffix('%') {
        parse_num(p)? / 100.0
    } else {
        parse_num(s)?
    };
    Some(round3(a.clamp(0.0, 1.0)))
}

fn parse_hue(s: &str) -> Option<f64> {
    let t = s.trim().trim_end_matches("deg").trim_end_matches('°');
    parse_num(t)
}

fn parse_percent(s: &str) -> Option<f64> {
    let t = s.trim().strip_suffix('%').unwrap_or(s.trim());
    Some(parse_num(t)?.clamp(0.0, 100.0))
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
    let (r, g, b) = (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let d = max - min;
    if d.abs() < 1e-12 {
        return (0.0, 0.0, l * 100.0);
    }
    let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
    let h = if (max - r).abs() < 1e-12 {
        ((g - b) / d).rem_euclid(6.0)
    } else if (max - g).abs() < 1e-12 {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    ((h * 60.0).rem_euclid(360.0), s * 100.0, l * 100.0)
}

fn rgb_to_hsv(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
    let (r, g, b) = (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let v = max;
    if d.abs() < 1e-12 {
        return (0.0, 0.0, v * 100.0);
    }
    let s = d / max;
    let h = if (max - r).abs() < 1e-12 {
        ((g - b) / d).rem_euclid(6.0)
    } else if (max - g).abs() < 1e-12 {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    ((h * 60.0).rem_euclid(360.0), s * 100.0, v * 100.0)
}

/// The RGB sector shared by HSL and HSV: `c` is the chroma, `x` the second
/// largest component and `m` the offset added to every channel.
fn sector(h: f64, c: f64) -> (f64, f64, f64) {
    let hp = h.rem_euclid(360.0) / 60.0;
    let x = c * (1.0 - ((hp % 2.0) - 1.0).abs());
    match hp as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    }
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (u8, u8, u8) {
    let s = (s / 100.0).clamp(0.0, 1.0);
    let l = (l / 100.0).clamp(0.0, 1.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let (r1, g1, b1) = sector(h, c);
    let m = l - c / 2.0;
    let to = |v: f64| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    (to(r1), to(g1), to(b1))
}

fn hsv_to_rgb(h: f64, s: f64, v: f64) -> (u8, u8, u8) {
    let s = (s / 100.0).clamp(0.0, 1.0);
    let v = (v / 100.0).clamp(0.0, 1.0);
    let c = v * s;
    let (r1, g1, b1) = sector(h, c);
    let m = v - c;
    let to = |x: f64| ((x + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    (to(r1), to(g1), to(b1))
}

/// Reads a colour written as text. Returns `None` when the text is not a
/// colour value (so the word stays a normal search query).
pub fn parse(input: &str) -> Option<ColorValue> {
    let t = input.trim();
    if t.is_empty() || t.len() > 64 {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    if let Some(body) = lower.strip_prefix('#').or_else(|| lower.strip_prefix("0x")) {
        return parse_hex(body);
    }
    let open = lower.find('(')?;
    if !lower.ends_with(')') {
        return None;
    }
    let name = lower[..open].trim();
    if !matches!(name, "rgb" | "rgba" | "hsl" | "hsla" | "hsv" | "hsva") {
        return None;
    }
    let inner = &lower[open + 1..lower.len() - 1];
    let args: Vec<&str> = inner
        .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if args.len() != 3 && args.len() != 4 {
        return None;
    }
    let alpha = if args.len() == 4 { parse_alpha(args[3])? } else { 1.0 };
    match name {
        "rgb" | "rgba" => Some(ColorValue {
            r: parse_rgb_channel(args[0])?,
            g: parse_rgb_channel(args[1])?,
            b: parse_rgb_channel(args[2])?,
            a: alpha,
        }),
        "hsl" | "hsla" => {
            let (r, g, b) = hsl_to_rgb(parse_hue(args[0])?, parse_percent(args[1])?, parse_percent(args[2])?);
            Some(ColorValue { r, g, b, a: alpha })
        }
        _ => {
            let (r, g, b) = hsv_to_rgb(parse_hue(args[0])?, parse_percent(args[1])?, parse_percent(args[2])?);
            Some(ColorValue { r, g, b, a: alpha })
        }
    }
}

impl ColorValue {
    pub fn rgb_u32(&self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | self.b as u32
    }

    pub fn alpha_text(&self) -> String {
        trim(self.a as f64, 3)
    }

    /// `#RRGGBB`, or `#RRGGBBAA` when the colour has alpha.
    pub fn hex(&self) -> String {
        if self.a >= 0.9995 {
            format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
        } else {
            let a = (self.a.clamp(0.0, 1.0) * 255.0).round() as u8;
            format!("#{:02X}{:02X}{:02X}{:02X}", self.r, self.g, self.b, a)
        }
    }

    pub fn rgb_text(&self) -> String {
        if self.a >= 0.9995 {
            format!("rgb({}, {}, {})", self.r, self.g, self.b)
        } else {
            format!("rgba({}, {}, {}, {})", self.r, self.g, self.b, self.alpha_text())
        }
    }

    pub fn hsl(&self) -> (f64, f64, f64) {
        rgb_to_hsl(self.r, self.g, self.b)
    }

    pub fn hsv(&self) -> (f64, f64, f64) {
        rgb_to_hsv(self.r, self.g, self.b)
    }

    pub fn hsl_text(&self) -> String {
        let (h, s, l) = self.hsl();
        if self.a >= 0.9995 {
            format!("hsl({}, {}%, {}%)", trim(h, 1), trim(s, 1), trim(l, 1))
        } else {
            format!(
                "hsla({}, {}%, {}%, {})",
                trim(h, 1),
                trim(s, 1),
                trim(l, 1),
                self.alpha_text()
            )
        }
    }

    pub fn hsv_text(&self) -> String {
        let (h, s, v) = self.hsv();
        if self.a >= 0.9995 {
            format!("hsv({}, {}%, {}%)", trim(h, 1), trim(s, 1), trim(v, 1))
        } else {
            format!(
                "hsva({}, {}%, {}%, {})",
                trim(h, 1),
                trim(s, 1),
                trim(v, 1),
                self.alpha_text()
            )
        }
    }

    /// Exact CSS colour name, when the colour is opaque and matches one.
    pub fn name(&self) -> Option<&'static str> {
        if self.a < 0.9995 {
            return None;
        }
        let key = self.rgb_u32();
        NAMES.iter().find(|(_, v)| *v == key).map(|(n, _)| *n)
    }

    /// Facts for the Tab preview: the same colour in other colour types.
    pub fn facts(&self) -> Vec<String> {
        let mut out = vec![format!("Hex: {}", self.hex()), format!("RGB: {}", self.rgb_text())];
        if let Some(n) = self.name() {
            out.push(format!("Name: {n}"));
        }
        out.push(format!("HSL: {}", self.hsl_text()));
        out.push(format!("HSV: {}", self.hsv_text()));
        if self.a < 0.9995 {
            out.push(format!("Alpha: {}%", trim(self.a as f64 * 100.0, 1)));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(r: u8, g: u8, b: u8) -> ColorValue {
        ColorValue { r, g, b, a: 1.0 }
    }

    #[test]
    fn hex_forms_parse() {
        assert_eq!(parse("#ff0000"), Some(rgb(255, 0, 0)));
        assert_eq!(parse("#F00"), Some(rgb(255, 0, 0)));
        assert_eq!(parse("0x00ff00"), Some(rgb(0, 255, 0)));
        assert_eq!(parse("#FF6347"), Some(rgb(255, 99, 71)));
        let half = parse("#ff000080").unwrap();
        assert_eq!((half.r, half.g, half.b), (255, 0, 0));
        assert!((half.a - 0.502).abs() < 0.01);
        assert_eq!(parse("#ff"), None);
        assert_eq!(parse("#ggg"), None);
        assert_eq!(parse("#12345"), None);
        assert_eq!(parse("ff0000"), None);
    }

    #[test]
    fn rgb_and_rgba_parse() {
        assert_eq!(parse("rgb(255, 0, 0)"), Some(rgb(255, 0, 0)));
        assert_eq!(parse("rgb(255 128 0)"), Some(rgb(255, 128, 0)));
        assert_eq!(parse("RGB(100%, 0%, 50%)"), Some(rgb(255, 0, 128)));
        assert_eq!(parse("rgb(300, -4, 0)"), Some(rgb(255, 0, 0)));
        let a = parse("rgba(255, 0, 0, 0.5)").unwrap();
        assert_eq!((a.r, a.g, a.b, a.a), (255, 0, 0, 0.5));
        let b = parse("rgb(0 0 255 / 50%)").unwrap();
        assert_eq!((b.r, b.g, b.b, b.a), (0, 0, 255, 0.5));
        assert_eq!(parse("rgb(1, 2)"), None);
        assert_eq!(parse("rgb(a, b, c)"), None);
        assert_eq!(parse("rgb(1,2,3"), None);
    }

    #[test]
    fn hsl_and_hsv_parse_and_convert() {
        assert_eq!(parse("hsl(0, 100%, 50%)"), Some(rgb(255, 0, 0)));
        assert_eq!(parse("hsl(120, 100%, 50%)"), Some(rgb(0, 255, 0)));
        assert_eq!(parse("hsl(240, 100%, 50%)"), Some(rgb(0, 0, 255)));
        assert_eq!(parse("hsl(0, 0%, 100%)"), Some(rgb(255, 255, 255)));
        assert_eq!(parse("hsl(0, 0%, 0%)"), Some(rgb(0, 0, 0)));
        assert_eq!(parse("hsv(0, 100%, 100%)"), Some(rgb(255, 0, 0)));
        assert_eq!(parse("hsv(120, 100%, 100%)"), Some(rgb(0, 255, 0)));
        assert_eq!(parse("hsv(240, 100%, 100%)"), Some(rgb(0, 0, 255)));
        let c = parse("hsl(210, 50%, 40%)").unwrap();
        assert_eq!((c.r, c.g, c.b), (51, 102, 153));
        let hsla = parse("hsla(210, 50%, 40%, 0.25)").unwrap();
        assert_eq!(hsla.a, 0.25);
    }

    #[test]
    fn words_and_other_text_are_not_colours() {
        assert_eq!(parse("red"), None);
        assert_eq!(parse("tiger"), None);
        assert_eq!(parse("2+2"), None);
        assert_eq!(parse("sqrt(16)"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn text_forms_and_round_trip() {
        let tomato = parse("#ff6347").unwrap();
        assert_eq!(tomato.hex(), "#FF6347");
        assert_eq!(tomato.rgb_text(), "rgb(255, 99, 71)");
        assert_eq!(tomato.name(), Some("Tomato"));
        assert_eq!(tomato.hsl_text(), "hsl(9.1, 100%, 63.9%)");
        assert_eq!(tomato.hsv_text(), "hsv(9.1, 72.2%, 100%)");
        // Every output form parses back to the same colour.
        assert_eq!(parse(&tomato.hex()), Some(tomato));
        assert_eq!(parse(&tomato.rgb_text()), Some(tomato));
        assert_eq!(parse(&tomato.hsl_text()), Some(tomato));
        assert_eq!(parse(&tomato.hsv_text()), Some(tomato));

        let half = parse("rgba(0, 128, 255, 0.5)").unwrap();
        assert_eq!(half.hex(), "#0080FF80");
        assert_eq!(half.rgb_text(), "rgba(0, 128, 255, 0.5)");
        assert_eq!(half.hsl_text(), "hsla(209.9, 100%, 50%, 0.5)");
        assert_eq!(half.name(), None);
        assert_eq!(parse(&half.rgb_text()).unwrap().a, 0.5);

        let red = parse("#f00").unwrap();
        assert_eq!(red.name(), Some("Red"));
        assert_eq!(red.facts()[0], "Hex: #FF0000");
        assert!(red.facts().contains(&"RGB: rgb(255, 0, 0)".to_string()));
        assert!(red.facts().contains(&"Name: Red".to_string()));
        assert!(red.facts().iter().any(|l| l.starts_with("HSL: ")));
        assert!(red.facts().iter().any(|l| l.starts_with("HSV: ")));
        // Alpha adds an Alpha fact and no name.
        let f = half.facts();
        assert!(f.contains(&"Alpha: 50%".to_string()));
        assert!(!f.iter().any(|l| l.starts_with("Name:")));
    }
}
