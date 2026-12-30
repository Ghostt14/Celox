//! Math expression parser and evaluator, written by hand instead of pulling in
//! a crate.
//!
//! Supports:
//! - `+ - * / ^`, `**` as power, unary minus, `!` factorial, `%` percent
//! - parentheses `()`, brackets `[]`, braces `{}` and `|x|` absolute value
//! - implicit multiplication: `2x`, `4(5)`, `(x+1)(x-1)`, `2pi`, `x sin(x)`
//! - products written without a sign: `xy`, `2xyz`, `x(x+1)`
//! - `2x2` and `2 x 2`: `x` between two numbers is a times sign (`4`)
//! - copied superscripts: `²`, `³`, `x⁻²` and `(x−h) 2` read as powers
//! - functions without brackets (`sin x`, `sin 2x`) and `sin^2(x)`
//! - constants: `pi`, `tau`, `phi`, `e`, `inf`
//! - scientific functions: sin cos tan asin acos atan atan2 sinh cosh tanh
//!   asinh acosh atanh sech csch coth sind cosd tand sec csc cot sqrt cbrt
//!   root abs ln log log2 log10 exp floor ceil round trunc sign deg rad
//!   min max pow hypot mod gamma ncr npr
//! - single-letter parameters in equations (`h`, `k`, `r`, `a`, `b`, ...)
//! - implicit equations in `x`, `y` and `z` (`(x-1)^2 + (y-2)^2 = 4`),
//!   graphed as 2D curves or 3D surfaces
//! - graphs: an expression with `x` is a 2D graph `y = f(x)`; with `x` and
//!   `y` it is a 3D graph `z = f(x, y)`. `y = ...`, `f(x) = ...`, `z = ...`
//!   and `f(x, y) = ...` prefixes are accepted too. `z` is always the z axis,
//!   not a parameter. `y = x + z` is a 3D plane. Equations with `z` are 3D
//!   implicit surfaces.
//! - a leading `=` is ignored (`=2+2` is 4)
//! - arithmetic problems (division by zero, values outside a domain, numbers
//!   too large to show) give a clear `MathError` instead of a wrong number
//! - results list the parameters they used and the stand-in values assumed
//!   for them, so the UI can show that the graph uses assumed values.
//!
//! Pure logic, unit tested.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Var {
    X,
    Y,
    Z,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Func {
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Atan2,
    Sinh,
    Cosh,
    Tanh,
    Asinh,
    Acosh,
    Atanh,
    Sech,
    Csch,
    Coth,
    Sind,
    Cosd,
    Tand,
    Sec,
    Csc,
    Cot,
    Sqrt,
    Cbrt,
    Abs,
    Ln,
    Log,
    Log2,
    Log10,
    Exp,
    Floor,
    Ceil,
    Round,
    Trunc,
    Sign,
    Deg,
    Rad,
    Min,
    Max,
    Pow,
    Hypot,
    Mod,
    Gamma,
    Root,
    Ncr,
    Npr,
}

#[derive(Debug, Clone)]
pub enum Expr {
    Num(f64),
    Var(Var),
    /// A single-letter parameter such as `h`, `k` or `r`. It gets a fixed
    /// stand-in value so an equation with symbols can still be drawn.
    Param(char),
    Neg(Box<Expr>),
    Bin(BinOp, Box<Expr>, Box<Expr>),
    Call(Func, Vec<Expr>),
    Fact(Box<Expr>),
    Percent(Box<Expr>),
}

/// Stand-in value of a single-letter parameter: `h`, `k`, `b`, `c` and `n`
/// are 0 (centres and offsets), every other letter is 1 (radius, scale).
fn param_default(c: char) -> f64 {
    match c.to_ascii_lowercase() {
        'b' | 'c' | 'h' | 'k' | 'n' => 0.0,
        _ => 1.0,
    }
}

/// Why a valid math expression has no finite result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MathError {
    DivisionByZero,
    Domain,
    Overflow,
}

impl MathError {
    /// Short title shown in the result row.
    pub fn message(self) -> &'static str {
        match self {
            MathError::DivisionByZero => "Division by zero",
            MathError::Domain => "No real result",
            MathError::Overflow => "Result is too large",
        }
    }

    /// One or two short sentences shown in the Tab preview.
    pub fn help(self) -> &'static str {
        match self {
            MathError::DivisionByZero => {
                "A number divided by zero has no result. Check that no denominator is 0, and that tan, sec, csc and cot do not hit their poles."
            }
            MathError::Domain => {
                "The value is outside the domain of a function. sqrt needs x >= 0, ln, log, log2 and log10 need x > 0, and asin or acos need x from -1 to 1. Use cbrt(x) or root(3, x) for a cube root of a negative number."
            }
            MathError::Overflow => {
                "The result is too large to show. Check for a very large exponent, or a factorial above 170!."
            }
        }
    }
}

/// What a query means as math: a number, a 2D curve, a 3D surface, an
/// implicit equation in `x`, `y` and `z`, or a math problem to explain.
#[derive(Debug, Clone, PartialEq)]
pub enum MathResult {
    Value(f64),
    Graph {
        expr: String,
        is_3d: bool,
        /// Single-letter parameters used, with the stand-in value assumed.
        params: Vec<(char, f64)>,
    },
    /// `lhs = rhs` with `x`, `y` and/or `z` on either side, e.g. a circle or
    /// a sphere. `is_3d` is true when `z` is used.
    Implicit {
        lhs: String,
        rhs: String,
        is_3d: bool,
        params: Vec<(char, f64)>,
    },
    /// The query is valid math, but it has no finite result (division by
    /// zero, outside a function domain, or too large). The UI explains it.
    Error(MathError),
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    LParen,
    RParen,
    Comma,
    Bang,
    Percent,
    /// Opening and closing bars of an absolute value: `|x - 1|`.
    BarOpen,
    BarClose,
}

/// One superscript character as its plain form.
fn sup_char(c: char) -> Option<char> {
    Some(match c {
        '⁰' => '0',
        '¹' => '1',
        '²' => '2',
        '³' => '3',
        '⁴' => '4',
        '⁵' => '5',
        '⁶' => '6',
        '⁷' => '7',
        '⁸' => '8',
        '⁹' => '9',
        '⁻' => '-',
        '⁺' => '+',
        _ => return None,
    })
}

/// Replaces common Unicode math signs and `**` with their plain forms, turns
/// superscript runs (`x⁻²`) into `^` powers, and turns a flattened superscript
/// after a letter group (`(x−h) 2`) into `^2`.
fn normalize(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len() + 8);
    // One flag per open bracket: does the group contain a letter?
    let mut groups: Vec<bool> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if matches!(c, '(' | '[' | '{') {
            groups.push(false);
            out.push(c);
            i += 1;
            continue;
        }
        if matches!(c, ')' | ']' | '}') {
            let had_letter = groups.pop().unwrap_or(false);
            out.push(c);
            i += 1;
            if had_letter {
                let mut j = i;
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
                if j < chars.len() && (chars[j] == '2' || chars[j] == '3') {
                    let after = chars.get(j + 1).copied();
                    let part_of_word = after
                        .map(|n| n.is_alphanumeric() || n == '.' || n == '(' || n == '[' || n == '{')
                        .unwrap_or(false);
                    if !part_of_word {
                        out.push('^');
                        out.push(chars[j]);
                        i = j + 1;
                    }
                }
            }
            continue;
        }
        if sup_char(c).is_some() {
            // A whole run of superscript digits and signs is one power:
            // `x²` -> `x^2`, `x⁻²` -> `x^-2`.
            let mut sup = String::new();
            let mut j = i;
            while j < chars.len() {
                match sup_char(chars[j]) {
                    Some(m) => {
                        sup.push(m);
                        j += 1;
                    }
                    None => break,
                }
            }
            while out.ends_with(' ') {
                out.pop();
            }
            out.push('^');
            out.push_str(&sup);
            i = j;
            continue;
        }
        match c {
            '×' | '·' | '⋅' | '∙' | '✕' | '✖' => out.push('*'),
            '÷' => out.push('/'),
            '−' | '–' | '—' | '﹣' | '－' => out.push('-'),
            'π' => out.push_str("pi"),
            '√' => out.push_str("sqrt"),
            '∞' => out.push_str("inf"),
            '^' => {
                // `r ^2` and `r^2` are the same power.
                while out.ends_with(' ') {
                    out.pop();
                }
                out.push('^');
            }
            '*' if i + 1 < chars.len() && chars[i + 1] == '*' => {
                out.push('^');
                i += 1;
            }
            c => {
                if c.is_alphabetic() {
                    if let Some(last) = groups.last_mut() {
                        *last = true;
                    }
                }
                out.push(c);
            }
        }
        i += 1;
    }
    out
}

/// Reads a number from the start of `chars`. Returns the value and the number
/// of characters used.
fn read_number(chars: &[char]) -> Option<(f64, usize)> {
    let mut i = 0;
    let mut seen_dot = false;
    let mut digits = 0;
    while i < chars.len() {
        let d = chars[i];
        if d.is_ascii_digit() {
            i += 1;
            digits += 1;
        } else if d == '.' && !seen_dot {
            seen_dot = true;
            i += 1;
        } else {
            break;
        }
    }
    if digits == 0 {
        return None;
    }
    // Scientific notation: e/E, optional sign, at least one digit.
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
            i = j;
        }
    }
    let text: String = chars[..i].iter().collect();
    let n: f64 = text.parse().ok()?;
    Some((n, i))
}

fn tokenize(s: &str) -> Option<Vec<Tok>> {
    let chars: Vec<char> = s.chars().collect();
    let mut toks = Vec::new();
    let mut in_bar = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '+' => {
                toks.push(Tok::Plus);
                i += 1;
            }
            '-' => {
                toks.push(Tok::Minus);
                i += 1;
            }
            '*' => {
                toks.push(Tok::Star);
                i += 1;
            }
            '/' => {
                toks.push(Tok::Slash);
                i += 1;
            }
            '^' => {
                toks.push(Tok::Caret);
                i += 1;
            }
            '(' | '[' | '{' => {
                toks.push(Tok::LParen);
                i += 1;
            }
            ')' | ']' | '}' => {
                toks.push(Tok::RParen);
                i += 1;
            }
            ',' => {
                toks.push(Tok::Comma);
                i += 1;
            }
            '!' => {
                toks.push(Tok::Bang);
                i += 1;
            }
            '%' => {
                toks.push(Tok::Percent);
                i += 1;
            }
            '|' => {
                // The first bar opens an absolute value, the next one closes
                // it, so a closing bar is never read as a times sign.
                if in_bar {
                    toks.push(Tok::BarClose);
                } else {
                    toks.push(Tok::BarOpen);
                }
                in_bar = !in_bar;
                i += 1;
            }
            '0'..='9' | '.' => {
                let (n, used) = read_number(&chars[i..])?;
                toks.push(Tok::Num(n));
                i += used;
            }
            c if c.is_alphabetic() || c == '_' => {
                // `2x2` or `2 x 2`: x between two numbers is a times sign.
                if (c == 'x' || c == 'X') && matches!(toks.last(), Some(Tok::Num(_))) {
                    let mut j = i + 1;
                    while j < chars.len() && chars[j].is_whitespace() {
                        j += 1;
                    }
                    if j < chars.len() && chars[j].is_ascii_digit() {
                        toks.push(Tok::Star);
                        i += 1;
                        continue;
                    }
                }
                let start = i;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let run: String = chars[start..i].iter().collect::<String>().to_lowercase();
                if run.contains('_') {
                    return None;
                }
                // `20% of 50` is `20% * 50`.
                if run == "of" && matches!(toks.last(), Some(Tok::Percent)) {
                    toks.push(Tok::Star);
                    continue;
                }
                if known_name(&run)
                    || (run.chars().count() == 1 && run.chars().all(|ch| ch.is_alphabetic()))
                {
                    toks.push(Tok::Ident(run));
                    continue;
                }
                // Not a known word: split it into known names, single-letter
                // variables/parameters and numbers. `xy` is x*y, `sinx` is
                // sin(x), `log2x` is log2(x) and `x2` is x*2.
                let rc: Vec<char> = run.chars().collect();
                let mut p = 0;
                while p < rc.len() {
                    let mut hit: Option<(usize, String)> = None;
                    for len in (1..=rc.len() - p).rev() {
                        let sub: String = rc[p..p + len].iter().collect();
                        if known_name(&sub) {
                            hit = Some((len, sub));
                            break;
                        }
                    }
                    if let Some((len, word)) = hit {
                        toks.push(Tok::Ident(word));
                        p += len;
                        continue;
                    }
                    let ch = rc[p];
                    if ch.is_ascii_digit() || ch == '.' {
                        let (n, used) = read_number(&rc[p..])?;
                        toks.push(Tok::Num(n));
                        p += used;
                        continue;
                    }
                    if ch.is_alphabetic() {
                        toks.push(Tok::Ident(ch.to_string()));
                        p += 1;
                        continue;
                    }
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some(toks)
}

fn constant(name: &str) -> Option<f64> {
    Some(match name {
        "pi" => std::f64::consts::PI,
        "tau" => std::f64::consts::TAU,
        "phi" => 1.618_033_988_749_895,
        "e" => std::f64::consts::E,
        "inf" | "infinity" => f64::INFINITY,
        _ => return None,
    })
}

fn func_by_name(name: &str) -> Option<Func> {
    Some(match name {
        "sin" => Func::Sin,
        "cos" => Func::Cos,
        "tan" => Func::Tan,
        "asin" | "arcsin" => Func::Asin,
        "acos" | "arccos" => Func::Acos,
        "atan" | "arctan" => Func::Atan,
        "atan2" => Func::Atan2,
        "sinh" => Func::Sinh,
        "cosh" => Func::Cosh,
        "tanh" => Func::Tanh,
        "asinh" | "arsinh" => Func::Asinh,
        "acosh" | "arcosh" => Func::Acosh,
        "atanh" | "artanh" => Func::Atanh,
        "sech" => Func::Sech,
        "csch" | "cosech" => Func::Csch,
        "coth" => Func::Coth,
        "sind" => Func::Sind,
        "cosd" => Func::Cosd,
        "tand" => Func::Tand,
        "sec" => Func::Sec,
        "csc" | "cosec" => Func::Csc,
        "cot" => Func::Cot,
        "sqrt" => Func::Sqrt,
        "cbrt" => Func::Cbrt,
        "abs" => Func::Abs,
        "ln" => Func::Ln,
        "log" => Func::Log,
        "log2" => Func::Log2,
        "log10" => Func::Log10,
        "exp" => Func::Exp,
        "floor" => Func::Floor,
        "ceil" | "ceiling" => Func::Ceil,
        "round" => Func::Round,
        "trunc" => Func::Trunc,
        "sign" | "sgn" => Func::Sign,
        "deg" => Func::Deg,
        "rad" => Func::Rad,
        "min" => Func::Min,
        "max" => Func::Max,
        "pow" => Func::Pow,
        "hypot" => Func::Hypot,
        "mod" => Func::Mod,
        "gamma" => Func::Gamma,
        "root" => Func::Root,
        "ncr" => Func::Ncr,
        "npr" => Func::Npr,
        _ => return None,
    })
}

/// True for a known constant or function name.
fn known_name(name: &str) -> bool {
    constant(name).is_some() || func_by_name(name).is_some()
}

fn arity_ok(f: Func, n: usize) -> bool {
    match f {
        Func::Log => n == 1 || n == 2,
        Func::Min | Func::Max => (1..=8).contains(&n),
        Func::Atan2 | Func::Pow | Func::Hypot | Func::Mod | Func::Root | Func::Ncr | Func::Npr => n == 2,
        _ => n == 1,
    }
}

fn starts_primary(t: &Tok) -> bool {
    matches!(t, Tok::Num(_) | Tok::Ident(_) | Tok::LParen | Tok::BarOpen)
}

/// True for a primary that can continue the argument of a function written
/// without brackets (`sin 2x`): numbers, groups and values, but not another
/// function name.
fn starts_plain_primary(t: &Tok) -> bool {
    match t {
        Tok::Num(_) | Tok::LParen | Tok::BarOpen => true,
        Tok::Ident(name) => func_by_name(name).is_none(),
        _ => false,
    }
}

const MAX_DEPTH: u32 = 96;

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
    depth: u32,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }

    fn expr(&mut self) -> Option<Expr> {
        let mut v = self.term()?;
        loop {
            match self.peek() {
                Some(Tok::Plus) => {
                    self.next();
                    let r = self.term()?;
                    v = Expr::Bin(BinOp::Add, Box::new(v), Box::new(r));
                }
                Some(Tok::Minus) => {
                    self.next();
                    let r = self.term()?;
                    v = Expr::Bin(BinOp::Sub, Box::new(v), Box::new(r));
                }
                _ => break,
            }
        }
        Some(v)
    }

    fn term(&mut self) -> Option<Expr> {
        let mut v = self.unary()?;
        loop {
            match self.peek() {
                Some(Tok::Star) => {
                    self.next();
                    let r = self.unary()?;
                    v = Expr::Bin(BinOp::Mul, Box::new(v), Box::new(r));
                }
                Some(Tok::Slash) => {
                    self.next();
                    let r = self.unary()?;
                    v = Expr::Bin(BinOp::Div, Box::new(v), Box::new(r));
                }
                // `10 mod 3`, `5 ncr 2`, `5 npr 2`: word operators with the
                // same precedence as `*` and `/`.
                Some(Tok::Ident(name)) if matches!(name.as_str(), "mod" | "ncr" | "npr") => {
                    let f = func_by_name(name).unwrap();
                    self.next();
                    let r = self.unary()?;
                    v = Expr::Call(f, vec![v, r]);
                }
                Some(t) if starts_primary(t) => {
                    // Implicit multiplication: 2x, 4(5), (x+1)(x-1), 2pi, x sin(x).
                    let r = self.unary()?;
                    v = Expr::Bin(BinOp::Mul, Box::new(v), Box::new(r));
                }
                _ => break,
            }
        }
        Some(v)
    }

    fn unary(&mut self) -> Option<Expr> {
        // Guards the stack against deeply nested brackets and long power
        // chains: an expression that needs more than MAX_DEPTH steps is
        // refused instead of overflowing the stack.
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            self.depth -= 1;
            return None;
        }
        let r = match self.peek() {
            Some(Tok::Plus) => {
                self.next();
                self.unary()
            }
            Some(Tok::Minus) => {
                self.next();
                self.unary().map(|e| Expr::Neg(Box::new(e)))
            }
            _ => self.power(),
        };
        self.depth -= 1;
        r
    }

    fn power(&mut self) -> Option<Expr> {
        let base = self.postfix()?;
        if let Some(Tok::Caret) = self.peek() {
            self.next();
            // Right associative, and the exponent may be signed: 2^-3, 2^3^2.
            let exp = self.unary()?;
            Some(Expr::Bin(BinOp::Pow, Box::new(base), Box::new(exp)))
        } else {
            Some(base)
        }
    }

    fn postfix(&mut self) -> Option<Expr> {
        let mut e = self.primary()?;
        loop {
            match self.peek() {
                Some(Tok::Bang) => {
                    self.next();
                    e = Expr::Fact(Box::new(e));
                }
                Some(Tok::Percent) => {
                    self.next();
                    e = Expr::Percent(Box::new(e));
                }
                _ => break,
            }
        }
        Some(e)
    }

    /// Argument of a function written without brackets: everything up to the
    /// next `+`, `-`, `*`, `/` or function name. `sin 2x` is sin(2*x) and
    /// `sin x cos x` is sin(x) * cos(x).
    fn fn_arg(&mut self) -> Option<Expr> {
        let mut v = self.unary()?;
        while let Some(t) = self.peek() {
            if !starts_plain_primary(t) {
                break;
            }
            let r = self.unary()?;
            v = Expr::Bin(BinOp::Mul, Box::new(v), Box::new(r));
        }
        Some(v)
    }

    fn primary(&mut self) -> Option<Expr> {
        match self.next()? {
            Tok::Num(n) => Some(Expr::Num(n)),
            Tok::LParen => {
                let e = self.expr()?;
                match self.next()? {
                    Tok::RParen => Some(e),
                    _ => None,
                }
            }
            Tok::BarOpen => {
                // |x - 1| is abs(x - 1).
                let e = self.expr()?;
                match self.next()? {
                    Tok::BarClose => Some(Expr::Call(Func::Abs, vec![e])),
                    _ => None,
                }
            }
            Tok::Ident(name) => {
                match name.as_str() {
                    "x" => return Some(Expr::Var(Var::X)),
                    "y" => return Some(Expr::Var(Var::Y)),
                    "z" => return Some(Expr::Var(Var::Z)),
                    _ => {}
                }
                if let Some(v) = constant(&name) {
                    return Some(Expr::Num(v));
                }
                // A lone letter (not x, y, e or a function) is a parameter.
                let mut chars = name.chars();
                if let (Some(c), None) = (chars.next(), chars.next()) {
                    if c.is_alphabetic() {
                        return Some(Expr::Param(c));
                    }
                }
                let f = func_by_name(&name)?;
                // `sin^2(x)` and `sin^2 x`: the power applies to the function
                // value, so it is (sin(x))^2.
                let power = if let Some(Tok::Caret) = self.peek() {
                    self.next();
                    Some(self.unary()?)
                } else {
                    None
                };
                let call = if matches!(self.peek(), Some(Tok::LParen)) {
                    self.next();
                    let mut args: Vec<Expr> = Vec::new();
                    if matches!(self.peek(), Some(Tok::RParen)) {
                        self.next();
                    } else {
                        loop {
                            args.push(self.expr()?);
                            match self.next()? {
                                Tok::Comma => continue,
                                Tok::RParen => break,
                                _ => return None,
                            }
                        }
                    }
                    if !arity_ok(f, args.len()) {
                        return None;
                    }
                    Expr::Call(f, args)
                } else {
                    // A function without brackets: `sin x` is sin(x),
                    // `sin 2x` is sin(2*x).
                    let arg = self.fn_arg()?;
                    if !arity_ok(f, 1) {
                        return None;
                    }
                    Expr::Call(f, vec![arg])
                };
                if let Some(exp) = power {
                    Some(Expr::Bin(BinOp::Pow, Box::new(call), Box::new(exp)))
                } else {
                    Some(call)
                }
            }
            _ => None,
        }
    }
}

fn gamma(z: f64) -> f64 {
    // Lanczos approximation (g = 7, n = 9).
    const G: f64 = 7.0;
    const P: [f64; 9] = [
        0.999_999_999_999_809_93,
        676.520_368_121_885_1,
        -1_259.139_216_722_402_8,
        771.323_428_777_653_1,
        -176.615_029_162_140_6,
        12.507_343_278_686_905,
        -0.138_571_095_265_720_12,
        9.984_369_578_019_572e-6,
        1.505_632_735_149_311_6e-7,
    ];
    if z < 0.5 {
        return std::f64::consts::PI / ((std::f64::consts::PI * z).sin() * gamma(1.0 - z));
    }
    let z = z - 1.0;
    let mut x = P[0];
    for (i, p) in P.iter().enumerate().skip(1) {
        x += p / (z + i as f64);
    }
    let t = z + G + 0.5;
    (2.0 * std::f64::consts::PI).sqrt() * t.powf(z + 0.5) * (-t).exp() * x
}

fn factorial(n: f64) -> f64 {
    if !n.is_finite() || n < 0.0 {
        return f64::NAN;
    }
    if n.fract() == 0.0 {
        if n > 170.0 {
            return f64::INFINITY;
        }
        let mut v = 1.0;
        let mut i = 2u32;
        while i <= n as u32 {
            v *= i as f64;
            i += 1;
        }
        v
    } else {
        gamma(n + 1.0)
    }
}

fn sind(x: f64) -> f64 {
    let r = x.rem_euclid(360.0);
    if (r - 0.0).abs() < 1e-12 || (r - 180.0).abs() < 1e-12 || (r - 360.0).abs() < 1e-12 {
        0.0
    } else if (r - 90.0).abs() < 1e-12 {
        1.0
    } else if (r - 270.0).abs() < 1e-12 {
        -1.0
    } else {
        r.to_radians().sin()
    }
}

fn cosd(x: f64) -> f64 {
    let r = x.rem_euclid(360.0);
    if (r - 0.0).abs() < 1e-12 || (r - 360.0).abs() < 1e-12 {
        1.0
    } else if (r - 90.0).abs() < 1e-12 || (r - 270.0).abs() < 1e-12 {
        0.0
    } else if (r - 180.0).abs() < 1e-12 {
        -1.0
    } else {
        r.to_radians().cos()
    }
}

fn tand(x: f64) -> f64 {
    let r = x.rem_euclid(360.0);
    if (r - 0.0).abs() < 1e-12 || (r - 180.0).abs() < 1e-12 || (r - 360.0).abs() < 1e-12 {
        0.0
    } else if (r - 90.0).abs() < 1e-12 || (r - 270.0).abs() < 1e-12 {
        f64::INFINITY
    } else {
        r.to_radians().tan()
    }
}

/// Real n-th root of x: odd roots of negative numbers are real.
fn real_root(n: f64, x: f64) -> f64 {
    if n == 0.0 || !n.is_finite() || !x.is_finite() {
        return f64::NAN;
    }
    if x < 0.0 {
        let odd = (n - n.round()).abs() < 1e-9 && (n.round() as i64).rem_euclid(2) == 1;
        if !odd {
            return f64::NAN;
        }
        return -(-x).powf(1.0 / n);
    }
    x.powf(1.0 / n)
}

fn eval_func(f: Func, a: &[f64]) -> f64 {
    let x = a.first().copied().unwrap_or(f64::NAN);
    let y = a.get(1).copied().unwrap_or(f64::NAN);
    match f {
        Func::Sin => x.sin(),
        Func::Cos => x.cos(),
        Func::Tan => x.tan(),
        Func::Asin => x.asin(),
        Func::Acos => x.acos(),
        Func::Atan => x.atan(),
        Func::Atan2 => x.atan2(y),
        Func::Sinh => x.sinh(),
        Func::Cosh => x.cosh(),
        Func::Tanh => x.tanh(),
        Func::Asinh => x.asinh(),
        Func::Acosh => x.acosh(),
        Func::Atanh => x.atanh(),
        Func::Sech => 1.0 / x.cosh(),
        Func::Csch => 1.0 / x.sinh(),
        Func::Coth => x.cosh() / x.sinh(),
        Func::Sind => sind(x),
        Func::Cosd => cosd(x),
        Func::Tand => tand(x),
        Func::Sec => 1.0 / x.cos(),
        Func::Csc => 1.0 / x.sin(),
        Func::Cot => x.cos() / x.sin(),
        Func::Sqrt => x.sqrt(),
        Func::Cbrt => x.cbrt(),
        Func::Abs => x.abs(),
        Func::Ln => x.ln(),
        Func::Log => {
            if a.len() == 1 {
                x.log10()
            } else {
                x.ln() / y.ln()
            }
        }
        Func::Log2 => x.log2(),
        Func::Log10 => x.log10(),
        Func::Exp => x.exp(),
        Func::Floor => x.floor(),
        Func::Ceil => x.ceil(),
        Func::Round => x.round(),
        Func::Trunc => x.trunc(),
        Func::Sign => {
            if x.is_nan() {
                f64::NAN
            } else if x > 0.0 {
                1.0
            } else if x < 0.0 {
                -1.0
            } else {
                0.0
            }
        }
        Func::Deg => x.to_degrees(),
        Func::Rad => x.to_radians(),
        Func::Min => a.iter().cloned().fold(f64::INFINITY, f64::min),
        Func::Max => a.iter().cloned().fold(f64::NEG_INFINITY, f64::max),
        Func::Pow => x.powf(y),
        Func::Hypot => x.hypot(y),
        Func::Mod => {
            if y == 0.0 {
                f64::NAN
            } else {
                x - y * (x / y).floor()
            }
        }
        Func::Gamma => gamma(x),
        Func::Root => real_root(x, y),
        Func::Ncr => factorial(x) / (factorial(y) * factorial(x - y)),
        Func::Npr => factorial(x) / factorial(x - y),
    }
}

impl Expr {
    /// Evaluates the expression for `(x, y, z)`. Invalid operations give NaN
    /// or infinity; callers check `is_finite`.
    pub fn eval3(&self, x: f64, y: f64, z: f64) -> f64 {
        match self {
            Expr::Num(n) => *n,
            Expr::Var(Var::X) => x,
            Expr::Var(Var::Y) => y,
            Expr::Var(Var::Z) => z,
            Expr::Param(c) => param_default(*c),
            Expr::Neg(e) => -e.eval3(x, y, z),
            Expr::Bin(op, a, b) => {
                let a = a.eval3(x, y, z);
                let b = b.eval3(x, y, z);
                match op {
                    BinOp::Add => a + b,
                    BinOp::Sub => a - b,
                    BinOp::Mul => a * b,
                    BinOp::Div => a / b,
                    BinOp::Pow => a.powf(b),
                }
            }
            Expr::Call(f, args) => {
                let v: Vec<f64> = args.iter().map(|e| e.eval3(x, y, z)).collect();
                eval_func(*f, &v)
            }
            Expr::Fact(e) => factorial(e.eval3(x, y, z)),
            Expr::Percent(e) => e.eval3(x, y, z) / 100.0,
        }
    }

    /// Evaluates the expression for `(x, y)` with `z = 0`.
    pub fn eval(&self, x: f64, y: f64) -> f64 {
        self.eval3(x, y, 0.0)
    }

    /// Evaluates with error reporting: division by zero, a value outside a
    /// function's domain, or a result too large to show.
    pub fn eval_checked(&self, x: f64, y: f64, z: f64) -> Result<f64, MathError> {
        finite(self.checked3(x, y, z)?)
    }

    fn checked3(&self, x: f64, y: f64, z: f64) -> Result<f64, MathError> {
        match self {
            Expr::Num(n) => Ok(*n),
            Expr::Var(Var::X) => Ok(x),
            Expr::Var(Var::Y) => Ok(y),
            Expr::Var(Var::Z) => Ok(z),
            Expr::Param(c) => Ok(param_default(*c)),
            Expr::Neg(e) => finite(-e.checked3(x, y, z)?),
            Expr::Bin(op, a, b) => {
                let a = a.checked3(x, y, z)?;
                let b = b.checked3(x, y, z)?;
                let v = match op {
                    BinOp::Add => a + b,
                    BinOp::Sub => a - b,
                    BinOp::Mul => a * b,
                    BinOp::Div => {
                        if b == 0.0 {
                            return Err(MathError::DivisionByZero);
                        }
                        a / b
                    }
                    BinOp::Pow => {
                        if a == 0.0 && b < 0.0 {
                            return Err(MathError::DivisionByZero);
                        }
                        a.powf(b)
                    }
                };
                finite(v)
            }
            Expr::Call(f, args) => {
                let mut v = Vec::with_capacity(args.len());
                for e in args {
                    v.push(e.checked3(x, y, z)?);
                }
                call_checked(*f, &v)
            }
            Expr::Fact(e) => {
                let a = e.checked3(x, y, z)?;
                if !a.is_finite() || a < 0.0 {
                    return Err(MathError::Domain);
                }
                if a > 170.0 {
                    return Err(MathError::Overflow);
                }
                finite(factorial(a))
            }
            Expr::Percent(e) => finite(e.checked3(x, y, z)? / 100.0),
        }
    }

    /// True when the expression uses a single-letter parameter.
    pub fn has_params(&self) -> bool {
        match self {
            Expr::Num(_) | Expr::Var(_) => false,
            Expr::Param(_) => true,
            Expr::Neg(e) | Expr::Fact(e) | Expr::Percent(e) => e.has_params(),
            Expr::Bin(_, a, b) => a.has_params() || b.has_params(),
            Expr::Call(_, args) => args.iter().any(Expr::has_params),
        }
    }

    /// True when the expression calls a function.
    pub fn has_call(&self) -> bool {
        match self {
            Expr::Num(_) | Expr::Var(_) | Expr::Param(_) => false,
            Expr::Neg(e) | Expr::Fact(e) | Expr::Percent(e) => e.has_call(),
            Expr::Bin(_, a, b) => a.has_call() || b.has_call(),
            Expr::Call(_, _) => true,
        }
    }

    fn collect_params(&self, out: &mut Vec<char>) {
        match self {
            Expr::Num(_) | Expr::Var(_) => {}
            Expr::Param(c) => out.push(*c),
            Expr::Neg(e) | Expr::Fact(e) | Expr::Percent(e) => e.collect_params(out),
            Expr::Bin(_, a, b) => {
                a.collect_params(out);
                b.collect_params(out);
            }
            Expr::Call(_, args) => {
                for e in args {
                    e.collect_params(out);
                }
            }
        }
    }

    /// Parameters used by the expression, sorted by letter, each with the
    /// stand-in value the evaluator assumes for it.
    pub fn params(&self) -> Vec<(char, f64)> {
        let mut letters: Vec<char> = Vec::new();
        self.collect_params(&mut letters);
        letters.sort_unstable();
        letters.dedup();
        letters.into_iter().map(|c| (c, param_default(c))).collect()
    }

    /// Copy of the expression where every parameter in `values` is replaced
    /// by its number. Parameters without a value keep their stand-in value.
    pub fn with_params(&self, values: &[(char, f64)]) -> Expr {
        match self {
            Expr::Num(n) => Expr::Num(*n),
            Expr::Var(v) => Expr::Var(*v),
            Expr::Param(c) => match values.iter().find(|(k, _)| k.eq_ignore_ascii_case(c)) {
                Some((_, v)) => Expr::Num(*v),
                None => Expr::Param(*c),
            },
            Expr::Neg(e) => Expr::Neg(Box::new(e.with_params(values))),
            Expr::Bin(op, a, b) => Expr::Bin(*op, Box::new(a.with_params(values)), Box::new(b.with_params(values))),
            Expr::Call(f, args) => Expr::Call(*f, args.iter().map(|e| e.with_params(values)).collect()),
            Expr::Fact(e) => Expr::Fact(Box::new(e.with_params(values))),
            Expr::Percent(e) => Expr::Percent(Box::new(e.with_params(values))),
        }
    }

    /// True when the expression uses `x` and/or `y`.
    #[allow(dead_code)]
    pub fn vars(&self) -> (bool, bool) {
        let (x, y, _) = self.vars3();
        (x, y)
    }

    /// True when the expression uses `x`, `y` and/or `z`.
    pub fn vars3(&self) -> (bool, bool, bool) {
        match self {
            Expr::Num(_) | Expr::Param(_) => (false, false, false),
            Expr::Var(Var::X) => (true, false, false),
            Expr::Var(Var::Y) => (false, true, false),
            Expr::Var(Var::Z) => (false, false, true),
            Expr::Neg(e) | Expr::Fact(e) | Expr::Percent(e) => e.vars3(),
            Expr::Bin(_, a, b) => {
                let (ax, ay, az) = a.vars3();
                let (bx, by, bz) = b.vars3();
                (ax || bx, ay || by, az || bz)
            }
            Expr::Call(_, args) => {
                let (mut ux, mut uy, mut uz) = (false, false, false);
                for e in args {
                    let (ex, ey, ez) = e.vars3();
                    ux |= ex;
                    uy |= ey;
                    uz |= ez;
                }
                (ux, uy, uz)
            }
        }
    }
}

fn finite(v: f64) -> Result<f64, MathError> {
    if v.is_nan() {
        Err(MathError::Domain)
    } else if v.is_infinite() {
        Err(MathError::Overflow)
    } else {
        Ok(v)
    }
}

/// Evaluates a function call with error reporting for its domain.
fn call_checked(f: Func, a: &[f64]) -> Result<f64, MathError> {
    let x = a.first().copied().unwrap_or(f64::NAN);
    let y = a.get(1).copied().unwrap_or(f64::NAN);
    match f {
        Func::Sqrt => {
            if x < 0.0 {
                return Err(MathError::Domain);
            }
            finite(x.sqrt())
        }
        Func::Ln | Func::Log2 | Func::Log10 => {
            if x <= 0.0 {
                return Err(MathError::Domain);
            }
            finite(eval_func(f, a))
        }
        Func::Log => {
            if x <= 0.0 {
                return Err(MathError::Domain);
            }
            if a.len() == 2 {
                if y <= 0.0 {
                    return Err(MathError::Domain);
                }
                if (y - 1.0).abs() < 1e-12 {
                    return Err(MathError::DivisionByZero);
                }
            }
            finite(eval_func(f, a))
        }
        Func::Asin | Func::Acos => {
            if x < -1.0 || x > 1.0 {
                return Err(MathError::Domain);
            }
            finite(eval_func(f, a))
        }
        Func::Acosh => {
            if x < 1.0 {
                return Err(MathError::Domain);
            }
            finite(eval_func(f, a))
        }
        Func::Atanh => {
            if x <= -1.0 || x >= 1.0 {
                return Err(MathError::Domain);
            }
            finite(eval_func(f, a))
        }
        Func::Tan | Func::Sec => {
            if x.cos().abs() < 1e-12 {
                return Err(MathError::DivisionByZero);
            }
            finite(eval_func(f, a))
        }
        Func::Tand => {
            let r = x.rem_euclid(360.0);
            if (r - 90.0).abs() < 1e-9 || (r - 270.0).abs() < 1e-9 {
                return Err(MathError::DivisionByZero);
            }
            finite(tand(x))
        }
        Func::Csc | Func::Cot => {
            if x.sin().abs() < 1e-12 {
                return Err(MathError::DivisionByZero);
            }
            finite(eval_func(f, a))
        }
        Func::Csch | Func::Coth => {
            if x.sinh().abs() < 1e-12 {
                return Err(MathError::DivisionByZero);
            }
            finite(eval_func(f, a))
        }
        Func::Mod => {
            if y == 0.0 {
                return Err(MathError::DivisionByZero);
            }
            finite(eval_func(f, a))
        }
        Func::Gamma => {
            if x <= 0.0 && x.fract() == 0.0 {
                return Err(MathError::Domain);
            }
            finite(gamma(x))
        }
        Func::Root => {
            if y.is_nan() || x.is_nan() {
                return Err(MathError::Domain);
            }
            finite(real_root(x, y))
        }
        Func::Ncr | Func::Npr => {
            if !x.is_finite() || !y.is_finite() || x < 0.0 || y < 0.0 {
                return Err(MathError::Domain);
            }
            if (x - x.round()).abs() > 1e-9 || (y - y.round()).abs() > 1e-9 {
                return Err(MathError::Domain);
            }
            let (n, r) = (x.round(), y.round());
            if r > n {
                return Ok(0.0);
            }
            if n > 170.0 {
                return Err(MathError::Overflow);
            }
            let (fn_, fr, fnr) = (factorial(n), factorial(r), factorial(n - r));
            if f == Func::Ncr {
                finite(fn_ / (fr * fnr))
            } else {
                finite(fn_ / fnr)
            }
        }
        Func::Min | Func::Max => {
            for v in a {
                if v.is_nan() {
                    return Err(MathError::Domain);
                }
            }
            finite(eval_func(f, a))
        }
        _ => finite(eval_func(f, a)),
    }
}

/// Parses a plain expression (no leading `y =` and no `=`).
pub fn parse_expression(s: &str) -> Option<Expr> {
    if s.chars().count() > 600 {
        return None;
    }
    let norm = normalize(s);
    let toks = tokenize(&norm)?;
    if toks.is_empty() || toks.len() > 2000 {
        return None;
    }
    let mut p = Parser { toks, pos: 0, depth: 0 };
    let e = p.expr()?;
    if p.pos != p.toks.len() {
        return None;
    }
    Some(e)
}

/// True when a graph expression has explicit math syntax (an operator,
/// parentheses or an equation sign), so a plain word like `x` or `2x` does
/// not turn every search into a graph.
fn has_math_syntax(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c, '+' | '-' | '*' | '/' | '^' | '!' | '%' | '(' | ')' | '[' | ']' | '{' | '}' | '=' | ',' | '|'))
}

/// Left-hand sides accepted in front of `=`.
fn lhs_kind(lhs: &str) -> Option<bool> {
    let l: String = lhs.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
    match l.as_str() {
        "y" | "f(x)" | "g(x)" | "h(x)" | "y(x)" | "f(t)" | "g(t)" | "h(t)" => Some(false),
        "z" | "w" | "f(x,y)" | "g(x,y)" | "h(x,y)" | "z(x,y)" | "y(x,y)" | "f(y,x)" | "g(y,x)" | "h(y,x)" => {
            Some(true)
        }
        _ => None,
    }
}

fn is_named_constant(t: &str) -> bool {
    t.eq_ignore_ascii_case("pi") || t.eq_ignore_ascii_case("tau") || t.eq_ignore_ascii_case("phi")
}

/// True when the text uses a trig function name or pi, so tiny floating
/// noise like sin(pi) = 1.2e-16 can be shown as 0.
fn has_trig_or_pi(t: &str) -> bool {
    let l = t.to_ascii_lowercase();
    ["pi", "sin", "cos", "tan", "sec", "csc", "cot"].iter().any(|w| l.contains(w))
}

/// Decides what a query means as math, or `None` when it is not math.
/// Plain numbers give `Value`; expressions with `x` give a 2D graph; with
/// `x` and `y` (or an explicit `z = ...` / `f(x, y) = ...`) a 3D graph.
/// `z` is always the z axis. An equation with `z`, or an expression in `z`
/// without `=`, is a 3D implicit surface. Valid math with no finite result
/// gives `Error` so the UI can explain it.
pub fn analyze(input: &str) -> Option<MathResult> {
    if input.chars().count() > 600 {
        return None;
    }
    let norm = normalize(input);
    let mut t = norm.trim();
    // `=2+2` and `=sin(pi/2)`: a leading equals sign is ignored.
    if let Some(rest) = t.strip_prefix('=') {
        t = rest.trim();
    }
    // `2+2 =` and `2+2=`: a trailing equals sign (calculator style) is ignored.
    while let Some(rest) = t.strip_suffix('=') {
        t = rest.trim_end();
    }
    if t.is_empty() {
        return None;
    }
    if let Some(eq) = t.find('=') {
        if t[eq + 1..].contains('=') {
            return None;
        }
        let lhs_raw = t[..eq].trim();
        let rhs_raw = t[eq + 1..].trim();
        if lhs_raw.is_empty() || rhs_raw.is_empty() {
            return None;
        }
        if let Some(is_3d) = lhs_kind(lhs_raw) {
            let expr = parse_expression(rhs_raw)?;
            let (_, uy, uz) = expr.vars3();
            if is_3d {
                // `z = ...` cannot also use z on the right side.
                if uz {
                    return None;
                }
            } else if uy {
                return None;
            } else if uz {
                // `y = x + z`: a plane, not a curve. Only a plain `y` can
                // become an implicit 3D surface this way.
                if !lhs_raw.eq_ignore_ascii_case("y") {
                    return None;
                }
                let lhs = parse_expression(lhs_raw)?;
                let mut params = lhs.params();
                params.extend(expr.params());
                params.sort_by_key(|(c, _)| *c);
                params.dedup_by_key(|(c, _)| *c);
                return Some(MathResult::Implicit {
                    lhs: lhs_raw.to_string(),
                    rhs: rhs_raw.to_string(),
                    is_3d: true,
                    params,
                });
            }
            let params = expr.params();
            return Some(MathResult::Graph { expr: rhs_raw.to_string(), is_3d, params });
        }
        // Any other equation in x, y and/or z: an implicit curve or surface,
        // e.g. a circle `(x-h)^2+(y-k)^2=r^2` or a sphere with z.
        let lhs = parse_expression(lhs_raw)?;
        let rhs = parse_expression(rhs_raw)?;
        let (lx, ly, lz) = lhs.vars3();
        let (rx, ry, rz) = rhs.vars3();
        if !(lx || ly || lz || rx || ry || rz) {
            return None;
        }
        let mut params = lhs.params();
        params.extend(rhs.params());
        params.sort_by_key(|(c, _)| *c);
        params.dedup_by_key(|(c, _)| *c);
        let is_3d = lz || rz;
        return Some(MathResult::Implicit {
            lhs: lhs_raw.to_string(),
            rhs: rhs_raw.to_string(),
            is_3d,
            params,
        });
    }
    let expr = parse_expression(t)?;
    let (ux, uy, uz) = expr.vars3();
    if !ux && !uy && !uz {
        if expr.has_params() {
            return None;
        }
        let mathish = t.chars().any(|c| c.is_ascii_digit())
            || has_math_syntax(t)
            || expr.has_call()
            || is_named_constant(t);
        if !mathish {
            return None;
        }
        return match expr.eval_checked(0.0, 0.0, 0.0) {
            Ok(mut v) => {
                if v != 0.0 && v.abs() < 1e-12 && has_trig_or_pi(t) {
                    v = 0.0;
                }
                Some(MathResult::Value(v))
            }
            Err(e) => Some(MathResult::Error(e)),
        };
    }
    if !has_math_syntax(t) && !expr.has_call() {
        return None;
    }
    let params = expr.params();
    if uz {
        // An expression in z without `=`: read it as `expression = 0`, a 3D
        // implicit surface. z is the z axis, never a parameter.
        return Some(MathResult::Implicit {
            lhs: t.to_string(),
            rhs: "0".to_string(),
            is_3d: true,
            params,
        });
    }
    Some(MathResult::Graph { expr: t.to_string(), is_3d: uy, params })
}

#[cfg(test)]
pub fn try_eval(input: &str) -> Option<f64> {
    match analyze(input)? {
        MathResult::Value(v) => Some(v),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "{a} != {b}");
    }

    fn val(s: &str) -> f64 {
        try_eval(s).unwrap_or_else(|| panic!("not a value: {s}"))
    }

    #[test]
    fn times_sign_and_flattened_powers() {
        // `2x2` means two times two.
        assert_eq!(try_eval("2x2"), Some(4.0));
        assert_eq!(analyze("2x2"), Some(MathResult::Value(4.0)));
        assert_eq!(try_eval("2 x 3 + 1"), Some(7.0));
        assert_eq!(try_eval("2X2"), Some(4.0));
        // A flattened superscript after a letter group is a power.
        assert_eq!(parse_expression("(x-1) 2").unwrap().eval(4.0, 0.0), 9.0);
        assert_eq!(parse_expression("(x-1) 2").unwrap().vars(), (true, false));
        assert_eq!(try_eval("(2+3) 2"), Some(10.0));
        assert_eq!(try_eval("x⁴").is_none(), true);
        assert_eq!(parse_expression("x⁴").unwrap().eval(2.0, 0.0), 16.0);
        assert_eq!(parse_expression("2x^2").unwrap().eval(11.0, 0.0), 242.0);
        // Superscript runs, including a superscript minus.
        assert_eq!(parse_expression("x⁻²").unwrap().eval(2.0, 0.0), 0.25);
        assert_eq!(parse_expression("2x² + 1").unwrap().eval(3.0, 0.0), 19.0);
    }

    #[test]
    fn circle_equation_with_parameters() {
        let r = analyze("(x−h) 2+(y−k) 2=r ^2").expect("circle equation");
        assert_eq!(
            r,
            MathResult::Implicit {
                lhs: "(x-h)^2+(y-k)^2".into(),
                rhs: "r^2".into(),
                is_3d: false,
                params: vec![('h', 0.0), ('k', 0.0), ('r', 1.0)],
            }
        );
        let MathResult::Implicit { lhs, rhs, .. } = r else { unreachable!() };
        let l = parse_expression(&lhs).unwrap();
        let rr = parse_expression(&rhs).unwrap();
        // Defaults: h = k = 0, r = 1: a unit circle.
        close(l.eval(1.0, 0.0) - rr.eval(0.0, 0.0), 0.0);
        close(l.eval(0.0, -1.0) - rr.eval(0.0, 0.0), 0.0);
        // A numeric circle.
        assert_eq!(
            analyze("(x-1)^2+(y-2)^2=4"),
            Some(MathResult::Implicit {
                lhs: "(x-1)^2+(y-2)^2".into(),
                rhs: "4".into(),
                is_3d: false,
                params: vec![],
            })
        );
        assert_eq!(
            analyze("x^2+y^2=25"),
            Some(MathResult::Implicit { lhs: "x^2+y^2".into(), rhs: "25".into(), is_3d: false, params: vec![] })
        );
        // Equations without x, y or z stay non-math.
        assert_eq!(analyze("a = 5"), None);
        assert_eq!(analyze("2x2 = 4"), None);
    }

    #[test]
    fn z_is_the_third_axis_not_a_parameter() {
        // A sphere with parameters: all four letters are reported with the
        // values assumed for them (a = 1, b = c = 0, r = 1).
        assert_eq!(
            analyze("(x-a)^2+(y-b)^2+(z-c)^2=r^2"),
            Some(MathResult::Implicit {
                lhs: "(x-a)^2+(y-b)^2+(z-c)^2".into(),
                rhs: "r^2".into(),
                is_3d: true,
                params: vec![('a', 1.0), ('b', 0.0), ('c', 0.0), ('r', 1.0)],
            })
        );
        // The user's example: z is the z axis; the expression is read as = 0
        // and the assumed parameter values are listed.
        assert_eq!(
            analyze("(a)(y-b)2+(z-c)"),
            Some(MathResult::Implicit {
                lhs: "(a)(y-b)^2+(z-c)".into(),
                rhs: "0".into(),
                is_3d: true,
                params: vec![('a', 1.0), ('b', 0.0), ('c', 0.0)],
            })
        );
        assert_eq!(
            analyze("z = x^2 + y^2"),
            Some(MathResult::Graph { expr: "x^2 + y^2".into(), is_3d: true, params: vec![] })
        );
        // z on the right of an explicit z graph is not a function of x, y.
        assert_eq!(analyze("z = x^2 + z"), None);
        // y = x + y is not a curve; y = x + z is a plane in 3D.
        assert_eq!(analyze("y = x + y"), None);
        assert_eq!(
            analyze("y = x + z"),
            Some(MathResult::Implicit {
                lhs: "y".into(),
                rhs: "x + z".into(),
                is_3d: true,
                params: vec![],
            })
        );
        // A plain word with a z is not math.
        assert_eq!(analyze("z"), None);
        assert_eq!(analyze("zebra"), None);
    }

    #[test]
    fn implicit_multiplication() {
        assert_eq!(try_eval("4(5)-3"), Some(17.0));
        let e = parse_expression("2x + 1").unwrap();
        assert_eq!(e.eval(3.0, 0.0), 7.0);
        let e = parse_expression("(x+1)(x-1)").unwrap();
        assert_eq!(e.eval(3.0, 0.0), 8.0);
    }

    #[test]
    fn products_loose_functions_and_bars() {
        // `xy` and `xyz` are products.
        let e = parse_expression("xy").unwrap();
        assert_eq!(e.vars3(), (true, true, false));
        assert_eq!(e.eval(3.0, 4.0), 12.0);
        let e = parse_expression("2xyz").unwrap();
        assert_eq!(e.vars3(), (true, true, true));
        assert_eq!(e.eval3(1.0, 2.0, 3.0), 12.0);
        assert_eq!(
            analyze("z = xy"),
            Some(MathResult::Graph { expr: "xy".into(), is_3d: true, params: vec![] })
        );
        // A function without brackets.
        let e = parse_expression("sin x").unwrap();
        close(e.eval(std::f64::consts::FRAC_PI_2, 0.0), 1.0);
        let e = parse_expression("sinx").unwrap();
        close(e.eval(std::f64::consts::FRAC_PI_2, 0.0), 1.0);
        let e = parse_expression("sin 2x").unwrap();
        close(e.eval(std::f64::consts::FRAC_PI_4, 0.0), 1.0);
        let e = parse_expression("sin x cos x").unwrap();
        close(e.eval(std::f64::consts::FRAC_PI_4, 0.0), 0.5);
        // sin^2(x) is (sin(x))^2.
        close(parse_expression("sin^2(x)").unwrap().eval(std::f64::consts::FRAC_PI_2, 0.0), 1.0);
        close(parse_expression("sin^2 x").unwrap().eval(std::f64::consts::FRAC_PI_2, 0.0), 1.0);
        // Absolute value bars.
        assert_eq!(parse_expression("|x-1|").unwrap().eval(3.0, 0.0), 2.0);
        assert_eq!(parse_expression("2|x|").unwrap().eval(-3.0, 0.0), 6.0);
        // `analyse` accepts `sin x` as a graph and knows `sqrt 16`.
        assert_eq!(
            analyze("sin x"),
            Some(MathResult::Graph { expr: "sin x".into(), is_3d: false, params: vec![] })
        );
        assert_eq!(try_eval("sqrt 16"), Some(4.0));
        assert_eq!(try_eval("log2 8"), Some(3.0));
        assert_eq!(analyze("xy"), None); // no operator: not a graph by itself
    }

    #[test]
    fn basic_ops() {
        assert_eq!(try_eval("2+3*4"), Some(14.0));
        assert_eq!(try_eval("(2+3)*4"), Some(20.0));
        assert_eq!(try_eval("2^10"), Some(1024.0));
        assert_eq!(try_eval("-3(2)"), Some(-6.0));
        assert_eq!(try_eval("2**8"), Some(256.0));
        assert_eq!(try_eval("[2+3]{4}"), Some(20.0));
        assert_eq!(try_eval("= 2+2"), Some(4.0));
    }

    #[test]
    fn not_math() {
        assert_eq!(try_eval("resume.docx"), None);
        assert_eq!(try_eval("notepad"), None);
        assert_eq!(try_eval(""), None);
        assert_eq!(try_eval("x"), None);
        assert_eq!(try_eval("2x"), None);
        assert_eq!(try_eval("x2"), None);
        assert_eq!(try_eval("2a"), None);
        assert_eq!(analyze("e"), None);
        assert_eq!(analyze("hello"), None);
    }

    #[test]
    fn functions_and_constants() {
        close(val("sqrt(16) + cbrt(27)"), 7.0);
        close(val("sin(pi/2)"), 1.0);
        close(val("cos(0) + ln(e)"), 2.0);
        close(val("log(1000) + log2(8) + log(8, 2)"), 9.0);
        close(val("abs(-5) + floor(2.9) + ceil(2.1) + round(2.5)"), 5.0 + 2.0 + 3.0 + 3.0);
        close(val("max(3, 9, 4) + min(3, 9, 4)"), 12.0);
        close(val("hypot(3, 4) + mod(7, 3)"), 6.0);
        close(val("atan2(1, 1) - pi/4"), 0.0);
        close(val("5! / (2! * 3!)"), 10.0);
        close(val("2^3^2"), 512.0);
        close(val("-2^2"), -4.0);
        close(val("2^-3"), 0.125);
        close(val("50% * 80"), 40.0);
        close(val("2pi"), 2.0 * std::f64::consts::PI);
        close(val("tau / 2"), std::f64::consts::PI);
        close(val("asin(1)"), std::f64::consts::FRAC_PI_2);
        close(val("sinh(0) + cosh(0) + tanh(0)"), 1.0);
        close(val("gamma(5)"), 24.0);
        close(val("0.5!"), 0.886_226_925_127_581_9);
        close(val("1e3 + 2.5e-1"), 1000.25);
        close(val("2 × 3 ÷ 4 − 1"), 0.5);
        close(val("√(9) + π"), 3.0 + std::f64::consts::PI);
        // More scientific functions.
        close(val("sind(30) + cosd(60) + tand(45)"), 2.0);
        close(val("sech(0) + coth(0.5) - csch(0.5)"), 1.0 + 0.25_f64.tanh());
        close(val("root(3, 27) + root(3, -27)"), 0.0);
        close(val("ncr(5, 2) + npr(5, 2)"), 30.0);
        // Bare constants and trig at pi give clean values.
        close(val("pi"), std::f64::consts::PI);
        assert_eq!(try_eval("sin(pi)"), Some(0.0));
        assert_eq!(try_eval("cos(pi/2)"), Some(0.0));
        assert_eq!(try_eval("tan(pi)"), Some(0.0));
    }

    #[test]
    fn errors_are_explained() {
        assert_eq!(analyze("1/0"), Some(MathResult::Error(MathError::DivisionByZero)));
        assert_eq!(analyze("0/0"), Some(MathResult::Error(MathError::DivisionByZero)));
        assert_eq!(analyze("tan(pi/2)"), Some(MathResult::Error(MathError::DivisionByZero)));
        assert_eq!(analyze("tand(90)"), Some(MathResult::Error(MathError::DivisionByZero)));
        assert_eq!(analyze("1/(2-2)"), Some(MathResult::Error(MathError::DivisionByZero)));
        assert_eq!(analyze("sqrt(-1)"), Some(MathResult::Error(MathError::Domain)));
        assert_eq!(analyze("ln(0)"), Some(MathResult::Error(MathError::Domain)));
        assert_eq!(analyze("ln(-2)"), Some(MathResult::Error(MathError::Domain)));
        assert_eq!(analyze("asin(2)"), Some(MathResult::Error(MathError::Domain)));
        assert_eq!(analyze("root(2, -4)"), Some(MathResult::Error(MathError::Domain)));
        assert_eq!(analyze("(-8)^(1/3)"), Some(MathResult::Error(MathError::Domain)));
        assert_eq!(analyze("gamma(0)"), Some(MathResult::Error(MathError::Domain)));
        assert_eq!(analyze("10^400"), Some(MathResult::Error(MathError::Overflow)));
        assert_eq!(analyze("171!"), Some(MathResult::Error(MathError::Overflow)));
        // The cube root of -8 works through cbrt and an odd root.
        close(val("cbrt(-8) + root(3, -8)"), -4.0);
        // An unfinished expression is not an error row while typing.
        assert_eq!(analyze("sin("), None);
        assert_eq!(analyze("2^"), None);
        // Deep nesting is refused instead of overflowing the stack.
        let deep = format!("{}1{}", "(".repeat(300), ")".repeat(300));
        assert_eq!(analyze(&deep), None);
    }

    #[test]
    fn graphs_are_detected() {
        assert_eq!(
            analyze("sin(x)"),
            Some(MathResult::Graph { expr: "sin(x)".into(), is_3d: false, params: vec![] })
        );
        assert_eq!(
            analyze("x^2 - 3x + 2"),
            Some(MathResult::Graph { expr: "x^2 - 3x + 2".into(), is_3d: false, params: vec![] })
        );
        assert_eq!(
            analyze("y = x^2"),
            Some(MathResult::Graph { expr: "x^2".into(), is_3d: false, params: vec![] })
        );
        assert_eq!(
            analyze("f(x) = cos(x) * e^(-x^2)"),
            Some(MathResult::Graph { expr: "cos(x) * e^(-x^2)".into(), is_3d: false, params: vec![] })
        );
        assert_eq!(
            analyze("x^2 + y^2"),
            Some(MathResult::Graph { expr: "x^2 + y^2".into(), is_3d: true, params: vec![] })
        );
        assert_eq!(
            analyze("z = sin(x) * cos(y)"),
            Some(MathResult::Graph { expr: "sin(x) * cos(y)".into(), is_3d: true, params: vec![] })
        );
        assert_eq!(
            analyze("f(x, y) = x^2 - y^2"),
            Some(MathResult::Graph { expr: "x^2 - y^2".into(), is_3d: true, params: vec![] })
        );
        assert_eq!(analyze("y = x + y"), None); // y on the right of a curve
        assert_eq!(analyze("a = 5"), None);
        assert_eq!(analyze("2 + 2"), Some(MathResult::Value(4.0)));
        assert_eq!(analyze("report.pdf"), None);
        assert_eq!(
            analyze("y=x^2"),
            Some(MathResult::Graph { expr: "x^2".into(), is_3d: false, params: vec![] })
        );
        // Leading `=` works for graphs too.
        assert_eq!(
            analyze("= x^2 + y^2"),
            Some(MathResult::Graph { expr: "x^2 + y^2".into(), is_3d: true, params: vec![] })
        );
    }

    #[test]
    fn params_can_be_given_values() {
        let e = parse_expression("a*x^2 + b").unwrap();
        assert_eq!(e.params(), vec![('a', 1.0), ('b', 0.0)]);
        let given = e.with_params(&[('a', 2.0), ('b', 3.0)]);
        assert_eq!(given.eval(1.0, 0.0), 5.0);
        assert_eq!(given.eval(2.0, 0.0), 11.0);
        // Parameters without a given value keep their stand-in value.
        let half = e.with_params(&[('a', 4.0)]);
        assert_eq!(half.eval(1.0, 0.0), 4.0);
        assert!(!given.has_params());
        assert!(half.has_params());
    }

    #[test]
    fn eval_with_variables() {
        let e = parse_expression("x^2 + y^2").unwrap();
        assert_eq!(e.vars(), (true, true));
        assert_eq!(e.eval(3.0, 4.0), 25.0);
        let e = parse_expression("x^2 + y^2 + z^2").unwrap();
        assert_eq!(e.vars3(), (true, true, true));
        assert_eq!(e.eval3(1.0, 2.0, 3.0), 14.0);
        let e = parse_expression("(a)(y-b)^2+(z-c)").unwrap();
        assert_eq!(e.vars3(), (false, true, true));
        assert_eq!(e.params(), vec![('a', 1.0), ('b', 0.0), ('c', 0.0)]);
        let e = parse_expression("sin(x)").unwrap();
        assert_eq!(e.vars(), (true, false));
        close(e.eval(std::f64::consts::FRAC_PI_2, 0.0), 1.0);
        assert!(!e.eval(f64::NAN, 0.0).is_finite());
        // Division by zero and other invalid operations are not finite.
        assert!(!parse_expression("1/x").unwrap().eval(0.0, 0.0).is_finite());
        assert!(parse_expression("sqrt(x)").unwrap().eval(-1.0, 0.0).is_nan());
        // Checked evaluation tells the caller why.
        assert_eq!(parse_expression("1/x").unwrap().eval_checked(0.0, 0.0, 0.0), Err(MathError::DivisionByZero));
        assert_eq!(parse_expression("sqrt(x)").unwrap().eval_checked(-1.0, 0.0, 0.0), Err(MathError::Domain));
    }
    #[test]
    fn smoother_input_and_word_operators() {
        // A trailing equals sign (calculator style) is ignored.
        assert_eq!(try_eval("2+2 ="), Some(4.0));
        assert_eq!(try_eval("2 + 2="), Some(4.0));
        // `20% of 50` reads as `20% * 50`.
        assert_eq!(try_eval("20% of 50"), Some(10.0));
        assert_eq!(try_eval("50% of 80"), Some(40.0));
        // Word operators work between values.
        assert_eq!(try_eval("10 mod 3"), Some(1.0));
        assert_eq!(try_eval("7 mod 4"), Some(3.0));
        assert_eq!(try_eval("5 ncr 2"), Some(10.0));
        assert_eq!(try_eval("5 npr 2"), Some(20.0));
        // They still work with variables in equations.
        let e = parse_expression("x mod 3").unwrap();
        assert_eq!(e.eval(10.0, 0.0), 1.0);
        // Comparisons that use `=` are not trailing equals.
        assert!(analyze("x = ").is_none());
        assert!(analyze("= ").is_none());
    }
}
