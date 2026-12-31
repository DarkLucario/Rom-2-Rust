//! Writes the Rust of a C function without any model, from the compiler's own reading of it (clang's syntax tree). There every hidden conversion, sign and pointer step
//! is spelled out: just what language models get wrong. What this cannot express gives an error and is left to the model. The comparison judges the result like any other port.
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::Regex;

use crate::ast::{N, Node, same, walk, walk_all};
use crate::compare::{Plan, any_number, apart, signature};
use crate::source::{Fit, re};
use crate::stubs::shared_items;
use crate::types::{Shape, T, Types, enum_values, flat, ident};
use crate::wording::is_name;

// How tightly a piece of Rust holds together. Lower ones need brackets inside higher ones.
const ATOM: i32 = 12;
const UNARY: i32 = 11;
const AS: i32 = 10;
const MUL: i32 = 9;
const ADD: i32 = 8;
const SHIFT: i32 = 7;
const AND: i32 = 6;
const XOR: i32 = 5;
const OR: i32 = 4;
const COMPARE: i32 = 3;
const BOTH: i32 = 2;
const EITHER: i32 = 1;
const LOOSE: i32 = 0;

const INT: T<'static> = T::Int(4, true);
const U32: T<'static> = T::Int(4, false);
const U8: T<'static> = T::Int(1, false);
const SIZE: T<'static> = T::Int(8, false);
const FAR: T<'static> = T::Int(8, true);

fn level(op: &str) -> i32 {
    match op { "*" | "/" | "%" => MUL, "+" | "-" => ADD, "<<" | ">>" => SHIFT, "&" => AND, "^" => XOR, _ => OR }
}

/// Why there is no draft. `jump`: a goto that needs `steps`.
struct Stop {
    jump: bool,
    why: String,
}

impl From<String> for Stop {
    fn from(why: String) -> Self {
        Stop { jump: false, why }
    }
}

impl From<&str> for Stop {
    fn from(why: &str) -> Self {
        why.to_owned().into()
    }
}

type Got<R> = Result<R, Stop>;

fn no<R>(why: &str) -> Got<R> {
    Err(why.into())
}

fn jump<R>(why: &str) -> Got<R> {
    Err(Stop { jump: true, why: why.into() })
}

/// A value: its Rust text, its type, and what is known about its size.
#[derive(Clone)]
struct E<'a> {
    text: String,
    t: T<'a>,
    level: i32,
    val: Option<i128>,
    /// A constant with its own type.
    name: Option<(String, T<'a>)>,
    span: Option<(i128, i128)>,
    /// For a number that is an address: the pointer it was made from.
    whole: Option<Box<E<'a>>>,
    /// What it was before C made it wider.
    was: Option<Box<E<'a>>>,
    /// Of `&raw mut PLACE`: how tightly the place holds together.
    inner_level: Option<i32>,
}

impl<'a> E<'a> {
    fn new(text: impl Into<String>, t: T<'a>, level: i32) -> Self {
        E { text: text.into(), t, level, val: None, name: None, span: None, whole: None, was: None, inner_level: None }
    }

    fn atom(text: impl Into<String>, t: T<'a>) -> Self {
        E::new(text, t, ATOM)
    }

    fn spans(mut self, span: Option<(i128, i128)>) -> Self {
        self.span = span;
        self
    }

    fn worth(mut self, val: Option<i128>, name: Option<(String, T<'a>)>) -> Self {
        if val.is_some() {
            self.span = val.map(|v| (v, v));
        }
        (self.val, self.name) = (val, name);
        self
    }

    fn at(&self, level: i32) -> String {
        if self.level >= level { self.text.clone() } else { format!("({})", self.text) }
    }

    /// Only a number, not a constant with a name.
    fn plain(&self) -> Option<i128> {
        if self.name.is_none() { self.val } else { None }
    }
}

/// A bit field: how to read it, the start of the call that writes it, and the type that these use.
#[derive(Clone)]
struct Bit<'a>(String, String, T<'a>);

impl Bit<'_> {
    fn write(&self, value: &str) -> String {
        format!("{}{value})", self.1)
    }
}

/// A place in memory that can be read, written or pointed to.
#[derive(Clone)]
struct P<'a> {
    text: String,
    t: T<'a>,
    level: i32,
    ptr: Option<E<'a>>,
    fixed: bool,
    bit: Option<Bit<'a>>,
    /// Inside a struct that is kept as raw bytes: the way there.
    part: Option<String>,
    /// A list inside a function that never changes.
    kept: Option<&'a str>,
}

impl<'a> P<'a> {
    fn new(text: impl Into<String>, t: T<'a>, level: i32) -> Self {
        P { text: text.into(), t, level, ptr: None, fixed: false, bit: None, part: None, kept: None }
    }

    fn behind(mut self, ptr: E<'a>) -> Self {
        self.ptr = Some(ptr);
        self
    }

    fn constant(mut self, fixed: bool) -> Self {
        self.fixed = fixed;
        self
    }

    fn at(&self, level: i32) -> String {
        if self.level >= level { self.text.clone() } else { format!("({})", self.text) }
    }
}

/// What stands before a `<` or `<<`. After `a + b as i32` Rust would take that for the start of a type's arguments.
fn closed(text: String) -> String {
    re!(CAST, r" as [\w:]+\z");
    if CAST.is_match(&text) { format!("({text})") } else { text }
}

fn limits(t: &T) -> Got<(i128, i128)> {
    match t {
        T::Bool => Ok((0, 1)),
        T::Int(size, true) => Ok((-(1 << (8 * size - 1)), (1 << (8 * size - 1)) - 1)),
        T::Int(size, false) => Ok((0, (1 << (8 * size)) - 1)),
        T::Float(_) => no("IndexError: tuple index out of range"),
        _ => no("TypeError: unsupported operand type(s) for -: 'tuple' and 'int'"),
    }
}

fn cut(v: i128, t: &T) -> Got<i128> {
    match t {
        T::Int(size, sign) => {
            let v = v & ((1 << (8 * size)) - 1);
            Ok(if *sign && v >> (8 * size - 1) != 0 { v - (1 << (8 * size)) } else { v })
        }
        _ => no("IndexError: tuple index out of range"),
    }
}

fn kids<'a>(x: N<'a>) -> Vec<N<'a>> {
    x.inner().iter().filter(|k| !k.kind.ends_with("Comment") && !k.kind.ends_with("Attr")).copied().collect()
}

/// Also those that say something about it: `[[fallthrough]]`.
fn parts<'a>(x: N<'a>) -> Vec<N<'a>> {
    x.inner().iter().filter(|k| !k.kind.ends_with("Comment")).copied().collect()
}

fn first<'a>(x: N<'a>) -> Got<N<'a>> {
    kids(x).first().copied().ok_or_else(|| "IndexError: list index out of range".into())
}

fn last<'a>(x: N<'a>) -> Got<N<'a>> {
    kids(x).last().copied().ok_or_else(|| "IndexError: list index out of range".into())
}

/// Exactly this many.
fn exactly<'a, const C: usize>(all: Vec<N<'a>>) -> Got<[N<'a>; C]> {
    let n = all.len();
    all.try_into().map_err(|_| if n < C { format!("ValueError: not enough values to unpack (expected {C}, got {n})") } else { format!("ValueError: too many values to unpack (expected {C})") }.into())
}

fn two<'a>(x: N<'a>) -> Got<[N<'a>; 2]> {
    exactly(kids(x))
}

fn without<'a>(mut x: N<'a>, kinds: &[&str]) -> Got<N<'a>> {
    while kinds.contains(&x.kind) {
        x = first(x)?;
    }
    Ok(x)
}

fn extension(x: N) -> bool {
    x.kind == "UnaryOperator" && x.opcode == "__extension__"
}

fn to_what<'a>(x: N<'a>) -> &'a str {
    x.refers().map_or("", |r| r.name())
}

static NAMELESS_LIST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\((?:unnamed|anonymous) .*:\d+:\d+\) ?\[(\d+)\]\z").unwrap());
static FUNCTION_AS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A((?:r#)?\w+) as usize\z").unwrap());

fn is_null(text: &str) -> bool {
    matches!(text, "core::ptr::null()" | "core::ptr::null_mut()")
}

fn pointer<'a>(to: T<'a>, constant: bool) -> T<'a> {
    T::Ptr(to.into(), constant)
}

/// The names in an enum with their values.
fn values<'a>(node: N<'a>) -> Vec<(N<'a>, i128)> {
    let mut value = -1;
    node.inner().iter().filter(|c| c.kind == "EnumConstantDecl").map(|c| {
        value = walk_all(c.inner()).filter(|x| x.kind == "ConstantExpr").find_map(|x| x.number()).unwrap_or(value + 1);
        (*c, value)
    }).collect()
}

/// `label` as part of a name in Rust.
fn clean(name: &str) -> String {
    crate::types::plain_name(name).to_lowercase()
}

/// Where a `break` and a `continue` lead.
#[derive(Default)]
struct Exit {
    name: String,
    repeats: bool,
    left: bool,
    again: bool,
    next: String,
    out: Option<String>,
}

/// One group of cases of a switch: the numbers, where None is the default, and the statements.
type Group<'a> = (Vec<Option<Vec<N<'a>>>>, Vec<N<'a>>);

struct Choices<'a> {
    value: String,
    groups: Vec<Group<'a>>,
    /// The cases as Rust patterns.
    heads: Vec<String>,
    /// Which group is the default.
    other: Option<usize>,
}

/// Statements that become numbered steps.
struct Run<'a> {
    step: String,
    name: String,
    parts: Vec<Vec<String>>,
    /// The number of each step. It is known when the step begins.
    names: Vec<usize>,
    places: HashMap<&'a str, String>,
}

impl Run<'_> {
    fn jump(&self, to: &str) -> String {
        format!("{{ {} = {to}; continue {}; }}", self.step, self.name)
    }

    fn new_step(&mut self) -> String {
        self.names.push(0);
        format!("\0{}\0", self.names.len() - 1)
    }

    fn put(&mut self, line: String) {
        self.parts.last_mut().unwrap().push(line);
    }

    fn begin(&mut self, n: &str) {
        let last = self.parts.last().unwrap().last().map_or("", |x| x);
        let away = last.ends_with(&format!("continue {};", self.name)) || last.ends_with(&format!("continue {}; }}", self.name));
        if !last.starts_with("return") && (last.starts_with("if ") || !away) {
            self.put(format!("{} = {n};", self.step));
        }
        self.parts.push(vec![]);
        self.names[n.trim_matches('\0').parse::<usize>().unwrap()] = self.parts.len() - 1;
    }
}

struct Draft<'p, 'a> {
    plan: &'p mut Plan<'a>,
    /// The types that the Rust file has, with their sizes.
    sizes: HashMap<&'a str, i64>,
    own_functions: HashSet<&'a str>,
    /// Constants that the Rust file can use, and their types.
    names: HashSet<String>,
    names_types: HashMap<String, T<'a>>,
    /// The Rust type of each global.
    places: HashMap<String, String>,
    enums: HashMap<&'a str, (i128, Option<T<'a>>)>,
    statics: HashMap<(&'a str, &'a str), &'a str>,
    // About the function that is being written:
    now: &'a str,
    locals: HashMap<&'a str, (String, T<'a>)>,
    taken_names: HashSet<String>,
    /// Lines for the start of the function.
    tops: Vec<String>,
    /// Variables that must exist from the start.
    early: HashSet<&'a str>,
    exits: Vec<Exit>,
    goto: HashMap<&'a str, String>,
    made: usize,
    fixed_values: HashMap<&'a str, (T<'a>, N<'a>)>,
    kept: HashMap<&'a str, String>,
    /// Numbers that are an address of the console and were not used as one.
    loose: HashSet<&'a str>,
    rooms: HashSet<String>,
    lower: HashSet<&'a str>,
    back: T<'a>,
    nodes: Vec<N<'a>>,
    near: HashMap<&'a str, i128>,
}

fn rust(t: &T) -> String {
    Types::rust(t, "")
}

impl<'a> Draft<'_, 'a> {
    // ---- Types ----

    fn resolve(&mut self, text: &str) -> Got<T<'a>> {
        Ok(self.plan.types.resolve(&mut self.plan.src, text)?)
    }

    fn type_of(&mut self, x: N<'a>) -> Got<T<'a>> {
        re!(NAMELESS, r"\b(struct|union|enum) \((?:unnamed|anonymous) .*?:\d+:\d+\)");
        if x.qual.is_empty() {
            return no("KeyError: 'qualType'");
        }
        let (mut said, mut other) = (x.qual.to_owned(), x.desugared);
        if (said.contains("(unnamed") || said.contains("(anonymous")) && let Some(node) = self.plan.src.nameless(&said) { // a struct without a name has one in Rust, made from the variable or field it belongs to
            let src = &self.plan.src;
            if let Some(key) = src.records.iter().chain(&src.enums).find(|(_, v)| same(v, node)).map(|x| *x.0) {
                said = NAMELESS.replace_all(&said, regex::NoExpand(key)).into_owned();
                other = None;
            }
        }
        let got = match (self.resolve(&said), other) {
            (Err(_), Some(other)) => self.resolve(other)?,
            (got, _) => got?,
        };
        self.usable(got)
    }

    fn usable(&mut self, t: T<'a>) -> Got<T<'a>> {
        fn inner<'t, 'a>(t: &'t T<'a>) -> &'t T<'a> {
            match t { T::Ptr(x, _) | T::Arr(x, _) => inner(x), _ => t }
        }
        fn swap<'a>(t: &T<'a>, new: T<'a>) -> T<'a> {
            match t { T::Ptr(x, c) => T::Ptr(swap(x, new).into(), *c), T::Arr(x, n) => T::Arr(swap(x, new).into(), *n), _ => new }
        }
        match inner(&t) {
            T::Enum(key) if !self.sizes.contains_key(key) => { // declared inside the function: only a number there
                let low = enum_values(&self.plan.src, key).iter().any(|v| v.1 < 0);
                Ok(swap(&t, T::Int(4, low)))
            }
            T::Rec(key) if !self.sizes.contains_key(key) => no(&format!("the type {key}")),
            _ => Ok(t),
        }
    }

    /// An enum as the number it is.
    fn under(&self, t: &T<'a>) -> T<'a> {
        match t {
            T::Enum(key) => T::Int(self.sizes.get(key).copied().unwrap_or(4), enum_values(&self.plan.src, key).iter().any(|v| v.1 < 0)),
            _ => t.clone(),
        }
    }

    // ---- Values ----

    fn number(&self, v: i128, t: T<'a>) -> E<'a> {
        let text = if v > 9999 && v % 10 != 0 { format!("{v:#x}") } else { v.to_string() };
        E::new(text, t, if v < 0 { UNARY } else { ATOM }).worth(Some(v), None)
    }

    /// The text with its type visible: Rust needs that where nothing else tells it.
    fn exact(&self, e: &E<'a>) -> String {
        re!(NUMBER, r"\A-?\w+\z");
        if let Some(v) = e.plain() && NUMBER.is_match(&e.text) {
            let text = format!("{}{}", e.text, rust(&self.under(&e.t)));
            return if v >= 0 { text } else { format!("({text})") };
        }
        e.at(ATOM)
    }

    fn to(&mut self, e: &E<'a>, t: &T<'a>) -> Got<E<'a>> {
        let (a, b) = (self.under(&e.t), self.under(t));
        let t = t.clone();
        if b == T::Void {
            return Ok(E::new(&e.text, T::Void, e.level));
        }
        if let T::Int(size, _) = b && (e.whole.is_some() || matches!(a, T::Fn(_))) { // `(uintptr_t)p` that then goes into 32 bits: to_32 must see the whole address
            let p = e.whole.clone().unwrap_or_else(|| E::new(format!("{} as *const u8", e.at(AS)), pointer(U8, true), AS).into());
            if size < 8 {
                return self.to(&p, &t);
            }
            let mut e = if rust(&a) == rust(&b) { E::new(&e.text, t, e.level) } else { E::new(format!("{} as {}", e.at(AS), rust(&b)), t, AS) };
            e.whole = Some(p);
            return Ok(e);
        }
        if let Some(v) = e.val && matches!(b, T::Int(..)) && matches!(a, T::Int(..) | T::Bool) {
            let v = cut(v, &b)?;
            let Some(name) = &e.name else { return Ok(self.number(v, t)) };
            if rust(&self.under(&name.1)) == rust(&b) {
                return Ok(E::atom(&name.0, t).worth(Some(v), e.name.clone()));
            }
            return Ok(E::new(format!("{} as {}", name.0, rust(&b)), t, AS).worth(Some(v), e.name.clone()));
        }
        if rust(&a) == rust(&b) {
            return Ok(E::new(&e.text, t, e.level).worth(e.val, e.name.clone()).spans(e.span));
        }
        if b == T::Bool {
            return Ok(E::new(self.truth(e), t, LOOSE));
        }
        if is_null(&e.text) && matches!(b, T::Ptr(..) | T::Fn(_) | T::Int(..)) { // `(void *)0`: Rust cannot cast a pointer to nothing in particular
            return Ok(self.nothing(&t));
        }
        let word = |x: &T| matches!(x, T::Ptr(..) | T::Fn(_) | T::Int(..));
        if (matches!(b, T::Fn(_)) || matches!(a, T::Fn(_))) && word(&a) && word(&b) {
            return Ok(E::new(format!("{} as {}", e.at(AS), rust(&b)), t, AS));
        }
        match (&a, &b) {
            (T::Ptr(..), T::Int(size, _)) => {
                if *size < 8 {
                    return Ok(if b == U32 { E::atom(format!("to_32({})", e.text), t) } else { E::new(format!("to_32({}) as {}", e.text, rust(&b)), t, AS) });
                }
                let mut number = E::new(format!("{} as usize as {}", e.at(AS), rust(&b)), t, AS);
                number.whole = Some(e.clone().into());
                return Ok(number);
            }
            (T::Int(size, _), T::Ptr(to, constant)) => {
                if let Some((place, off, items)) = e.val.and_then(|v| self.console(v)) {
                    let base = if off != 0 { E::atom(format!("({place}.get() as *mut u8).add({off:#x})"), pointer(U8, false)) } else { E::atom(format!("{place}.get()"), pointer(items, false)) };
                    return self.to(&base, &t);
                }
                if e.val == Some(0) {
                    return Ok(self.nothing(&t));
                }
                if *size < 8 && e.val.is_none() {
                    let text = format!("from_32::<{}>({} as usize)", rust(to), e.at(AS));
                    return Ok(if *constant { E::new(format!("{text} as {}", rust(&b)), t, AS) } else { E::atom(text, t) });
                }
                return Ok(E::new(if a != SIZE { format!("{} as usize as {}", e.at(AS), rust(&b)) } else { format!("{} as {}", e.at(AS), rust(&b)) }, t, AS));
            }
            (T::Bool, T::Float(_)) => return Ok(E::new(format!("{} as u8 as {}", e.at(AS), rust(&b)), t, AS)),
            // C keeps the low bits of a number that is too big, Rust would take the biggest that fits
            (T::Float(_), T::Int(size, _)) if *size < 4 && e.val.is_none() => return Ok(E::new(format!("{} as i32 as {}", e.at(AS), rust(&b)), t, AS)),
            (T::Int(..) | T::Float(_) | T::Bool | T::Ptr(..), T::Int(..) | T::Float(_) | T::Ptr(..)) => {
                let mut span = None;
                if matches!(b, T::Int(..)) && matches!(a, T::Int(..) | T::Bool) {
                    let (low, high) = match e.span { Some(x) => x, None => limits(&a)? };
                    let room = limits(&b)?;
                    if room.0 <= low && high <= room.1 {
                        span = Some((low, high));
                    }
                }
                let text = if e.val.is_some() { self.exact(e) } else { e.at(AS) };
                return Ok(E::new(format!("{text} as {}", rust(&b)), t, AS).spans(span));
            }
            _ => {}
        }
        no(&format!("a conversion from {} to {}", rust(&a), rust(&b)))
    }

    fn nothing(&self, t: &T<'a>) -> E<'a> {
        let text = match self.under(t) {
            T::Ptr(_, constant) => if constant { "core::ptr::null()" } else { "core::ptr::null_mut()" },
            T::Int(..) => return E::atom("0", t.clone()).worth(Some(0), None),
            T::Fn(_) => "0",
            T::Bool => "false",
            T::Float(_) => "0.0",
            _ => "core::mem::zeroed()",
        };
        E::atom(text, t.clone())
    }

    /// The console's memory that has this address, how far into it, and its type.
    fn console(&self, address: i128) -> Option<(&'static str, i128, T<'a>)> {
        self.plan.src.fixed.iter().find(|(place, at, size, _)| (*at as i128..(at + size) as i128).contains(&address) && self.plan.globals.contains_key(place))
            .map(|(place, at, size, _)| (*place, address - *at as i128, T::Arr(T::Int(2, false).into(), (size / 2) as i64)))
    }

    fn truth(&self, e: &E<'a>) -> String {
        match self.under(&e.t) {
            T::Bool => e.text.clone(),
            T::Ptr(..) => format!("!{}.is_null()", e.at(ATOM)),
            T::Float(_) => format!("{} != 0.0", e.at(COMPARE + 1)),
            _ => match e.plain() { Some(v) => (v != 0).to_string(), None => format!("{} != 0", e.at(COMPARE + 1)) },
        }
    }

    /// A condition, as a Rust bool.
    fn cond(&mut self, mut x: N<'a>) -> Got<E<'a>> {
        while matches!(x.kind, "ParenExpr" | "ConstantExpr") || x.kind == "ImplicitCastExpr" && x.cast == "IntegralToBoolean" || extension(x) {
            x = first(x)?;
        }
        let op = x.opcode;
        if x.kind == "UnaryOperator" && op == "!" {
            let e = self.cond(first(x)?)?;
            if e.level == COMPARE {
                for (end, turned) in [(" != 0", "=="), (" == 0", "!=")] {
                    if let Some(start) = e.text.strip_suffix(end).filter(|x| !x.is_empty()) {
                        return Ok(E::new(format!("{start} {turned} 0"), T::Bool, COMPARE));
                    }
                }
            }
            if e.level == UNARY && let Some(rest) = e.text.strip_prefix('!') {
                return Ok(E::atom(rest, T::Bool));
            }
            return Ok(E::new(format!("!{}", e.at(UNARY)), T::Bool, UNARY));
        }
        if x.kind == "BinaryOperator" && matches!(op, "&&" | "||") {
            let level = if op == "&&" { BOTH } else { EITHER };
            let [a, b] = two(x)?;
            let (a, b) = (self.cond(a)?, self.cond(b)?);
            // Rust refuses to mix the two without brackets being clear to the reader, so && inside || gets them.
            let put = |e: &E| if e.level != BOTH || level == BOTH { e.at(level) } else { format!("({})", e.text) };
            return Ok(E::new(format!("{} {op} {}", put(&a), put(&b)), T::Bool, level));
        }
        if x.kind == "BinaryOperator" && matches!(op, "==" | "!=" | "<" | ">" | "<=" | ">=") {
            let [a, b] = two(x)?;
            let (mut a, mut b) = (self.value(a)?, self.value(b)?);
            let (not, level) = if op == "!=" { ("!", UNARY) } else { ("", ATOM) };
            let equal = matches!(op, "==" | "!=");
            if matches!(self.under(&a.t), T::Ptr(..)) && matches!(self.under(&b.t), T::Ptr(..)) {
                for (one, other) in [(&a, &b), (&b, &a)] {
                    if equal && is_null(&other.text) {
                        return Ok(E::new(format!("{not}{}.is_null()", one.at(ATOM)), T::Bool, level));
                    }
                }
                if rust(&a.t) != rust(&b.t) {
                    b = self.to(&b, &a.t)?;
                }
            }
            if equal { // a table that never changes holds the function of the original, and so does a variable that was set from one: in a test that is another place than the function of the port
                for (one, other) in [(&a, &b), (&b, &a)] {
                    if let Some(m) = FUNCTION_AS.captures(&other.text).filter(|_| matches!(self.under(&other.t), T::Fn(_)) && matches!(self.under(&one.t), T::Fn(_))) {
                        return Ok(E::new(format!("{not}crate::c_calls::is_it({}, \"{}\", {})", one.text, &m[1], other.text), T::Bool, level));
                    }
                }
            }
            (a, b) = self.smaller(a, b)?;
            if a.plain().is_some() && b.plain().is_some() {
                a = E::atom(self.exact(&a), a.t);
            }
            let mut left = a.at(COMPARE + 1);
            if op == "<" {
                left = closed(if a.level == AS { format!("({})", a.text) } else { left });
            }
            return Ok(E::new(format!("{left} {op} {}", b.at(COMPARE + 1)), T::Bool, COMPARE));
        }
        let e = self.value(x)?;
        let level = match self.under(&e.t) { T::Bool => e.level, T::Ptr(..) => UNARY, _ if e.plain().is_some() => ATOM, _ => COMPARE };
        Ok(E::new(self.truth(&e), T::Bool, level))
    }

    /// C compares small numbers as int. A comparison with a constant that fits reads better in the small type, and gives the same.
    fn smaller(&mut self, a: E<'a>, b: E<'a>) -> Got<(E<'a>, E<'a>)> {
        for (one, other, turn) in [(&a, &b, false), (&b, &a, true)] {
            if one.level != AS || one.name.is_some() || !(one.text.ends_with(" as i32") || one.text.ends_with(" as u32")) {
                continue;
            }
            let (Some(v), Some(was)) = (other.val, &one.was) else { continue };
            if !matches!(self.under(&was.t), T::Int(..)) {
                continue;
            }
            let (low, high) = limits(&self.under(&was.t))?;
            if low < 0 && one.text.ends_with("u32") { // `x > 6u` with x = -6: C compares a huge number
                continue;
            }
            if low <= v && v <= high {
                let (one, other) = ((**was).clone(), self.to(other, &was.t)?);
                return Ok(if turn { (other, one) } else { (one, other) });
            }
        }
        Ok((a, b))
    }

    fn value(&mut self, x: N<'a>) -> Got<E<'a>> {
        if extension(x) {
            return self.value(first(x)?);
        }
        let e = match x.kind {
            "ParenExpr" | "ConstantExpr" => return self.value(first(x)?),
            "GenericSelectionExpr" | "ChooseExpr" => return no("a choice made by the compiler"),
            "OffsetOfExpr" => self.offset_of(x),
            "IntegerLiteral" => self.integer(x),
            "TypeTraitExpr" => self.type_question(x),
            "CharacterLiteral" => { let v = x.number().unwrap_or(0); let t = self.type_of(x)?; Ok(self.number(v, t)) }
            "FloatingLiteral" => self.floating(x),
            "StringLiteral" => no("a text that is used as a list"),
            "DeclRefExpr" => self.named(x),
            "MemberExpr" | "ArraySubscriptExpr" => { let p = self.place(x)?; self.read(&p) }
            "ImplicitCastExpr" | "CStyleCastExpr" => self.cast(x),
            "UnaryExprOrTypeTraitExpr" => self.size_of(x),
            "BinaryOperator" => self.binary(x),
            "UnaryOperator" => self.unary(x),
            "ConditionalOperator" => self.conditional(x),
            "BinaryConditionalOperator" => self.or_else(x),
            "StmtExpr" => self.statement_value(x),
            "InitListExpr" => self.list(x),
            "CompoundLiteralExpr" => self.value(first(x)?),
            "ImplicitValueInitExpr" => { let t = self.type_of(x)?; Ok(self.nothing(&t)) }
            "CompoundAssignOperator" => self.change(x, true),
            "CallExpr" => self.call(x),
            k => return no(&format!("C of the kind {k}")),
        }?;
        if x.kind == "BinaryOperator" && !self.loose.is_empty() && e.val.is_some_and(|v| self.console(v).is_none()) { // the distance between two addresses is just a number
            self.settle(x);
        }
        Ok(e)
    }

    /// The numbers in here are no addresses that matter.
    fn settle(&mut self, x: N<'a>) {
        walk(x).for_each(|y| { self.loose.remove(y.id); });
    }

    /// The C of this node.
    fn spelled(&self, x: N) -> String {
        self.plan.src.written(x.begin, x.end).split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// offsetof(struct, field): clang's listing does not say which field.
    fn offset_of(&mut self, x: N<'a>) -> Got<E<'a>> {
        re!(WHOLE, r"\A\w+ ?\( ?([\w ]+?|(?:__)?typeof(?:__)? ?\( ?\* ?(\w+) ?\)) ?, ?(\w+(?: ?\. ?\w+| ?\[ ?\d+ ?\])*) ?\)\z");
        re!(CONST, r"\bconst\b ?| ?\*\z");
        re!(STEP, r"\[ ?(\d+) ?\]|(\w+)");
        const SPECIAL: &str = "the place of a field in a special struct";
        let text = self.spelled(x);
        let Some(m) = WHOLE.captures(&text) else { return no(SPECIAL) };
        let mut kind = m[1].to_owned();
        if let Some(name) = m.get(2) { // typeof(*name): what this pointer points to
            let kinds: HashSet<&str> = self.nodes.iter().filter(|z| z.kind == "DeclRefExpr" && to_what(z) == name.as_str()).map(|z| z.qual).collect();
            kind = if kinds.len() == 1 { CONST.replace_all(kinds.iter().next().unwrap(), "").into_owned() } else { String::new() };
        }
        if kind.is_empty() {
            return no(SPECIAL);
        }
        let (mut t, mut sums) = (self.resolve(&kind)?, vec![]);
        for step in STEP.captures_iter(&m[3]) {
            if let Some(item) = step.get(1) {
                let T::Arr(of, _) = &t else { return no(SPECIAL) };
                t = (**of).clone();
                sums.push(format!("{} * core::mem::size_of::<{}>()", item.as_str(), rust(&t)));
                continue;
            }
            let name = &step[2];
            let T::Rec(key) = t else { return no(SPECIAL) };
            match self.plan.types.c.get(key) {
                Some(Shape::Bytes(spots)) => {
                    let Some(text) = spots.iter().find(|s| s.name == name).filter(|s| s.bits == 0).map(|s| s.text) else { return no(SPECIAL) };
                    sums.push(format!("{}::{}", Types::name(key), ident(name)));
                    t = if text.is_empty() { T::Void } else { self.resolve(text)? }; // a union without a name has a place, what is in it is not looked up here
                }
                Some(Shape::Fields(fields)) => {
                    let Some(field) = fields.iter().find(|f| f.0 == name).filter(|f| f.2.is_none_or(|b| b == 0)) else { return no(SPECIAL) };
                    sums.push(format!("core::mem::offset_of!({}, {})", rust(&t), ident(name)));
                    t = field.1.clone();
                }
                _ => return no(SPECIAL),
            }
        }
        let text = if sums.len() > 1 { format!("({}) as u64", sums.join(" + ")) } else { format!("{} as u64", sums[0]) };
        Ok(E::new(text, self.type_of(x)?, AS).spans(Some((0, 1 << 32))))
    }

    fn integer(&mut self, x: N<'a>) -> Got<E<'a>> {
        let t = self.type_of(x)?;
        let v = x.number().ok_or("ValueError: a number")?;
        if self.console(v).is_some() {
            self.loose.insert(x.id);
        }
        Ok(self.number(v, t))
    }

    /// __builtin_types_compatible_p(typeof(name), type): clang's listing does not give the answer.
    fn type_question(&mut self, x: N<'a>) -> Got<E<'a>> {
        re!(WHOLE, r"\A__builtin_types_compatible_p ?\( ?(?:__)?typeof(?:__)? ?\( ?(.+?) ?\) ?, ?([^()]+?) ?\)\z");
        let text = self.spelled(x);
        let Some(m) = WHOLE.captures(&text) else { return no("a question about types") };
        let kinds: HashSet<&str> = self.nodes.iter().filter(|z| matches!(z.kind, "DeclRefExpr" | "MemberExpr" | "ArraySubscriptExpr" | "UnaryOperator" | "CompoundLiteralExpr") && self.spelled(z) == m[1]).map(|z| z.qual).collect();
        if kinds.len() != 1 {
            return no("a question about types");
        }
        let kind = kinds.into_iter().next().unwrap();
        let same = !kind.contains('[') && self.resolve(kind)? == self.resolve(&m[2])?;
        let t = self.type_of(x)?;
        Ok(self.number(same as i128, t))
    }

    fn floating(&mut self, x: N<'a>) -> Got<E<'a>> {
        re!(USUAL, r"\A(?:\d+\.\d+(?:e-?\d+)?|\d+e-?\d+)\z");
        let (t, mut v) = (self.type_of(x)?, x.value.and_then(|v| v.parse::<f64>().ok()).ok_or("a special number")?);
        if t == T::Float(4) {
            v = format!("{:.8e}", v as f32 as f64).parse().unwrap(); // nine digits
        }
        let text = crate::json::float(v);
        if !USUAL.is_match(&text) {
            return no("a special number");
        }
        Ok(E::atom(text + &rust(&t), t))
    }

    fn text(&self, x: N<'a>) -> Got<E<'a>> {
        re!(OCTAL, r"\A\\([0-7]{1,3})");
        re!(HEX, r"\A\\x([0-9a-fA-F]{1,2})");
        let Some(mut s) = x.value.and_then(|s| s.strip_prefix('"')).map(|s| s.strip_suffix('"').unwrap_or(s)) else { return no("a special text") };
        let mut out = String::new();
        while let Some(c) = s.chars().next() {
            if c != '\\' {
                out.push(c);
                s = &s[c.len_utf8()..];
                continue;
            }
            let (m, base) = match OCTAL.captures(s) { Some(m) => (Some(m), 8), None => (HEX.captures(s), 16) };
            if let Some(m) = m {
                let n = u32::from_str_radix(&m[1], base).unwrap();
                if n == 0 && base == 8 {
                    return no("a text with a zero inside");
                }
                out += &format!("\\x{n:02x}");
                s = &s[m[0].len()..];
                continue;
            }
            out += match s.as_bytes().get(1) {
                Some(b'n') => "\\n", Some(b't') => "\\t", Some(b'r') => "\\r", Some(b'\\') => "\\\\", Some(b'"') => "\\\"", Some(b'\'') => "'",
                Some(b'a') => "\\x07", Some(b'b') => "\\x08", Some(b'f') => "\\x0c", Some(b'v') => "\\x0b", Some(b'?') => "?",
                _ => return no("a special text"),
            };
            s = &s[2..];
        }
        Ok(E::new(format!("c\"{out}\".as_ptr() as *mut i8"), pointer(T::Int(1, true), false), AS))
    }

    /// A constant, a function or a variable.
    fn named(&mut self, x: N<'a>) -> Got<E<'a>> {
        let r = x.refers().ok_or("KeyError: 'referencedDecl'")?;
        match r.kind {
            "EnumConstantDecl" => {
                let t = self.type_of(x)?;
                if let Some(v) = self.near.get(r.id).copied() { // an enum inside this function: another function can use the same name for another value
                    return Ok(self.number(cut(v, &self.under(&t))?, t));
                }
                self.constant(r.name(), t)
            }
            "FunctionDecl" => self.function(r.name()),
            _ => { let p = self.place(x)?; self.read(&p) }
        }
    }

    /// The value of a whole number that is made of constants only.
    fn worked_out(&mut self, x: N<'a>) -> Got<Option<i128>> {
        let (k, inner) = (x.kind, kids(x));
        if matches!(k, "ConstantExpr" | "IntegerLiteral" | "CharacterLiteral") && let Some(v) = x.number() {
            return Ok(Some(v));
        }
        if k == "DeclRefExpr" && let Some(r) = x.refers() {
            if r.kind == "EnumConstantDecl" {
                return Ok(self.near.get(r.id).copied().or_else(|| self.enums.get(r.name()).map(|e| e.0)));
            }
            if r.kind == "VarDecl" { // `int p = 50;` that nothing changes later
                let d = self.nodes.iter().copied().find(|y| y.kind == "VarDecl" && y.id == r.id);
                let t = self.type_of(x)?;
                let t = self.under(&t);
                let Some(d) = d.filter(|d| d.init && d.storage.is_empty() && matches!(t, T::Int(..)) && !self.changed(d.id)) else { return Ok(None) };
                return match self.worked_out(last(d)?)? { Some(v) => Ok(Some(cut(v, &t)?)), None => Ok(None) };
            }
        }
        if matches!(k, "ConstantExpr" | "ParenExpr" | "ImplicitCastExpr" | "CStyleCastExpr") && !inner.is_empty() {
            let v = self.worked_out(inner[0])?;
            let t = self.type_of(x)?;
            let t = self.under(&t);
            return Ok(match v { Some(v) if matches!(t, T::Int(..)) => Some(cut(v, &t)?), _ => v });
        }
        if k == "CallExpr" && inner.len() == 1 { // `static inline int Chance(void) { return 50; }`
            let mut y = inner[0];
            while matches!(y.kind, "ImplicitCastExpr" | "ParenExpr") && !kids(y).is_empty() {
                y = first(y)?;
            }
            let f = self.plan.src.bodies.get(to_what(y)).filter(|f| f.inline);
            let does = f.and_then(|f| f.inner().iter().find(|z| z.kind == "CompoundStmt")).map_or(vec![], |z| kids(z));
            if let [one] = does[..] && one.kind == "ReturnStmt" && let Some(what) = kids(one).first().copied() && walk(what).all(|z| z.kind != "DeclRefExpr" || z.refers().is_some_and(|r| r.kind == "EnumConstantDecl")) {
                return self.worked_out(what);
            }
        }
        if k == "UnaryOperator" && matches!(x.opcode, "-" | "+" | "~" | "!") {
            let v = self.worked_out(first(x)?)?;
            let t = self.type_of(x)?;
            let t = self.under(&t);
            let Some(v) = v.filter(|_| matches!(t, T::Int(..))) else { return Ok(None) };
            return Ok(Some(cut(match x.opcode { "-" => -v, "+" => v, "~" => !v, _ => (v == 0) as i128 }, &t)?));
        }
        if k == "ConditionalOperator" && let Some(v) = self.worked_out(first(x)?)? {
            return self.worked_out(inner[if v != 0 { 1 } else { 2 }]);
        }
        if k == "BinaryOperator" && matches!(x.opcode, "==" | "!=" | "<" | ">" | "<=" | ">=") {
            let (a, b) = (self.worked_out(inner[0])?, self.worked_out(inner[1])?);
            let (Some(a), Some(b)) = (a, b) else { return Ok(None) };
            return Ok(Some(match x.opcode { "==" => a == b, "!=" => a != b, "<" => a < b, ">" => a > b, "<=" => a <= b, _ => a >= b } as i128));
        }
        if k == "BinaryOperator" && matches!(x.opcode, "+" | "-" | "*" | "|" | "&" | "^" | "<<" | ">>") {
            let (a, b, t) = (self.worked_out(inner[0])?, self.worked_out(inner[1])?, self.type_of(x)?);
            let t = self.under(&t);
            let (Some(a), Some(b), T::Int(..)) = (a, b, &t) else { return Ok(None) };
            return calculate(x.opcode, a, b).map(|v| cut(v, &t)).transpose();
        }
        Ok(None)
    }

    /// Whether the function writes to this variable of its own, or gives its address away.
    fn changed(&self, own: &str) -> bool {
        self.nodes.iter().filter(|y| writes(y)).any(|y| {
            let Some(mut z) = kids(y).first().copied() else { return false };
            while matches!(z.kind, "ParenExpr" | "ImplicitCastExpr") && let Some(inside) = kids(z).first() {
                z = inside;
            }
            z.kind == "DeclRefExpr" && z.refers().is_some_and(|r| r.id == own)
        })
    }

    fn constant(&mut self, name: &str, t: T<'a>) -> Got<E<'a>> {
        let Some((value, own)) = self.enums.get(name).cloned() else { return no(&format!("the constant {name}")) };
        if !self.names.contains(name) {
            return Ok(self.number(cut(value, &self.under(&t))?, t));
        }
        let own = self.names_types.get(name).cloned().or(own).unwrap_or(INT);
        let e = E::atom(ident(name), own.clone()).worth(Some(value), Some((ident(name), own)));
        self.to(&e, &t)
    }

    fn function(&self, name: &str) -> Got<E<'a>> {
        Ok(E::new(format!("{} as usize", self.callee(name)?), T::Fn("void (*)(void)"), AS))
    }

    fn callee(&self, name: &str) -> Got<String> {
        if self.plan.variants.contains_key(name) {
            return no("a function with any number of arguments");
        }
        if self.own_functions.contains(name) {
            return Ok(ident(name));
        }
        if self.plan.elsewhere.contains_key(name) || self.plan.fakes.contains_key(name) {
            return Ok(ident(self.plan.alias.get(name).map_or(name, |x| x)));
        }
        no(&format!("the function {name}"))
    }

    fn read(&self, p: &P<'a>) -> Got<E<'a>> {
        if let Some(bit) = &p.bit {
            return Ok(E::atom(&bit.0, bit.2.clone()));
        }
        if p.part.is_some() || matches!(p.t, T::Arr(..)) {
            return no("a part of a struct as a value");
        }
        Ok(E::new(&p.text, p.t.clone(), p.level))
    }

    fn cast(&mut self, x: N<'a>) -> Got<E<'a>> {
        let (kind, y, t) = (x.cast, first(x)?, self.type_of(x)?);
        match kind {
            "LValueToRValue" => {
                let p = self.place(y)?;
                let e = self.read(&p)?;
                let e = self.to(&e, &t)?;
                return Ok(if self.lower.contains(x.id) && self.under(&t) == T::Int(2, true) { E::atom(format!("low_half({})", e.text), INT) } else { e });
            }
            "ArrayToPointerDecay" => {
                let mut z = y;
                while matches!(z.kind, "ParenExpr" | "PredefinedExpr") || extension(z) {
                    z = first(z)?;
                }
                let e = if z.kind == "StringLiteral" { self.text(z)? } else { let p = self.place(y)?; self.first_item(&p)? };
                return self.to(&e, &t);
            }
            "FunctionToPointerDecay" => {
                let z = without(y, &["ParenExpr"])?;
                if z.kind == "UnaryOperator" && z.opcode == "*" {
                    return self.value(first(z)?);
                }
                return Ok(E::new(self.value(y)?.text, T::Fn(""), AS));
            }
            "NullToPointer" => return Ok(self.nothing(&t)),
            "ToVoid" => return Ok(E::new(self.effect(y)?, T::Void, LOOSE)),
            "IntegralToBoolean" | "PointerToBoolean" | "FloatingToBoolean" => {
                let e = self.cond(y)?;
                return Ok(E::new(e.text, T::Bool, e.level));
            }
            "FloatingToIntegral" | "IntegralCast" | "NoOp" | "BitCast" | "IntegralToPointer" | "PointerToIntegral" | "IntegralToFloating" | "FloatingCast" | "BooleanToSignedIntegral" => {}
            _ => return no(&format!("the conversion {kind}")),
        }
        let to_pointer = kind == "IntegralToPointer";
        if to_pointer && !self.plan.src.fixed.is_empty() {
            self.halves(y)?;
        }
        let mut was = self.value(y)?;
        if matches!(was.t, T::Rec(_)) && matches!(t, T::Rec(_)) {
            return Ok(was);
        }
        let bytes = |t: &T| if let T::Int(n, _) = t { *n } else { 0 };
        if matches!(was.t, T::Fn(_)) && kind == "PointerToIntegral" && bytes(&self.under(&t)) < 8 {
            was = E::new(format!("{} as *const u8", was.at(AS)), pointer(U8, true), AS);
        }
        if kind == "BitCast" && let (T::Ptr(a, _), T::Ptr(b, _)) = (&was.t, &t) && matches!(self.under(a), T::Ptr(..) | T::Fn(_)) && bytes(&self.under(b)) == 4 {
            return no("half of an address: this reads or writes a pointer as a 32-bit number, and Android's have 64");
        }
        if to_pointer {
            let mut spots = vec![];
            for z in walk(y).filter(|z| z.kind == "IntegerLiteral") {
                if let Some((place, ..)) = z.number().and_then(|v| self.console(v)) {
                    spots.push(place);
                    self.loose.remove(z.id);
                }
            }
            let size = bytes(&self.under(&was.t));
            if was.val.is_none() && !spots.is_empty() { // the console's memory and a distance that is worked out
                if spots.iter().any(|s| *s != spots[0]) || !matches!(size, 4 | 8) {
                    return no("an address made of two others");
                }
                let at = self.plan.src.fixed.iter().find(|x| x.0 == spots[0]).unwrap().1;
                let far = format!("{}.wrapping_sub({at:#x}) as i{} as isize", self.exact(&was), 8 * size);
                return self.to(&E::atom(format!("({}.get() as *mut u8).wrapping_offset({far})", spots[0]), pointer(U8, false)), &t);
            }
            if was.val.is_none() && size < 8 && matches!(self.under(&t), T::Fn(_)) {
                return Ok(E::new(format!("from_32::<u8>({} as usize) as usize", was.at(AS)), t, AS));
            }
            if was.val.is_some_and(|v| v >= 0x10000 && self.console(v).is_none()) {
                return no("a fixed address");
            }
        }
        let mut e = self.to(&was, &t)?;
        if kind == "IntegralCast" && e.text != was.text {
            e.was = Some(was.into());
        }
        Ok(e)
    }

    /// `(low | high << 16)` as an address: the lower half without its sign. On the console that half is small by chance, here it can be anything.
    fn halves(&mut self, x: N<'a>) -> Got<()> {
        fn bare<'a>(mut z: N<'a>) -> Got<N<'a>> {
            while matches!(z.kind, "ParenExpr" | "ImplicitCastExpr" | "CStyleCastExpr") && z.cast != "LValueToRValue" {
                z = first(z)?;
            }
            Ok(z)
        }
        let x = bare(x)?;
        if x.kind == "BinaryOperator" && matches!(x.opcode, "|" | "+") {
            let [a, b] = two(x)?;
            for (low, high) in [(a, b), (b, a)] {
                let h = bare(high)?;
                if h.kind == "BinaryOperator" && h.opcode == "<<" && bare(two(h)?[1])?.value == Some("16") {
                    self.lower.insert(bare(low)?.id);
                }
            }
        }
        Ok(())
    }

    fn size_of(&mut self, x: N<'a>) -> Got<E<'a>> {
        let sizeof = x.name() == "sizeof";
        if !matches!(x.name(), "sizeof" | "__alignof" | "_Alignof" | "alignof") {
            return no(x.name());
        }
        let t = if let Some(arg) = x.part("argType").first() {
            self.type_of(arg)?
        } else {
            let y = without(first(x)?, &["ParenExpr"])?;
            let at = without(y, &["ArraySubscriptExpr", "ImplicitCastExpr", "ParenExpr"])?;
            if sizeof && at.kind == "MemberExpr" && let Some(m) = NAMELESS_LIST.captures(at.qual) && self.plan.src.nameless(y.qual).is_some_and(|n| n.kind == "RecordDecl") {
                let n = self.nameless_size(y.qual)? * if same(y, at) { m[1].parse().unwrap_or(0) } else { 1 };
                let t = self.type_of(x)?;
                return Ok(self.number(n as i128, t));
            }
            let place = if y.kind == "StringLiteral" { None } else { self.place(y).ok().filter(|p| p.part.is_none()) };
            match place { Some(p) => p.t, None => self.type_of(y)? }
        };
        let one = flat(&t).0;
        if matches!(one, T::Void | T::Opaque(_)) {
            return no("the size of an unknown type");
        }
        let want = self.type_of(x)?;
        if matches!(one, T::Int(..) | T::Float(_) | T::Bool) {
            return Ok(self.number(Types::size(if sizeof { &t } else { one }, &HashMap::new()) as i128, want));
        }
        Ok(E::new(format!("core::mem::{}_of::<{}>() as u64", if sizeof { "size" } else { "align" }, rust(&t)), want, AS).spans(Some((0, 1 << 32))))
    }

    // ---- Calculations ----

    /// a op b, where both already have the type of the result (not for shifts).
    fn math(&self, op: &str, a: &E<'a>, b: &E<'a>, t: T<'a>) -> Got<E<'a>> {
        let (n, mut lev) = (self.under(&t), level(op));
        if matches!(n, T::Float(_)) {
            return Ok(E::new(format!("{} {op} {}", a.at(lev), b.at(lev + 1)), t, lev));
        }
        if n == T::Bool {
            return no("maths with bool");
        }
        let (low, high) = limits(&n)?;
        let T::Int(size, sign) = n else { return no("maths with this") };
        let range = |e: &E<'a>| match (e.span, self.under(&e.t)) { (Some(x), _) => Ok(x), (None, t @ (T::Int(..) | T::Bool)) => limits(&t), _ => Ok((low, high)) };
        let ((la, ha), (lb, hb)) = (range(a)?, range(b)?);
        let (division, shift) = (matches!(op, "/" | "%"), matches!(op, "<<" | ">>"));
        if let (Some(c), Some(d)) = (a.plain(), b.plain()) && !(division && d == 0) && let Some(v) = calculate(op, c, d) {
            return Ok(self.number(cut(v, &n)?, t));
        }
        let console = !self.plan.src.fixed.is_empty();
        let left = |e: &E<'a>| if e.val.is_some() { self.exact(e) } else { e.text.clone() };
        if division && console && (b.val == Some(0) || b.val.is_none() && lb <= 0 && 0 <= hb) { // a console goes on after a division by 0
            return Ok(E::atom(format!("{}({}, {})", if op == "/" { "arm_div" } else { "arm_rem" }, left(a), b.text), t));
        }
        let (mut span, mut plain) = (None, true);
        match op {
            "+" | "-" | "*" => {
                let ends = match op { "+" => vec![la + lb, ha + hb], "-" => vec![la - hb, ha - lb], _ => [la, ha].iter().flat_map(|i| [i.saturating_mul(lb), i.saturating_mul(hb)]).collect() };
                let ends = (*ends.iter().min().unwrap(), *ends.iter().max().unwrap());
                plain = low <= ends.0 && ends.1 <= high;
                span = plain.then_some(ends);
            }
            "/" | "%" => {
                plain = !sign || b.val.is_some_and(|v| v != -1) || la > low;
                if lb > 0 && la >= 0 {
                    span = Some(if op == "/" { (0, ha / lb) } else { (0, ha.min(hb - 1)) });
                }
            }
            "&" => span = [(la, ha), (lb, hb)].iter().filter(|x| x.0 >= 0).map(|x| x.1).min().map(|h| (0, h)),
            "|" | "^" => if la >= 0 && lb >= 0 {
                let bits = 128 - ha.max(hb).leading_zeros();
                span = Some((0, (1 << bits) - 1));
            },
            _ => {
                plain = 0 <= lb && hb < 8 * size as i128;
                if plain && la >= 0 {
                    if op == ">>" {
                        span = Some((0, ha >> lb));
                    } else if ha <= high >> hb {
                        span = Some((0, ha << hb));
                    }
                }
            }
        }
        if plain {
            let mut left = if a.val.is_some() && shift { self.exact(a) } else { a.at(lev) };
            if op == "<<" {
                left = closed(left);
            }
            if matches!(op, "&" | "|" | "^") && (matches!(a.level, AND | XOR | OR | SHIFT | ADD | MUL) || matches!(b.level, AND | XOR | OR | SHIFT | ADD | MUL)) { // Rust's order is known to few: show it
                left = a.at(if a.level == lev { lev } else { AS });
                return Ok(E::new(format!("{left} {op} {}", b.at(AS)), t, lev).spans(span));
            }
            lev += 1;
            return Ok(E::new(format!("{left} {op} {}", b.at(lev)), t, lev - 1).spans(span));
        }
        if shift && console && matches!(size, 4 | 8) && b.val.is_none() {
            return Ok(E::atom(format!("arm_sh{}({}, {})", if op == "<<" { "l" } else { "r" }, left(a), b.text), t));
        }
        let how = match op { "+" => "add", "-" => "sub", "*" => "mul", "/" => "div", "%" => "rem", "<<" => "shl", _ => "shr" };
        Ok(E::atom(format!("{}.wrapping_{how}({})", self.exact(a), b.text), t).spans(span))
    }

    fn shift(&mut self, op: &str, a: &E<'a>, b: &E<'a>, t: T<'a>) -> Got<E<'a>> {
        if b.plain().is_some_and(|v| v >= 0) { self.math(op, a, b, t) } else { let b = self.to(b, &U32)?; self.math(op, a, &b, t) }
    }

    /// A pointer moved by a number of items.
    fn step(&mut self, p: &E<'a>, i: &E<'a>, back: bool) -> Got<E<'a>> {
        let T::Ptr(inner, constant) = &p.t else { return no("TypeError: 'int' object is not subscriptable") };
        if matches!(**inner, T::Void | T::Opaque(_)) {
            let bytes = self.to(p, &pointer(U8, *constant))?;
            let moved = self.step_items(&bytes, i, back)?;
            return self.to(&moved, &p.t);
        }
        self.step_items(p, i, back)
    }

    fn step_items(&self, p: &E<'a>, i: &E<'a>, mut back: bool) -> Got<E<'a>> {
        let range = |i: &E<'a>| match i.span { Some(x) => Ok(x), None => limits(&self.under(&i.t)) };
        let (mut low, _) = range(i)?;
        if i.plain() == Some(0) {
            return Ok(p.clone());
        }
        let turned;
        let mut i = i;
        if let Some(v) = i.val.filter(|v| *v < 0) {
            turned = self.number(-v, i.t.clone());
            (i, back, low) = (&turned, !back, 0);
        }
        let minus = |n: String| if back { format!("-({n})") } else { n };
        let (how, n) = if low >= 0 && !self.plan.src.fixed.is_empty() && self.under(&i.t) == U32 && range(i)?.1 >= 1 << 31 {
            // On a console with 32-bit addresses number 0xFFFFFFFF is the item before the first one. Below 2^31 this is the same as `as usize`.
            ("wrapping_offset", minus(format!("{} as i32 as isize", i.at(AS))))
        } else if low >= 0 {
            (if back { "wrapping_sub" } else { "wrapping_add" }, self.index(i))
        } else {
            ("wrapping_offset", minus(format!("{} as isize", i.at(AS))))
        };
        Ok(E::atom(format!("{}.{how}({n})", p.at(ATOM)), p.t.clone()))
    }

    fn index(&self, i: &E<'a>) -> String {
        if let Some(v) = i.plain() {
            return v.to_string();
        }
        let unsigned = |e: &E<'a>| match self.under(&e.t) { T::Int(n, false) => Some(n), _ => None };
        let bytes = |e: &E<'a>| match self.under(&e.t) { T::Int(n, _) | T::Float(n) => n, _ => 0 };
        let mut i = i;
        while let Some(was) = i.was.as_deref() && let (Some(a), Some(b)) = (unsigned(was), unsigned(i)) && a <= b {
            i = was;
        }
        if let Some(was) = i.was.as_deref() && unsigned(was).is_some_and(|n| n < bytes(i)) {
            i = was;
        }
        format!("{} as usize", i.at(AS))
    }

    fn binary(&mut self, x: N<'a>) -> Got<E<'a>> {
        let (op, [y, z], t) = (x.opcode, two(x)?, self.type_of(x)?);
        match op {
            "=" => return self.assign(x, true),
            "," => {
                let b = self.value(z)?;
                return Ok(E::new(format!("{{ {}; {} }}", self.effect(y)?, b.text), b.t, LOOSE));
            }
            "&&" | "||" | "==" | "!=" | "<" | ">" | "<=" | ">=" => {
                let e = self.cond(x)?;
                return Ok(E::new(format!("{} as {}", e.at(AS), rust(&t)), t, AS).spans(Some((0, 1))));
            }
            _ => {}
        }
        let (a, b) = (self.value(y)?, self.value(z)?);
        if op == "-" && let (T::Ptr(inner, _), T::Ptr(..)) = (&a.t, &b.t) {
            let size = match &**inner {
                T::Void | T::Opaque(_) | T::Int(1, _) => String::new(),
                t @ (T::Int(..) | T::Float(_) | T::Ptr(..) | T::Fn(_)) => format!(" / {}", Types::size(t, &HashMap::new())),
                t => format!(" / core::mem::size_of::<{}>() as i64", rust(t)),
            };
            let level = if size.is_empty() { ATOM } else { MUL };
            return self.to(&E::new(format!("(({} as usize as i64) - ({} as usize as i64)){size}", a.at(AS), b.at(AS)), FAR, level), &t);
        }
        if matches!(a.t, T::Ptr(..)) || matches!(b.t, T::Ptr(..)) {
            let (p, i) = if matches!(a.t, T::Ptr(..)) { (a, b) } else { (b, a) };
            let e = self.step(&p, &i, op == "-")?;
            return self.to(&e, &t);
        }
        if matches!(op, "<<" | ">>") {
            return self.shift(op, &a, &b, t);
        }
        if matches!(op, "|" | "&") { // a flag, such as the one for 32 bits in CpuSet. Addresses are added.
            for w in [y, z] {
                let w = without(w, &["ParenExpr", "ImplicitCastExpr", "CStyleCastExpr"])?;
                self.loose.remove(w.id);
            }
        }
        self.math(op, &a, &b, t)
    }

    fn unary(&mut self, x: N<'a>) -> Got<E<'a>> {
        let (op, y) = (x.opcode, first(x)?);
        if op == "&" {
            let z = without(y, &["ParenExpr"])?;
            if z.kind == "DeclRefExpr" && z.refers().is_some_and(|r| r.kind == "FunctionDecl") {
                return Ok(E::new(self.value(z)?.text, T::Fn(""), AS));
            }
            let part = self.place(y)?.part.is_some();
            let p = self.place(y)?;
            let e = self.address(&p)?;
            if part {
                return Ok(e);
            }
            let t = self.type_of(x)?;
            return self.to(&e, &t);
        }
        if op == "*" {
            let p = self.place(x)?;
            return self.read(&p);
        }
        let t = self.type_of(x)?;
        match op {
            "!" => {
                let e = self.cond(x)?;
                return Ok(E::new(format!("{} as {}", e.at(AS), rust(&t)), t, AS).spans(Some((0, 1))));
            }
            "++" | "--" => return self.count(x, true),
            _ => {}
        }
        let e = self.value(y)?;
        match op {
            "+" => Ok(e),
            "-" => {
                let n = self.under(&t);
                if matches!(n, T::Float(_)) {
                    return Ok(E::new(format!("-{}", e.at(UNARY)), t, UNARY));
                }
                if let Some(v) = e.plain() {
                    return Ok(self.number(cut(-v, &n)?, t));
                }
                let (low, high) = match e.span { Some(x) => x, None => limits(&self.under(&e.t))? };
                let room = limits(&n)?;
                if room.0 <= -high && -low <= room.1 && matches!(n, T::Int(_, true)) {
                    return Ok(E::new(format!("-{}", e.at(UNARY)), t, UNARY).spans(Some((-high, -low))));
                }
                Ok(E::atom(format!("{}.wrapping_neg()", self.exact(&e)), t))
            }
            "~" => match e.plain() {
                Some(v) => Ok(self.number(cut(!v, &self.under(&t))?, t)),
                None => Ok(E::new(format!("!{}", e.at(UNARY)), t, UNARY)),
            },
            _ => no(&format!("the operator {op}")),
        }
    }

    fn conditional(&mut self, x: N<'a>) -> Got<E<'a>> {
        let [c, a, b] = exactly(kids(x))?;
        let (c, t) = (self.cond(c)?, self.type_of(x)?);
        let (mut a, mut b) = (self.value(a)?, self.value(b)?);
        if t != T::Void {
            (a, b) = (self.to(&a, &t)?, self.to(&b, &t)?);
        }
        let mut span = None;
        if matches!(self.under(&t), T::Int(..)) {
            let range = |e: &E<'a>| match e.span { Some(x) => Ok(x), None => limits(&self.under(&e.t)) };
            let ((la, ha), (lb, hb)) = (range(&a)?, range(&b)?);
            span = Some((la.min(lb), ha.max(hb)));
            if a.plain().is_some() && b.plain().is_some() {
                a = E::atom(self.exact(&a), t.clone());
            }
        }
        Ok(E::new(format!("if {} {{ {} }} else {{ {} }}", c.text, a.text, b.text), t, LOOSE).spans(span))
    }

    /// `a ?: b`
    fn or_else(&mut self, x: N<'a>) -> Got<E<'a>> {
        let t = self.type_of(x)?;
        let a = self.value(first(x)?)?;
        let a = self.to(&a, &t)?;
        let b = self.value(last(x)?)?;
        let (b, name) = (self.to(&b, &t)?, self.fresh("first"));
        let truth = self.truth(&E::atom(&name, t.clone()));
        Ok(E::new(format!("{{ let {name}: {} = {}; if {truth} {{ {name} }} else {{ {} }} }}", rust(&t), a.text, b.text), t, LOOSE))
    }

    fn statement_value(&mut self, x: N<'a>) -> Got<E<'a>> {
        let (body, t) = (kids(first(x)?), self.type_of(x)?);
        if t == T::Void {
            return Ok(E::new(format!("{{ {} }}", self.statements(&body)?.join(" ")), t, LOOSE));
        }
        let Some((last, others)) = body.split_last() else { return no("IndexError: list index out of range") };
        let mut lines = self.statements(others)?;
        let e = self.value(last)?;
        lines.push(self.to(&e, &t)?.text);
        Ok(E::new(format!("{{\n{}\n}}", lines.join("\n")), t, LOOSE))
    }

    fn list(&mut self, x: N<'a>) -> Got<E<'a>> {
        let t = self.type_of(x)?;
        if !matches!(t, T::Rec(_) | T::Arr(..)) {
            let Some(one) = kids(x).first().copied() else { return Ok(self.nothing(&t)) };
            let e = self.value(one)?;
            return self.to(&e, &t);
        }
        let name = self.fresh("made");
        let fill = self.fill(&P::new(&name, t.clone(), ATOM), x)?;
        let mut lines = vec![format!("let mut {name}: {} = core::mem::zeroed();", rust(&t))];
        lines.extend(fill);
        lines.push(name);
        Ok(E::new(format!("{{\n{}\n}}", lines.join("\n")), t, LOOSE))
    }

    /// Assignments that give a zeroed place its first value.
    fn fill(&mut self, p: &P<'a>, x: N<'a>) -> Got<Vec<String>> {
        let x = without(x, &["ParenExpr", "ConstantExpr", "CompoundLiteralExpr"])?;
        match x.kind {
            "ImplicitValueInitExpr" => return Ok(vec![]),
            "StringLiteral" => return no("a text that is used as a list"),
            "InitListExpr" => {}
            _ => {
                let e = self.value(x)?;
                return Ok(vec![self.put(p, &e)? + ";"]);
            }
        }
        let all = match x.part("array_filler") {
            [] => kids(x),
            [filler, ..] if filler.kind != "ImplicitValueInitExpr" => return no("a list with a special filling"),
            [_, rest @ ..] => rest.to_vec(),
        };
        let mut out = vec![];
        if let T::Arr(of, _) = &p.t {
            for (i, k) in all.into_iter().enumerate() {
                out.extend(self.fill(&P::new(format!("{}[{i}]", p.at(ATOM)), (**of).clone(), ATOM), k)?);
            }
            return Ok(out);
        }
        if let T::Rec(key) = p.t {
            if !x.part("field").is_empty() {
                return self.within(p, x);
            }
            let names = match self.plan.types.c.get(key) {
                Some(Shape::Fields(fields)) if p.part.is_none() => fields.iter().map(|f| f.0).collect::<Vec<_>>(),
                None => return no(&format!("KeyError: '{key}'")),
                _ => return if self.empty(x)? { Ok(out) } else { self.within(p, x) }, // empty: it is all zero already
            };
            if all.len() > names.len() {
                return no("a list of values");
            }
            for (name, k) in names.into_iter().zip(all) {
                let q = self.member(p, name)?;
                out.extend(self.fill(&q, k)?);
            }
            return Ok(out);
        }
        match all.first() { Some(k) => self.fill(p, k), None => Ok(out) }
    }

    // ---- Places ----

    fn place(&mut self, x: N<'a>) -> Got<P<'a>> {
        match x.kind {
            "ParenExpr" => self.place(first(x)?),
            _ if extension(x) || x.kind == "ImplicitCastExpr" && x.cast == "NoOp" => self.place(first(x)?),
            "DeclRefExpr" => self.variable(x.refers().ok_or("KeyError: 'referencedDecl'")?),
            "MemberExpr" => {
                let y = first(x)?;
                let base = if x.arrow {
                    let p = self.value(y)?;
                    self.behind(p)?
                } else if y.category == "lvalue" {
                    self.place(y)?
                } else {
                    let e = self.value(y)?;
                    if let T::Rec(key) = e.t && matches!(self.plan.types.c.get(key), Some(Shape::Bytes(_))) {
                        let name = self.fresh("held");
                        self.tops.push(format!("let mut {name}: {} = core::mem::zeroed();", rust(&e.t)));
                        P::new(format!("{{ {name} = {}; {name} }}", e.text), e.t.clone(), LOOSE).behind(E::new(format!("{{ {name} = {}; &raw mut {name} }}", e.text), pointer(e.t, false), LOOSE))
                    } else {
                        P::new(e.text, e.t, e.level).constant(true)
                    }
                };
                self.member(&base, x.name())
            }
            "ArraySubscriptExpr" => self.item(x),
            "UnaryOperator" if x.opcode == "*" => {
                let p = self.value(first(x)?)?;
                self.behind(p)
            }
            "CompoundLiteralExpr" => {
                let (t, name) = (self.type_of(x)?, self.fresh("made"));
                self.tops.push(format!("let mut {name}: {} = core::mem::zeroed();", rust(&t)));
                let mut fill = vec![format!("{name} = core::mem::zeroed();")];
                fill.extend(self.fill(&P::new(&name, t.clone(), ATOM), first(x)?)?);
                let fill = fill.join(" ");
                Ok(P::new(format!("{{ {fill} {name} }}"), t.clone(), LOOSE).behind(E::new(format!("{{ {fill} &raw mut {name} }}"), pointer(t, false), LOOSE)))
            }
            "StmtExpr" | "CallExpr" | "ConditionalOperator" | "BinaryOperator" | "CompoundAssignOperator" => {
                let e = self.value(x)?;
                Ok(P::new(e.text, e.t, e.level).constant(true))
            }
            k => no(&format!("a place of the kind {k}")),
        }
    }

    /// `list[i]`
    fn item(&mut self, x: N<'a>) -> Got<P<'a>> {
        let [a, b] = two(x)?;
        let z = without(a, &["ParenExpr"])?;
        let i = self.value(b)?;
        if z.kind == "ImplicitCastExpr" && z.cast == "ArrayToPointerDecay" && let Some(v) = i.val { // a fixed item of a list: no pointer needed
            let y = without(first(z)?, &["ParenExpr"])?;
            if y.kind != "StringLiteral" && !NAMELESS_LIST.is_match(y.qual) {
                let p = self.place(y)?;
                if let T::Arr(of, n) = &p.t && (0..*n as i128).contains(&v) && p.part.is_none() && !p.text.starts_with('*') {
                    let at = if i.name.is_none() { i.text } else { format!("{} as usize", i.at(AS)) };
                    return Ok(P::new(format!("{}[{at}]", p.at(ATOM)), (**of).clone(), ATOM).constant(p.fixed));
                }
            }
        }
        let y = if z.kind == "ImplicitCastExpr" { first(z)? } else { z };
        if y.kind == "MemberExpr" && NAMELESS_LIST.is_match(y.qual) {
            let p = self.place(y)?;
            return self.nameless_item(&p, y.qual, &i);
        }
        let (mut p, mut i) = (self.value(a)?, i);
        if !matches!(p.t, T::Ptr(..)) {
            (p, i) = (i, p);
        }
        let at = self.step(&p, &i, false)?;
        self.behind(at)
    }

    /// The bytes of one struct without a name.
    fn nameless_size(&mut self, text: &str) -> Got<i64> {
        const SPECIAL: &str = "a list of nameless structs";
        let up = |n: i64, to: i64| (n + to - 1) / to * to;
        let (mut size, mut widest) = (0, 1);
        for f in self.plan.src.nameless(text).map_or(&[][..], |n| n.inner()).iter().filter(|f| f.kind == "FieldDecl") {
            let t = self.resolve(f.qual)?;
            let (mut t, mut n) = (self.under(&t), 1);
            while let T::Arr(of, m) = &t {
                (t, n) = (self.under(of), n * m);
            }
            let one = match t { T::Bool => 1, T::Ptr(..) | T::Fn(_) => 8, T::Int(n, _) | T::Float(n) => n, _ => 0 };
            if one == 0 || f.bit_field {
                return no(SPECIAL);
            }
            (size, widest) = (up(size, one) + one * n, one.max(widest));
        }
        if size == 0 { no(SPECIAL) } else { Ok(up(size, widest)) }
    }

    /// `sMenu->actions[i]`, where the items are structs without a name: the first one has its fields in Rust, and the others stand behind it.
    fn nameless_item(&mut self, p: &P<'a>, text: &str, i: &E<'a>) -> Got<P<'a>> {
        let Some(way) = p.part.as_ref().filter(|w| w.ends_with('[')) else { return no("a list of nameless structs") };
        let size = self.nameless_size(text)?;
        let base = self.address(p)?;
        let kind = if matches!(base.t, T::Ptr(_, true)) { "*const" } else { "*mut" };
        let at = E::new(format!("({} as {kind} u8).wrapping_offset({} as isize * {size}) as {}", base.at(AS), i.at(AS), rust(&base.t)), base.t, AS);
        Ok(P { part: Some(format!("{way}0].")), ..P::new(format!("*{}", at.at(UNARY)), p.t.clone(), UNARY).constant(p.fixed).behind(at) })
    }

    fn behind(&self, p: E<'a>) -> Got<P<'a>> {
        let T::Ptr(to, constant) = &p.t else { return no("a pointer that is not one") };
        if matches!(**to, T::Void | T::Opaque(_)) {
            return no("a look into an unknown type");
        }
        let (to, constant) = ((**to).clone(), *constant);
        if p.level == UNARY && let Some(text) = p.text.strip_prefix("&raw ") {
            let text = text.strip_prefix("mut ").or_else(|| text.strip_prefix("const ")).unwrap_or(&p.text);
            return Ok(P::new(text, to, p.inner_level.unwrap_or(UNARY)).constant(constant).behind(p));
        }
        Ok(P::new(format!("*{}", p.at(UNARY)), to, UNARY).constant(constant).behind(p))
    }

    fn address(&mut self, p: &P<'a>) -> Got<E<'a>> {
        if p.bit.is_some() {
            return no("the address of a bit field");
        }
        if let Some(ptr) = &p.ptr {
            return Ok(ptr.clone());
        }
        if let Some(id) = p.kept.filter(|_| matches!(p.t, T::Arr(..) | T::Rec(_))) { // a list inside a function that never changes: it keeps one place, as in C
            if !self.kept.contains_key(id) {
                let name = self.fresh("kept");
                self.tops.extend([format!("static mut {name}: {} = unsafe {{ core::mem::zeroed() }};", rust(&p.t)), format!("{name} = {};", p.text)]);
                self.kept.insert(id, name);
            }
            return Ok(E::new(format!("&raw const {}", self.kept[id]), pointer(p.t.clone(), true), UNARY));
        }
        let mut e = E::new(format!("&raw {} {}", if p.fixed { "const" } else { "mut" }, p.at(UNARY)), pointer(p.t.clone(), p.fixed), UNARY);
        e.inner_level = Some(p.level);
        Ok(e)
    }

    /// The values of a union, or of a struct with one inside. What sits in a part without a name counts as a field of `p` itself.
    fn within(&mut self, p: &P<'a>, x: N<'a>) -> Got<Vec<String>> {
        const SPECIAL: &str = "a list of values for a struct with a union";
        let given = kids(x);
        let fields: Vec<N> = if let Some(field) = x.part("field").first() {
            if given.is_empty() { vec![] } else { vec![field] }
        } else {
            let src = &self.plan.src;
            let node = src.nameless(&x.qual.replace("(anonymous at ", "(anonymous part at ")).or_else(|| match p.t { T::Rec(key) if p.part.is_none() => src.records.get(key).copied(), _ => None });
            let fields: Vec<N> = node.map_or(&[][..], |n| n.inner()).iter().filter(|f| f.kind == "FieldDecl" && (!f.name().is_empty() || !f.bit_field)).copied().collect();
            if fields.len() < given.len() || !x.part("array_filler").is_empty() {
                return no(SPECIAL);
            }
            fields
        };
        let mut out = vec![];
        for (f, k) in fields.into_iter().zip(given) {
            if !f.name().is_empty() {
                let q = self.member(p, f.name())?;
                out.extend(self.fill(&q, k)?);
            } else if k.kind == "InitListExpr" {
                out.extend(self.within(p, k)?);
            } else if !self.empty(k)? {
                return no(SPECIAL);
            }
        }
        Ok(out)
    }

    /// `{0}`, also with more of that inside.
    fn empty(&mut self, x: N<'a>) -> Got<bool> {
        match x.kind {
            "ImplicitValueInitExpr" => Ok(true),
            "InitListExpr" => {
                let filler = x.part("array_filler");
                for k in if filler.is_empty() { kids(x) } else { filler.to_vec() } {
                    if !self.empty(k)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            "ImplicitCastExpr" | "ParenExpr" | "IntegerLiteral" | "ConstantExpr" => Ok(self.worked_out(x)? == Some(0)),
            _ => Ok(false),
        }
    }

    /// A list as the address of its first item.
    fn first_item(&mut self, p: &P<'a>) -> Got<E<'a>> {
        if self.rooms.contains(&p.text) {
            return Ok(E::atom(&p.text, p.t.clone()));
        }
        let T::Arr(of, _) = &p.t else { return no("a list that is not one") };
        let a = self.address(p)?;
        let t = T::Ptr(of.clone(), matches!(a.t, T::Ptr(_, true)));
        Ok(E::new(format!("{} as {}", a.at(AS), rust(&t)), t, AS))
    }

    fn member(&mut self, p: &P<'a>, name: &str) -> Got<P<'a>> {
        re!(ODD, r"\W+");
        let T::Rec(key) = p.t else { return no("a field of something else") };
        let spots = match self.plan.types.c.get(key) {
            Some(Shape::Bytes(spots)) => spots,
            Some(Shape::Fields(fields)) => {
                let Some((_, t, bits)) = fields.iter().find(|f| f.0 == name) else { return no(&format!("the field {name}")) };
                let (t, text) = (t.clone(), format!("{}.{}", p.at(ATOM), ident(name)));
                let Some(bits) = bits.filter(|b| *b != 0) else { return Ok(P::new(text, t, ATOM).constant(p.fixed)) };
                let given = if t == T::Bool { T::Bool } else if bits < 32 { INT } else { t.clone() };
                return Ok(P { bit: Some(Bit(format!("{text}()"), format!("{}.set_{name}(", p.at(ATOM)), given)), ..P::new("", t, ATOM) });
            }
            _ => return no(&format!("the type {key}")),
        };
        let inside = |way: String| P { part: Some(way), bit: None, kept: None, ..p.clone() };
        let way = p.part.clone().unwrap_or_default();
        if name.is_empty() {
            return Ok(inside(way));
        }
        let full = way + name;
        let Some(row) = spots.iter().find(|s| s.name == full).cloned() else { return no(&format!("the field {full}")) };
        let list = spots.iter().any(|s| s.name.strip_prefix(&full).is_some_and(|x| x.starts_with('[')));
        let base = self.address(p)?;
        let spot = format!("{}::{}", Types::name(key), ident(&ODD.replace_all(&full, "_")));
        if row.bits != 0 {
            return Ok(P { bit: Some(Bit(format!("{spot}.get({})", base.text), format!("{spot}.set({}, ", base.text), INT)), ..P::new("", T::Int(4, row.signed), ATOM) });
        }
        if row.text.is_empty() {
            return Ok(inside(full + if list { "[" } else { "." }));
        }
        let t = match row.text.strip_suffix("[]") { Some(one) => T::Arr(self.resolve(one.trim())?.into(), 0), None => self.resolve(row.text)? }; // `steps[]`: as many as there is room for
        let t = self.usable(t)?;
        let constant = matches!(base.t, T::Ptr(_, true));
        let to = pointer(t, constant);
        self.behind(E::new(format!("({} as {} u8).add({spot}) as {}", base.at(AS), if constant { "*const" } else { "*mut" }, rust(&to)), to, AS))
    }

    /// The value of a whole number outside the functions that never changes.
    fn known(&mut self, name: &str) -> Got<Option<i128>> {
        re!(PLAIN, r"\A(static )?const [\w ]+\z");
        if self.locals.values().any(|x| x.0 == name) {
            return Ok(None);
        }
        for o in self.plan.src.named.get(name).cloned().unwrap_or_default() {
            if o.kind != "VarDecl" || !o.init || !PLAIN.is_match(o.qual) {
                continue;
            }
            let t = self.type_of(o)?;
            if !matches!(self.under(&t), T::Int(..)) {
                continue;
            }
            let mut x = last(o)?;
            while matches!(x.kind, "ImplicitCastExpr" | "CStyleCastExpr" | "ParenExpr" | "ConstantExpr") {
                x = last(x)?;
            }
            let sizes: Vec<N> = if x.kind == "BinaryOperator" && x.opcode == "/" { kids(x).into_iter().filter(|z| z.kind == "ParenExpr" || z.name() == "sizeof").collect() } else { vec![] };
            if let [a, b] = sizes[..] && sizes.iter().all(|z| z.name() == "sizeof" && !kids(z).is_empty()) { // how many items a list has: the size of an item is not needed for that
                let (whole, item) = (self.type_of(first(a)?)?, self.type_of(first(b)?)?);
                return Ok(match whole { T::Arr(of, n) if *of == item => Some(n as i128), _ => None });
            }
            let e = self.value(last(o)?)?;
            return Ok(self.to(&e, &t)?.val);
        }
        Ok(None)
    }

    fn variable(&mut self, r: N<'a>) -> Got<P<'a>> {
        if let Some((name, t)) = self.locals.get(r.id) {
            return Ok(P::new(name, t.clone(), ATOM));
        }
        let mut name = r.name();
        if let Some(own) = self.statics.get(&(self.now, name)) {
            name = own;
        } else if !self.plan.src.globals.contains_key(r.id) {
            let Some((t, init)) = self.fixed_values.get(r.id).cloned() else { return no(&format!("the variable {name}")) };
            let e = self.value(init)?;
            let e = self.to(&e, &t)?;
            return Ok(P { kept: Some(r.id), ..P::new(e.text, t, e.level).constant(true) });
        } else if !self.plan.globals.contains_key(name) {
            let init = self.plan.src.named.get(name).into_iter().flatten().filter(|o| o.init).find_map(|o| kids(o).last().copied());
            let t = self.type_of(self.plan.src.globals[r.id])?;
            let Some(init) = init.filter(|_| matches!(self.under(&t), T::Int(..) | T::Bool | T::Float(_))) else { return no(&format!("the value of {name}")) };
            let e = self.value(init)?;
            let e = self.to(&e, &t)?;
            return Ok(P::new(e.text, t, e.level).constant(true));
        }
        let Some(g) = self.plan.globals.get(name) else { return no(&format!("KeyError: '{name}'")) };
        let text = g.text.replacen("[]", "[0]", 1);
        let whole = self.resolve(&text)?;
        let whole = self.usable(whole)?;
        let spot = self.plan.rename.get(name).cloned().unwrap_or_else(|| name.into());
        let to = pointer(whole.clone(), false);
        let hidden = matches!(&whole, T::Ptr(x, _) if matches!(**x, T::Opaque(_))); // another file can know what is behind it
        let ptr = if self.places.get(&spot) != Some(&rust(&whole)) || hidden { E::new(format!("{}.get() as {}", ident(&spot), rust(&to)), to, AS) } else { E::atom(format!("{}.get()", ident(&spot)), to) };
        Ok(P::new(format!("*{}", ptr.at(UNARY)), whole, UNARY).behind(ptr))
    }

    // ---- Changes ----

    fn put(&mut self, p: &P<'a>, e: &E<'a>) -> Got<String> {
        let e = self.to(e, &p.t)?;
        let Some(bit) = &p.bit else { return Ok(format!("{} = {}", p.text, e.text)) };
        let value = self.to(&e, &bit.2)?.text;
        if (value.contains("&raw mut") || value.contains(".set_")) && bit.1.contains(".set_") { // `ctx.flag = Ask(&ctx)`: Rust wants the answer before it opens the record for writing
            let name = self.fresh("new");
            return Ok(format!("{{ let {name} = {value}; {}; }}", bit.write(&name)));
        }
        Ok(bit.write(&value))
    }

    fn assign(&mut self, x: N<'a>, wanted: bool) -> Got<E<'a>> {
        let [y, z] = two(x)?;
        let (e, p) = (self.value(z)?, self.place(y)?);
        if y.kind != "DeclRefExpr" && y.plain_type().contains("volatile") { // `dma[1] = VRAM`: the hardware gets this number, no memory is reached through it
            self.settle(z);
        }
        if !wanted {
            return Ok(E::new(self.put(&p, &e)?, T::Void, LOOSE));
        }
        let t = self.type_of(x)?;
        if let Some(bit) = &p.bit {
            let (name, e) = (self.fresh("new"), self.to(&e, &p.t)?);
            let new = self.to(&E::atom(&name, p.t.clone()), &bit.2)?;
            return self.to(&E::new(format!("{{ let {name} = {}; {}; {} }}", e.text, bit.write(&new.text), bit.0), bit.2.clone(), LOOSE), &t);
        }
        if !busy(y) {
            let text = self.put(&p, &e)?;
            return self.to(&E::new(format!("{{ {text}; {} }}", p.text), p.t, LOOSE), &t);
        }
        let (a, new) = (self.fresh("at"), self.fresh("new"));
        let (e, at) = (self.to(&e, &p.t)?, self.address(&p)?);
        self.to(&E::new(format!("{{ let {new}: {} = {}; let {a} = {}; *{a} = {new}; {new} }}", rust(&p.t), e.text, at.text), p.t, LOOSE), &t)
    }

    /// A place that is read and written, `list[next()].count += 1`: what finds it runs once.
    fn steady(&mut self, y: N<'a>, p: &P<'a>) -> Got<(String, P<'a>)> {
        let name = self.fresh("at");
        let place = |t: &T<'a>| P::new(format!("*{name}"), t.clone(), UNARY).behind(E::atom(&name, pointer(t.clone(), false)));
        if p.bit.is_none() {
            return Ok((format!("let {name} = {}; ", self.address(p)?.text), place(&p.t)));
        }
        let y = without(y, &["ParenExpr"])?;
        if y.kind != "MemberExpr" {
            return no("the address of a bit field");
        }
        let z = first(y)?;
        let base = if y.arrow { let p = self.value(z)?; self.behind(p)? } else { self.place(z)? };
        let text = format!("let {name} = {}; ", self.address(&base)?.text);
        Ok((text, self.member(&P { part: base.part, ..place(&base.t) }, y.name())?))
    }

    /// `a += b`
    fn change(&mut self, x: N<'a>, wanted: bool) -> Got<E<'a>> {
        let [y, z] = two(x)?;
        let op = x.opcode.strip_suffix('=').unwrap_or(x.opcode);
        let (mut before, mut p, mut b) = (String::new(), self.place(y)?, self.value(z)?);
        if busy(z) {
            let name = self.fresh("by");
            before = format!("let {name}: {} = {}; ", rust(&b.t), b.text);
            b = E::atom(name, b.t);
        }
        if busy(y) {
            let (first, q) = self.steady(y, &p)?;
            before += &first;
            p = q;
        }
        let mut now = self.read(&p)?;
        if p.bit.is_some() {
            now = self.to(&now, &p.t)?;
        }
        let new = if matches!(p.t, T::Ptr(..)) {
            self.step(&now, &b, op == "-")?
        } else {
            let middle = self.type_of(x.part("computeLHSType").first().ok_or("KeyError: 'computeLHSType'")?)?;
            let a = self.to(&now, &middle)?;
            if matches!(op, "<<" | ">>") { self.shift(op, &a, &b, middle)? } else { let b = self.to(&b, &middle)?; self.math(op, &a, &b, middle)? }
        };
        let text = before.clone() + &self.put(&p, &new)?;
        if wanted {
            let (e, t) = (self.read(&p)?, self.type_of(x)?);
            return self.to(&E::new(format!("{{ {text}; {} }}", e.text), e.t, LOOSE), &t);
        }
        Ok(E::new(if before.is_empty() { text } else { format!("{{ {text}; }}") }, T::Void, LOOSE))
    }

    /// x++ and its kin.
    fn count(&mut self, x: N<'a>, wanted: bool) -> Got<E<'a>> {
        let (y, t) = (first(x)?, self.type_of(x)?);
        let (mut p, mut before) = (self.place(y)?, String::new());
        if busy(y) {
            (before, p) = self.steady(y, &p)?;
        }
        let (now, op) = (self.read(&p)?, &x.opcode[..1]);
        let new = if matches!(p.t, T::Ptr(..)) {
            self.step(&now, &self.number(1, INT), op == "-")?
        } else {
            let n = self.under(&p.t);
            if n == T::Bool {
                return no("counting with bool");
            }
            let now = self.to(&now, &p.t)?;
            if matches!(n, T::Int(..)) { self.math(op, &now, &self.number(1, p.t.clone()), p.t.clone())? } else { E::new(format!("{} {op} 1.0", now.at(ADD)), p.t.clone(), ADD) }
        };
        let text = self.put(&p, &new)?;
        if !wanted {
            return Ok(E::new(if before.is_empty() { text } else { format!("{{ {before}{text}; }}") }, T::Void, LOOSE));
        }
        if x.postfix {
            let old = self.fresh("old");
            return self.to(&E::new(format!("{{ {before}let {old} = {}; {text}; {old} }}", now.text), now.t, LOOSE), &t);
        }
        self.to(&E::new(format!("{{ {before}{text}; {} }}", self.read(&p)?.text), now.t, LOOSE), &t)
    }

    fn call(&mut self, x: N<'a>) -> Got<E<'a>> {
        const OTHER_NUMBER: &str = "a call with another number of arguments";
        re!(LIST, r"\[\d*\]\z");
        re!(SHAPE, r"\A(.*?)\(\*\)\((.*)\)\z");
        let all = kids(x);
        let Some((head, given)) = all.split_first() else { return no("ValueError: not enough values to unpack (expected at least 1, got 0)") };
        let t = self.type_of(x)?;
        let y = without(head, &["ImplicitCastExpr", "ParenExpr"])?;
        if let Some(r) = y.refers().filter(|r| r.kind == "FunctionDecl") {
            let name = r.name();
            let elsewhere = self.plan.elsewhere.contains_key(name);
            if name.starts_with("__builtin_") || !self.own_functions.contains(name) && !elsewhere && !self.plan.fakes.contains_key(name) {
                return self.builtin(name.strip_prefix("__builtin_").unwrap_or(name), given, t);
            }
            let src = &self.plan.src;
            let Some(node) = src.protos.get(name).or_else(|| src.bodies.get(name)).copied() else { return no(&format!("KeyError: '{name}'")) };
            let body = src.bodies.get(name).copied().filter(|b| any_number(b));
            let (sig, f);
            if self.plan.variants.contains_key(name) {
                let shape: Vec<String> = given.iter().map(|a| LIST.replace(a.qual, " *").into_owned()).collect();
                sig = signature(&mut self.plan.types, &mut self.plan.src, node, &shape)?;
                let takes = |s: &crate::compare::Sig<'a>| s.takes.iter().map(|x| x.1.clone()).collect::<Vec<_>>(); // not the C text: `u32` and `unsigned int` are one type
                let Some(found) = self.plan.variants[name].iter().find(|(_, s)| takes(s) == takes(&sig)) else { return no("a function with any number of arguments") };
                f = found.0.clone();
            } else if let Some(body) = body.filter(|_| self.own_functions.contains(name)) { // the other arguments go into a list, 8 bytes for each
                let sig = signature(&mut self.plan.types, &mut self.plan.src, body, &[])?;
                let takes = &sig.takes[..sig.takes.len() - 1];
                let given = given.iter().map(|a| self.value(a)).collect::<Got<Vec<_>>>()?;
                if given.len() < takes.len() || given[takes.len()..].iter().any(|a| matches!(self.under(&a.t), T::Float(_) | T::Rec(_) | T::Arr(..))) {
                    return no(OTHER_NUMBER);
                }
                let more = self.fresh("more");
                let mut args = given.iter().zip(takes).map(|(a, t)| Ok(self.to(a, &t.1)?.text)).collect::<Got<Vec<_>>>()?;
                args.push(format!("{more}.as_ptr() as *mut i8"));
                let rest: Vec<String> = given[takes.len()..].iter().map(|a| format!("{} as u64", if a.val.is_some() { self.exact(a) } else { a.at(AS) })).chain(["0u64".into()]).collect();
                let text = format!("{{ let {more} = [{}]; {}({}) }}", rest.join(", "), ident(&self.callee(name)?), args.join(", "));
                return if t == T::Void { Ok(E::atom(text, T::Void)) } else { self.to(&E::new(text, sig.back, LOOSE), &t) };
            } else {
                sig = signature(&mut self.plan.types, &mut self.plan.src, node, &[])?;
                f = self.callee(name)?;
            }
            if sig.takes.len() != given.len() {
                return no(OTHER_NUMBER);
            }
            let mut args = vec![];
            for (a, (_, takes, _)) in given.iter().zip(&sig.takes) {
                let e = self.value(a)?;
                let mut text = self.to(&e, takes)?.text;
                if elsewhere && matches!(self.under(takes), T::Fn(_)) && let Some(m) = FUNCTION_AS.captures(&text) { // in a test this one is the original. What it keeps or compares must be a function of the original too
                    text = format!("crate::c_calls::theirs(\"{}\", {text})", &m[1]);
                }
                args.push(text);
            }
            let args = args.join(", ");
            return if t == T::Void { Ok(E::atom(format!("{f}({args})"), T::Void)) } else { self.to(&E::atom(format!("{}({args})", ident(&f)), sig.back), &t) };
        }
        let f = self.value(head)?;
        let mut shape = None;
        for text in [Some(head.qual), head.desugared].into_iter().flatten() {
            if let Ok(T::Fn(text)) = self.resolve(text) {
                shape = Some(text);
                break;
            }
        }
        let Some(m) = shape.and_then(|s| SHAPE.captures(s)).filter(|m| !m[1].contains('(') && !m[2].contains("...")) else { return no("a special function pointer") };
        let takes = match m[2].trim() {
            "void" => vec![],
            "" => given.iter().map(|a| { let t = self.value(a)?.t; self.usable(t) }).collect::<Got<Vec<_>>>()?, // `void (*f)()`: any arguments, and clang has already made them as wide as C does
            _ => apart(&m[2]).iter().map(|a| { let t = self.resolve(a.trim())?; self.usable(t) }).collect::<Got<Vec<_>>>()?,
        };
        if takes.len() != given.len() {
            return no(OTHER_NUMBER);
        }
        let args = given.iter().zip(&takes).map(|(a, t)| { let e = self.value(a)?; Ok(self.to(&e, t)?.text) }).collect::<Got<Vec<_>>>()?.join(", ");
        let back = if t == T::Void { String::new() } else { format!(" -> {}", rust(&t)) };
        Ok(E::atom(format!("core::mem::transmute::<usize, unsafe extern \"C-unwind\" fn({}){back}>({})({args})", takes.iter().map(rust).collect::<Vec<_>>().join(", "), f.text), t))
    }

    fn builtin(&mut self, name: &str, given: &[N<'a>], t: T<'a>) -> Got<E<'a>> {
        let one = given.first().copied().ok_or_else(|| Stop::from("IndexError: list index out of range"));
        let bytes = pointer(U8, false);
        let made = match name {
            "return_address" => return Ok(self.nothing(&t)),
            "__va_start" | "va_start" => return Ok(E::atom(format!("*{} = rom2rust_more as _", self.value(one?)?.at(UNARY)), T::Void)), // see any_number in compare.rs
            "frame_address" => { // a place in this function's part of the stack
                let here = self.fresh("here");
                self.tops.push(format!("let mut {here}: u64 = 0;"));
                E::new(format!("&raw mut {here}"), pointer(SIZE, false), UNARY)
            }
            "expect" => self.value(one?)?,
            "constant_p" => { let known = self.worked_out(one?)?.is_some(); self.number(known as i128, INT) } // only decides which of two ways to the same result is faster
            "alloca" => { // room until the function ends, also when a loop asks for more
                let held = self.fresh("room");
                self.tops.push(format!("let mut {held}: Vec<Vec<u128>> = Vec::new();"));
                let n = self.value(one?)?;
                E::new(format!("{{ {held}.push(vec![0; {} / 16 + 1]); {held}.last_mut().unwrap().as_mut_ptr() as *mut u8 }}", self.index(&n)), bytes, LOOSE)
            }
            "memcpy" | "memmove" | "memset" => {
                let mut all = vec![];
                for g in given {
                    all.push(self.value(g)?);
                }
                let [to, b, n] = &all[..] else { return no("ValueError: not enough values to unpack") };
                let (keep, set) = (self.fresh("to"), name == "memset");
                let second = self.to(b, &if set { U8 } else { pointer(U8, true) })?.text;
                let (count, to) = (self.index(n), self.to(to, &bytes)?.text);
                let does = if set { format!("write_bytes({keep}, {second}, {count})") } else { format!("copy({second}, {keep}, {count})") };
                E::new(format!("{{ let {keep} = {to}; core::ptr::{does}; {keep} }}"), bytes, LOOSE)
            }
            "memcmp" | "strncmp" => {
                let [left, right, limit] = given else { return no("expected two pointers and a length") };
                let read = pointer(U8, true);
                let (a, b, n) = (self.value(left)?, self.value(right)?, self.value(limit)?);
                let (a, b, n) = (self.to(&a, &read)?.text, self.to(&b, &read)?.text, self.index(&n));
                // Evaluate arguments once. Do not form a full slice: strncmp may
                // stop at a terminator well before the supplied upper bound.
                let end = if name == "strncmp" { "if x == 0 { break 0; } " } else { "" };
                E::new(format!("{{ let (a, b, n) = ({a}, {b}, {n}); let mut i = 0usize; loop {{ \
                    if i == n {{ break 0; }} let (x, y) = (*a.add(i), *b.add(i)); \
                    if x != y {{ break x.cmp(&y) as i32; }} {end}i += 1; }} }}"), INT, LOOSE)
            }
            "_rotl" | "_rotr" => {
                let [value, count] = given else { return no("expected a value and rotation count") };
                let (value, count) = (self.value(value)?, self.value(count)?);
                let value = self.to(&value, &U32)?;
                let count = self.to(&count, &U32)?;
                let op = if name == "_rotl" { "rotate_left" } else { "rotate_right" };
                E::atom(format!("{}.{op}({})", self.exact(&value), count.text), U32)
            }
            "strcmp" => { let (a, b) = (self.c_text(given, 0)?, self.c_text(given, 1)?); E::new(format!("{a}.cmp({b}) as i32"), INT, AS) }
            "strlen" => E::new(format!("{}.to_bytes().len() as u64", self.c_text(given, 0)?), SIZE, AS),
            "strcpy" => {
                let (keep, word) = (self.fresh("to"), self.fresh("text"));
                let to = self.value(one?)?;
                let to = self.to(&to, &bytes)?.text;
                E::new(format!("{{ let {keep} = {to}; let {word} = {}.to_bytes_with_nul(); core::ptr::copy({word}.as_ptr(), {keep}, {word}.len()); {keep} }}", self.c_text(given, 1)?), bytes, LOOSE)
            }
            "abs" | "labs" | "llabs" => {
                let one = one?;
                let e = self.value(one)?;
                let text = format!("{}.wrapping_abs()", self.exact(&e));
                E::atom(text, self.value(one)?.t)
            }
            "popcount" | "clz" | "ctz" | "bswap32" | "bswap16" => {
                let kind = if name == "bswap16" { T::Int(2, false) } else { U32 };
                let e = self.value(one?)?;
                let e = self.to(&e, &kind)?;
                let f = match name { "popcount" => "count_ones", "clz" => "leading_zeros", "ctz" => "trailing_zeros", _ => "swap_bytes" };
                E::atom(format!("{}.{f}()", self.exact(&e)), kind)
            }
            _ => return no(&format!("the function {name}")),
        };
        self.to(&made, &t)
    }

    /// An argument that is a C text.
    fn c_text(&mut self, given: &[N<'a>], i: usize) -> Got<String> {
        let e = self.value(given.get(i).ok_or("IndexError: list index out of range")?)?;
        Ok(format!("core::ffi::CStr::from_ptr({} as *const core::ffi::c_char)", self.to(&e, &pointer(U8, true))?.at(AS)))
    }

    // ---- Statements ----

    fn fresh(&mut self, name: &str) -> String {
        self.made += 1;
        format!("{name}_{}", self.made)
    }

    /// An expression whose value nobody wants.
    fn effect(&mut self, mut x: N<'a>) -> Got<String> {
        while matches!(x.kind, "ParenExpr" | "ConstantExpr") || matches!(x.kind, "CStyleCastExpr" | "ImplicitCastExpr") && x.cast == "ToVoid" {
            x = first(x)?;
        }
        match (x.kind, x.opcode) {
            ("BinaryOperator", "=") => return Ok(self.assign(x, false)?.text),
            ("BinaryOperator", ",") => {
                let [a, b] = two(x)?;
                return Ok(format!("{}; {}", self.effect(a)?, self.effect(b)?));
            }
            ("CompoundAssignOperator", _) => return Ok(self.change(x, false)?.text),
            ("UnaryOperator", "++" | "--") => return Ok(self.count(x, false)?.text),
            ("ConditionalOperator", _) => {
                let [c, a, b] = exactly(kids(x))?;
                return Ok(format!("if {} {{ {}; }} else {{ {}; }}", self.cond(c)?.text, self.effect(a)?, self.effect(b)?));
            }
            _ => {}
        }
        if !busy(x) {
            return Ok("()".into());
        }
        let e = self.value(x)?;
        Ok(if e.t == T::Void || x.kind == "CallExpr" { e.text } else { format!("let _ = {}", e.text) })
    }

    /// Statements in a row, with the labels that goto needs.
    fn statements(&mut self, items: &[N<'a>]) -> Got<Vec<String>> {
        struct Block {
            from: usize,
            to: usize,
            front: String,
            behind: &'static str,
            back: bool,
        }
        let mut labels: IndexMap<&str, (usize, String)> = IndexMap::new();
        for (i, s) in items.iter().enumerate() {
            let mut y = *s;
            while y.kind == "LabelStmt" {
                labels.insert(y.decl_id, (i, clean(y.name())));
                y = first(y)?;
            }
        }
        let mut jumps: HashMap<&str, Vec<usize>> = HashMap::new();
        if !labels.is_empty() {
            for (i, s) in items.iter().enumerate() {
                walk(s).filter(|y| y.kind == "GotoStmt" && labels.contains_key(y.label)).for_each(|y| jumps.entry(y.label).or_default().push(i));
            }
        }
        let mut blocks = vec![];
        for (d, (at, name)) in &labels {
            let all = jumps.get(d).map_or(&[][..], |x| x);
            if let Some(from) = all.iter().filter(|i| *i < at).min() {
                blocks.push(Block { from: *from, to: *at, front: format!("'{name}: {{"), behind: "}", back: false });
            }
            if let Some(to) = all.iter().filter(|i| *i >= at).max() {
                blocks.push(Block { from: *at, to: to + 1, front: format!("'{name}_again: loop {{"), behind: "break;\n}", back: true });
            }
        }
        let cross = |a: &Block, b: &Block| a.from < b.from && b.from < a.to && a.to < b.to;
        for _ in 0..blocks.len().pow(2) { // a jump forward may begin earlier, so that the blocks lie inside each other
            for a in 0..blocks.len() {
                for b in 0..blocks.len() {
                    if a != b && cross(&blocks[a], &blocks[b]) && !blocks[b].back {
                        blocks[b].from = blocks[a].from;
                    }
                }
            }
        }
        if blocks.iter().any(|a| blocks.iter().any(|b| cross(a, b))) {
            return jump("goto across blocks");
        }
        if !blocks.is_empty() {
            self.early.extend(walk_all(items).filter(|y| y.kind == "VarDecl").map(|y| y.id));
        }
        let (mut out, forward) = (vec![], self.goto.clone());
        for i in 0..=items.len() {
            let mut ending: Vec<&Block> = blocks.iter().filter(|b| b.to == i).collect();
            ending.sort_by_key(|b| std::cmp::Reverse(b.from));
            out.extend(ending.iter().map(|b| b.behind.to_owned()));
            let Some(mut s) = items.get(i).copied() else { break };
            let mut beginning: Vec<&Block> = blocks.iter().filter(|b| b.from == i).collect();
            beginning.sort_by_key(|b| std::cmp::Reverse(b.to));
            out.extend(beginning.iter().map(|b| b.front.clone()));
            for (d, (at, name)) in &labels {
                self.goto.insert(d, if i < *at { format!("break '{name};") } else { format!("continue '{name}_again;") });
            }
            while s.kind == "LabelStmt" {
                s = first(s)?;
            }
            out.extend(self.statement(s)?);
        }
        self.goto = forward;
        Ok(out)
    }

    fn block(&mut self, x: N<'a>) -> Got<String> {
        let inner = if x.kind == "CompoundStmt" { self.statements(&kids(x))? } else { self.statements(&[x])? };
        Ok(if inner.is_empty() { "{}".into() } else { format!("{{\n{}\n}}", inner.join("\n")) })
    }

    fn statement(&mut self, x: N<'a>) -> Got<Vec<String>> {
        let one = |x: String| Ok(vec![x]);
        match x.kind {
            "" | "NullStmt" => return Ok(vec![]),
            "AttributedStmt" => return self.statement(last(x)?),
            "CompoundStmt" => return one(self.block(x)?),
            "DeclStmt" => {
                let mut out = vec![];
                for d in kids(x) {
                    out.extend(self.declare(d)?);
                }
                return Ok(out);
            }
            "ReturnStmt" => {
                let Some(what) = kids(x).first().copied() else { return one("return;".into()) };
                if self.back == T::Void {
                    return Ok(vec![self.effect(what)? + ";", "return;".into()]);
                }
                let (e, back) = (self.value(what)?, self.back.clone());
                return one(format!("return {};", self.to(&e, &back)?.text));
            }
            "IfStmt" => {
                let all = kids(x);
                let c = self.cond(first(x)?)?;
                if c.text == "true" && all.len() > 1 {
                    return if all[1].kind != "DeclStmt" { self.statement(all[1]) } else { one(self.block(all[1])?) };
                }
                if c.text == "false" {
                    return if all.len() > 2 { self.statement(all[2]) } else { Ok(vec![]) };
                }
                let mut out = format!("if {} {}", c.text, self.block(all.get(1).ok_or("IndexError: list index out of range")?)?);
                if let Some(other) = all.get(2) {
                    let other = if other.kind != "IfStmt" { self.block(other)? } else { self.statement(other)?.join("\n") };
                    out += &if other.starts_with('{') || other.starts_with("if ") { format!(" else {other}") } else { format!(" else {{\n{other}\n}}") };
                }
                return one(out);
            }
            "ForStmt" | "WhileStmt" | "DoStmt" => return self.repeat(x),
            "SwitchStmt" => return self.switch(x),
            "BreakStmt" => {
                let Some(exit) = self.exits.last_mut() else { return no("a break outside of a loop") };
                exit.left = true;
                return one(exit.out.clone().unwrap_or_else(|| format!("break {};", exit.name)));
            }
            "ContinueStmt" => {
                let Some(exit) = self.exits.iter_mut().rev().find(|e| e.repeats) else { return no("StopIteration: ") };
                exit.again = true;
                return one(exit.next.clone());
            }
            "GotoStmt" => return match self.goto.get(x.label) { Some(to) => one(to.clone()), None => jump("goto into a block") },
            "CaseStmt" | "DefaultStmt" | "LabelStmt" => return jump("a label inside a block"),
            _ => {}
        }
        let text = self.effect(x)?;
        let whole = text.ends_with('}') && (text.starts_with('{') || text.starts_with("if "));
        Ok(if text == "()" { vec![] } else if whole { vec![text] } else { vec![text + ";"] })
    }

    fn repeat(&mut self, x: N<'a>) -> Got<Vec<String>> {
        let does = x.kind == "DoStmt";
        self.made += 1;
        let name = format!("'loop_{}", self.made);
        let Loop { first, cond, step, body } = Loop::of(x)?;
        let start = match first { Some(f) if f.kind == "DeclStmt" => self.statement(f)?, Some(f) => vec![self.effect(f)? + ";"], None => vec![] };
        let short = step.is_some() || does; // `continue` must still do the step
        self.exits.push(Exit { name: name.clone(), repeats: true, next: if short { format!("break {name}_next;") } else { format!("continue {name};") }, ..Default::default() });
        let mut inside = if body.kind == "CompoundStmt" { self.statements(&kids(body))? } else { self.statements(&[body])? };
        let spot = self.exits.pop().unwrap();
        if spot.again && short {
            inside.insert(0, format!("{name}_next: {{"));
            inside.push("}".into());
        }
        if let Some(step) = step {
            inside.push(self.effect(step)? + ";");
        }
        let c = match cond { Some(c) => self.cond(c)?.text, None => "true".into() };
        if does {
            inside.push(match &*c { "false" => "break;".into(), "true" => String::new(), _ => format!("if !({c}) {{ break; }}") });
        }
        let head = if does || c == "true" { "loop".into() } else { format!("while {c}") };
        let label = if spot.left || spot.again && !short { format!("{name}: ") } else { String::new() };
        let once = does && c == "false" && label.is_empty();
        if once {
            inside.pop();
        }
        inside.retain(|i| !i.is_empty());
        let mut text = start.clone();
        text.push(if once { "{".into() } else { format!("{label}{head} {{") });
        text.extend(inside);
        text.push("}".into());
        if start.iter().any(|s| s.starts_with("let ")) {
            text.insert(0, "{".into());
            text.push("}".into());
        }
        Ok(text)
    }

    /// Statements with jumps that Rust has no words for: into another block, or crossing each other. They become numbered steps in a loop.
    /// Only what a jump leads into is taken apart. Everything else stays as it is.
    fn steps(&mut self, items: &[N<'a>]) -> Got<Vec<String>> {
        re!(NUMBER, "\0(\\d+)\0");
        self.early.extend(walk_all(items).filter(|y| y.kind == "VarDecl").map(|y| y.id));
        let mut run = Run { step: self.fresh("step"), name: format!("'{}", self.fresh("run")), parts: vec![vec![]], names: vec![], places: HashMap::new() };
        let outer = self.goto.clone();
        for y in walk_all(items).filter(|y| y.kind == "GotoStmt") {
            if !run.places.contains_key(y.label) {
                let n = run.new_step();
                self.goto.insert(y.label, run.jump(&n));
                run.places.insert(y.label, n);
            }
        }
        for s in items {
            self.write(&mut run, s)?;
        }
        self.goto = outer;
        run.put(format!("break {};", run.name));
        let last = run.parts.len() - 1;
        let steps: Vec<String> = run.parts.iter().enumerate().map(|(i, p)| format!("{} => {{\n{}\n}}", if i < last { i.to_string() } else { "_".into() }, p.join("\n"))).collect();
        let text = format!("let mut {0} = 0;\n{1}: loop {{\nmatch {0} {{\n{2}\n}}\n}}", run.step, run.name, steps.join("\n"));
        Ok(vec![NUMBER.replace_all(&text, |m: &regex::Captures| run.names[m[1].parse::<usize>().unwrap()].to_string()).into_owned()])
    }

    fn write(&mut self, run: &mut Run<'a>, s: N<'a>) -> Got<()> {
        match s.kind {
            "" => return Ok(()),
            "LabelStmt" => {
                if let Some(n) = run.places.get(s.decl_id).cloned() {
                    run.begin(&n);
                }
                return self.write(run, first(s)?);
            }
            "AttributedStmt" => return self.write(run, last(s)?),
            _ => {}
        }
        if !walk(s).any(|y| y.kind == "LabelStmt" && run.places.contains_key(y.decl_id)) {
            let lines = self.statement(s)?;
            run.parts.last_mut().unwrap().extend(lines);
            return Ok(());
        }
        let all = kids(s);
        match s.kind {
            "CompoundStmt" => for y in all {
                self.write(run, y)?;
            },
            "IfStmt" => {
                let (other, after) = (run.new_step(), run.new_step());
                let line = format!("if !({}) {}", self.cond(first(s)?)?.text, run.jump(&other));
                run.put(line);
                self.write(run, all[1])?;
                if all.len() > 2 {
                    run.put(run.jump(&after));
                }
                run.begin(&other);
                if let Some(y) = all.get(2) {
                    self.write(run, y)?;
                }
                run.begin(&after);
            }
            "ForStmt" | "WhileStmt" | "DoStmt" => {
                let does = s.kind == "DoStmt";
                let Loop { first, cond, step, body } = Loop::of(s)?;
                if let Some(first) = first {
                    let lines = self.statement(first)?;
                    run.parts.last_mut().unwrap().extend(lines);
                }
                let (top, again, out) = (run.new_step(), run.new_step(), run.new_step());
                run.begin(&top);
                if !does && let Some(c) = cond {
                    let line = format!("if !({}) {}", self.cond(c)?.text, run.jump(&out));
                    run.put(line);
                }
                self.exits.push(Exit { name: run.name.clone(), repeats: true, next: run.jump(&again), out: Some(run.jump(&out)), ..Default::default() });
                self.write(run, body)?;
                self.exits.pop();
                run.begin(&again);
                if let Some(step) = step {
                    run.put(self.effect(step)? + ";");
                }
                let line = match cond { Some(c) if does => format!("if {} {}", self.cond(c)?.text, run.jump(&top)), _ => run.jump(&top) };
                run.put(line);
                run.begin(&out);
            }
            "SwitchStmt" => {
                let c = self.choices(s)?;
                let (out, at) = (run.new_step(), c.groups.iter().map(|_| run.new_step()).collect::<Vec<_>>());
                run.put(format!("{} = match {} {{", run.step, c.value));
                for i in (0..at.len()).filter(|i| Some(*i) != c.other && !c.heads[*i].is_empty()) {
                    run.put(format!("{} => {},", c.heads[i], at[i]));
                }
                run.put(format!("_ => {},", c.other.map_or(&out, |i| &at[i])));
                run.put("};".into());
                run.put(format!("continue {};", run.name));
                self.exits.push(Exit { name: run.name.clone(), out: Some(run.jump(&out)), ..Default::default() });
                for (n, (_, body)) in at.iter().zip(c.groups) {
                    run.begin(n);
                    for y in body {
                        self.write(run, y)?;
                    }
                }
                self.exits.pop();
                run.begin(&out);
            }
            k => return no(&format!("a label inside {k}")),
        }
        Ok(())
    }

    fn switch(&mut self, x: N<'a>) -> Got<Vec<String>> {
        let Choices { value, groups, heads, other } = self.choices(x)?;
        self.made += 1;
        let name = format!("'choice_{}", self.made);
        self.exits.push(Exit { name: name.clone(), ..Default::default() });
        let simple = groups.iter().take(groups.len().saturating_sub(1)).all(|g| ends(&g.1));
        let breaks = |x: Option<&N>| x.is_some_and(|x| x.kind == "BreakStmt");
        let mut texts = vec![];
        for (_, inside) in &groups {
            let cut = if simple && breaks(inside.last()) { &inside[..inside.len() - 1] } else { inside };
            let shorter: N;
            let mut cut = cut;
            if simple && let [block] = cut && block.kind == "CompoundStmt" && breaks(kids(block).last()) {
                let (arena, some) = (self.plan.src.arena, kids(block));
                shorter = arena.alloc(block.with(arena, &[("inner", &some[..some.len() - 1])]));
                cut = std::slice::from_ref(&shorter);
                texts.push(self.statements(cut)?);
                continue;
            }
            texts.push(self.statements(cut)?);
        }
        let spot = self.exits.pop().unwrap();
        let cases = || (0..groups.len()).filter(|i| Some(*i) != other);
        let mut out = vec![];
        if simple {
            out.push(format!("match {value} {{"));
            for i in cases().chain(other) {
                out.push(format!("{} => {{", if Some(i) == other { "_" } else { &heads[i] }));
                out.extend(std::mem::take(&mut texts[i]));
                out.push("}".into());
            }
            if other.is_none() {
                out.push("_ => {}".into());
            }
            out.push("}".into());
            if spot.left {
                out.insert(0, format!("{name}: {{"));
                out.push("}".into());
            }
            return Ok(out);
        }
        out.push(format!("{name}: {{"));
        out.extend((1..=groups.len()).rev().map(|i| format!("{name}_{i}: {{")));
        out.push(format!("match {value} {{"));
        out.extend(cases().filter(|i| !heads[*i].is_empty()).map(|i| format!("{} => break {name}_{},", heads[i], i + 1)));
        out.push(format!("_ => break {},", other.map_or(name.clone(), |i| format!("{name}_{}", i + 1))));
        out.push("}".into());
        for text in texts {
            out.push("}".into());
            out.extend(text);
        }
        out.push("}".into());
        Ok(out)
    }

    fn choices(&mut self, x: N<'a>) -> Got<Choices<'a>> {
        let all = kids(x);
        let [cond, body] = exactly(all[all.len().saturating_sub(2)..].to_vec())?;
        let mut groups: Vec<Group> = vec![];
        for s in if body.kind == "CompoundStmt" { kids(body) } else { vec![body] } {
            let (mut tests, mut y, mut labels) = (vec![], s, vec![]);
            while matches!(y.kind, "CaseStmt" | "DefaultStmt" | "LabelStmt") {
                let inner = kids(y);
                match y.kind {
                    "LabelStmt" => labels.push(y),
                    "DefaultStmt" => tests.push(None),
                    _ => tests.push(Some(if inner.len() == 3 { inner[..2].to_vec() } else { vec![first(y)?] })), // `case 1 ... 5:`
                }
                y = last(y)?;
            }
            let arena = self.plan.src.arena;
            for z in labels.into_iter().rev() { // a label in front of a case belongs to what comes after it
                y = arena.alloc(z.with(arena, &[("inner", &[y])]));
            }
            if !tests.is_empty() {
                groups.push((tests, vec![]));
            }
            let Some(group) = groups.last_mut() else {
                if s.kind == "DeclStmt" {
                    for d in kids(s).into_iter().filter(|d| d.kind == "VarDecl") {
                        let name = self.name_local(d)?;
                        let t = self.locals[d.id].1.clone();
                        self.tops.push(format!("let mut {name}: {} = {};", rust(&t), self.nothing(&t).text));
                    }
                }
                continue;
            };
            if !y.kind.is_empty() {
                group.1.push(y);
            }
        }
        self.early.extend(groups.iter().flat_map(|g| &g.1).filter(|s| s.kind == "DeclStmt").flat_map(|s| kids(s)).map(|d| d.id));
        let mut value = self.value(cond)?;
        let mut rows: Vec<Vec<Option<Vec<E>>>> = vec![];
        for (tests, _) in &groups {
            let mut row = vec![];
            for c in tests {
                let Some(c) = c else { row.push(None); continue };
                let mut one = vec![];
                for y in c { // also where the parts have no number in Rust, such as two enums that are added
                    let e = self.value(y)?;
                    let v = if e.val.is_none() { self.worked_out(y)? } else { None };
                    one.push(match v { Some(v) => self.number(cut(v, &self.under(&e.t))?, e.t), None => e });
                }
                row.push(Some(one));
            }
            rows.push(row);
        }
        let all: Vec<&E> = rows.iter().flatten().flatten().flatten().collect();
        if let Some(was) = value.was.clone() && matches!(self.under(&was.t), T::Int(..)) {
            let (low, high) = limits(&self.under(&was.t))?;
            if all.iter().all(|e| e.val.is_some_and(|v| low <= v && v <= high)) {
                value = *was;
            }
        }
        let kind = rust(&self.under(&value.t));
        if all.iter().any(|e| e.val.is_none()) {
            return no("a case that is not a number");
        }
        let test = |e: &E<'a>| match &e.name {
            Some((name, t)) if rust(&self.under(t)) == kind => name.clone(),
            Some((name, _)) => format!("{} /* {name} */", e.val.unwrap()),
            None => e.val.unwrap().to_string(),
        };
        let heads = rows.iter().map(|row| row.iter().flatten().map(|c| if c.len() == 1 { test(&c[0]) } else { format!("{}..={}", c[0].val.unwrap(), c[1].val.unwrap()) }).collect::<Vec<_>>().join(" | ")).collect();
        Ok(Choices { value: value.text, heads, other: rows.iter().position(|row| row.iter().any(|c| c.is_none())), groups })
    }

    fn name_local(&mut self, d: N<'a>) -> Got<String> {
        if !self.locals.contains_key(d.id) {
            let (t, mut name) = (self.type_of(d)?, ident(d.name()));
            if self.taken_names.contains(&name) || self.names.contains(&name) {
                name = (2..).map(|n| format!("{}_{n}", d.name())).find(|x| !self.taken_names.contains(x)).unwrap();
            }
            self.taken_names.insert(name.clone());
            self.locals.insert(d.id, (name, t));
        }
        Ok(self.locals[d.id].0.clone())
    }

    fn declare(&mut self, mut d: N<'a>) -> Got<Vec<String>> {
        re!(ANY, r"\A([^()\[\]]+)\[([A-Za-z_]\w*)\]\z");
        if d.kind != "VarDecl" {
            return if matches!(d.kind, "RecordDecl" | "EnumDecl" | "TypedefDecl" | "StaticAssertDecl" | "EmptyDecl" | "FunctionDecl") { Ok(vec![]) } else { no(&format!("a declaration of the kind {}", d.kind)) };
        }
        let init = kids(d).last().copied().filter(|_| d.init);
        if d.storage == "static" {
            if !self.statics.contains_key(&(self.now, d.name())) {
                let Some(init) = init else { return no(&format!("the static variable {}", d.name())) };
                let t = self.type_of(d)?;
                self.fixed_values.insert(d.id, (t, init));
            }
            return Ok(vec![]);
        }
        if d.storage == "extern" {
            return Ok(vec![]);
        }
        if let Some(m) = ANY.captures(d.qual) {
            let n = if init.is_none() { self.known(&m[2])?.filter(|n| *n != 0) } else { None };
            if let Some(n) = n { // its length is a variable that always has the same value
                let arena = self.plan.src.arena;
                d = arena.alloc(Node { qual: arena.alloc_str(&format!("{}[{n}]", &m[1])), desugared: None, ..*d });
            } else { // its length is a variable
                let sizes: HashSet<&str> = self.nodes.iter().filter(|x| matches!(x.kind, "ParmVarDecl" | "VarDecl") && x.name() == &m[2] && self.locals.contains_key(x.id)).map(|x| x.id).collect();
                if sizes.len() != 1 || init.is_some() || self.early.contains(d.id) {
                    return no("a list of any length");
                }
                let (size, of) = (self.locals[sizes.iter().next().unwrap()].clone(), self.resolve(&m[1])?);
                self.taken_names.insert(d.name().into());
                let (name, room, t) = (self.fresh(d.name()), self.fresh("room"), pointer(of.clone(), false));
                self.locals.insert(d.id, (name.clone(), t.clone()));
                self.rooms.insert(name.clone());
                return Ok(vec![format!("let mut {room}: Vec<u128> = vec![0; {} * core::mem::size_of::<{}>() / 16 + 1];", self.index(&E::atom(size.0, size.1)), rust(&of)),
                    format!("let {name}: {0} = {room}.as_mut_ptr() as {0};", rust(&t))]);
            }
        }
        let t = self.type_of(d)?;
        if matches!(flat(&t).0, T::Void | T::Opaque(_)) {
            return no("a variable of an unknown type");
        }
        let mut value = None;
        if let Some(init) = init {
            let list = init.kind == "InitListExpr";
            if !list && matches!(t, T::Arr(..)) {
                return no("a list with a special first value");
            }
            if !list || !matches!(t, T::Arr(..) | T::Rec(_)) { // before the name exists: it may mean another variable
                let e = self.value(init)?;
                value = Some(self.to(&e, &t)?);
            }
        }
        let (early, name) = (self.early.contains(d.id), self.name_local(d)?);
        let nothing = self.nothing(&t).text;
        let mut out = vec![];
        if early {
            self.tops.push(format!("let mut {name}: {} = {nothing};", rust(&t)));
            if let Some(value) = &value {
                out.push(format!("{name} = {};", value.text));
            } else if init.is_some() {
                out.push(format!("{name} = core::mem::zeroed();"));
            }
        } else {
            out.push(format!("let mut {name}: {} = {};", rust(&t), value.as_ref().map_or(nothing, |v| v.text.clone())));
        }
        if let Some(init) = init.filter(|_| value.is_none()) {
            out.extend(self.fill(&P::new(name, t, ATOM), init)?);
        }
        Ok(out)
    }

    // ---- Whole functions ----

    /// The Rust between the braces of this function.
    fn body(&mut self, name: &'a str, node: N<'a>) -> Got<String> {
        let declared: Vec<N> = walk_all(node.inner()).filter(|s| s.kind == "DeclStmt").flat_map(kids).filter(|x| matches!(x.kind, "RecordDecl" | "TypedefDecl")).collect();
        let special = !declared.is_empty() || walk_all(node.inner()).any(|x| x.kind == "EnumDecl");
        let mark = self.plan.types.order.len();
        let (src, types) = (&self.plan.src, &self.plan.types);
        let kept = special.then(|| (src.records.clone(), src.typedefs.clone(), src.tags.clone(), src.enums.clone(), types.c.clone(), types.order.clone(), self.sizes.clone()));
        let made = self.inner_types(node, &declared).and_then(|mut inner| {
            inner.push(self.whole(name, node, false)?);
            Ok(inner.join("\n"))
        });
        if let Some(kept) = kept {
            let (src, types) = (&mut self.plan.src, &mut self.plan.types);
            (src.records, src.typedefs, src.tags, src.enums, types.c, types.order, self.sizes) = kept;
        } else {
            self.plan.types.forget(mark);
        }
        made
    }

    /// The fields of a struct without room between them, and functions for its bit fields. Bit fields must fill whole numbers of one type: only then
    /// do all C compilers put them in the same place.
    fn packed_bits(&mut self, all: Vec<(&'a str, T<'a>, Option<i64>)>) -> Got<(Vec<String>, Vec<String>)> {
        const SPECIAL: &str = "a special struct inside a function";
        let (mut fields, mut ways) = (vec![], vec![]);
        let mut row: Option<(String, i64, T, i64)> = None; // its name, how many bits it has, of which type, and how many bytes that is
        for (n, t, bits) in all {
            let bits = bits.filter(|b| *b != 0);
            if row.as_ref().is_some_and(|(_, at, kind, size)| (bits.is_none() || t != *kind) && *at != 8 * size) {
                return no(SPECIAL);
            }
            let Some(bits) = bits else {
                let t = self.usable(t)?;
                fields.push(format!("{}: {}", ident(n), rust(&t)));
                row = None;
                continue;
            };
            let T::Int(size, sign) = t else { return no(SPECIAL) };
            let unit = format!("u{}", 8 * size);
            let (name, at) = match &row {
                Some((name, at, kind, _)) if t == *kind && *at != 8 * size => (name.clone(), *at),
                _ => {
                    let name = format!("bits_{}", fields.len());
                    fields.push(format!("{name}: {unit}"));
                    (name, 0)
                }
            };
            if at + bits > 8 * size {
                return no(SPECIAL);
            }
            let (gives, mask) = (if bits < 32 { "i32".into() } else { rust(&t) }, (1i128 << bits) - 1);
            let get = if sign { format!("((self.{name} as i64) << {} >> {}) as {gives}", 64 - at - bits, 64 - bits) } else { format!("(self.{name} >> {at} & {mask}) as {gives}") };
            ways.push(format!("fn {}(&self) -> {gives} {{ {get} }}", ident(n)));
            ways.push(format!("fn set_{n}(&mut self, v: {gives}) {{ self.{name} = self.{name} & !({mask} << {at}) | (v as {unit} & {mask}) << {at}; }}"));
            row = Some((name, at + bits, t, size));
        }
        if row.is_some_and(|(_, at, _, size)| at != 8 * size) { no(SPECIAL) } else { Ok((fields, ways)) }
    }

    /// Structs that are declared inside the function are declared inside it in Rust too.
    fn inner_types(&mut self, node: N<'a>, declared: &[N<'a>]) -> Got<Vec<String>> {
        let arena = self.plan.src.arena;
        let mut owner: HashMap<&str, String> = HashMap::new(); // `struct { s16 speed; } *cmd = ...`: a struct without a name gets that of its variable
        for s in walk_all(node.inner()) {
            if s.kind == "EnumDecl" && !s.name().is_empty() {
                let key: &'a str = arena.alloc_str(&format!("enum {}", s.name()));
                if !self.plan.types.c.contains_key(key) {
                    self.plan.src.enums.insert(key, s);
                }
            }
            for pair in if s.kind == "DeclStmt" { kids(s) } else { vec![] }.windows(2) {
                if pair[0].kind == "RecordDecl" && pair[0].name().is_empty() && pair[1].kind == "VarDecl" {
                    let mut name = pair[1].name().chars();
                    owner.insert(pair[0].id, name.next().map_or(String::new(), |c| c.to_uppercase().collect()) + name.as_str());
                }
            }
        }
        declared.iter().for_each(|x| self.plan.src.top(x));
        let mut lines: Vec<String> = vec![];
        for x in declared {
            let record = x.kind == "RecordDecl";
            let mut key = if record { format!("{} {}", if x.tag.is_empty() { "struct" } else { x.tag }, x.name()) } else { x.name().into() };
            if record && x.name().is_empty() {
                let Some(name) = owner.get(x.id) else { continue }; // its typedef comes next
                key = format!("struct {name}");
                while self.plan.src.records.contains_key(&*key) || self.plan.types.c.contains_key(&*key) {
                    key.push('_');
                }
                self.plan.src.records.insert(arena.alloc_str(&key), x);
            }
            let key: &'a str = arena.alloc_str(&key);
            self.plan.types.c.remove(key); // a type of the whole program with the same name is another one
            if self.resolve(key)? != T::Rec(key) {
                continue;
            }
            let packed = record && x.tag == "struct" && x.inner().iter().any(|k| k.kind == "PackedAttr") && matches!(self.plan.types.c[key], Shape::Bytes(_));
            if packed { // the arguments of a script command: no room between the fields, and Rust can do that too
                let some: Vec<N> = x.inner().iter().filter(|k| k.kind != "PackedAttr").copied().collect();
                let fields = self.plan.types.fields_of(&mut self.plan.src, key, arena.alloc(x.with(arena, &[("inner", &some)])))?;
                self.plan.types.c.insert(key, Shape::Fields(fields));
            }
            let fields = match &self.plan.types.c[key] {
                Shape::Fields(fields) if packed || fields.iter().all(|f| f.2.is_none_or(|b| b == 0)) => fields.clone(),
                _ => return no("a special struct inside a function"),
            };
            let (fields, ways) = self.packed_bits(fields)?;
            self.sizes.insert(key, 0); // known from here on. The size itself is asked from Rust.
            let name = Types::name(key);
            lines.extend([if packed { "#[repr(C, packed)]".into() } else { "#[repr(C)]".into() }, "#[derive(Clone, Copy)]".into(), format!("struct {name} {{ {} }}", fields.join(", "))]);
            if !ways.is_empty() {
                lines.push(format!("impl {name} {{"));
                lines.extend(ways);
                lines.push("}".into());
            }
        }
        Ok(if lines.is_empty() { vec![] } else { vec![indented(&lines)] })
    }

    fn whole(&mut self, name: &'a str, node: N<'a>, steps: bool) -> Got<String> {
        re!(BLOCK, r"\A(if|match|loop|while|'|\{|\})");
        self.now = name;
        self.made = 0;
        (self.locals, self.taken_names, self.tops, self.early, self.exits, self.goto) = Default::default();
        (self.fixed_values, self.kept, self.loose, self.rooms, self.lower) = Default::default();
        let sig = signature(&mut self.plan.types, &mut self.plan.src, node, &[])?;
        self.back = sig.back;
        self.nodes = walk_all(node.inner()).collect();
        self.near = self.nodes.iter().filter(|x| x.kind == "EnumDecl").flat_map(|x| values(x)).map(|(c, v)| (c.id, v)).collect();
        let mut changed = HashSet::new();
        for x in self.nodes.iter().filter(|x| writes(x)) {
            let mut y = first(x)?;
            while matches!(y.kind, "ParenExpr" | "MemberExpr" | "ArraySubscriptExpr" | "ImplicitCastExpr") && !(y.kind == "MemberExpr" && y.arrow) {
                y = first(y)?;
            }
            changed.extend(y.refers().map(|r| r.id));
        }
        let mut out = vec![];
        for (p, (pname, t, _)) in node.inner().iter().filter(|x| x.kind == "ParmVarDecl").zip(sig.takes) {
            let own = ident(pname);
            if changed.contains(p.id) || matches!(t, T::Rec(_)) {
                out.push(format!("let mut {own} = {own};"));
            }
            self.taken_names.insert(own.clone());
            self.locals.insert(p.id, (own, t));
        }
        let items = kids(node.inner().iter().find(|x| x.kind == "CompoundStmt").ok_or("StopIteration: ")?);
        let mut lines;
        if steps {
            lines = self.steps(&items)?;
            if self.back != T::Void {
                lines.push(self.nothing(&self.back).text);
            }
        } else {
            lines = match self.statements(&items) {
                Err(e) if e.jump => return self.whole(name, node, true),
                x => x?,
            };
            let nothing = self.nothing(&self.back).text;
            if let Some(last) = lines.last_mut() {
                if self.back == T::Void {
                    if last == "return;" {
                        lines.pop();
                    }
                } else if let Some(value) = last.strip_prefix("return ").and_then(|x| x.strip_suffix(';')) {
                    *last = value.to_owned();
                } else if !BLOCK.is_match(last) || !ends(&kids(node.inner()[node.inner().len() - 1])) {
                    lines.push(nothing); // C lets a function end without a value
                }
            }
        }
        if !self.loose.is_empty() {
            return no("an address of the console that is used as a number");
        }
        out.append(&mut self.tops);
        out.extend(lines);
        Ok(indented(&out))
    }
}

/// The parts of a loop. What is not written is None.
struct Loop<'a> {
    first: Option<N<'a>>,
    cond: Option<N<'a>>,
    step: Option<N<'a>>,
    body: N<'a>,
}

impl<'a> Loop<'a> {
    fn of(x: N<'a>) -> Got<Self> {
        let all = parts(x);
        let some = |x: N<'a>| Some(x).filter(|x| !x.kind.is_empty());
        Ok(match x.kind {
            "ForStmt" => { let [first, _, cond, step, body] = exactly(all)?; Loop { first: some(first), cond: some(cond), step: some(step), body } }
            "WhileStmt" => { let [cond, body] = exactly(all[all.len().saturating_sub(2)..].to_vec())?; Loop { first: None, cond: some(cond), step: None, body } }
            _ => { let [body, cond] = exactly(all)?; Loop { first: None, cond: some(cond), step: None, body } }
        })
    }
}

/// Whole numbers. None when the shift is no good one.
fn calculate(op: &str, a: i128, b: i128) -> Option<i128> {
    Some(match op {
        "+" => a + b, "-" => a - b, "*" => a.wrapping_mul(b), "/" => a / b, "%" => a % b, "|" => a | b, "&" => a & b, "^" => a ^ b,
        _ if !(0..64).contains(&b) => return None,
        "<<" => a << b,
        _ => a >> b,
    })
}

/// Whether this changes what stands first in it, or gives its address away.
fn writes(x: N) -> bool {
    x.kind == "CompoundAssignOperator" || x.kind == "BinaryOperator" && x.opcode == "=" || x.kind == "UnaryOperator" && matches!(x.opcode, "++" | "--" | "&")
}

/// Does this do anything besides giving a value?
fn busy(x: N) -> bool {
    walk(x).any(|y| matches!(y.kind, "CallExpr" | "CompoundAssignOperator" | "StmtExpr") || y.kind == "UnaryOperator" && matches!(y.opcode, "++" | "--") || y.kind == "BinaryOperator" && y.opcode == "=")
}

/// Does nothing go on after these statements?
fn ends(inside: &[N]) -> bool {
    let Some(x) = inside.last() else { return false };
    match x.kind {
        "CompoundStmt" => ends(&kids(x)),
        "IfStmt" => { let all = kids(x); all.len() > 2 && ends(&all[1..2]) && ends(&all[2..3]) }
        k => matches!(k, "BreakStmt" | "ReturnStmt" | "ContinueStmt" | "GotoStmt"),
    }
}

fn indented(lines: &[String]) -> String {
    re!(TEXT, r#"c?"(?:\\.|[^"\\])*"|/\*.*?\*/"#);
    let (mut out, mut depth) = (vec![], 1i64);
    for line in lines.iter().flat_map(|x| x.split('\n')).map(str::trim).filter(|x| !x.is_empty()) {
        let bare = TEXT.replace_all(line, "");
        let closes = bare.trim_start().starts_with(['}', ')']);
        out.push("    ".repeat(1.max(depth - closes as i64) as usize) + line);
        depth += bare.matches('{').count() as i64 - bare.matches('}').count() as i64;
    }
    out.join("\n")
}

/// All constants of the program, with their values and the enum they belong to.
fn enums<'a>(plan: &Plan<'a>) -> HashMap<&'a str, (i128, Option<T<'a>>)> {
    let (src, types, mut out) = (&plan.src, &plan.types, HashMap::new());
    let named: HashMap<&str, &'a str> = types.order.iter().rev().filter_map(|k| Some((src.typedefs.get(k)?.1?, *k))).collect();
    for node in src.tags.values().filter(|n| n.kind == "EnumDecl") {
        let own = types.order.iter().find(|k| !node.name().is_empty() && k.strip_prefix("enum ") == Some(node.name())).copied();
        let key = own.or_else(|| named.get(node.id).copied());
        out.extend(values(node).into_iter().map(|(c, v)| (c.name(), (v, key.map(T::Enum)))));
    }
    out
}

type Texts<'a> = IndexMap<&'a str, String>;

/// Each function with its Rust, and why the others have none.
pub fn drafts<'a>(plan: &mut Plan<'a>) -> (Texts<'a>, Texts<'a>) {
    re!(CONST, r"(?m)^pub const (?:r#)?(\w+):");
    re!(KIND, r": Global<(.*)> =");
    let items = shared_items(plan);
    let given: HashSet<String> = items["c_types.rs"].values().flat_map(|x| CONST.captures_iter(x)).map(|m| m[1].to_owned()).collect();
    let mut names = given.clone();
    names.extend(plan.constants.iter().filter(|c| is_name(&c.0)).map(|c| c.0.clone()));
    let places = items["c_globals.rs"].iter().filter_map(|(n, x)| Some((n.clone(), KIND.captures(x)?[1].to_owned()))).collect();
    let kind = |t: &str| match t { "i8" => T::Int(1, true), "i16" => T::Int(2, true), "i64" => FAR, "u8" => U8, "u16" => T::Int(2, false), "u32" => U32, "u64" => SIZE, _ => INT };
    let names_types = plan.constants.iter().filter(|c| !given.contains(&c.0)).map(|c| (c.0.clone(), kind(c.1))).collect();
    let all: Vec<&str> = plan.auto.iter().map(|x| x.2).chain(plan.heads.keys().copied()).collect();
    let mut maker = Draft {
        sizes: plan.types.order.iter().copied().zip(plan.shape.size.iter().copied()).collect(), own_functions: all.iter().copied().collect(), names, names_types, places, enums: enums(plan),
        statics: plan.src.kept.iter().map(|(g, (f, v, _))| ((*f, *v), *g)).collect(), plan, now: "", locals: Default::default(), taken_names: Default::default(), tops: vec![], early: Default::default(), exits: vec![],
        goto: Default::default(), made: 0, fixed_values: Default::default(), kept: Default::default(), loose: Default::default(), rooms: Default::default(), lower: Default::default(), back: T::Void, nodes: vec![], near: Default::default(),
    };
    let (mut out, mut why) = (IndexMap::new(), IndexMap::new());
    for name in all {
        let made: Fit<String> = maker.body(name, maker.plan.src.bodies[name]).map_err(|e| e.why);
        match made { Ok(text) => out.insert(name, text), Err(e) => why.insert(name, e) };
    }
    (out, why)
}
