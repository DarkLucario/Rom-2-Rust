//! Writes the Rust of a ROM's functions without any model, from the exact meaning of every machine instruction (Ghidra's p-code, exported as pcode.tsv).
//!
//! The registers become local variables, and each stretch of code without a jump becomes one arm of a `match`. What nobody reads, such as most processor flags, is left out.
//! Memory, calls and the stack go through `Gba`, as in ports that are written by hand, so both kinds call each other. The comparison with the ROM judges the result.
//! Nothing in here is about one game. What belongs to one processor is in `Processor`; registers, sizes and byte order come from the export.
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use indexmap::IndexMap;

pub use crate::source::Fit;

/// Letters of an expression that is put where it is used, instead of into a variable.
const MOST: usize = 160;
/// Arguments of each function of the console's own, as in record.c.
const BIOS_TAKES: [usize; 25] = [0, 1, 0, 0, 2, 0, 2, 2, 1, 1, 2, 3, 3, 0, 3, 4, 3, 2, 2, 2, 2, 2, 2, 2, 2];

/// Which registers hold arguments and results, the stack and the return address. `several` is the address when many registers are read at once. `flags`: some functions answer with them.
/// `free`: these too. `kept`: what a function must leave as it was. `call`: the text of an instruction that calls, even where Ghidra takes it for a jump.
struct Processor {
    all: &'static [&'static str],
    arguments: &'static [&'static str],
    result: [&'static str; 2],
    sp: &'static str,
    link: &'static str,
    code: u32,
    ignore: &'static str,
    system: &'static str,
    several: &'static str,
    flags: &'static [&'static str],
    free: &'static [&'static str],
    kept: &'static [&'static str],
    call: &'static str,
}

static ARM: Processor = Processor {
    all: &["r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12"],
    arguments: &["r0", "r1", "r2", "r3"],
    result: ["r0", "r1"],
    sp: "sp",
    link: "lr",
    code: 1,
    ignore: "setISAMode",
    system: "software_interrupt",
    several: "mult_addr",
    flags: &["ng", "zr", "cy", "ov"],
    free: &["r1", "r2", "r3", "r12"],
    kept: &["r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11"],
    call: "bl ",
};

fn processor(kind: &str) -> Option<&'static Processor> {
    (kind == "ARM").then_some(&ARM)
}

/// A set of variables, one bit for each.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Set(Vec<u64>);

impl Set {
    fn put(&mut self, v: u32) {
        let at = v as usize / 64;
        if self.0.len() <= at { self.0.resize(at + 1, 0); }
        self.0[at] |= 1 << (v % 64);
    }
    fn of(all: &[u32]) -> Set {
        let mut s = Set::default();
        for &v in all { s.put(v); }
        s
    }
    fn has(&self, v: u32) -> bool { self.0.get(v as usize / 64).is_some_and(|x| x >> (v % 64) & 1 != 0) }
    fn is_empty(&self) -> bool { self.0.iter().all(|x| *x == 0) }
    fn add(&mut self, o: &Set) {
        if self.0.len() < o.0.len() { self.0.resize(o.0.len(), 0); }
        for (a, b) in self.0.iter_mut().zip(&o.0) { *a |= b; }
    }
    fn drop(&mut self, o: &Set) { for (a, b) in self.0.iter_mut().zip(&o.0) { *a &= !b; } }
    fn and(&self, o: &Set) -> Set { Set(self.0.iter().zip(&o.0).map(|(a, b)| a & b).collect()) }
    fn without(mut self, o: &Set) -> Set { self.drop(o); self }
    fn within(&self, o: &Set) -> bool { self.0.iter().enumerate().all(|(i, a)| a & !o.0.get(i).copied().unwrap_or(0) == 0) }
    fn equals(&self, o: &Set) -> bool { self.within(o) && o.within(self) }
    fn each(&self) -> impl Iterator<Item = u32> + '_ {
        self.0.iter().enumerate().flat_map(|(i, x)| (0..64).filter(move |b| x >> b & 1 != 0).map(move |b| (i * 64 + b) as u32))
    }
}

/// Where a value is: in a register, a helper variable (unique), memory, or it is a constant.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Space { Register, Unique, Memory, Constant, Other }

#[derive(Clone, Copy, Debug)]
struct Place { space: Space, offset: u64, size: u64 }

impl Place {
    fn is_variable(&self) -> bool { matches!(self.space, Space::Register | Space::Unique) }
}

struct Op {
    /// Address of the instruction.
    at: u64,
    name: Arc<str>,
    out: Option<Place>,
    into: Vec<Place>,
}

/// An instruction: the number of its first operation, and the address of the next instruction.
struct Step { first: usize, after: Option<u64> }

/// The operations of one function in order, its instructions, and where computed jumps can go.
#[derive(Default)]
pub struct Code { ops: Vec<Op>, steps: HashMap<u64, Step>, jumps: IndexMap<u64, Vec<u64>> }

pub struct Program {
    processor: &'static Processor,
    big: bool,
    /// (offset, bytes, name)
    registers: Vec<(u64, u64, u32)>,
    names: Vec<String>,
    pub functions: IndexMap<u64, Code>,
    /// A function that only goes on to another one -> that one.
    pub same: HashMap<u64, u64>,
    /// A function that only jumps to the address in a register -> that register.
    via: HashMap<u64, u32>,
    /// Functions that answer with the processor's flags or other registers that are free after a call: `answers`.
    pub tells: RefCell<IndexMap<u64, Set>>,
    /// Functions written by hand that take something in registers that no compiler uses for it: which.
    pub wants: HashMap<u64, Set>,
    /// And those that give something in them.
    pub leaves: HashMap<u64, Set>,
    /// The same names as numbers.
    is: Ids,
}

#[derive(Default)]
struct Ids { all: Vec<u32>, arguments: Vec<u32>, result: Vec<u32>, sp: u32, link: u32, several: u32, flags: Vec<u32>, free: Vec<u32>, kept: Vec<u32> }

impl Program {
    fn id(&self, name: &str) -> Option<u32> { self.names.iter().position(|n| n == name).map(|i| i as u32) }

    pub fn names_of(&self, s: &Set) -> Vec<String> {
        let mut out: Vec<String> = s.each().map(|v| self.names[v as usize].clone()).collect();
        out.sort();
        out
    }

    /// The set of the registers with these names, as `answers` gave them.
    pub fn set_of(&self, names: &[String]) -> Set { Set::of(&names.iter().filter_map(|n| self.id(n)).collect::<Vec<_>>()) }

    fn tells(&self, a: u64) -> Set { self.tells.borrow().get(&a).cloned().unwrap_or_default() }
}

/// What must be known of a function to write it or a call of it.
#[derive(Clone, Debug, Default)]
pub struct Known {
    pub address: u64,
    /// For each argument its places, such as `r0:4` or `s0:4`. An argument of 8 bytes has two.
    pub arguments: Vec<Vec<String>>,
    /// The bytes of the result.
    pub result: i64,
}

fn slot(x: &str) -> &str { x.split(':').next().unwrap() }

fn number(text: &str) -> Fit<u64> {
    let last = text.rsplit(':').next().unwrap();
    u64::from_str_radix(last, 16).map_err(|_| format!("{text} is not a number"))
}

fn place(x: &str) -> Fit<Option<Place>> {
    if x == "-" { return Ok(None) }
    let mut parts = x.split(':');
    let (Some(space), Some(offset), Some(size), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return Err(format!("{x} is not a place")) };
    let space = match space { "r" => Space::Register, "u" => Space::Unique, "m" => Space::Memory, "c" => Space::Constant, _ => Space::Other };
    Ok(Some(Place { space, offset: number(offset)?, size: size.parse().map_err(|_| format!("{x} is not a place"))? }))
}

/// `mrs r0,cpsr`
fn reads_mode(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("mrs") else { return false };
    let word = |s: &str| s.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(s.len());
    let rest = &rest[word(rest)..];
    let to = rest.trim_start();
    if to.len() == rest.len() || word(to) == 0 { return false }
    to[word(to)..].strip_prefix(',').is_some_and(|x| x.trim_start().starts_with("cpsr"))
}

pub fn load(folder: &Path) -> Fit<Program> {
    let file = folder.join("pcode.tsv");
    let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let (mut functions, mut same, mut via) = (IndexMap::<u64, Code>::new(), HashMap::new(), IndexMap::new());
    let (mut registers, mut words, mut jumps) = (vec![], HashMap::<&str, Arc<str>>::new(), vec![]);
    let (mut big, mut kind, mut said, mut at, mut now) = (false, "", "", 0, usize::MAX);
    let short = || "a line of pcode.tsv is too short".to_string();
    for line in text.lines() {
        let mut x = line.split('\t');
        let what = x.next().unwrap();
        let mut take = || x.next().ok_or_else(short);
        match what {
            "P" => {
                let (name, out) = (take()?, place(take()?)?);
                let into = x.map(|v| place(v)?.ok_or_else(short)).collect::<Fit<Vec<_>>>()?;
                let name = words.entry(name).or_insert_with(|| name.into()).clone();
                let code = functions.get_index_mut(now).ok_or_else(short)?.1;
                let jump = &*name == "BRANCH";
                let mode = &*name == "INT_LEFT" && reads_mode(said) && out.is_some_and(|o| o.space == Space::Register);
                code.ops.push(Op { at, name, out, into });
                if jump { jumps.push((now, code.ops.len() - 1, said)); }
                if mode { // Ghidra leaves out the mode, and games run in System mode
                    code.ops.push(Op { at, name: words.entry("INT_OR").or_insert_with(|| "INT_OR".into()).clone(), out, into: vec![out.unwrap(), Place { space: Space::Constant, offset: 0x1F, size: 4 }] });
                }
            }
            "I" => {
                at = number(take()?)?;
                let after = take()?;
                let after = if after == "-" { None } else { Some(number(after)?) };
                said = take()?;
                let code = functions.get_index_mut(now).ok_or_else(short)?.1;
                code.steps.insert(at, Step { first: code.ops.len(), after });
            }
            "J" => {
                let to = x.map(number).collect::<Fit<Vec<_>>>()?;
                functions.get_index_mut(now).ok_or_else(short)?.1.jumps.insert(at, to);
            }
            "F" => now = functions.insert_full(number(take()?)?, Code::default()).0,
            "R" => registers.push((number(take()?)?, take()?.parse::<u64>().map_err(|e| e.to_string())?, take()?.to_lowercase())),
            "T" => { same.insert(number(take()?)?, number(take()?)?); }
            "V" => { via.insert(number(take()?)?, number(take()?)?); }
            "E" => { big = take()? == "big"; kind = slot(take()?); }
            _ => {}
        }
    }
    let Some(cpu) = processor(kind) else { return Err(format!("the writer does not know yet how programs for the processor {kind} pass arguments: add it to PROCESSORS in lift.py")) };
    for (a, c) in &functions { // a bridge to code of another kind, such as `bx pc`: calls go to its other end
        let mut to = c.jumps.values().flatten();
        if let (Some(to), None) = (to.next(), to.next())
            && !c.steps.contains_key(to) && c.steps.len() <= 3 && !c.ops.iter().any(|o| matches!(&*o.name, "LOAD" | "STORE" | "CALL" | "CALLIND" | "CBRANCH" | "RETURN")) {
            same.entry(*a).or_insert(*to);
        }
    }
    let mut names: Vec<String> = vec![];
    let mut id = |name: &str| names.iter().position(|n| n == name).unwrap_or_else(|| { names.push(name.into()); names.len() - 1 }) as u32;
    let mut starts = HashMap::new();
    for (offset, _, name) in &registers { starts.insert(*offset, id(name)); }
    let mut sorted = registers.clone();
    sorted.sort();
    let registers: Vec<_> = sorted.iter().map(|(o, s, n)| (*o, *s, id(n))).collect();
    let mut many = |all: &[&str]| all.iter().map(|n| id(n)).collect::<Vec<_>>();
    let is = Ids { all: many(cpu.all), arguments: many(cpu.arguments), result: many(&cpu.result), sp: many(&[cpu.sp])[0], link: many(&[cpu.link])[0], several: many(&[cpu.several])[0], flags: many(cpu.flags), free: many(cpu.free), kept: many(cpu.kept) };
    for (f, n, text) in jumps {
        let op = &functions[f].ops[n];
        let (at, to) = (op.at, op.into.first().ok_or_else(short)?.offset);
        if text.starts_with(cpu.call) && (functions.contains_key(&to) || !functions[f].steps.contains_key(&to)) {
            let code = &mut functions[f];
            code.ops[n].name = "CALL".into();
            if code.steps[&at].after.is_none() && let Some(after) = code.steps.keys().copied().filter(|a| *a > at).min() && after - at <= 4 {
                code.steps.get_mut(&at).unwrap().after = Some(after);
            }
        }
    }
    let via = via.into_iter().map(|(a, o)| Ok((a, *starts.get(&o).ok_or_else(|| format!("no register at 0x{o:x}"))?))).collect::<Fit<_>>()?;
    let (mut wants, mut leaves, kept) = (HashMap::new(), HashMap::new(), Set::of(&is.kept));
    let named = |v: &Place| (v.space == Space::Register).then(|| starts.get(&v.offset).copied()).flatten().filter(|x| kept.has(*x));
    for (a, c) in &functions {
        let (mut written, mut maybe, mut saved, mut used) = (Set::default(), Set::default(), Set::default(), Set::default());
        let mut perhaps = None; // an instruction that only works under a condition (`ldreq r6,[r1]`): what it writes may still be the caller's
        for op in &c.ops {
            if &*op.name == "CBRANCH" { perhaps = Some(op.at); }
            for (i, v) in op.into.iter().enumerate() {
                if let Some(x) = named(v).filter(|x| !written.has(*x)) {
                    if &*op.name == "COPY" || &*op.name == "STORE" && i == 2 { saved.put(x) } else { used.put(x) }
                }
            }
            if let Some(x) = op.out.as_ref().and_then(named) {
                if Some(op.at) == perhaps { maybe.put(x) } else { written.put(x) }
            }
        }
        written.add(&maybe);
        let left = written.without(&saved.without(&used)); // `mov r11,r8` alone does not mean that it keeps r8 for later
        if !used.is_empty() { wants.insert(*a, used); }
        if !left.is_empty() { leaves.insert(*a, left); }
    }
    Ok(Program { processor: cpu, big, registers, names, functions, same, via, tells: RefCell::default(), wants, leaves, is })
}

// ---------------------------------------------------------------- Expressions

/// Rust text. Numbers of up to 4 bytes are a u32 with zeros in front, those of 8 bytes a u64.
#[derive(Clone, Debug, Default)]
pub struct E {
    pub text: String,
    pub size: u64,
    /// It is a condition (bool).
    pub yes: bool,
    pub value: Option<u64>,
    /// The variables in it.
    reads: Set,
    /// It reads memory.
    memory: bool,
    /// It is the 16-bit number at this address, and nothing else.
    half: String,
}

fn is_word(c: u8) -> bool { c.is_ascii_alphanumeric() || c == b'_' }

/// A name, or one call without brackets inside.
fn holds_together(t: &str) -> bool {
    let b = t.as_bytes();
    let name = b.iter().take_while(|c| is_word(**c) || **c == b'.' || **c == b':').count();
    if name == b.len() { return name > 0 && b.iter().all(|c| is_word(*c)) }
    name > 0 && b.len() > name + 1 && b[name] == b'(' && b.ends_with(b")") && !b[name + 1..b.len() - 1].iter().any(|c| matches!(c, b'(' | b')'))
}

impl E {
    pub fn new(text: impl Into<String>, size: u64) -> E { E { text: text.into(), size, ..E::default() } }

    pub fn number(&self) -> String { if self.yes { format!("({}) as u32", self.text) } else { self.text.clone() } }

    /// As part of something larger.
    fn inner(&self) -> String {
        let t = self.number();
        if holds_together(&t) { t } else { format!("({t})") }
    }

    fn condition(&self) -> String { if self.yes { self.text.clone() } else { format!("{} != 0", self.inner()) } }
}

fn most(size: u64) -> u128 { if size >= 16 { u128::MAX } else { (1 << (size * 8)) - 1 } }

pub fn constant(v: u128, size: u64) -> E {
    let v = v & most(size);
    let end = if size == 8 { "u64" } else { "u32" };
    E { value: Some(v as u64), ..E::new(if v < 10 { format!("{v}{end}") } else { format!("0x{v:x}{end}") }, size) }
}

fn signed(e: &E) -> String { e.inner() + match e.size { 1 => " as u8 as i8 as i32", 2 => " as u16 as i16 as i32", 4 => " as i32", _ => " as i64" } }

fn cut(text: String, size: u64) -> String { if matches!(size, 4 | 8) { text } else { format!("({text}) & 0x{:x}", most(size)) } }

/// One operation on numbers.
pub fn calculate(name: &str, size: u64, a: &[E]) -> Fit<E> {
    if a.iter().any(|x| !matches!(x.size, 1 | 2 | 4 | 8)) || !matches!(size, 1 | 2 | 4 | 8) { return Err(format!("{name} with numbers of an unusual size")) }
    let Some(x) = a.first() else { return Err(format!("the operation {name}")) };
    let second = || a.get(1).ok_or_else(|| format!("the operation {name}"));
    let wide = if x.size == 8 { 64 } else { 32 };
    if a.iter().all(|i| i.value.is_some()) && let Some(v) = fold(name, a) { return Ok(constant(v, size)) }
    let done = |text: String, yes: bool, size: u64| {
        let mut e = E { yes, memory: a.iter().any(|i| i.memory), ..E::new(text, size) };
        for i in a { e.reads.add(&i.reads); }
        Ok(e)
    };
    match name {
        "COPY" => Ok(E { size, ..x.clone() }),
        "INT_EQUAL" | "INT_NOTEQUAL" | "INT_LESS" | "INT_LESSEQUAL" => {
            let y = second()?;
            if let Some(v) = y.value && x.yes && v < 2 && name.ends_with("EQUAL") && name != "INT_LESSEQUAL" {
                return done(if (name == "INT_EQUAL") == (v == 1) { x.text.clone() } else { format!("!({})", x.text) }, true, size);
            }
            let sign = match name { "INT_EQUAL" => "==", "INT_NOTEQUAL" => "!=", "INT_LESS" => "<", _ => "<=" };
            done(format!("{} {sign} {}", x.inner(), y.inner()), true, size)
        }
        "INT_SLESS" | "INT_SLESSEQUAL" => done(format!("({}) {} ({})", signed(x), if name == "INT_SLESS" { "<" } else { "<=" }, signed(second()?)), true, size),
        "BOOL_AND" | "BOOL_OR" | "BOOL_XOR" => done(format!("({}) {} ({})", x.condition(), match name { "BOOL_AND" => "&", "BOOL_OR" => "|", _ => "^" }, second()?.condition()), true, size),
        "BOOL_NEGATE" => done(format!("!({})", x.condition()), true, size),
        "INT_ADD" | "INT_SUB" | "INT_MULT" => {
            let y = second()?;
            if name != "INT_MULT" && y.value == Some(0) { return Ok(E { reads: x.reads.clone(), memory: x.memory, ..E::new(x.number(), size) }) }
            done(cut(format!("{}.wrapping_{}({})", x.inner(), match name { "INT_ADD" => "add", "INT_SUB" => "sub", _ => "mul" }, y.number()), size), false, size)
        }
        "INT_AND" | "INT_OR" | "INT_XOR" => done(format!("{} {} {}", x.inner(), match name { "INT_AND" => "&", "INT_OR" => "|", _ => "^" }, second()?.inner()), false, size),
        "INT_NEGATE" => done(cut(format!("!{}", x.inner()), size), false, size),
        "INT_2COMP" => done(cut(format!("0{}.wrapping_sub({})", if size == 8 { "u64" } else { "u32" }, x.number()), size), false, size),
        "INT_LEFT" | "INT_RIGHT" | "INT_SRIGHT" => {
            let y = second()?;
            if let Some(n) = y.value && n < x.size * 8 {
                return done(match name {
                    "INT_LEFT" => cut(format!("{} << {n}", x.inner()), size),
                    "INT_RIGHT" => format!("{} >> {n}", x.inner()),
                    _ => cut(format!("(({}) >> {n}) as u{wide}", signed(x)), size),
                }, false, size);
            }
            let by = y.inner() + if y.size < 8 { "" } else { ".min(255) as u32" };
            if name == "INT_SRIGHT" { return done(cut(format!("(({}) >> ({by}).min({})) as u{wide}", signed(x), x.size * 8 - 1), size), false, size) }
            done(cut(format!("{}.checked_{}({by}).unwrap_or(0)", x.inner(), if name == "INT_LEFT" { "shl" } else { "shr" }), size), false, size)
        }
        "INT_ZEXT" => done(if size == 8 && x.size < 8 { format!("{} as u64", x.inner()) } else { x.number() }, false, size),
        "INT_SEXT" if !x.half.is_empty() && size == 4 => done(format!("m.load16s({})", x.half), false, size),
        "INT_SEXT" => done(if size == 8 { format!("({}) as i64 as u64", signed(x)) } else { cut(format!("({}) as u32", signed(x)), size) }, false, size),
        "INT_CARRY" => {
            let y = second()?;
            done(if x.size > 3 { format!("{}.checked_add({}).is_none()", x.inner(), y.number()) } else { format!("{} + {} > 0x{:x}", x.inner(), y.inner(), most(x.size)) }, true, 1)
        }
        "INT_SCARRY" | "INT_SBORROW" if x.size > 3 => done(format!("({}).checked_{}({}).is_none()", signed(x), if name == "INT_SCARRY" { "add" } else { "sub" }, signed(second()?)), true, 1),
        "INT_DIV" | "INT_REM" | "INT_SDIV" | "INT_SREM" if x.size > 3 => {
            let part = |i: &E| if name.as_bytes()[4] == b'S' { format!("({})", signed(i)) } else { i.inner() };
            done(format!("{}.wrapping_{}({}) as u{wide}", part(x), if name.ends_with("DIV") { "div" } else { "rem" }, part(second()?)), false, size)
        }
        "SUBPIECE" => {
            let y = second()?.value.ok_or("a part of a number at a place that is not fixed")?;
            let shifted = if y != 0 { format!("{} >> {}", x.inner(), y * 8) } else { x.number() };
            done(if x.size == 8 && size == 4 { format!("({shifted}) as u32") } else if size as i64 == x.size as i64 - y as i64 { shifted } else { cut(format!("({shifted}) as u32"), size) }, false, size)
        }
        "PIECE" => {
            let y = second()?;
            done(if size == 8 { format!("({} as u64) << {} | {} as u64", x.inner(), y.size * 8, y.inner()) } else { format!("{} << {} | {}", x.inner(), y.size * 8, y.inner()) }, false, size)
        }
        "POPCOUNT" => done(format!("{}.count_ones()", x.inner()), false, size),
        "LZCOUNT" => done(format!("{}.leading_zeros() - {}", x.inner(), wide - x.size * 8), false, size),
        _ => Err(format!("the operation {name}")),
    }
}

/// The answer when all numbers are known. Only its lower bytes count.
fn fold(name: &str, a: &[E]) -> Option<u128> {
    let (x, y, bits) = (a[0].value? as u128, a.get(1).map_or(Some(0), |e| e.value)? as u128, a[0].size * 8);
    let s = |v: u128| if v >> (bits - 1) != 0 { v as i128 - (1i128 << bits) } else { v as i128 };
    Some(match name {
        "COPY" | "INT_ZEXT" => x,
        "INT_SEXT" => s(x) as u128,
        "INT_EQUAL" => (x == y) as u128,
        "INT_NOTEQUAL" => (x != y) as u128,
        "INT_LESS" => (x < y) as u128,
        "INT_LESSEQUAL" => (x <= y) as u128,
        "INT_SLESS" => (s(x) < s(y)) as u128,
        "INT_SLESSEQUAL" => (s(x) <= s(y)) as u128,
        "BOOL_AND" | "INT_AND" => x & y,
        "BOOL_OR" | "INT_OR" => x | y,
        "BOOL_XOR" | "INT_XOR" => x ^ y,
        "BOOL_NEGATE" => x ^ 1,
        "INT_ADD" => x + y,
        "INT_SUB" => x.wrapping_sub(y),
        "INT_MULT" => x * y,
        "INT_NEGATE" => !x,
        "INT_2COMP" => x.wrapping_neg(),
        "INT_LEFT" => if y < bits as u128 { x << y } else { 0 },
        "INT_RIGHT" => if y < bits as u128 { x >> y } else { 0 },
        "INT_SRIGHT" => (s(x) >> y.min(bits as u128 - 1)) as u128,
        "SUBPIECE" => if y < 16 { x >> (y * 8) } else { 0 },
        _ => return None,
    })
}

// ---------------------------------------------------------------- One function

/// A variable: its number, its bytes, and how many bits the wanted part is above the bottom.
type Part = (u32, u64, u64);

/// Where a jump goes: an operation of this function, another function, or nobody knows.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Goal { Op(usize), Away(u64), Nowhere }

/// The function that a call reaches.
#[derive(Clone, Copy)]
enum Target { At(u64), In(u32) }

type Rom<'a> = &'a dyn Fn(u64, u64) -> Option<u64>;
type Values = IndexMap<u32, E>;
type Asks = IndexMap<u64, Set>;

struct Writer<'a> {
    p: &'a Program,
    f: &'a Known,
    known: &'a BTreeMap<u64, Known>,
    rom: Rom<'a>,
    /// Leave out what is only passed on because nobody knows whether it is needed.
    strict: bool,
    code: &'a Code,
    ops: &'a [Op],
    /// The helper variables by place, and their names and sizes.
    helpers: HashMap<(u64, u64), u32>,
    helper: Vec<(String, u64)>,
    start: usize,
    /// It was in `tells` when this began. Then what is added there counts at once.
    told: bool,
    pushes: HashSet<u64>,
    /// `overlooked` sets this: the arguments that each function was seen to read.
    asks: Option<&'a Asks>,
    mine: Set,
    /// It chooses itself where the next function returns to.
    sends: bool,
    /// The number of the arm for each block.
    number: HashMap<usize, usize>,
}

/// An operation that always happens.
fn works(name: &str) -> bool { matches!(name, "STORE" | "BRANCH" | "CBRANCH" | "BRANCHIND" | "RETURN") || name.starts_with("CALL") }

fn unusual() -> String { "an operation without its numbers".into() }

impl<'a> Writer<'a> {
    fn new(p: &'a Program, f: &'a Known, known: &'a BTreeMap<u64, Known>, rom: Rom<'a>, strict: bool) -> Fit<Self> {
        let code = p.functions.get(&f.address).ok_or("its instructions were not exported: split the ROM again")?;
        if code.ops.is_empty() { return Err("it has no instructions".into()) }
        let (mut helpers, mut helper) = (HashMap::new(), vec![]);
        for v in code.ops.iter().flat_map(|op| op.into.iter().chain(&op.out)).filter(|v| v.space == Space::Unique) {
            helpers.entry((v.offset, v.size)).or_insert_with(|| {
                helper.push((format!("t_{:x}", v.offset) + &match v.size { 4 => String::new(), 1 => "b".into(), n => format!("_{n}") }, v.size));
                (p.names.len() + helper.len() - 1) as u32
            });
        }
        let mut w = Writer { p, f, known, rom, strict, code, ops: &code.ops, helpers, helper, start: 0, told: p.tells.borrow().contains_key(&f.address), pushes: HashSet::new(), asks: None,
            mine: p.leaves.get(&f.address).cloned().unwrap_or_default(), sends: false, number: HashMap::new() };
        let Goal::Op(start) = w.place(f.address) else { return Err("it has no instructions".into()) };
        w.start = start;
        for op in w.ops {
            if &*op.name == "LOAD" && op.into[1].space == Space::Constant && let Some(out) = op.out && out.space == Space::Register && w.variable(&out)?.0 == p.is.link { w.sends = true; break }
        }
        Ok(w)
    }

    fn name(&self, v: u32) -> &str { self.p.names.get(v as usize).unwrap_or_else(|| &self.helper[v as usize - self.p.names.len()].0) }

    fn tells(&self) -> Set { if self.told { self.p.tells(self.f.address) } else { Set::default() } }

    // Variables. A register that is used in parts is one variable.
    fn variable(&self, v: &Place) -> Fit<Part> {
        if v.space == Space::Unique { return Ok((self.helpers[&(v.offset, v.size)], v.size, 0)) }
        for &(at, whole, name) in &self.p.registers {
            if at <= v.offset && v.offset + v.size <= at + whole {
                if !matches!(whole, 1 | 2 | 4 | 8) { break }
                return Ok((name, whole, 8 * if self.p.big { whole - v.size - (v.offset - at) } else { v.offset - at }));
            }
        }
        Err(format!("the register at 0x{:x} with {} bytes", v.offset, v.size))
    }

    fn plain(&self, v: u32, size: u64) -> E { E { reads: Set::of(&[v]), ..E::new(self.name(v), size) } }

    fn read(&self, v: &Place, known: &Values) -> Fit<E> {
        match v.space {
            Space::Constant => return Ok(constant(v.offset as u128, v.size)),
            Space::Memory => return self.memory(&constant(v.offset as u128, 4), v.size),
            _ => {}
        }
        let (name, whole, up) = self.variable(v)?;
        let e = known.get(&name).cloned().unwrap_or_else(|| self.plain(name, whole));
        if whole == v.size { Ok(e) } else { calculate("SUBPIECE", v.size, &[e, constant((up / 8) as u128, 4)]) }
    }

    fn memory(&self, a: &E, size: u64) -> Fit<E> {
        if !matches!(size, 1 | 2 | 4) { return Err(format!("reading {size} bytes at once")) }
        if let Some(at) = a.value && at % size == 0 && let Some(v) = (self.rom)(at, size) { return Ok(constant(v as u128, size)) }
        let n = a.number();
        Ok(E { reads: a.reads.clone(), memory: true, half: if size == 2 { n.clone() } else { String::new() }, ..E::new(if size == 1 { format!("m.u8({n}) as u32") } else { format!("m.load{}({n})", size * 8) }, size) })
    }

    // The way through the code
    fn goal(&self, op: &Op, number: usize, v: &Place) -> Goal {
        if v.space != Space::Constant { return self.place(v.offset) }
        let to = number as i64 + v.offset as u32 as i32 as i64; // so many operations further, inside this instruction
        if to >= self.end(op.at) as i64 { self.next(op.at) } else { Goal::Op(to.max(0) as usize) }
    }

    fn place(&self, mut address: u64) -> Goal {
        for _ in 0..1000 { // an instruction that does nothing has no operations: go on to the one after it
            let Some(step) = self.code.steps.get(&address) else { break };
            if self.end(address) > step.first { break }
            let Some(after) = step.after else { return Goal::Nowhere };
            address = after;
        }
        self.code.steps.get(&address).map_or(Goal::Away(address), |s| Goal::Op(s.first))
    }

    /// The number of the first operation after this instruction.
    fn end(&self, address: u64) -> usize {
        let first = self.code.steps[&address].first;
        first + self.ops[first..].iter().take_while(|o| o.at == address).count()
    }

    fn next(&self, address: u64) -> Goal { self.code.steps[&address].after.map_or(Goal::Nowhere, |a| self.place(a)) }

    /// What comes after this operation when it does not jump.
    fn follow(&self, number: usize) -> Goal {
        let at = self.ops[number].at;
        if number + 1 < self.end(at) { Goal::Op(number + 1) } else { self.next(at) }
    }

    fn blocks(&self) -> Fit<Vec<(usize, usize)>> {
        let mut starts = BTreeSet::from([self.start]);
        for (n, op) in self.ops.iter().enumerate() {
            if matches!(&*op.name, "BRANCH" | "CBRANCH") && let Goal::Op(to) = self.goal(op, n, op.into.first().ok_or_else(unusual)?) { starts.insert(to); }
            if matches!(&*op.name, "BRANCH" | "CBRANCH" | "BRANCHIND" | "RETURN") { starts.insert(n + 1); }
            let follow = self.follow(n);
            if follow != Goal::Op(n + 1) {
                starts.insert(n + 1);
                if let Goal::Op(to) = follow { starts.insert(to); }
            }
            if &*op.name == "BRANCHIND" {
                for a in self.code.jumps.get(&op.at).into_iter().flatten() { if let Goal::Op(to) = self.place(*a) { starts.insert(to); } }
            }
        }
        let cuts: Vec<usize> = starts.into_iter().filter(|s| *s < self.ops.len()).collect();
        Ok(cuts.iter().enumerate().map(|(i, a)| (*a, cuts.get(i + 1).copied().unwrap_or(self.ops.len()))).collect())
    }

    /// The function that a call reaches.
    fn called(&self, op: &Op) -> Target {
        let mut a = op.into[0].offset;
        for _ in 0..20 {
            if let Some(v) = self.p.via.get(&a) { return Target::In(*v) }
            let Some(to) = self.p.same.get(&a) else { break };
            a = *to;
        }
        Target::At(a)
    }

    /// The registers that a call reads.
    fn takes(&self, target: Target) -> Set {
        let is = &self.p.is;
        match (target, self.asks) {
            (Target::At(a), Some(asks)) => return asks.get(&a).cloned().unwrap_or_default(),
            (Target::In(_), Some(_)) => return Set::default(),
            _ if self.strict => return Set::default(), // often only what was left there: Ghidra counts too many arguments rather than too few
            _ => {}
        }
        match target {
            Target::In(_) => Set::of(&is.all),
            Target::At(a) => match self.known.get(&a) {
                Some(f) => Set::of(&f.arguments.iter().flatten().filter_map(|x| self.p.processor.all.iter().position(|n| *n == slot(x)).map(|i| is.all[i])).collect::<Vec<_>>()),
                None => Set::of(&is.arguments),
            },
        }
    }

    /// The registers that count when nobody knows what comes next.
    fn every(&self) -> Set {
        let mut s = if self.strict { Set::default() } else { Set::of(&self.p.is.all) };
        s.put(self.p.is.sp);
        s
    }

    /// What counts when this function is over, besides its result and the address it goes back to.
    fn at_end(&self) -> Set {
        let mut s = self.tells();
        s.add(&self.mine);
        s
    }

    /// Which of the console's own functions this calls.
    fn system(op: &Op) -> usize { let w = op.into[1].offset; (if w > 0xFFFF { w >> 16 } else { w }) as usize }

    /// The variables that an operation reads, and those that it sets as a whole.
    fn uses(&self, n: usize) -> Fit<(Set, Set)> {
        let (op, is) = (&self.ops[n], &self.p.is);
        let (mut reads, mut sets) = (Set::default(), Set::default());
        for (i, v) in op.into.iter().enumerate() {
            if v.is_variable() && !(self.asks.is_some() && &*op.name == "STORE" && i == 2 && self.pushes.contains(&op.at)) { reads.put(self.variable(v)?.0); } // `push {r3, lr}` only makes room
        }
        if let Some(out) = op.out.filter(Place::is_variable) {
            let (name, whole, _) = self.variable(&out)?;
            if whole == out.size { sets.put(name) } else { reads.put(name) }
        }
        match &*op.name {
            "CALL" => {
                let target = self.called(op);
                reads.add(&self.takes(target));
                reads.put(is.sp);
                sets.add(&Set::of(&is.result));
                sets.add(&Set::of(&is.flags));
                match target {
                    Target::In(v) => reads.put(v),
                    Target::At(a) => {
                        if let Some(x) = self.p.wants.get(&a) { reads.add(x); }
                        if let Some(x) = self.p.leaves.get(&a) { sets.add(x); }
                        if let Some(x) = self.p.tells.borrow().get(&a) { sets.add(x); }
                    }
                }
            }
            "CALLIND" => {
                reads.add(&self.every());
                sets.add(&Set::of(&is.result));
                sets.add(&Set::of(&is.flags));
            }
            "BRANCHIND" => { reads.add(&self.every()); reads.add(&self.at_end()); reads.put(is.link); }
            "RETURN" => { // the address is known: back to the caller
                reads = self.at_end().without(&Set::of(&[is.link]));
                reads.add(&Set::of(if self.strict { &is.result[..((self.f.result + 3) / 4).clamp(0, 2) as usize] } else { &is.result }));
            }
            name if name.strip_prefix("CALLOTHER ") == Some(self.p.processor.system) => {
                reads.add(&Set::of(if self.asks.is_none() { &is.arguments } else { &is.arguments[..BIOS_TAKES.get(Self::system(op)).copied().unwrap_or(0)] }));
                reads.put(is.sp);
            }
            _ => {}
        }
        if self.asks.is_some() && matches!(&*op.name, "CALL" | "CALLIND") { sets.add(&Set::of(&is.arguments)); } // a call leaves nothing in these
        if matches!(&*op.name, "BRANCH" | "CBRANCH") && let Goal::Away(_) = self.goal(op, n, &op.into[0]) { reads.add(&self.every()); reads.add(&self.at_end()); reads.put(is.link); }
        Ok((reads, sets))
    }

    /// What is read when the code goes on in another function after this block, without a jump.
    fn leaves(&self, last: usize) -> Set {
        if matches!(&*self.ops[last].name, "BRANCH" | "BRANCHIND" | "RETURN") { return Set::default() }
        let follow = self.follow(last);
        if let Goal::Op(_) = follow { return Set::default() }
        let (mut every, link) = (self.every(), Set::of(&[self.p.is.link]));
        every.add(&self.at_end());
        if follow == Goal::Nowhere { return every.without(&link) }
        every.add(&link);
        every
    }

    /// The operations that can come after the last one of a block.
    fn after(&self, last: usize) -> Vec<usize> {
        let (op, mut out) = (&self.ops[last], vec![]);
        if matches!(&*op.name, "BRANCH" | "CBRANCH") { out.push(self.goal(op, last, &op.into[0])); }
        if &*op.name == "BRANCHIND" { out.extend(self.code.jumps.get(&op.at).into_iter().flatten().map(|a| self.place(*a))); }
        if !matches!(&*op.name, "BRANCH" | "BRANCHIND" | "RETURN") { out.push(self.follow(last)); }
        out.into_iter().filter_map(|g| if let Goal::Op(n) = g { Some(n) } else { None }).collect()
    }

    /// Which operations somebody reads the result of, and what is still read after each block.
    fn needed(&self, blocks: &[(usize, usize)]) -> Fit<(Vec<bool>, Vec<Set>)> {
        let uses = (0..self.ops.len()).map(|n| self.uses(n)).collect::<Fit<Vec<_>>>()?;
        let mut always_done = Vec::with_capacity(self.ops.len()); // reading a hardware register can do something
        let mut outs = Vec::with_capacity(self.ops.len());
        for op in self.ops {
            // One of several registers that are read together, as at the end of a function: when nobody needs it, it can go.
            let restores = &*op.name == "LOAD" && op.into[1].space == Space::Register && self.variable(&op.into[1])?.0 == self.p.is.several;
            always_done.push(works(&op.name) || &*op.name == "LOAD" && !restores || op.out.is_some_and(|o| o.space == Space::Memory));
            outs.push(match op.out { Some(o) if o.is_variable() => Some(self.variable(&o)?.0), _ => None });
        }
        let start_of: HashMap<usize, usize> = blocks.iter().enumerate().map(|(k, b)| (b.0, k)).collect();
        let goes: Vec<Vec<usize>> = blocks.iter().map(|b| self.after(b.1 - 1).iter().filter_map(|n| start_of.get(n).copied()).collect()).collect();
        let always: Vec<Set> = blocks.iter().map(|b| { let mut s = self.leaves(b.1 - 1); s.put(self.p.is.sp); s }).collect();
        let mut live_in = vec![Set::default(); blocks.len()];
        let out_of = |k: usize, live_in: &[Set]| { let mut s = always[k].clone(); for i in &goes[k] { s.add(&live_in[*i]); } s };
        let mut mark = vec![false; self.ops.len()];
        let mut changed = true;
        while changed {
            changed = false;
            for k in (0..blocks.len()).rev() {
                let mut live = out_of(k, &live_in);
                for n in (blocks[k].0..blocks[k].1).rev() {
                    mark[n] = always_done[n] || outs[n].is_some_and(|v| live.has(v));
                    if mark[n] { live.drop(&uses[n].1); live.add(&uses[n].0); }
                }
                if !live.equals(&live_in[k]) { live_in[k] = live; changed = true; }
            }
        }
        let live_out = (0..blocks.len()).map(|k| out_of(k, &live_in)).collect();
        Ok((mark, live_out))
    }

    /// The variables that are read before anything is in them.
    fn asked(&self, blocks: &[(usize, usize)], need: &[bool], live_out: &[Set]) -> Fit<Set> {
        let k = blocks.iter().position(|b| b.0 == self.start).ok_or("it has no beginning")?;
        let mut live = live_out[k].clone();
        for n in (blocks[k].0..blocks[k].1).rev().filter(|n| need[*n]) {
            let (reads, sets) = self.uses(n)?;
            live.drop(&sets);
            live.add(&reads);
        }
        Ok(live)
    }

    // Text
    fn now(&self, v: u32, known: &Values) -> String { known.get(&v).map_or_else(|| self.name(v).into(), E::number) }

    fn list_of(&self, wanted: &Set, known: &Values) -> String {
        format!("[{}]", self.p.is.all.iter().map(|r| if wanted.has(*r) { self.now(*r, known) } else { "0".into() }).collect::<Vec<_>>().join(", "))
    }

    fn write(mut self) -> Fit<String> {
        let (p, cpu, is) = (self.p, self.p.processor, &self.p.is);
        if !p.registers.iter().any(|r| r.2 == is.link) { return Err("the return address of this processor is not in a register".into()) }
        let blocks = self.blocks()?;
        let (need, live_out) = self.needed(&blocks)?;
        let asked = self.asked(&blocks, &need, &live_out)?;
        let number: HashMap<usize, usize> = blocks.iter().enumerate().map(|(k, b)| (b.0, k)).collect();
        let (mut reached, mut todo) = (BTreeSet::new(), vec![number[&self.start]]);
        while let Some(k) = todo.pop() {
            if reached.insert(k) { todo.extend(self.after(blocks[k].1 - 1).iter().map(|n| number[n])); }
        }
        self.number = reached.iter().enumerate().map(|(i, k)| (blocks[*k].0, i)).collect();
        let arms = reached.iter().map(|&k| self.block(blocks[k], &need, &live_out[k])).collect::<Fit<Vec<_>>>()?;
        let mut given: IndexMap<&str, String> = IndexMap::new();
        for (i, a) in self.f.arguments.iter().enumerate() {
            for (j, x) in a.iter().enumerate() {
                given.insert(slot(x), if a.len() == 2 { format!("(param_{}{}) as u32", i + 1, if j > 0 { " >> 32" } else { "" }) } else { format!("param_{}", i + 1) });
            }
        }
        let words: HashSet<&str> = arms.iter().flatten().flat_map(|l| l.split(|c: char| !(c.is_alphanumeric() || c == '_'))).collect();
        let mut used: Vec<(&str, u32, u64)> = p.registers.iter().map(|r| (p.names[r.2 as usize].as_str(), r.2, r.1)).chain(self.helper.iter().enumerate().map(|(i, h)| (h.0.as_str(), (p.names.len() + i) as u32, h.1)))
            .filter(|(n, ..)| words.contains(n) || *n == cpu.sp).collect();
        used.sort_by_key(|(n, ..)| (n.starts_with("t_"), n.len(), *n));
        used.dedup_by_key(|x| x.1);
        let wants = p.wants.get(&self.f.address);
        let mut out = vec![];
        for (name, v, size) in used {
            let at = is.all.iter().position(|r| *r == v);
            let start = if is.arguments.contains(&v) && !given.contains_key(name) && asked.has(v) { format!("m.left_over({})", at.unwrap()) }
                else if v == is.sp { "m.sp".into() } else if v == is.link { "in_lr".into() } else { given.get(name).cloned().unwrap_or("0".into()) };
            let start = match at { Some(i) if start == "0" && size != 8 && wants.is_some_and(|w| w.has(v)) => format!("m.kept[{i}]"), _ => start };
            out.push(format!("    let mut {name}: {} = {start};", if size == 8 { "u64" } else { "u32" }));
        }
        for (place, value) in &given {
            if let Some(n) = place.strip_prefix('s').and_then(|n| n.parse::<u64>().ok()) { out.push(format!("    m.argument({n}, {value});")); }
        }
        if arms.len() == 1 && !arms[0].iter().any(|l| l.contains("continue")) {
            out.extend(arms[0].iter().map(|x| format!("    {x}")));
            return Ok(out.join("\n"));
        }
        out.extend([format!("    let mut at = {};", self.number[&self.start]), "    loop {".into(), "        match at {".into()]);
        for (i, arm) in arms.iter().enumerate() {
            out.push(format!("            {i} => {{"));
            out.extend(arm.iter().map(|x| format!("                {x}")));
            out.push("            }".into());
        }
        out.extend(["            _ => unreachable!(),", "        }", "    }"].map(String::from));
        Ok(out.join("\n"))
    }

    /// Return. `gives` also remembers both registers, for callers that use a result which the pseudo-C knows nothing of.
    fn give(&self, known: &Values, tells: bool) -> String {
        let (is, told) = (&self.p.is, self.tells());
        let mut text = String::new();
        if tells {
            let flags: Vec<String> = is.flags.iter().enumerate().filter(|(_, r)| told.has(**r)).map(|(i, r)| format!("({}) << {}", self.now(*r, known), 3 - i)).collect();
            if !flags.is_empty() { text = format!("m.flags = {}; ", flags.join(" | ")); }
            for (i, r) in is.all.iter().enumerate().filter(|(_, r)| self.mine.has(**r) || told.has(**r)) { text += &format!("m.kept[{i}] = {}; ", self.now(*r, known)); }
        }
        let gives = format!("m.gives({}, {})", self.now(is.result[0], known), self.now(is.result[1], known));
        text + &match self.f.result { 0 => format!("{gives}; return;"), n if n > 4 => format!("return {gives};"), _ => format!("return {gives} as u32;") }
    }

    /// Go on in another function, whose end is also the end of this one.
    fn leave(&self, target: &str, known: &Values) -> Vec<String> {
        let (is, code) = (&self.p.is, self.p.processor.code);
        let mut lines = vec![format!("let r = m.reach(sp, {target}, {}, crate::rom_calls::takes);", self.list_of(&Set::of(&is.all), known))];
        if self.sends { // start-up code: it says where that function goes on, which is another one
            let link = self.now(is.link, known);
            lines.push(format!("if {link} & !{code} != in_lr & !{code} {{ let next = m.real({link}); m.reach(sp, next, [r as u32, (r >> 32) as u32{}], crate::rom_calls::takes); }}", ", 0".repeat(is.all.len() - 2)));
        }
        let result = Values::from([(is.result[0], E::new("r as u32", 4)), (is.result[1], E::new("(r >> 32) as u32", 4))]);
        lines.push(self.give(&result, false));
        lines
    }

    fn go(&self, goal: Goal, known: &Values) -> Vec<String> {
        match goal {
            Goal::Op(n) => vec![format!("at = {}; continue;", self.number[&n])],
            Goal::Away(mut a) => {
                for _ in 0..20 { a = self.p.same.get(&a).copied().unwrap_or(a); }
                match self.p.via.get(&a) {
                    Some(v) => self.computed(&self.now(*v, known), known, &[]),
                    None => self.leave(&format!("0x{a:08x}"), known),
                }
            }
            Goal::Nowhere => vec![self.give(known, true)],
        }
    }

    /// A jump to an address that is calculated: back to the caller, to a place in this function, or to another one.
    fn computed(&self, to: &str, known: &Values, places: &[u64]) -> Vec<String> {
        let code = self.p.processor.code;
        let mut lines = vec![format!("let to = {to};"), format!("if to & !{code} == in_lr & !{code} {{ {} }}", self.give(known, true))];
        let inside: Vec<(u64, Goal)> = places.iter().map(|a| (*a, self.place(*a))).filter(|x| matches!(x.1, Goal::Op(_))).collect();
        if !inside.is_empty() {
            lines.push(format!("match to & !{code} {{"));
            lines.extend(inside.iter().map(|(a, g)| format!("    0x{a:08x} => {{ {} }}", self.go(*g, known)[0])));
            lines.extend(["    _ => {}".into(), "}".into()]);
        }
        lines.extend(self.leave("m.real(to)", known));
        lines
    }

    /// Write these into their variables after all.
    fn settle(&self, out: &mut Vec<String>, known: &mut Values, which: impl Fn(u32, &E) -> bool) {
        known.retain(|k, e| {
            let now = which(*k, e);
            if now { out.push(format!("{} = {};", self.name(*k), e.number())); }
            !now
        });
    }

    /// The Rust of one stretch. `known` has values that are put where they are used: constants, and what is read only once.
    /// At most one of them reads memory, so everything is read in the original's order.
    fn block(&self, (first, end): (usize, usize), need: &[bool], live_out: &Set) -> Fit<Vec<String>> {
        let (mut out, mut known, cpu, is) = (vec![], Values::new(), self.p.processor, &self.p.is);
        let all = Set::of(&is.all);
        let mut uses = vec![];
        for n in (first..end).filter(|n| need[*n]) {
            let mut direct: Vec<u32> = vec![];
            for v in self.ops[n].into.iter().filter(|v| v.is_variable()) { direct.push(self.variable(v)?.0); }
            let (reads, sets) = self.uses(n)?;
            uses.push((n, reads, sets, direct));
        }
        // How often this value is read. 9 stands for: also after this block.
        let often = |name: u32, from: usize| -> usize {
            let mut count = 0;
            for (n, reads, sets, direct) in &uses[from..] {
                let direct = direct.iter().filter(|v| **v == name).count();
                count += direct.max(reads.has(name) as usize) + (direct > 0 && matches!(&*self.ops[*n].name, "CALLIND" | "BRANCHIND" | "CBRANCH") && all.has(name)) as usize;
                if sets.has(name) { return count }
            }
            count + 9 * live_out.has(name) as usize
        };
        fn used_up(known: &mut Values, reads: &Set) { known.retain(|k, e| !reads.has(*k) || e.value.is_some()); }
        for (i, (n, reads, sets, _)) in uses.iter().enumerate() {
            let op = &self.ops[*n];
            let word = op.name.split_once(' ').map_or("", |x| x.1);
            if word == cpu.ignore { continue }
            let (work, load) = (works(&op.name), &*op.name == "LOAD");
            if work || load || op.out.is_some_and(|o| o.space == Space::Memory) || op.into.iter().any(|v| v.space == Space::Memory) { self.settle(&mut out, &mut known, |k, e| e.memory && !reads.has(k)); }
            match &*op.name {
                _ if !work => {
                    let to = op.out.ok_or_else(unusual)?;
                    let mut e = if load { self.memory(&self.read(&op.into[1], &known)?, to.size)? } else { calculate(&op.name, to.size, &op.into.iter().map(|v| self.read(v, &known)).collect::<Fit<Vec<_>>>()?)? };
                    if to.space == Space::Memory {
                        out.push(format!("m.{}{}(0x{:x}u32, {});", if to.size == 1 { "set" } else { "store" }, to.size * 8, to.offset, e.number()));
                    } else {
                        let (name, whole, up) = self.variable(&to)?;
                        if whole != to.size {
                            let mut old = known.get(&name).cloned().unwrap_or_else(|| self.plain(name, whole));
                            old.reads.add(&e.reads);
                            e = E { reads: old.reads.clone(), memory: e.memory || old.memory, ..E::new(format!("{} & !0x{:x} | {} << {up}", old.inner(), most(to.size) << up, e.inner()), whole) };
                        }
                        used_up(&mut known, reads);
                        known.shift_remove(&name);
                        self.settle(&mut out, &mut known, |_, x| x.reads.has(name));
                        let count = often(name, i + 1);
                        if name == is.sp { out.extend([format!("{0} = {1};", cpu.sp, e.number()), format!("m.lowest({});", cpu.sp)]); }
                        else if count == 0 { if e.memory { out.push(format!("{};", e.number())); } }
                        else if e.value.is_some() && count < 9 || count == 1 && e.text.chars().count() < MOST { known.insert(name, e); }
                        else { out.push(format!("{} = {};", self.name(name), e.number())); }
                        continue;
                    }
                }
                "STORE" => {
                    let (a, v) = (self.read(&op.into[1], &known)?, self.read(&op.into[2], &known)?);
                    if !matches!(v.size, 1 | 2 | 4) { return Err(format!("writing {} bytes at once", v.size)) }
                    out.push(format!("m.{}{}({}, {});", if v.size == 1 { "set" } else { "store" }, v.size * 8, a.number(), v.number()));
                }
                "CBRANCH" => {
                    let (goal, on) = (self.goal(op, *n, &op.into[0]), &op.into[1]);
                    let yes = self.read(on, &known)?.condition();
                    if let Goal::Op(_) = goal { out.push(format!("if {yes} {{ {} }}", self.go(goal, &known).join(" "))); }
                    else { // the values must be there in both cases
                        out.push(format!("let yes = {yes};"));
                        let but = if on.is_variable() { Some(self.variable(on)?.0) } else { None };
                        self.settle(&mut out, &mut known, |k, e| e.value.is_none() && Some(k) != but);
                        out.push(format!("if yes {{ {} }}", self.go(goal, &known).join(" ")));
                    }
                }
                "BRANCH" => { out.extend(self.go(self.goal(op, *n, &op.into[0]), &known)); return Ok(out) }
                "BRANCHIND" => {
                    let to = self.read(&op.into[0], &known)?.number();
                    out.extend(self.computed(&to, &known, self.code.jumps.get(&op.at).map_or(&[], |x| x)));
                    return Ok(out);
                }
                "RETURN" => { out.push(self.give(&known, true)); return Ok(out) }
                _ => { // a call
                    self.settle(&mut out, &mut known, |k, e| !reads.has(k) && e.reads.0.iter().zip(&sets.0).any(|(a, b)| a & b != 0));
                    let mut given: Vec<(u32, String)> = vec![];
                    if op.name.starts_with("CALLOTHER") {
                        if word != cpu.system || op.into[1].space != Space::Constant { return Err(format!("{} at 0x{:08x}", if word.is_empty() { "an operation of the processor" } else { word }, op.at)) }
                        let which = Self::system(op);
                        out.push(format!("let r = m.bios({which}, &[{}]);", is.arguments.iter().map(|r| self.now(*r, &known)).collect::<Vec<_>>().join(", ")));
                        let registers = [is.all[0], is.all[1], is.all[3]];
                        let many = match which { 6 | 7 => 3, 8..=10 => 1, _ => 0 };
                        given.extend(registers[..many].iter().enumerate().map(|(j, r)| (*r, format!("r[{j}]"))));
                    } else {
                        let mut left = Set::default();
                        let (to, wanted) = if &*op.name == "CALLIND" { (format!("m.real({})", self.read(&op.into[0], &known)?.number()), all.clone()) } else {
                            let target = self.called(op);
                            let to = match target {
                                Target::At(a) => {
                                    for (j, x) in is.all.iter().enumerate().filter(|(_, x)| self.p.wants.get(&a).is_some_and(|w| w.has(**x))) { out.push(format!("m.kept[{j}] = {};", self.now(*x, &known))); }
                                    if let Some(x) = self.p.leaves.get(&a) { left.add(x); }
                                    left.add(&self.p.tells(a));
                                    format!("0x{a:08x}")
                                }
                                Target::In(v) => format!("m.real({})", self.now(v, &known)),
                            };
                            (to, self.takes(target))
                        };
                        out.push(format!("let r = m.reach(sp, {to}, {}, crate::rom_calls::takes);", self.list_of(&wanted, &known)));
                        given.extend([(is.result[0], "r as u32".into()), (is.result[1], "(r >> 32) as u32".into())]);
                        given.extend(is.flags.iter().enumerate().filter(|(_, x)| often(**x, i + 1) > 0).map(|(j, x)| (*x, format!("m.flags >> {} & 1", 3 - j))));
                        given.extend(is.all.iter().enumerate().filter(|(_, x)| !is.result.contains(x) && left.has(**x)).map(|(j, x)| (*x, format!("m.kept[{j}]"))));
                    }
                    used_up(&mut known, reads);
                    for (k, text) in given {
                        known.shift_remove(&k);
                        self.settle(&mut out, &mut known, |_, x| x.reads.has(k));
                        if often(k, i + 1) > 0 { out.push(format!("{} = {text};", self.name(k))); }
                    }
                }
            }
            used_up(&mut known, reads);
        }
        out.extend(self.go(self.follow(end - 1), &known));
        Ok(out)
    }
}

/// Find the functions whose callers look at the processor's flags after the call, or at registers that no compiler gives anything back in.
/// They must say what is in them: helpers that compare or divide large numbers do.
pub fn answers(program: &mut Program, known: &BTreeMap<u64, Known>) -> Fit<IndexMap<u64, Vec<String>>> {
    let p = &*program;
    let mut odd = Set::of(&p.is.flags);
    odd.add(&Set::of(&p.is.free));
    let starts: HashMap<u64, u32> = p.registers.iter().map(|r| (r.0, r.2)).collect();
    // The registers and flags that a function may change. One that calls or goes on elsewhere may change all of them.
    let changes = |a: u64| -> Set {
        let Some(c) = p.functions.get(&a).filter(|c| !c.ops.is_empty()) else { return odd.clone() };
        if c.ops.iter().any(|op| matches!(&*op.name, "CALL" | "CALLIND" | "BRANCHIND") || matches!(&*op.name, "BRANCH" | "CBRANCH") && op.into[0].space != Space::Constant && !c.steps.contains_key(&op.into[0].offset)) { return odd.clone() }
        Set::of(&c.ops.iter().filter_map(|op| op.out.filter(|o| o.space == Space::Register)).filter_map(|o| starts.get(&o.offset).copied()).collect::<Vec<_>>())
    };
    let mut changed: BTreeSet<u64> = known.keys().copied().collect();
    while !changed.is_empty() {
        let todo = std::mem::take(&mut changed);
        for a in todo {
            if p.functions.get(&a).is_none_or(|c| c.ops.is_empty()) { continue }
            let w = Writer::new(p, &known[&a], known, &|_, _| None, true)?;
            for (n, op) in w.ops.iter().enumerate() { // it goes on in another function, whose end is also its own
                let told = w.tells();
                if !told.is_empty() && matches!(&*op.name, "BRANCH" | "CBRANCH") && let Goal::Away(to) = w.goal(op, n, &op.into[0]) {
                    let mut all = p.tells.borrow_mut();
                    let there = all.entry(to).or_default();
                    if !told.within(there) {
                        there.add(&told);
                        if known.contains_key(&to) { changed.insert(to); }
                    }
                }
            }
            if !w.ops.iter().any(|op| &*op.name == "CALL") { continue }
            let blocks = w.blocks()?;
            let (need, live) = w.needed(&blocks)?;
            for (k, b) in blocks.iter().enumerate() {
                let mut now = live[k].clone();
                for n in (b.0..b.1).rev().filter(|n| need[*n]) {
                    let (reads, sets) = w.uses(n)?;
                    if &*w.ops[n].name == "CALL" && let Target::At(to) = w.called(&w.ops[n]) && let Some(f) = known.get(&to) {
                        let mut all = p.tells.borrow_mut();
                        let told = all.entry(to).or_default();
                        let usual = Set::of(&p.is.result[..((f.result + 3) / 4).clamp(0, 2) as usize]);
                        let new = now.and(&odd).and(&changes(to)).without(&usual).without(told);
                        if !new.is_empty() { told.add(&new); changed.extend([to, a]); }
                    }
                    now.drop(&sets);
                    now.add(&reads);
                }
            }
        }
    }
    p.tells.borrow_mut().retain(|a, x| !x.is_empty() && known.contains_key(a));
    Ok(p.tells.borrow().iter().map(|(a, x)| (*a, p.names_of(x))).collect())
}

/// Argument registers that a function reads although Ghidra gave it no such argument: {address: a bit for each}.
/// It misses them when the function only hands them on, to the console's own functions or through a bridge to ARM code.
pub fn overlooked(p: &Program, known: &BTreeMap<u64, Known>) -> Fit<IndexMap<u64, u32>> {
    let (names, mut asks, mut callers) = (Set::of(&p.is.arguments), Asks::new(), HashMap::<u64, BTreeSet<u64>>::new());
    let mut todo: BTreeSet<u64> = known.keys().copied().filter(|a| p.functions.get(a).is_some_and(|c| !c.ops.is_empty())).collect();
    while !todo.is_empty() {
        let mut again = BTreeSet::new();
        for a in todo {
            let mut w = Writer::new(p, &known[&a], known, &|_, _| None, true)?;
            w.asks = Some(&asks);
            for op in w.ops {
                if &*op.name == "COPY" && let Some(out) = op.out && out.space == Space::Register && op.into[0].space == Space::Register && w.variable(&out)?.0 == p.is.several && w.variable(&op.into[0])?.0 == p.is.sp { w.pushes.insert(op.at); }
                if &*op.name == "CALL" && let Target::At(to) = w.called(op) { callers.entry(to).or_default().insert(a); }
            }
            let blocks = w.blocks()?;
            let (need, live) = w.needed(&blocks)?;
            let now = w.asked(&blocks, &need, &live)?.and(&names);
            if !asks.get(&a).map_or(now.is_empty(), |x| now.within(x)) {
                asks.entry(a).or_default().add(&now);
                again.extend(callers.get(&a).into_iter().flatten());
            }
        }
        todo = again;
    }
    Ok(asks.iter().filter_map(|(a, x)| {
        let have: Vec<&str> = known[a].arguments.iter().flatten().map(|s| slot(s)).collect();
        let bits = p.is.arguments.iter().enumerate().filter(|(i, r)| x.has(**r) && !have.contains(&p.processor.arguments[*i])).fold(0, |b, (i, _)| b | 1 << i);
        (bits != 0).then_some((*a, bits))
    }).collect())
}

/// The body of the Rust function for `f`, as `rom_calls` describes it. `rom(address, bytes)` gives a constant of the ROM, or None.
pub fn lift(program: &Program, f: &Known, known: &BTreeMap<u64, Known>, rom: Rom) -> Fit<String> {
    Writer::new(program, f, known, rom, false)?.write()
}

/// Constants in read-only memory.
pub fn reader(rom: &[u8], base: u64) -> impl Fn(u64, u64) -> Option<u64> + '_ {
    move |address, size| {
        let at = address.checked_sub(base).filter(|_| base == 0x0800_0000)? as usize;
        Some(rom.get(at..at + size as usize)?.iter().rev().fold(0, |v, b| v << 8 | *b as u64))
    }
}
