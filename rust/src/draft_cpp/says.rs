
// Text made from a pattern with `{}`, as `std::format` and the library fmt make it.

/// One of the things that go into the text.
#[derive(Clone, Debug)]
pub enum CppArg {
    /// Its value, and how many bits it has.
    Signed(i64),
    Unsigned(u64),
    Bool(bool),
    Letter(u8),
    Small(f32),
    Real(f64),
    Text(Vec<u8>),
    Place(usize),
    /// Several, with a text between them.
    Many(Vec<CppArg>, String),
}

/// `fmt::join`
#[derive(Clone, Debug, Default)]
pub struct CppJoined(pub Vec<CppArg>, pub String);
impl CppShown for CppJoined {
    fn cpp_arg(&self) -> CppArg {
        CppArg::Many(self.0.clone(), self.1.clone())
    }
}

#[derive(Clone, Debug, Default)]
pub struct CppArgs(pub Vec<CppArg>);

pub trait CppShown {
    fn cpp_arg(&self) -> CppArg;
}

macro_rules! cpp_shown {
    ($($t:ty => $kind:ident $as:ty),*) => { $(impl CppShown for $t { fn cpp_arg(&self) -> CppArg { CppArg::$kind(*self as $as) } })* };
}
cpp_shown!(i8 => Signed i64, i16 => Signed i64, i32 => Signed i64, i64 => Signed i64, isize => Signed i64, u8 => Unsigned u64, u16 => Unsigned u64, u32 => Unsigned u64, u64 => Unsigned u64, usize => Unsigned u64, bool => Bool bool, f32 => Small f32, f64 => Real f64);

impl CppShown for String {
    fn cpp_arg(&self) -> CppArg {
        CppArg::Text(self.as_bytes().to_vec())
    }
}
impl CppShown for &'static str {
    fn cpp_arg(&self) -> CppArg {
        CppArg::Text(self.as_bytes().to_vec())
    }
}
impl CppShown for *const i8 {
    fn cpp_arg(&self) -> CppArg {
        CppArg::Text(unsafe { std::ffi::CStr::from_ptr(self.cast()) }.to_bytes().to_vec())
    }
}
impl CppShown for *mut i8 {
    fn cpp_arg(&self) -> CppArg {
        self.cast_const().cpp_arg()
    }
}
impl CppShown for *const () {
    fn cpp_arg(&self) -> CppArg {
        CppArg::Place(self.addr())
    }
}
impl CppShown for *mut () {
    fn cpp_arg(&self) -> CppArg {
        CppArg::Place(self.addr())
    }
}
impl<const N: usize> CppShown for [i8; N] {
    fn cpp_arg(&self) -> CppArg {
        CppArg::Text(self.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect())
    }
}

/// What stands after the `:`.
#[derive(Clone, Default)]
struct CppHow {
    fill: Vec<u8>,
    side: u8,
    sign: u8,
    long: bool,
    zeros: bool,
    width: usize,
    digits: Option<usize>,
    kind: u8,
}

fn cpp_wrong(why: &str) -> ! {
    CppThrown::text(&["std::format_error", "std::runtime_error", "std::exception"], why)
}

/// `1.5`, `1e+20`: the shortest that gives the same number again.
fn cpp_shortest(text: String) -> String {
    let (digits, power) = text.split_once('e').unwrap_or((&text, "0"));
    let power: i32 = power.parse().unwrap_or(0);
    let plain: String = digits.chars().filter(char::is_ascii_digit).collect();
    if !(-4..16).contains(&power) {
        return format!("{digits}e{}{:02}", if power < 0 { '-' } else { '+' }, power.abs());
    }
    if power < 0 {
        return format!("0.{}{plain}", "0".repeat((-power - 1) as usize));
    }
    let whole = power as usize + 1;
    if plain.len() <= whole { format!("{plain}{}", "0".repeat(whole - plain.len())) } else { format!("{}.{}", &plain[..whole], &plain[whole..]) }
}

fn cpp_real(v: f64, small: Option<f32>, how: &CppHow) -> String {
    let v = v.abs();
    if !v.is_finite() {
        return if v.is_nan() { "nan" } else { "inf" }.to_owned();
    }
    let power = |text: String| {
        let (a, b) = text.split_once('e').unwrap_or((&text, "0"));
        let b: i32 = b.parse().unwrap_or(0);
        format!("{a}e{}{:02}", if b < 0 { '-' } else { '+' }, b.abs())
    };
    let general = |digits: usize| {
        let digits = digits.max(1);
        let text = format!("{v:.*e}", digits - 1);
        let at: i32 = text.split_once('e').and_then(|t| t.1.parse().ok()).unwrap_or(0);
        let text = if at < -4 || at >= digits as i32 { power(text) } else { format!("{v:.*}", (digits as i32 - 1 - at) as usize) };
        if how.long || !text.contains('.') {
            return text;
        }
        let (number, rest) = text.split_once('e').map_or((text.as_str(), String::new()), |(a, b)| (a, format!("e{b}")));
        format!("{}{rest}", number.trim_end_matches('0').trim_end_matches('.'))
    };
    match (how.kind.to_ascii_lowercase(), how.digits) {
        (0, None) => cpp_shortest(small.map_or_else(|| format!("{v:e}"), |s| format!("{:e}", s.abs()))),
        (0, Some(n)) => general(n),
        (b'g', n) => general(n.unwrap_or(6)),
        (b'e', n) => power(format!("{v:.*e}", n.unwrap_or(6))),
        (b'f', n) => format!("{v:.*}", n.unwrap_or(6)),
        _ => cpp_wrong("invalid format specifier"),
    }
}

fn cpp_put(out: &mut Vec<u8>, arg: &CppArg, how: &CppHow) {
    if let CppArg::Many(all, between) = arg {
        for (i, one) in all.iter().enumerate() {
            if i > 0 {
                out.extend(between.as_bytes());
            }
            cpp_put(out, one, how);
        }
        return;
    }
    let mut lead = String::new();
    let mut right = true;
    let mut number = true;
    let mut whole = |minus: bool, v: u64| {
        if minus {
            lead.push('-');
        } else if how.sign == b'+' || how.sign == b' ' {
            lead.push(how.sign as char);
        }
        match how.kind {
            0 | b'd' => v.to_string(),
            b'x' => { if how.long { lead.push_str("0x") } format!("{v:x}") }
            b'X' => { if how.long { lead.push_str("0X") } format!("{v:X}") }
            b'b' => { if how.long { lead.push_str("0b") } format!("{v:b}") }
            b'B' => { if how.long { lead.push_str("0B") } format!("{v:b}") }
            b'o' => { if how.long && v != 0 { lead.push('0') } format!("{v:o}") }
            _ => cpp_wrong("invalid format specifier"),
        }
    };
    let body: Vec<u8> = match arg {
        CppArg::Signed(v) if how.kind == b'c' => { number = false; vec![*v as u8] }
        CppArg::Unsigned(v) if how.kind == b'c' => { number = false; vec![*v as u8] }
        CppArg::Signed(v) => whole(*v < 0, v.unsigned_abs()).into_bytes(),
        CppArg::Unsigned(v) => whole(false, *v).into_bytes(),
        CppArg::Bool(v) if matches!(how.kind, 0 | b's') => { number = false; v.to_string().into_bytes() }
        CppArg::Bool(v) => whole(false, u64::from(*v)).into_bytes(),
        CppArg::Letter(v) if matches!(how.kind, 0 | b'c') => { number = false; vec![*v] }
        CppArg::Letter(v) => whole((*v as i8) < 0, u64::from((*v as i8).unsigned_abs())).into_bytes(),
        CppArg::Many(..) => unreachable!(),
        CppArg::Place(v) => { lead.push_str("0x"); format!("{v:x}").into_bytes() }
        CppArg::Text(v) => {
            number = false;
            // Letters, not bytes, are counted.
            let end = how.digits.map_or(v.len(), |n| v.iter().enumerate().filter(|(_, b)| **b & 0xc0 != 0x80).nth(n).map_or(v.len(), |(i, _)| i));
            v[..end].to_vec()
        }
        CppArg::Small(_) | CppArg::Real(_) => {
            let (v, small) = match arg { CppArg::Small(s) => (f64::from(*s), Some(*s)), CppArg::Real(v) => (*v, None), _ => unreachable!() };
            if v.is_sign_negative() {
                lead.push('-');
            } else if how.sign == b'+' || how.sign == b' ' {
                lead.push(how.sign as char);
            }
            let text = cpp_real(v, small, how);
            (if how.kind.is_ascii_uppercase() { text.to_uppercase() } else { text }).into_bytes()
        }
    };
    right &= number;
    let wide = lead.len() + body.iter().filter(|b| **b & 0xc0 != 0x80).count();
    let room = how.width.saturating_sub(wide);
    let endless = matches!(arg, CppArg::Small(v) if !v.is_finite()) || matches!(arg, CppArg::Real(v) if !v.is_finite());
    if how.zeros && how.side == 0 && number && !endless {
        out.extend(lead.as_bytes());
        out.extend(std::iter::repeat_n(b'0', room));
        out.extend(body);
        return;
    }
    let left = match how.side { b'<' => 0, b'>' => room, b'^' => room / 2, _ => if right { room } else { 0 } };
    let fill: &[u8] = if how.fill.is_empty() { b" " } else { &how.fill };
    for _ in 0..left {
        out.extend(fill);
    }
    out.extend(lead.as_bytes());
    out.extend(body);
    for _ in left..room {
        out.extend(fill);
    }
}

/// The text that `pattern` makes with these.
pub fn cpp_format(pattern: &str, args: &CppArgs) -> String {
    let (p, mut i, mut next, mut out) = (pattern.as_bytes(), 0, 0, Vec::new());
    let get = |n: usize| args.0.get(n).unwrap_or_else(|| cpp_wrong("argument not found"));
    // `{` stands before `i`: the number in it, or the next one.
    fn which(p: &[u8], i: &mut usize, next: &mut usize) -> usize {
        let from = *i;
        while p.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
        if from == *i {
            *next += 1;
            return *next - 1;
        }
        std::str::from_utf8(&p[from..*i]).ok().and_then(|t| t.parse().ok()).unwrap_or(usize::MAX)
    }
    while i < p.len() {
        let c = p[i];
        i += 1;
        if c != b'{' && c != b'}' || p.get(i) == Some(&c) {
            out.push(c);
            i += usize::from(c == b'{' || c == b'}');
            continue;
        }
        if c == b'}' {
            cpp_wrong("unmatched '}' in format string");
        }
        let n = which(p, &mut i, &mut next);
        let mut how = CppHow::default();
        if p.get(i) == Some(&b':') {
            i += 1;
            let letter = pattern.get(i..).and_then(|t| t.chars().next()).map_or(1, char::len_utf8);
            if p.get(i + letter).is_some_and(|c| b"<>^".contains(c)) {
                how.fill = p[i..i + letter].to_vec();
                how.side = p[i + letter];
                i += letter + 1;
            } else if p.get(i).is_some_and(|c| b"<>^".contains(c)) {
                how.side = p[i];
                i += 1;
            }
            if p.get(i).is_some_and(|c| b"+- ".contains(c)) {
                how.sign = p[i];
                i += 1;
            }
            if p.get(i) == Some(&b'#') {
                how.long = true;
                i += 1;
            }
            if p.get(i) == Some(&b'0') {
                how.zeros = true;
                i += 1;
            }
            let mut size = |i: &mut usize, next: &mut usize| -> Option<usize> {
                if p.get(*i) == Some(&b'{') {
                    *i += 1;
                    let n = which(p, i, next);
                    *i += 1;
                    return Some(match get(n) { CppArg::Signed(v) if *v >= 0 => *v as usize, CppArg::Unsigned(v) => *v as usize, _ => cpp_wrong("width is not integer") });
                }
                let from = *i;
                while p.get(*i).is_some_and(u8::is_ascii_digit) {
                    *i += 1;
                }
                std::str::from_utf8(&p[from..*i]).ok().and_then(|t| t.parse().ok())
            };
            how.width = size(&mut i, &mut next).unwrap_or(0);
            if p.get(i) == Some(&b'.') {
                i += 1;
                how.digits = size(&mut i, &mut next);
            }
            if p.get(i).is_some_and(|c| *c != b'}') {
                how.kind = p[i];
                i += 1;
            }
        }
        if p.get(i) != Some(&b'}') {
            cpp_wrong("invalid format string");
        }
        i += 1;
        cpp_put(&mut out, get(n), &how);
    }
    unsafe { String::from_utf8_unchecked(out) }
}
