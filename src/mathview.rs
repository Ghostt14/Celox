//! Visual math: turns plain-text / caret notation (`x^2`, `1/2`, `(a+b)/c`)
//! and AsciiMath-style input (`sqrt(x)`, `root(3, x)`, `|x|`, `alpha`, `pi`)
//! into typeset math with raised exponents, stacked fractions, radicals and
//! bars.
//!
//! Parsing and layout are pure and unit tested with fake metrics; drawing
//! uses the GDI+ layer on Windows.

/// Text face used by math layout. Maps to the embedded/system fonts at draw
/// time.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MFace {
    /// Variables and Greek letters.
    Var,
    /// Numbers, operators, brackets, symbols and function names.
    Upright,
}

/// Width and baseline metrics needed to lay math out.
pub trait Metrics {
    fn width(&self, text: &str, face: MFace, px: f32) -> f32;
    /// Distance from the top of a single-line text box to the baseline.
    fn ascent(&self, text: &str, face: MFace, px: f32) -> f32;
}

// ---------------------------------------------------------------------------
// Syntax tree
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Node {
    Row(Vec<Node>),
    /// A number, variable, function name or symbol.
    Atom(String),
    /// A binary operator or relation, drawn with space on both sides.
    Op(String),
    /// A unary sign (`-x`), drawn tight against the next atom.
    Prefix(String),
    Comma,
    Paren(Box<Node>),
    Group(Box<Node>),
    Abs(Box<Node>),
    Sqrt(Box<Node>),
    Root(Box<Node>, Box<Node>),
    Frac(Box<Node>, Box<Node>),
    /// Base with an optional superscript and subscript: `x^2`, `a_n`, `x_i^2`.
    Scripts(Box<Node>, Option<Box<Node>>, Option<Box<Node>>),
}

fn symbol_for(name: &str) -> Option<&'static str> {
    Some(match name {
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" => "ε",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" => "θ",
        "iota" => "ι",
        "kappa" => "κ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "pi" => "π",
        "rho" => "ρ",
        "sigma" => "σ",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" => "φ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        "oo" | "inf" | "infty" => "∞",
        _ => return None,
    })
}

fn is_function(name: &str) -> bool {
    matches!(
        name,
        "sin" | "cos" | "tan" | "cot" | "sec" | "csc"
            | "sinh" | "cosh" | "tanh" | "coth"
            | "asin" | "acos" | "atan" | "arcsin" | "arccos" | "arctan"
            | "asinh" | "acosh" | "atanh" | "arsinh" | "arcosh" | "artanh"
            | "sech" | "csch" | "cosech" | "cosec"
            | "sind" | "cosd" | "tand" | "atan2"
            | "sqrt" | "cbrt" | "root" | "abs"
            | "log" | "ln" | "log2" | "log10" | "exp" | "lim" | "max" | "min" | "gcd" | "lcm"
            | "det" | "mod" | "floor" | "ceil" | "round" | "trunc" | "sign" | "sgn"
            | "deg" | "rad" | "arg" | "Re" | "Im"
            | "gamma" | "ncr" | "npr" | "pow" | "hypot"
    )
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(String),
    Word(String),
    Op(String),
    LParen,
    RParen,
    LBrace,
    RBrace,
    Bar,
    Comma,
    Caret,
    Under,
    Slash,
}

fn tokenize(input: &str) -> Option<Vec<Tok>> {
    let chars: Vec<char> = input.chars().collect();
    let mut out: Vec<Tok> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && chars.get(i + 1).map(|d| d.is_ascii_digit()).unwrap_or(false)) {
            let mut s = String::new();
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                s.push(chars[i]);
                i += 1;
            }
            // Scientific notation (`1.2e-9`, `3E8`) stays one number.
            if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
                let mut j = i + 1;
                if j < chars.len() && (chars[j] == '+' || chars[j] == '-') {
                    j += 1;
                }
                let ds = j;
                while j < chars.len() && chars[j].is_ascii_digit() {
                    j += 1;
                }
                if j > ds {
                    while i < j {
                        s.push(chars[i]);
                        i += 1;
                    }
                }
            }
            out.push(Tok::Num(s));
            continue;
        }
        if c.is_ascii_alphabetic() {
            let mut w = String::new();
            while i < chars.len() && chars[i].is_ascii_alphabetic() {
                w.push(chars[i]);
                i += 1;
            }
            // Names such as `log2`, `log10` and `atan2` carry digits: keep
            // them whole when the digits finish the known function name.
            if w == "log" || w == "atan" {
                let mut j = i;
                while j < chars.len() && (chars[j].is_ascii_digit() || chars[j].is_alphabetic()) {
                    j += 1;
                }
                if j > i {
                    let cand: String = chars[..j].iter().skip(i - w.len()).collect();
                    if is_function(&cand) {
                        w = cand;
                        i = j;
                    }
                }
            }
            match w.as_str() {
                "sqrt" | "root" | "abs" => out.push(Tok::Word(w)),
                "xx" => out.push(Tok::Op("×".to_string())),
                "of" => out.push(Tok::Op("·".to_string())),
                _ => {
                    if let Some(sym) = symbol_for(&w) {
                        out.push(Tok::Word(sym.to_string()));
                    } else if is_function(&w) {
                        out.push(Tok::Word(w));
                    } else {
                        // A run of letters is a product of single variables: `xy` = x * y.
                        for ch in w.chars() {
                            out.push(Tok::Word(ch.to_string()));
                        }
                    }
                }
            }
            continue;
        }
        if c.is_alphabetic() || c == '∞' {
            // Greek letters and other symbols typed directly.
            out.push(Tok::Word(c.to_string()));
            i += 1;
            continue;
        }
        let next = chars.get(i + 1).copied();
        let two = match (c, next) {
            ('<', Some('=')) => Some((Tok::Op("≤".to_string()), 2)),
            ('>', Some('=')) => Some((Tok::Op("≥".to_string()), 2)),
            ('!', Some('=')) => Some((Tok::Op("≠".to_string()), 2)),
            ('+', Some('-')) => Some((Tok::Op("±".to_string()), 2)),
            ('-', Some('>')) => Some((Tok::Op("→".to_string()), 2)),
            ('=', Some('>')) => Some((Tok::Op("⇒".to_string()), 2)),
            ('*', Some('*')) => Some((Tok::Caret, 2)),
            ('<', Some('>')) => Some((Tok::Op("≠".to_string()), 2)),
            _ => None,
        };
        if let Some((tok, n)) = two {
            out.push(tok);
            i += n;
            continue;
        }
        let tok = match c {
            '+' => Tok::Op("+".to_string()),
            '-' | '−' => Tok::Op("-".to_string()),
            '=' => Tok::Op("=".to_string()),
            '<' => Tok::Op("<".to_string()),
            '>' => Tok::Op(">".to_string()),
            '*' | '·' | '⋅' => Tok::Op("·".to_string()),
            '×' => Tok::Op("×".to_string()),
            ':' => Tok::Op(":".to_string()),
            ',' | ';' => Tok::Comma,
            '(' | '[' => Tok::LParen,
            ')' | ']' => Tok::RParen,
            '{' => Tok::LBrace,
            '}' => Tok::RBrace,
            '|' => Tok::Bar,
            '^' => Tok::Caret,
            '_' => Tok::Under,
            '%' => Tok::Word("%".to_string()),
            '!' => Tok::Word("!".to_string()),
            '/' | '÷' => Tok::Slash,
            '√' => Tok::Word("sqrt".to_string()),
            'π' => Tok::Word("π".to_string()),
            '∞' => Tok::Word("∞".to_string()),
            '.' => {
                if chars.get(i + 1) == Some(&'.') && chars.get(i + 2) == Some(&'.') {
                    i += 2;
                    Tok::Op("…".to_string())
                } else {
                    return None;
                }
            }
            _ => return None,
        };
        out.push(tok);
        i += 1;
    }
    Some(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    End,
    RParen,
    RBrace,
    Bar,
    Comma,
}

struct Parser {
    toks: Vec<Tok>,
    i: usize,
}

fn unparen(node: Node) -> Node {
    match node {
        Node::Paren(inner) => *inner,
        other => other,
    }
}

fn add_sup(base: Node, exp: Node) -> Node {
    match base {
        Node::Scripts(b, None, sub) => Node::Scripts(b, Some(Box::new(exp)), sub),
        other => Node::Scripts(Box::new(other), Some(Box::new(exp)), None),
    }
}

fn add_sub(base: Node, sub: Node) -> Node {
    match base {
        Node::Scripts(b, sup, None) => Node::Scripts(b, sup, Some(Box::new(sub))),
        other => Node::Scripts(Box::new(other), None, Some(Box::new(sub))),
    }
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.i)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.i).cloned();
        if t.is_some() {
            self.i += 1;
        }
        t
    }

    fn expect(&mut self, want: Tok) -> Result<(), ()> {
        if self.next().as_ref() == Some(&want) {
            Ok(())
        } else {
            Err(())
        }
    }

    fn row(&mut self, stop: Stop) -> Result<Node, ()> {
        let mut out: Vec<Node> = Vec::new();
        loop {
            let Some(tok) = self.peek().cloned() else {
                break;
            };
            match tok {
                Tok::RParen => {
                    if stop == Stop::RParen {
                        break;
                    }
                    return Err(());
                }
                Tok::RBrace => {
                    if stop == Stop::RBrace {
                        break;
                    }
                    return Err(());
                }
                Tok::Bar => {
                    if stop == Stop::Bar {
                        break;
                    }
                    // An opening bar: `primary` parses the absolute value.
                    out.push(self.term()?);
                }
                Tok::Comma => {
                    if stop == Stop::Comma {
                        break;
                    }
                    self.next();
                    out.push(Node::Comma);
                }
                Tok::Op(op) if op == "-" || op == "+" => {
                    self.next();
                    let unary = matches!(out.last(), None | Some(Node::Op(_)) | Some(Node::Comma));
                    if unary {
                        out.push(Node::Prefix(op));
                    } else {
                        out.push(Node::Op(op));
                    }
                }
                Tok::Op(op) => {
                    self.next();
                    out.push(Node::Op(op));
                }
                _ => out.push(self.term()?),
            }
        }
        if out.is_empty() {
            return Err(());
        }
        if out.len() == 1 {
            Ok(out.pop().unwrap())
        } else {
            Ok(Node::Row(out))
        }
    }

    /// A function name directly followed by a parenthesised argument is one
    /// unit (`sin(x)/x` is `sin(x)` over `x`, not `sin` times `x/x`).
    fn fn_group(&mut self, base: Node) -> Result<Node, ()> {
        if let Node::Atom(w) = &base {
            if is_function(w) && matches!(self.peek(), Some(Tok::LParen)) {
                let group = self.primary()?;
                return Ok(Node::Row(vec![base, group]));
            }
        }
        Ok(base)
    }

    fn term(&mut self) -> Result<Node, ()> {
        let mut base = self.primary()?;
        base = self.fn_group(base)?;
        loop {
            match self.peek() {
                Some(Tok::Caret) => {
                    self.next();
                    let e = self.script_arg()?;
                    base = add_sup(base, e);
                }
                Some(Tok::Under) => {
                    self.next();
                    let e = self.script_arg()?;
                    base = add_sub(base, e);
                }
                Some(Tok::Slash) => {
                    self.next();
                    let num = unparen(base);
                    let den = unparen(self.factor()?);
                    base = Node::Frac(Box::new(num), Box::new(den));
                }
                _ => break,
            }
        }
        Ok(base)
    }

    /// Primary with scripts only (the denominator of a fraction).
    fn factor(&mut self) -> Result<Node, ()> {
        let mut base = self.primary()?;
        base = self.fn_group(base)?;
        loop {
            match self.peek() {
                Some(Tok::Caret) => {
                    self.next();
                    let e = self.script_arg()?;
                    base = add_sup(base, e);
                }
                Some(Tok::Under) => {
                    self.next();
                    let e = self.script_arg()?;
                    base = add_sub(base, e);
                }
                _ => break,
            }
        }
        Ok(base)
    }

    /// What follows `^` or `_`: a parenthesised group, one number/letter, or
    /// a signed factor (`x^-2`).
    fn script_arg(&mut self) -> Result<Node, ()> {
        match self.peek().cloned() {
            Some(Tok::LParen) => {
                self.next();
                let n = self.row(Stop::RParen)?;
                self.expect(Tok::RParen)?;
                Ok(unparen(n))
            }
            Some(Tok::LBrace) => {
                self.next();
                let n = self.row(Stop::RBrace)?;
                self.expect(Tok::RBrace)?;
                Ok(n)
            }
            Some(Tok::Op(op)) if op == "-" || op == "+" => {
                self.next();
                let f = self.factor()?;
                Ok(Node::Row(vec![Node::Prefix(op), f]))
            }
            Some(tok @ Tok::Num(_)) | Some(tok @ Tok::Word(_)) => {
                let is_special = matches!(&tok, Tok::Word(w) if w == "sqrt" || w == "root" || w == "abs");
                if is_special {
                    self.primary()
                } else {
                    self.next();
                    match tok {
                        Tok::Num(n) => Ok(Node::Atom(n)),
                        Tok::Word(w) => Ok(Node::Atom(w)),
                        _ => Err(()),
                    }
                }
            }
            Some(Tok::Bar) => self.primary(),
            _ => Err(()),
        }
    }

    fn radicand(&mut self) -> Result<Node, ()> {
        match self.peek().cloned() {
            Some(Tok::LParen) => {
                self.next();
                let n = self.row(Stop::RParen)?;
                self.expect(Tok::RParen)?;
                Ok(unparen(n))
            }
            Some(Tok::LBrace) => {
                self.next();
                let n = self.row(Stop::RBrace)?;
                self.expect(Tok::RBrace)?;
                Ok(n)
            }
            _ => self.factor(),
        }
    }

    fn primary(&mut self) -> Result<Node, ()> {
        match self.next() {
            Some(Tok::Num(n)) => Ok(Node::Atom(n)),
            Some(Tok::Word(w)) if w == "sqrt" => {
                let inner = self.radicand()?;
                Ok(Node::Sqrt(Box::new(inner)))
            }
            Some(Tok::Word(w)) if w == "root" => {
                self.expect(Tok::LParen)?;
                let idx = self.row(Stop::Comma)?;
                self.expect(Tok::Comma)?;
                let inner = self.row(Stop::RParen)?;
                self.expect(Tok::RParen)?;
                Ok(Node::Root(Box::new(idx), Box::new(inner)))
            }
            Some(Tok::Word(w)) if w == "abs" => {
                let inner = match self.peek() {
                    Some(Tok::LParen) => {
                        self.next();
                        let n = self.row(Stop::RParen)?;
                        self.expect(Tok::RParen)?;
                        n
                    }
                    _ => self.factor()?,
                };
                Ok(Node::Abs(Box::new(inner)))
            }
            Some(Tok::Word(w)) => Ok(Node::Atom(w)),
            Some(Tok::LParen) => {
                let n = self.row(Stop::RParen)?;
                self.expect(Tok::RParen)?;
                Ok(Node::Paren(Box::new(n)))
            }
            Some(Tok::LBrace) => {
                let n = self.row(Stop::RBrace)?;
                self.expect(Tok::RBrace)?;
                Ok(Node::Group(Box::new(n)))
            }
            Some(Tok::Bar) => {
                let n = self.row(Stop::Bar)?;
                self.expect(Tok::Bar)?;
                Ok(Node::Abs(Box::new(n)))
            }
            Some(Tok::Op(op)) if op == "-" || op == "+" => {
                let f = self.factor()?;
                Ok(Node::Row(vec![Node::Prefix(op), f]))
            }
            _ => Err(()),
        }
    }
}

fn parse_node(text: &str) -> Option<Node> {
    let toks = tokenize(text)?;
    if toks.is_empty() {
        return None;
    }
    let mut p = Parser { toks, i: 0 };
    let node = p.row(Stop::End).ok()?;
    if p.i != p.toks.len() {
        return None;
    }
    Some(node)
}

// ---------------------------------------------------------------------------
// Layout
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Item {
    /// A glyph run. `x` is the left edge and `y` the baseline, relative to
    /// the box origin (left edge, outer baseline; negative y is up).
    Glyph { s: String, x: f32, y: f32, size: f32, face: MFace },
    /// A straight bar (fraction line, radical overbar, absolute-value bar).
    Bar { x0: f32, y0: f32, x1: f32, y1: f32, thick: f32 },
    /// A polyline (the radical sign).
    Stroke { pts: Vec<(f32, f32)>, thick: f32 },
}

impl Item {
    fn shifted(&self, dx: f32, dy: f32) -> Item {
        match self {
            Item::Glyph { s, x, y, size, face } => Item::Glyph {
                s: s.clone(),
                x: x + dx,
                y: y + dy,
                size: *size,
                face: *face,
            },
            Item::Bar { x0, y0, x1, y1, thick } => Item::Bar {
                x0: x0 + dx,
                y0: y0 + dy,
                x1: x1 + dx,
                y1: y1 + dy,
                thick: *thick,
            },
            Item::Stroke { pts, thick } => Item::Stroke {
                pts: pts.iter().map(|(px, py)| (px + dx, py + dy)).collect(),
                thick: *thick,
            },
        }
    }
}

#[derive(Clone, Debug)]
struct LBox {
    w: f32,
    /// Height above the baseline (positive).
    asc: f32,
    /// Depth below the baseline (positive).
    desc: f32,
    items: Vec<Item>,
}

impl LBox {
    fn new() -> Self {
        Self { w: 0.0, asc: 0.0, desc: 0.0, items: Vec::new() }
    }
    fn push(&mut self, child: &LBox, dx: f32, dy: f32) {
        for it in &child.items {
            self.items.push(it.shifted(dx, dy));
        }
    }
}

fn is_number(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || c == '.')
}

fn atom_face(s: &str) -> MFace {
    if is_number(s) || is_function(s) || s.chars().count() > 1 {
        MFace::Upright
    } else if s.chars().all(|c| c.is_ascii_alphabetic()) {
        MFace::Var
    } else if s.chars().any(|c| (c as u32) >= 0x0370) {
        MFace::Var
    } else {
        MFace::Upright
    }
}

fn atom_box(s: &str, size: f32, m: &dyn Metrics) -> LBox {
    let face = atom_face(s);
    let w = m.width(s, face, size);
    let a = m.ascent(s, face, size).max(0.62 * size);
    LBox {
        w,
        asc: a,
        desc: 0.24 * size,
        items: vec![Item::Glyph { s: s.to_string(), x: 0.0, y: 0.0, size, face }],
    }
}

fn is_spaced_op(s: &str) -> bool {
    matches!(s, "+" | "-" | "=" | "<" | ">" | "≤" | "≥" | "≠" | "±" | "→" | "⇒")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Value,
    Fn,
    Prefix,
    Op,
    Comma,
    /// A tight suffix on the value before it: `5!`, `50%`.
    Postfix,
}

fn kind_of(node: &Node) -> Kind {
    match node {
        Node::Atom(s) => {
            if s == "!" || s == "%" {
                Kind::Postfix
            } else if is_function(s) {
                Kind::Fn
            } else {
                Kind::Value
            }
        }
        Node::Prefix(_) => Kind::Prefix,
        Node::Op(_) => Kind::Op,
        Node::Comma => Kind::Comma,
        Node::Row(v) if v.len() == 1 => kind_of(&v[0]),
        _ => Kind::Value,
    }
}

fn layout(node: &Node, size: f32, root: f32, m: &dyn Metrics) -> LBox {
    match node {
        Node::Row(children) => {
            let mut out = LBox::new();
            let mut prev: Option<Kind> = None;
            for child in children {
                let cur = kind_of(child);
                let gap = match (prev, cur) {
                    (Some(Kind::Value), Kind::Value) | (Some(Kind::Value), Kind::Fn) => 0.10 * size,
                    (Some(Kind::Fn), Kind::Value) => 0.10 * size,
                    (Some(Kind::Value), Kind::Prefix) => 0.04 * size,
                    (_, Kind::Postfix) => 0.0,
                    (Some(Kind::Postfix), Kind::Value) | (Some(Kind::Postfix), Kind::Fn) => 0.06 * size,
                    _ => 0.0,
                };
                let b = layout(child, size, root, m);
                let x = out.w + gap;
                out.push(&b, x, 0.0);
                out.w = x + b.w;
                out.asc = out.asc.max(b.asc);
                out.desc = out.desc.max(b.desc);
                prev = Some(cur);
            }
            out
        }
        Node::Atom(s) => atom_box(s, size, m),
        Node::Op(s) => {
            let mut b = atom_box(s, size, m);
            let sp = if is_spaced_op(s) { 0.24 * size } else { 0.16 * size };
            for it in &mut b.items {
                if let Item::Glyph { x, .. } = it {
                    *x = sp;
                }
            }
            b.w += 2.0 * sp;
            b
        }
        Node::Prefix(s) => {
            let mut b = atom_box(s, size, m);
            b.w += 0.03 * size;
            b
        }
        Node::Comma => {
            let mut b = atom_box(",", size, m);
            b.w += 0.22 * size;
            b.asc = 0.40 * size;
            b.desc = 0.26 * size;
            b
        }
        Node::Group(inner) => layout(inner, size, root, m),
        Node::Paren(inner) => {
            let ib = layout(inner, size, root, m);
            let lb = atom_box("(", size, m);
            let rb = atom_box(")", size, m);
            let mut out = LBox::new();
            out.push(&lb, 0.0, 0.0);
            out.push(&ib, lb.w, 0.0);
            out.push(&rb, lb.w + ib.w, 0.0);
            out.w = lb.w + ib.w + rb.w;
            out.asc = ib.asc.max(lb.asc).max(rb.asc);
            out.desc = ib.desc.max(lb.desc).max(rb.desc);
            out
        }
        Node::Abs(inner) => {
            let ib = layout(inner, size, root, m);
            let pad = 0.10 * size;
            let th = (size * 0.062).max(1.0);
            let top = -(ib.asc.max(0.70 * size) + 0.05 * size);
            let bot = ib.desc.max(0.20 * size) + 0.05 * size;
            let mut out = LBox::new();
            out.items.push(Item::Bar { x0: th / 2.0, y0: top, x1: th / 2.0, y1: bot, thick: th });
            out.push(&ib, pad + th, 0.0);
            let rx = pad * 2.0 + th + ib.w + th / 2.0;
            out.items.push(Item::Bar { x0: rx, y0: top, x1: rx, y1: bot, thick: th });
            out.w = rx + th / 2.0;
            out.asc = -top;
            out.desc = bot;
            out
        }
        Node::Sqrt(inner) => {
            let is = (size * 0.94).max(root * 0.5);
            let ib = layout(inner, is, root, m);
            let th = (size * 0.07).max(1.0);
            let top = -(ib.asc + 0.22 * size);
            let lw = 0.56 * size;
            let mut pts: Vec<(f32, f32)> = vec![
                (0.02 * size, -0.26 * size),
                (0.15 * size, -0.16 * size),
                (0.28 * size, -0.02 * size),
                (lw - 0.02 * size, top),
            ];
            let bar_end = lw + ib.w + 0.10 * size;
            pts.push((bar_end, top));
            let mut out = LBox::new();
            out.items.push(Item::Stroke { pts, thick: th });
            out.push(&ib, lw, 0.0);
            out.w = bar_end;
            out.asc = -top + th * 0.5 + 0.02 * size;
            out.desc = ib.desc + 0.04 * size;
            out
        }
        Node::Root(idx, inner) => {
            let ids = (size * 0.50).max(root * 0.36);
            let xb = layout(idx, ids, root, m);
            let is = (size * 0.92).max(root * 0.5);
            let ib = layout(inner, is, root, m);
            let th = (size * 0.07).max(1.0);
            let top = -(ib.asc + 0.22 * size);
            let rx = xb.w + 0.05 * size;
            let lw = 0.52 * size;
            let mut pts: Vec<(f32, f32)> = vec![
                (rx + 0.02 * size, -0.26 * size),
                (rx + 0.14 * size, -0.16 * size),
                (rx + 0.26 * size, -0.02 * size),
                (rx + lw - 0.02 * size, top),
            ];
            let bar_end = rx + lw + ib.w + 0.10 * size;
            pts.push((bar_end, top));
            let ix = 0.0;
            let iy = top + 0.32 * size + xb.desc;
            let mut out = LBox::new();
            out.push(&xb, ix, iy);
            out.items.push(Item::Stroke { pts, thick: th });
            out.push(&ib, rx + lw, 0.0);
            out.w = bar_end;
            out.asc = (-top + th * 0.5 + 0.02 * size).max(-(iy - xb.asc));
            out.desc = ib.desc + 0.04 * size;
            out
        }
        Node::Frac(num, den) => {
            let fs = (size * 0.84).max(root * 0.52);
            let nb = layout(num, fs, root, m);
            let db = layout(den, fs, root, m);
            let bar_th = (size * 0.06).max(1.0);
            let axis = 0.30 * size;
            let padx = 0.10 * size;
            let gap = 0.10 * size + bar_th * 0.5;
            let w = nb.w.max(db.w) + padx * 2.0;
            let bar_y = -axis;
            let num_base = bar_y - bar_th * 0.5 - gap - nb.desc;
            let den_base = bar_y + bar_th * 0.5 + gap + db.asc;
            let mut out = LBox::new();
            out.push(&nb, (w - nb.w) * 0.5, num_base);
            out.items.push(Item::Bar {
                x0: padx * 0.4,
                y0: bar_y,
                x1: w - padx * 0.4,
                y1: bar_y,
                thick: bar_th,
            });
            out.push(&db, (w - db.w) * 0.5, den_base);
            out.w = w;
            out.asc = (-num_base + nb.asc).max(0.62 * size);
            out.desc = (den_base + db.desc).max(0.22 * size);
            out
        }
        Node::Scripts(base, sup, sub) => {
            let bb = layout(base, size, root, m);
            let ss = (size * 0.64).max(root * 0.42);
            let raise = 0.42 * size;
            let drop = 0.16 * size;
            let sx = bb.w + 0.03 * size;
            let sb = sup.as_ref().map(|n| layout(n, ss, root, m));
            let u = sub.as_ref().map(|n| layout(n, ss, root, m));
            let script_w = sb.as_ref().map(|b| b.w).unwrap_or(0.0).max(u.as_ref().map(|b| b.w).unwrap_or(0.0));
            let mut out = LBox::new();
            out.push(&bb, 0.0, 0.0);
            out.w = sx + script_w + if sup.is_some() || sub.is_some() { 0.03 * size } else { 0.0 };
            out.asc = bb.asc;
            out.desc = bb.desc;
            if let Some(b) = &sb {
                out.push(b, sx, -raise);
                out.asc = out.asc.max(b.asc + raise);
            }
            if let Some(b) = &u {
                out.push(b, sx, drop);
                out.desc = out.desc.max(b.desc + drop);
            }
            out
        }
    }
}

/// Scales `size` down so the laid-out node fits `max_w` x `max_h`.
fn fit(node: &Node, size: f32, max_w: f32, max_h: f32, m: &dyn Metrics) -> (f32, LBox) {
    let mut s = size.max(1.0);
    let mut b = layout(node, s, s, m);
    let max_w = max_w.max(8.0);
    let max_h = max_h.max(8.0);
    if b.w > max_w {
        s *= max_w / b.w;
        b = layout(node, s, s, m);
    }
    let fh = b.asc + b.desc;
    if fh > max_h {
        s *= max_h / fh;
        b = layout(node, s, s, m);
    }
    (s, b)
}

// ---------------------------------------------------------------------------
// Drawing (Windows GDI+)
// ---------------------------------------------------------------------------

#[cfg(windows)]
struct GfxMetrics<'a>(&'a crate::gfx::Gfx);

#[cfg(windows)]
impl crate::mathview::Metrics for GfxMetrics<'_> {
    fn width(&self, text: &str, face: MFace, px: f32) -> f32 {
        self.0.typo_width(text, face_to_gfx(face), px)
    }
    fn ascent(&self, text: &str, face: MFace, px: f32) -> f32 {
        self.0.text_ascent(text, face_to_gfx(face), px)
    }
}

#[cfg(windows)]
fn face_to_gfx(face: MFace) -> crate::gfx::Face {
    use crate::gfx::Face;
    match face {
        MFace::Var => Face::M,
        MFace::Upright => Face::R,
    }
}

/// Renders `text` as typeset math inside the box `(x, y, w, h)`, scaled down
/// to fit when needed. `align`: 0 left, 1 centre, 2 right. Returns false when
/// the text is not valid math notation (the caller can fall back to plain
/// text) or the box is too small.
///
/// Every glyph is drawn on its own baseline with `Gfx::text_at_baseline`, so
/// raised exponents and dropped subscripts stay close to their base and the
/// equation cannot drift into the lines around it.
#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
pub fn draw(
    g: &crate::gfx::Gfx,
    text: &str,
    size: f32,
    color: u32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    align: u8,
) -> bool {
    if w < 8.0 || h < 8.0 {
        return false;
    }
    let Some(node) = parse_node(text) else {
        return false;
    };
    let m = GfxMetrics(g);
    // Unhinted antialiasing: math glyphs sit at fractional sizes and
    // baselines, so hinted snapping would move them off the fraction bars
    // and radicals. The measured advances match the drawn glyphs.
    g.set_text_aa(true);
    let inner_w = (w - 4.0).max(4.0);
    let (_, b) = fit(&node, size, inner_w, h - 2.0, &m);
    let ox = match align {
        1 => x + 2.0 + (inner_w - b.w) * 0.5,
        2 => x + 2.0 + inner_w - b.w,
        _ => x + 2.0,
    };
    let oy = y + (h - (b.asc + b.desc)) * 0.5 + b.asc;
    for it in &b.items {
        match it {
            Item::Glyph { s, x: gx, y: gy, size: gs, face } => {
                let gf = face_to_gfx(*face);
                let gw = m.width(s, *face, *gs) + 8.0;
                g.text_at_baseline(s, gf, *gs, color, ox + gx, oy + gy, gw);
            }
            Item::Bar { x0, y0, x1, y1, thick } => {
                if (y1 - y0).abs() < 0.01 {
                    let left = ox + x0.min(*x1);
                    let top = oy + y0 - thick * 0.5;
                    g.fill_rect(left, top, (x1 - x0).abs().max(*thick), *thick, color);
                } else {
                    let left = ox + x0 - thick * 0.5;
                    let top = oy + y0.min(*y1);
                    g.fill_rect(left, top, *thick, (y1 - y0).abs().max(*thick), color);
                }
            }
            Item::Stroke { pts, thick } => {
                let abs: Vec<(f32, f32)> = pts.iter().map(|(px, py)| (ox + px, oy + py)).collect();
                g.stroke_polyline_round(&abs, color, *thick, 1.0);
            }
        }
    }
    g.set_text_aa(false);
    true
}

// ---------------------------------------------------------------------------
// Tests (pure parsing and layout)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake;
    impl Metrics for Fake {
        fn width(&self, text: &str, _face: MFace, px: f32) -> f32 {
            text.chars().count() as f32 * 0.56 * px
        }
        fn ascent(&self, _text: &str, _face: MFace, px: f32) -> f32 {
            0.80 * px
        }
    }

    fn flat(node: &Node, out: &mut Vec<Node>) {
        out.push(node.clone());
        match node {
            Node::Row(v) => {
                for c in v {
                    flat(c, out);
                }
            }
            Node::Paren(i) | Node::Group(i) | Node::Abs(i) | Node::Sqrt(i) => flat(i, out),
            Node::Root(a, b) | Node::Frac(a, b) => {
                flat(a, out);
                flat(b, out);
            }
            Node::Scripts(b, s, u) => {
                flat(b, out);
                if let Some(s) = s {
                    flat(s, out);
                }
                if let Some(u) = u {
                    flat(u, out);
                }
            }
            _ => {}
        }
    }

    fn glyphs(b: &LBox) -> Vec<(String, f32, f32)> {
        let mut v: Vec<(String, f32, f32)> = Vec::new();
        for it in &b.items {
            if let Item::Glyph { s, x, y, .. } = it {
                v.push((s.clone(), *x, *y));
            }
        }
        v.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
        v
    }

    #[test]
    fn caret_power_raises_a_smaller_exponent() {
        let n = parse_node("x^2").unwrap();
        let b = layout(&n, 20.0, 20.0, &Fake);
        let g = glyphs(&b);
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].0, "x");
        assert_eq!(g[1].0, "2");
        assert!((g[0].2 - 0.0).abs() < 0.01);
        // The exponent sits above the baseline.
        assert!(g[1].2 < -5.0, "exponent baseline {}", g[1].2);
        assert!(b.asc > 0.80 * 20.0 + 2.0, "raised exponent extends the ascent: {}", b.asc);
        // `^(n+1)` drops the parentheses and raises the whole group.
        let n = parse_node("x^(n+1)").unwrap();
        let b = layout(&n, 20.0, 20.0, &Fake);
        let g = glyphs(&b);
        let names: Vec<&str> = g.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(names, vec!["x", "n", "+", "1"]);
        assert!(g[1].2 < -5.0 && g[3].2 < -5.0);
    }

    #[test]
    fn slash_makes_a_stacked_fraction() {
        let n = parse_node("1/2").unwrap();
        let b = layout(&n, 20.0, 20.0, &Fake);
        let g = glyphs(&b);
        assert_eq!(g.len(), 2);
        let one = &g[0];
        let two = &g[1];
        assert_eq!(one.0, "1");
        assert_eq!(two.0, "2");
        assert!(one.2 < -4.0, "numerator baseline {} should be above the axis", one.2);
        assert!(two.2 > 4.0, "denominator baseline {} should be below the axis", two.2);
        let bars: Vec<(f32, f32)> = b
            .items
            .iter()
            .filter_map(|it| match it {
                Item::Bar { y0, .. } => Some((*y0, 0.0)),
                _ => None,
            })
            .collect();
        assert_eq!(bars.len(), 1);
        assert!(one.2 < bars[0].0 && bars[0].0 < two.2, "bar {} sits between {} and {}", bars[0].0, one.2, two.2);
        // The fraction is narrower than an inline "1 / 2" would be but wider
        // than one digit, and it is centred.
        assert!(b.w >= 0.56 * 20.0 && b.w < 2.0 * 20.0);
        // `(a+b)/(c+d)` strips the parentheses around both sides.
        let n = parse_node("(a+b)/(c+d)").unwrap();
        let mut all = Vec::new();
        flat(&n, &mut all);
        assert!(all.iter().any(|x| matches!(x, Node::Frac(_, _))));
        assert!(!all.iter().any(|x| matches!(x, Node::Paren(_))), "no parentheses inside a fraction: {all:?}");
    }

    #[test]
    fn sqrt_and_root_draw_radicals() {
        let n = parse_node("sqrt(16)").unwrap();
        let b = layout(&n, 20.0, 20.0, &Fake);
        assert!(matches!(n, Node::Sqrt(_)));
        let g = glyphs(&b);
        let names: Vec<&str> = g.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(names, vec!["16"]);
        // The parentheses of sqrt(...) are dropped: the radical is drawn instead.
        assert!(b.items.iter().any(|it| matches!(it, Item::Stroke { .. })));
        let mut all = Vec::new();
        flat(&n, &mut all);
        assert!(!all.iter().any(|x| matches!(x, Node::Paren(_))));
        let root = parse_node("root(3, x)").unwrap();
        let b = layout(&root, 20.0, 20.0, &Fake);
        let names: Vec<String> = glyphs(&b).into_iter().map(|x| x.0).collect();
        assert_eq!(names, vec!["3", "x"]);
        assert!(b.items.iter().any(|it| matches!(it, Item::Stroke { .. })));
    }

    #[test]
    fn ascii_math_names_and_bars_become_symbols() {
        let n = parse_node("alpha/beta + pi").unwrap();
        let b = layout(&n, 20.0, 20.0, &Fake);
        let names: Vec<String> = glyphs(&b).into_iter().map(|x| x.0).collect();
        assert_eq!(names, vec!["α", "β", "+", "π"]);
        let n = parse_node("|x - 1|").unwrap();
        assert!(matches!(n, Node::Abs(_)));
        let b = layout(&n, 20.0, 20.0, &Fake);
        let names: Vec<String> = glyphs(&b).into_iter().map(|x| x.0).collect();
        assert!(!names.iter().any(|s| s == "|"));
        let verticals = b
            .items
            .iter()
            .filter(|it| matches!(it, Item::Bar { x0, x1, .. } if (x1 - x0).abs() < 0.01))
            .count();
        assert_eq!(verticals, 2);
    }

    #[test]
    fn subscripts_superscripts_and_relations() {
        let n = parse_node("x_i^2 = 4").unwrap();
        let mut all = Vec::new();
        flat(&n, &mut all);
        assert!(all.iter().any(|x| matches!(x, Node::Scripts(_, Some(_), Some(_)))));
        let b = layout(&n, 20.0, 20.0, &Fake);
        let g = glyphs(&b);
        // x, then the raised 2 and the dropped i at one script position,
        // then = and 4.
        let names: Vec<&str> = g.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(names, vec!["x", "2", "i", "=", "4"]);
        assert!(g[1].2 < -5.0, "superscript above the baseline: {}", g[1].2);
        assert!(g[2].2 > 2.0, "subscript below the baseline: {}", g[2].2);
        assert!((g[1].1 - g[2].1).abs() < 0.01, "scripts share one left edge");
        // A unary minus has no space around it, a binary minus does.
        let unary = layout(&parse_node("-x").unwrap(), 20.0, 20.0, &Fake);
        let binary = layout(&parse_node("x - y").unwrap(), 20.0, 20.0, &Fake);
        let ug = glyphs(&unary);
        let bg = glyphs(&binary);
        let ugap = ug[1].1 - (ug[0].1 + 0.56 * 20.0);
        let bgap = bg[2].1 - (bg[1].1 + 0.56 * 20.0);
        assert!(ugap < 2.0, "tight unary gap {ugap}");
        assert!(bgap > 4.0, "spaced binary gap {bgap}");
    }

    #[test]
    fn function_call_is_one_unit_before_a_fraction() {
        // sin(x)/x draws sin(x) over x, not sin times (x/x).
        let n = parse_node("sin(x)/x").unwrap();
        let Node::Frac(num, den) = &n else {
            panic!("expected a fraction, got {n:?}");
        };
        let mut left = Vec::new();
        flat(num, &mut left);
        assert!(left.iter().any(|x| matches!(x, Node::Atom(a) if a == "sin")));
        assert!(left.iter().any(|x| matches!(x, Node::Paren(_))), "numerator keeps (x): {left:?}");
        let mut right = Vec::new();
        flat(den, &mut right);
        assert_eq!(right, vec![Node::Atom("x".to_string())]);
        // sqrt(...) is a single unit too.
        let n = parse_node("1/sqrt(x)").unwrap();
        assert!(matches!(n, Node::Frac(_, inner) if matches!(*inner, Node::Sqrt(_))));
    }

    #[test]
    fn long_equations_scale_down_to_fit() {
        let node = parse_node("(a+b+c+d+e+f)/(g+h+i+j+k) + sqrt(x^2 + y^2) = 12345").unwrap();
        let (_, full) = fit(&node, 16.0, 4000.0, 4000.0, &Fake);
        assert!(full.w > 200.0 && full.asc + full.desc > 30.0, "test equation is large: {} x {}", full.w, full.asc + full.desc);
        let (s, b) = fit(&node, 16.0, 180.0, 30.0, &Fake);
        assert!(s < 16.0, "must shrink: {s}");
        assert!(b.w <= 180.0 + 0.01, "width {} fits 180", b.w);
        assert!(b.asc + b.desc <= 30.0 + 0.01, "height {} fits 30", b.asc + b.desc);
        // A short equation keeps its size.
        let (s2, b2) = fit(&parse_node("x^2").unwrap(), 16.0, 300.0, 40.0, &Fake);
        assert_eq!(s2, 16.0);
        assert!(b2.w < 60.0);
    }

    #[test]
    fn engine_syntax_is_typeset_too() {
        // Functions with digits in their names stay whole.
        let b = layout(&parse_node("log2(8) = 3").unwrap(), 20.0, 20.0, &Fake);
        let names: Vec<String> = glyphs(&b).into_iter().map(|x| x.0).collect();
        assert_eq!(names, vec!["log2", "(", "8", ")", "=", "3"]);
        // Postfix factorial and percent sit tight against their value.
        let b = layout(&parse_node("5! = 120").unwrap(), 20.0, 20.0, &Fake);
        let g = glyphs(&b);
        let names: Vec<&str> = g.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(names, vec!["5", "!", "=", "120"]);
        let gap = g[1].1 - (g[0].1 + 0.56 * 20.0);
        assert!(gap.abs() < 0.01, "factorial sits tight: {gap}");
        let b = layout(&parse_node("50% * 80 = 40").unwrap(), 20.0, 20.0, &Fake);
        let g = glyphs(&b);
        let names: Vec<&str> = g.iter().map(|x| x.0.as_str()).collect();
        assert!(names.contains(&"%") && names.contains(&"·"));
        // Scientific notation is one upright number.
        let b = layout(&parse_node("1.2e-9 = 0").unwrap(), 20.0, 20.0, &Fake);
        let names: Vec<String> = glyphs(&b).into_iter().map(|x| x.0).collect();
        assert_eq!(names, vec!["1.2e-9", "=", "0"]);
        // `cbrt`, `atan2` and `sinh` are functions, not products of letters.
        for src in ["cbrt(-8) = -2", "atan2(1, 1) = 0.7853981634", "sinh(0) = 0", "root(3, -27) = -3"] {
            let node = parse_node(src).unwrap_or_else(|| panic!("cannot parse {src}"));
            let b = layout(&node, 16.0, 16.0, &Fake);
            assert!(b.w > 0.0, "{src}");
        }
        let b = layout(&parse_node("cbrt(-8) = -2").unwrap(), 20.0, 20.0, &Fake);
        let names: Vec<String> = glyphs(&b).into_iter().map(|x| x.0).collect();
        assert_eq!(names[0], "cbrt");
    }

    #[test]
    fn rejects_input_that_is_not_math() {
        assert!(parse_node("").is_none());
        assert!(parse_node("x^").is_none());
        assert!(parse_node("(x+1").is_none());
        assert!(parse_node("1/").is_none());
        assert!(parse_node("a # b").is_none());
        assert!(parse_node("sqrt(").is_none());
        assert!(parse_node("hello world").is_some()); // letters are variables
    }
}
