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

use crate::roms;
#[path = "lift_arm.rs"]
mod arm;

pub use crate::source::Fit;

/// Letters of an expression that is put where it is used, instead of into a variable.
const MOST: usize = 160;
/// Arguments of each function of the console's own, as in record.c.
const BIOS_TAKES: [usize; 33] = [0, 1, 0, 0, 2, 0, 2, 2, 1, 1, 2, 3, 3, 0, 3, 4, 3, 2, 2, 2, 2, 2, 2, 2, 2, 1, 0, 0, 0, 0, 0, 3, 3];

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

/// The number that the GBA's BIOS has for a function of the DS's: those that calculate give something back. record.c has the same list. 32: the checksum, which only the DS has.
fn on_gba(ds: usize) -> usize { match ds { 3 => 1, 6 => 2, 9 => 6, 13 => 8, 14 => 32, 7 | 8 => 0, n => n } }

/// An instruction for the caches, or one that waits until everything is written. A port has nothing to do there.
fn only_caches(text: &str) -> bool { text.starts_with("mcr") && text.split(',').nth(3).is_some_and(|x| x.trim() == "cr7") }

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

#[derive(Clone)]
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
    /// The main processor of a DS: the program is in RAM, and the BIOS has other numbers.
    pub nds: bool,
    pub(crate) arm7_modes: HashMap<u64, bool>,
    processor: &'static Processor,
    big: bool,
    /// (offset, bytes, name)
    registers: Vec<(u64, u64, u32)>,
    names: Vec<String>,
    /// By address. What is in an overlay of a DS has a number instead (`roms::overlay_number`), here and in all that follows; numbers in the code stay as they are.
    pub functions: IndexMap<u64, Code>,
    /// Empty when there are none.
    pub overlays: Overlays,
    pub shared_ends: Vec<(u64, u64)>,
    pub transfer_ends: BTreeMap<u64, u64>,
    /// A function that only goes on to another one -> that one.
    pub same: HashMap<u64, u64>,
    /// Those of them that are in the RAM of a GBA, right in front of their function.
    bridges: Vec<(u64, u64)>,
    /// The memory of a GBA with the code that it had in it, by where it starts.
    ram: Vec<(u64, Vec<u8>)>,
    arm_entries: HashSet<u64>,
    /// A function that only jumps to the address in a register -> that register.
    via: HashMap<u64, u32>,
    /// Functions that answer with the processor's flags or other registers that are free after a call: `answers`.
    pub tells: RefCell<IndexMap<u64, Set>>,
    /// Functions written by hand that take something in registers that no compiler uses for it: which.
    pub wants: HashMap<u64, Set>,
    /// And those that give something in them.
    pub leaves: HashMap<u64, Set>,
    /// Functions that never write the register of the second half of a result.
    steady: HashSet<u64>,
    /// By function: the jumps that throw a part of the stack away and go on in the middle of another function, and where those others are entered.
    leaps: HashMap<u64, BTreeSet<u64>>,
    landings: HashMap<u64, BTreeSet<u64>>,
    /// The same names as numbers.
    is: Ids,
}

/// An overlay of a DS: from where to where it is, and which others it calls. Those must be there at the same time.
#[derive(Clone, Debug, Default)]
pub struct Overlay { pub from: u64, pub to: u64, pub beside: Vec<u32> }
pub type Overlays = BTreeMap<u32, Overlay>;

/// The file next to pcode.tsv that says where the overlays are: number, start and end. Without it there are none.
pub const OVERLAYS: &str = "overlays.tsv";

pub fn overlays(folder: &Path) -> Overlays {
    let text = std::fs::read_to_string(folder.join(OVERLAYS)).unwrap_or_default();
    text.lines().filter_map(|row| {
        let [n, from, to] = row.split('\t').collect::<Vec<_>>()[..] else { return None };
        Some((n.parse().ok()?, Overlay { from: u64::from_str_radix(from, 16).ok()?, to: u64::from_str_radix(to, 16).ok()?, beside: vec![] }))
    }).collect()
}

/// An address as Ghidra writes it. None: it is in an overlay that is not known.
pub fn spot(text: &str, overlays: &Overlays) -> Fit<Option<u64>> {
    if !text.contains("::") { return number(text).map(Some) }
    Ok(roms::overlay_address(text).filter(|x| overlays.contains_key(&x.0)).and_then(|(n, at)| roms::overlay_number(n, at)))
}

/// What the code of `by` means by this address: with an overlay that is there, its number.
fn seen(overlays: &Overlays, by: u64, at: u64) -> u64 {
    let Some((n, own)) = roms::overlay_of(by).and_then(|n| Some((n, overlays.get(&n)?))) else { return at };
    std::iter::once(n).chain(own.beside.iter().copied()).find(|n| (overlays[n].from..overlays[n].to).contains(&at)).and_then(|n| roms::overlay_number(n, at)).unwrap_or(at)
}

/// Finds the overlays that each one calls. When more than one has a function at such an address, the one that fits most of the calls is taken.
fn meet(overlays: &mut Overlays, functions: &IndexMap<u64, Code>) {
    const MOST: usize = 10; // the recorder has room for 16 parts, with those of the program
    let mut outside: BTreeMap<u32, BTreeSet<u64>> = BTreeMap::new();
    for (a, c) in functions {
        let Some(n) = roms::overlay_of(*a) else { continue };
        let own = &overlays[&n];
        outside.entry(n).or_default().extend(c.ops.iter().filter_map(target).filter(|to| !(own.from..own.to).contains(to) && !functions.contains_key(to)));
    }
    for (n, calls) in outside {
        let apart = |a: &Overlay, b: &Overlay| a.to <= b.from || b.to <= a.from;
        let mut fit: Vec<(usize, u32)> = overlays.iter().filter(|(k, x)| **k != n && apart(x, &overlays[&n]))
            .map(|(k, _)| (calls.iter().filter(|to| roms::overlay_number(*k, **to).is_some_and(|x| functions.contains_key(&x))).count(), *k)).filter(|x| x.0 > 0).collect();
        fit.sort_by_key(|x| (std::cmp::Reverse(x.0), x.1));
        let mut chosen: Vec<u32> = vec![];
        for (_, k) in fit {
            if chosen.len() < MOST && chosen.iter().all(|c| apart(&overlays[c], &overlays[&k])) { chosen.push(k); }
        }
        overlays.get_mut(&n).unwrap().beside = chosen;
    }
}

/// The address that this operation calls or jumps to.
fn target(op: &Op) -> Option<u64> {
    op.into.first().filter(|v| v.space == Space::Memory && matches!(&*op.name, "CALL" | "BRANCH" | "CBRANCH")).map(|v| v.offset)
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

    fn seen(&self, by: u64, at: u64) -> u64 { seen(&self.overlays, by, at) }

    /// Where something is when the program runs.
    fn place(&self, a: u64) -> u64 { if self.overlays.is_empty() { a } else { roms::overlay_place(a) } }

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
    let (mut nds, mut apart, mut rows, mut overlays) = (false, false, vec![], overlays(folder));
    let (mut big, mut kind, mut said, mut prev_said, mut at, mut prev_at, mut now) = (false, "", "", "", 0, 0, usize::MAX);
    let short = || "a line of pcode.tsv is too short".to_string();
    for line in text.lines() {
        let mut x = line.split('\t');
        let what = x.next().unwrap();
        let mut take = || x.next().ok_or_else(short);
        match what {
            "P" | "I" | "J" if apart => {} // in an overlay that is not known
            "P" => {
                let (name, out) = (take()?, place(take()?)?);
                let into = x.map(|v| place(v)?.ok_or_else(short)).collect::<Fit<Vec<_>>>()?;
                let name = words.entry(name).or_insert_with(|| name.into()).clone();
                let code = functions.get_index_mut(now).ok_or_else(short)?.1;
                if name.starts_with("CALLOTHER") && only_caches(said) { continue }
                let ip_call = prev_at + 2 == at && matches!(prev_said, "mov r12,pc" | "mov ip,pc") && said.starts_with("bx ") && !said.ends_with("lr") && !said.ends_with("pc");
                let jump = &*name == "BRANCH" || (&*name == "BRANCHIND" && (said == "bl lr" || ip_call));
                let mode = &*name == "INT_LEFT" && reads_mode(said) && out.is_some_and(|o| o.space == Space::Register);
                code.ops.push(Op { at, name, out, into });
                if jump { jumps.push((now, code.ops.len() - 1, said)); }
                if mode { // Ghidra leaves out the mode, and games run in System mode
                    code.ops.push(Op { at, name: words.entry("INT_OR").or_insert_with(|| "INT_OR".into()).clone(), out, into: vec![out.unwrap(), Place { space: Space::Constant, offset: 0x1F, size: 4 }] });
                }
            }
            "I" => {
                prev_at = at;
                prev_said = said;
                at = spot(take()?, &overlays)?.ok_or_else(short)?;
                let after = take()?;
                let after = if after == "-" { None } else { spot(after, &overlays)? };
                said = take()?;
                let code = functions.get_index_mut(now).ok_or_else(short)?.1;
                code.steps.insert(at, Step { first: code.ops.len(), after });
                if said.starts_with("add pc,pc,") { rows.push((now, at)) }
            }
            "J" => {
                let to = x.map(|a| spot(a, &overlays)).collect::<Fit<Vec<_>>>()?.into_iter().flatten().collect();
                functions.get_index_mut(now).ok_or_else(short)?.1.jumps.insert(at, to);
            }
            "F" => {
                let a = spot(take()?, &overlays)?;
                apart = a.is_none();
                if let Some(a) = a { now = functions.insert_full(a, Code::default()).0 }
            }
            "R" => registers.push((number(take()?)?, take()?.parse::<u64>().map_err(|e| e.to_string())?, take()?.to_lowercase())),
            "T" => if let (Some(a), Some(to)) = (spot(take()?, &overlays)?, spot(take()?, &overlays)?) && (roms::overlay_of(to).is_none() || roms::overlay_of(a).is_some()) { same.insert(a, to); }, // the main program cannot know which overlay is there
            "V" => if let Some(a) = spot(take()?, &overlays)? { via.insert(a, number(take()?)?); },
            "E" => { big = take()? == "big"; let all = take()?; kind = slot(all); nds = all.ends_with(":v5t"); }
            _ => {}
        }
    }
    let Some(cpu) = processor(kind) else { return Err(format!("the writer does not know yet how programs for the processor {kind} pass arguments: add it to PROCESSORS in lift.rs")) };
    if !overlays.is_empty() {
        meet(&mut overlays, &functions);
        for (a, c) in functions.iter_mut().filter(|x| roms::overlay_of(*x.0).is_some()) {
            for op in &mut c.ops { if let Some(to) = target(op) { op.into[0].offset = seen(&overlays, *a, to); } }
        }
    }
    // A jump into a long row of steps, as Nintendo's division does. Ghidra only finds a few of the places where it can arrive.
    for (f, at) in rows {
        let code = &mut functions[f];
        let to: Vec<u64> = (at + 8..).step_by(4).take_while(|a| code.steps.contains_key(a)).collect();
        if !to.is_empty() { code.jumps.insert(at, to); }
    }
    // Does it set nothing but the register that it jumps through? `mov r1,#17` in between is an argument that a call of the other end would not have.
    let named: HashSet<u64> = registers.iter().filter(|r| cpu.all.contains(&r.2.as_str())).map(|r| r.0).collect();
    let only_jumps = |c: &Code| {
        let through: HashSet<u64> = c.ops.iter().filter(|o| c.jumps.contains_key(&o.at)).flat_map(|o| &o.into).filter(|v| v.space == Space::Register).map(|v| v.offset).collect();
        c.ops.iter().filter(|o| !c.jumps.contains_key(&o.at)).filter_map(|o| o.out).all(|v| v.space != Space::Register || !named.contains(&v.offset) || through.contains(&v.offset))
    };
    for (a, c) in &functions { // a bridge to code of another kind, such as `bx pc`: calls go to its other end
        let mut to = c.jumps.values().flatten();
        if let (Some(to), None) = (to.next(), to.next())
            && (functions.contains_key(to) || same.contains_key(to)) // else nobody can call the other end, and the bridge is the function
            && !c.steps.contains_key(to) && c.steps.len() <= 3 && only_jumps(c) && !c.ops.iter().any(|o| matches!(&*o.name, "LOAD" | "STORE" | "CALL" | "CALLIND" | "CBRANCH" | "RETURN")) {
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
        // Thumb's second BL half can call an address already in LR. The link
        // points two bytes ahead even when Ghidra reports a computed jump.
        if &*op.name == "BRANCHIND" {
            let at = op.at;
            let code = &mut functions[f];
            if code.steps.contains_key(&(at + 2)) {
                code.ops[n].name = "CALLIND".into();
                code.steps.get_mut(&at).unwrap().after = Some(at + 2);
            }
            continue;
        }
        let (at, to) = (op.at, op.into.first().ok_or_else(short)?.offset);
        if text.starts_with(cpu.call) && (functions.contains_key(&to) || !functions[f].steps.contains_key(&to)) {
            let code = &mut functions[f];
            code.ops[n].name = "CALL".into();
            if code.steps[&at].after.is_none() && let Some(after) = code.steps.keys().copied().filter(|a| *a > at).min() && after - at <= 4 {
                code.steps.get_mut(&at).unwrap().after = Some(after);
            }
        }
    }
    let link_offset = registers.iter().find(|r| r.2 == is.link).map(|r| r.0);
    let shared_ends = join_shared_ends(&mut functions, link_offset);
    if let Some(link) = link_offset { functions.values_mut().for_each(|c| calls_inside(c, link)); }
    let via = via.into_iter().map(|(a, o)| Ok((a, *starts.get(&o).ok_or_else(|| format!("no register at 0x{o:x}"))?))).collect::<Fit<_>>()?;
    let (mut wants, mut leaves, kept) = (HashMap::new(), HashMap::new(), Set::of(&is.kept));
    let named = |v: &Place| (v.space == Space::Register).then(|| starts.get(&v.offset).copied()).flatten().filter(|x| kept.has(*x));
    let mut before_call = true;
    for (a, c) in &functions {
        let (mut written, mut maybe, mut saved, mut used) = (Set::default(), Set::default(), Set::default(), Set::default());
        before_call = true;
        let mut perhaps = None; // an instruction that only works under a condition (`ldreq r6,[r1]`): what it writes may still be the caller's
        let start_op = c.steps.get(a).map_or(0, |s| s.first);
        let order: Vec<usize> = (start_op..c.ops.len()).chain(0..start_op).collect();
        for (pos, idx) in order.iter().copied().enumerate() {
            let op = &c.ops[idx];
            if matches!(&*op.name, "CALL" | "CALLIND") { before_call = false; }
            if &*op.name == "CBRANCH" { perhaps = Some(op.at); }
            for (i, v) in op.into.iter().enumerate() {
                if let Some(x) = named(v).filter(|x| !written.has(*x)) {
                    // A move into an argument/scratch register is a real read of an incoming kept
                    // register unless it is only copied out to be pushed onto the stack.
                    let dest_arg = op.out.as_ref().is_some_and(|o| o.space == Space::Register &&
                        starts.get(&o.offset).is_some_and(|r| is.arguments.contains(r)));
                    let used_after_copy = dest_arg && op.out.as_ref().is_some_and(|o| {
                        let d = o.offset;
                        order[pos + 1..].iter().take(6).any(|&lidx| {
                            let later = &c.ops[lidx];
                            later.into.iter().enumerate().any(|(li, lv)| lv.space == Space::Register && lv.offset == d && !(&*later.name == "STORE" && li == 2))
                        })
                    });
                    let argument = dest_arg && (before_call || used_after_copy);
                    if &*op.name == "COPY" && !argument || &*op.name == "STORE" && i == 2 { saved.put(x) } else { used.put(x) }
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
    let _ = before_call;
    // Propagate kept-register requirements from callees back to callers that do not write them first.
    let mut changed = true;
    while changed {
        changed = false;
        for (a, c) in &functions {
            let mut always_written = Set::default();
            let mut straight = true;
            let mut extra = Set::default();
            let start_op = c.steps.get(a).map_or(0, |s| s.first);
            for &idx in &(start_op..c.ops.len()).chain(0..start_op).collect::<Vec<_>>() {
                let op = &c.ops[idx];
                if &*op.name == "CALL" && let Some(target) = op.into.first().filter(|v| matches!(v.space, Space::Memory | Space::Constant)).map(|v| v.offset) {
                    if let Some(cw) = wants.get(&target) {
                        extra.add(&cw.clone().without(&always_written));
                    }
                }
                if matches!(&*op.name, "CBRANCH" | "BRANCH" | "BRANCHIND") {
                    straight = false;
                }
                if straight && let Some(x) = op.out.as_ref().and_then(named) {
                    always_written.put(x);
                }
            }
            if !extra.is_empty() {
                let entry = wants.entry(*a).or_default();
                if !extra.within(entry) {
                    entry.add(&extra);
                    changed = true;
                }
            }
        }
    }
    let steady = steady(&functions, &same, &via, &registers, is.result[1], cpu.system);
    let (leaps, landings) = leaps(&functions, registers.iter().find(|r| r.2 == is.sp).map(|r| r.0));
    let mut bridges: Vec<(u64, u64)> = same.iter().filter(|(a, b)| matches!(if overlays.is_empty() { **a } else { roms::overlay_place(**a) } >> 24, 2 | 3) && **b == **a + 4).map(|(a, b)| (*a, *b)).collect();
    bridges.sort();
    Ok(Program { nds, arm7_modes: HashMap::new(), processor: cpu, big, registers, names, functions, overlays, shared_ends, transfer_ends: BTreeMap::new(), same, bridges, ram: vec![], arm_entries: HashSet::new(), via, tells: RefCell::default(), wants, leaves, steady, leaps, landings, is })
}

/// Hand-written code that takes back a stack pointer from memory (`ldr sp,[r11,#12]`) and goes on in the middle of the function that kept it there.
/// Start-up code sets the stack pointer to a constant, and goes to the beginning of a function: that is another thing.
/// Gives the instructions that do it, and by function where others come in like that.
fn leaps(functions: &IndexMap<u64, Code>, sp: Option<u64>) -> (HashMap<u64, BTreeSet<u64>>, HashMap<u64, BTreeSet<u64>>) {
    let (mut from, mut into) = (HashMap::<u64, BTreeSet<u64>>::new(), HashMap::<u64, BTreeSet<u64>>::new());
    let Some(sp) = sp else { return (from, into) };
    let is_sp = |v: &Place| v.space == Space::Register && v.offset == sp;
    let at = |c: &Code, a: u64| c.steps.get(&a).map_or(&[][..], |s| { let ops = &c.ops[s.first..]; &ops[..ops.iter().take_while(|o| o.at == a).count()] }).to_vec();
    let mut open = false; // the place comes from memory too
    for (a, c) in functions {
        let takes = c.ops.iter().filter(|op| &*op.name == "LOAD" && op.out.as_ref().is_some_and(is_sp) && op.into[1].space != Space::Constant
            && !c.ops.iter().any(|x| x.at == op.at && x.into.iter().any(is_sp)));
        for take in takes {
            // The jump that follows, without another way in between.
            let mut now = take.at;
            let jump = (0..16).find_map(|_| {
                now = c.steps.get(&now)?.after?;
                at(c, now).into_iter().find(|op| matches!(&*op.name, "BRANCH" | "CBRANCH" | "BRANCHIND" | "CALL" | "CALLIND" | "RETURN"))
            });
            let Some(jump) = jump else { continue };
            let to: Vec<u64> = match &*jump.name {
                "BRANCH" if jump.into[0].space != Space::Constant => vec![jump.into[0].offset],
                "BRANCHIND" => c.jumps.get(&jump.at).cloned().unwrap_or_default(),
                _ => continue,
            };
            let middle = |to: u64| !c.steps.contains_key(&to) && !functions.contains_key(&to) && functions.values().any(|x| x.steps.contains_key(&to));
            if !to.iter().all(|to| middle(*to)) { continue }
            open |= to.is_empty();
            from.entry(*a).or_default().insert(jump.at);
            for to in to { for (b, _) in functions.iter().filter(|x| x.1.steps.contains_key(&to)) { into.entry(*b).or_default().insert(to); } }
        }
    }
    if open { // whoever keeps the stack pointer in memory also keeps the place: `adr r3,here; str r3,[r11,#24]; str sp,[r11,#20]`
        for (a, c) in functions {
            let keeps = c.ops.iter().any(|op| &*op.name == "STORE" && op.into.get(2).is_some_and(is_sp) && !c.ops.iter().any(|x| x.at == op.at && x.into[..x.into.len().min(2)].iter().any(is_sp)));
            if !keeps { continue }
            let own = c.ops.iter().filter(|op| &*op.name == "COPY" && op.into[0].space == Space::Constant && op.out.as_ref().is_some_and(|o| o.space == Space::Register && o.size == 4)).map(|op| op.into[0].offset);
            into.entry(*a).or_default().extend(own.filter(|x| x != a && c.steps.contains_key(x)));
        }
        into.retain(|_, x| !x.is_empty());
    }
    (from, into)
}

impl Program {
    /// Functions that never write r1: whoever calls them still has its own number there.
    pub fn steady(&self) -> impl Iterator<Item = &u64> { self.steady.iter() }

    /// Both sides of the jumps that throw a part of the stack away.
    pub fn jumpers(&self) -> BTreeSet<u64> { self.leaps.keys().chain(self.landings.keys()).copied().collect() }

    /// Where functions go on in a `bx rN` that belongs to another one: function, the instruction before it, the `bx`.
    pub fn passes(&self) -> Vec<(u64, u64, u64)> {
        let mut found = BTreeSet::new();
        for (f, c) in &self.functions {
            found.extend(c.steps.iter().filter_map(|(at, s)| Some((*f, *at, s.after.filter(|a| self.via.contains_key(a) && !c.steps.contains_key(a))?))));
            found.extend(c.ops.iter().filter(|op| &*op.name == "BRANCH" && op.into[0].space == Space::Memory && self.via.contains_key(&op.into[0].offset)).map(|op| (*f, op.at, op.into[0].offset)));
        }
        found.into_iter().collect()
    }

    /// The functions that call one of these.
    pub fn callers(&self, of: &HashSet<u64>) -> HashSet<u64> {
        let hit = |mut a: u64| { for _ in 0..20 { a = self.same.get(&a).copied().unwrap_or(a); } of.contains(&a) };
        self.functions.iter().filter(|(_, c)| c.ops.iter().any(|op| matches!(&*op.name, "CALL" | "BRANCH") && op.into[0].space == Space::Memory && hit(op.into[0].offset))).map(|x| *x.0).collect()
    }
}

/// Functions that never write the register of the second half of a result, and call nothing that does. Hand-written callers count on it.
/// No compiler does, so for these the caller simply still has its own number there.
fn steady(functions: &IndexMap<u64, Code>, same: &HashMap<u64, u64>, via: &HashMap<u64, u32>, registers: &[(u64, u64, u32)], second: u32, system: &str) -> HashSet<u64> {
    let writes = |o: &Place| o.space == Space::Register && registers.iter().any(|r| r.2 == second && o.offset < r.0 + r.1 && r.0 < o.offset + o.size as u64);
    // What each one goes on to, or nothing when it cannot be known.
    let mut goes: HashMap<u64, Vec<u64>> = functions.iter().filter(|(_, c)| !c.ops.is_empty()).filter_map(|(a, c)| {
        let mut to = vec![];
        for op in &c.ops {
            if op.out.as_ref().is_some_and(writes) { return None }
            match &*op.name {
                "CALLIND" | "BRANCHIND" => return None,
                name if name.strip_prefix("CALLOTHER ") == Some(system) => return None,
                "CALL" | "BRANCH" | "CBRANCH" if op.into[0].space != Space::Constant && (&*op.name == "CALL" || !c.steps.contains_key(&op.into[0].offset)) => {
                    let mut at = op.into[0].offset;
                    for _ in 0..20 { at = same.get(&at).copied().unwrap_or(at); }
                    if via.contains_key(&at) { return None }
                    to.push(at);
                }
                _ => {}
            }
        }
        // It can also run on into the next function.
        to.extend(c.steps.values().filter_map(|s| s.after).filter(|a| !c.steps.contains_key(a)));
        Some((*a, to))
    }).collect();
    loop {
        let out: Vec<u64> = goes.iter().filter(|(_, to)| to.iter().any(|a| !goes.contains_key(a))).map(|(a, _)| *a).collect();
        if out.is_empty() { return goes.into_keys().collect() }
        for a in out { goes.remove(&a); }
    }
}

/// Hand-written code can call a part of itself: `bl` to a place inside the function, whose end is a `bx lr` that the function may use for itself too.
/// Then an end is no end by itself: it goes to where the register says, back to the caller or behind one of those calls.
fn calls_inside(code: &mut Code, link: u64) {
    // `bl` to a `bx r3` of its own is a call through a pointer.
    for n in 0..code.ops.len() {
        let op = &code.ops[n];
        if &*op.name != "BRANCH" || op.into[0].space != Space::Memory { continue }
        let (at, Some(there)) = (op.at, code.steps.get(&op.into[0].offset)) else { continue };
        let Some(after) = code.ops.iter().find(|x| x.at == at && matches!(&*x.name, "COPY" | "INT_OR") && x.out.is_some_and(|o| o.space == Space::Register && o.offset == link) && x.into[0].space == Space::Constant).map(|x| x.into[0].offset & !1) else { continue };
        let jump: Vec<&Op> = code.ops[there.first..].iter().take_while(|x| x.at == op.into[0].offset).collect();
        let Some(register) = jump.first().filter(|x| &*x.name == "INT_AND" && x.into[0].space == Space::Register && x.into[0].offset != link && x.into[0].size == 4).map(|x| x.into[0]) else { continue };
        if !jump.last().is_some_and(|x| &*x.name == "BRANCHIND") || jump.iter().any(|x| matches!(&*x.name, "LOAD" | "STORE" | "INT_ADD")) || !code.steps.contains_key(&after) { continue }
        code.ops[n].name = "CALLIND".into();
        code.ops[n].into = vec![register];
        code.steps.get_mut(&at).unwrap().after = Some(after);
    }
    let back: BTreeSet<u64> = code.ops.iter().enumerate().filter(|(n, op)| {
        op.out.is_some_and(|o| o.space == Space::Register && o.offset == link) && matches!(&*op.name, "COPY" | "INT_OR") && op.into[0].space == Space::Constant
            && code.ops[n + 1..].iter().take_while(|x| x.at == op.at).any(|x| &*x.name == "BRANCH" && x.into[0].space == Space::Memory && code.steps.contains_key(&x.into[0].offset))
    }).map(|(_, op)| op.into[0].offset & !1).filter(|a| code.steps.contains_key(a)).collect();
    if back.is_empty() { return }
    // Ends that use the register itself: a long function also jumps far with `bl`, but takes its way back from the stack.
    // The others only count when what a `bl` leads to puts the register on the stack first, as every function does that calls others.
    let calls = code.ops.iter().any(|op| &*op.name == "BRANCH" && op.into[0].space == Space::Memory && back.contains(&(op.at + 4)) && keeps_link(code, op.into[0].offset, link));
    let ends: BTreeSet<u64> = code.ops.iter().filter(|op| &*op.name == "RETURN").map(|op| op.at).collect();
    // What a `bl` leads to can also keep its way back in another register: `mov r12,lr` at the start and `bx r12` at the end.
    let mut ways = vec![link];
    for op in code.ops.iter().filter(|op| &*op.name == "BRANCH" && op.into[0].space == Space::Memory && back.contains(&(op.at + 4))) {
        let Some(step) = code.steps.get(&op.into[0].offset) else { continue };
        let first = code.ops[step.first..].iter().take_while(|x| x.at == op.into[0].offset);
        ways.extend(first.filter(|x| &*x.name == "COPY" && x.into[0].space == Space::Register && x.into[0].offset == link).filter_map(|x| x.out).filter(|o| o.space == Space::Register).map(|o| o.offset));
    }
    let ends: BTreeSet<u64> = code.ops.iter().filter(|op| ends.contains(&op.at) && (calls || op.into.iter().any(|v| v.space == Space::Register && ways.contains(&v.offset)))).map(|op| op.at).collect();
    for op in code.ops.iter_mut().filter(|op| &*op.name == "RETURN" && ends.contains(&op.at)) {
        op.name = "BRANCHIND".into();
        let to = code.jumps.entry(op.at).or_default();
        to.extend(back.iter().filter(|a| !to.contains(a)).copied().collect::<Vec<_>>());
    }
}

/// Whether the code from here on soon puts the return address on the stack, before anything else is in that register.
fn keeps_link(code: &Code, mut at: u64, link: u64) -> bool {
    for _ in 0..8 {
        let Some(step) = code.steps.get(&at) else { return false };
        let mut next = step.after;
        for op in code.ops[step.first..].iter().take_while(|x| x.at == at) {
            if &*op.name == "STORE" && op.into.get(2).is_some_and(|v| v.space == Space::Register && v.offset == link) { return true }
            if op.out.is_some_and(|o| o.space == Space::Register && o.offset == link) || matches!(&*op.name, "RETURN" | "BRANCHIND" | "CBRANCH") { return false }
            if &*op.name == "BRANCH" { next = Some(op.into[0].offset) }
        }
        let Some(after) = next else { return false };
        at = after;
    }
    false
}

/// Ghidra can give part of a function its own entry even when execution
/// falls straight into it. Keep both entries and share their common return.
fn join_shared_ends(functions: &mut IndexMap<u64, Code>, link_offset: Option<u64>) -> Vec<(u64, u64)> {
    let mut joined = Vec::new();
    for i in 0..functions.len() {
        let address = *functions.get_index(i).unwrap().0;
        loop {
            let code = &functions[i];
            let next = code.steps.values().filter_map(|s| s.after).filter(|a| !code.steps.contains_key(a))
                .filter(|a| functions.get(a).is_some_and(|tail| {
                    if !tail.steps.contains_key(a) || tail.ops.is_empty() { return false; }
                    let shares_return = tail.ops.iter().any(|op| &*op.name == "RETURN" && code.steps.contains_key(&op.at));
                    let saves_link = link_offset.is_some_and(|lr| tail.ops.iter().any(|op| op.at == *a && &*op.name == "STORE" && op.into.get(2).is_some_and(|v| v.space == Space::Register && v.offset == lr)));
                    let tail_has_own_end = !saves_link && tail.ops.iter().any(|op| matches!(&*op.name, "RETURN" | "BRANCH" | "BRANCHIND"));
                    shares_return || tail_has_own_end
                }))
                .min();
            let Some(entry) = next else { break };
            let tail = &functions[&entry];
            let mut missing: Vec<_> = tail.steps.iter().filter(|(a, _)| !code.steps.contains_key(*a)).collect();
            missing.sort_unstable_by_key(|(at, _)| **at);
            let mut extra = Code::default();
            for (&at, step) in missing {
                extra.steps.insert(at, Step { first: code.ops.len() + extra.ops.len(), after: step.after });
                extra.ops.extend(tail.ops[step.first..].iter().take_while(|o| o.at == at).cloned());
                if let Some(targets) = tail.jumps.get(&at) { extra.jumps.insert(at, targets.clone()); }
            }
            let code = &mut functions[i];
            code.steps.extend(extra.steps);
            code.ops.extend(extra.ops);
            code.jumps.extend(extra.jumps);
            joined.push((address, entry));
        }
    }
    joined
}

impl Program {
    pub fn recover_ram(&mut self, snapshot: &str) {
        self.arm_entries.clear();
        self.ram.clear();
        if snapshot.is_empty() { return }
        for (region, base) in [("ewram", 0x02000000), ("iwram", 0x03000000)] {
            let Ok(bytes) = std::fs::read(format!("{snapshot}.{region}.bin")) else { continue };
            arm::recover(self, base, &bytes);
            for &(at, _) in &self.bridges {
                if at >> 24 != base >> 24 { continue }
                let offset = (at - base) as usize;
                if bytes.get(offset..offset + 4) == Some(&0x02004778u32.to_le_bytes()) {
                    self.arm_entries.insert(at);
                }
            }
            if !self.nds { self.ram.push((base, bytes)); }
        }
    }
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
    // Extra arguments used by this function's callees can change in intervening calls.
    forward: Set,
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
        // Some operations read only the lower part of a longer helper: `smulbb` multiplies in 8 bytes and keeps 4.
        if !p.big {
            let set: HashSet<(u64, u64)> = code.ops.iter().filter_map(|op| op.out).filter(|v| v.space == Space::Unique).map(|v| (v.offset, v.size)).collect();
            let parts: Vec<(u64, u64)> = helpers.keys().filter(|x| !set.contains(*x)).copied().collect();
            for (at, size) in parts {
                if let Some(whole) = set.iter().filter(|x| x.0 == at && x.1 > size).map(|x| x.1).min() { helpers.insert((at, size), helpers[&(at, whole)]); }
            }
        }
        let mut w = Writer { p, f, known, rom, strict, code, ops: &code.ops, helpers, helper, start: 0, told: p.tells.borrow().contains_key(&f.address), pushes: HashSet::new(), asks: None,
            forward: Set::default(), mine: p.leaves.get(&f.address).cloned().unwrap_or_default(), sends: false, number: HashMap::new() };
        for op in w.ops.iter().filter(|op| &*op.name == "CALL") {
            if let Target::At(a) = w.called(op) && let Some(extra) = p.wants.get(&a) {
                w.forward.add(extra);
            }
        }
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
        if v.space == Space::Unique {
            let name = self.helpers[&(v.offset, v.size)];
            return Ok((name, self.helper[name as usize - self.p.names.len()].1, 0));
        }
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
            Space::Memory => return self.memory(&constant(v.offset as u128, 4), v.size, true),
            _ => {}
        }
        let (name, whole, up) = self.variable(v)?;
        let e = known.get(&name).cloned().unwrap_or_else(|| self.plain(name, whole));
        if whole == v.size { Ok(e) } else { calculate("SUBPIECE", v.size, &[e, constant((up / 8) as u128, 4)]) }
    }

    /// `own`: the instruction itself says where, so it loads a constant that belongs to it. On the DS all else in the program can change.
    fn memory(&self, a: &E, size: u64, own: bool) -> Fit<E> {
        if !matches!(size, 1 | 2 | 4) { return Err(format!("reading {size} bytes at once")) }
        if (own || !self.p.nds) && let Some(at) = a.value && at % size == 0 && let Some(v) = (self.rom)(self.p.seen(self.f.address, at), size) { return Ok(constant(v as u128, size)) }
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
                for a in self.local_jump_targets() { if let Goal::Op(to) = self.place(a) { starts.insert(to); } }
            }
        }
        for a in self.landings() { if let Goal::Op(to) = self.place(a) { starts.insert(to); } }
        let cuts: Vec<usize> = starts.into_iter().filter(|s| *s < self.ops.len()).collect();
        Ok(cuts.iter().enumerate().map(|(i, a)| (*a, cuts.get(i + 1).copied().unwrap_or(self.ops.len()))).collect())
    }

    /// Where others go on in this function after they threw a part of the stack away.
    fn landings(&self) -> Vec<u64> { self.p.landings.get(&self.f.address).into_iter().flatten().copied().collect() }

    /// This jump goes to such a place in another function.
    fn is_leap(&self, op: &Op) -> bool { self.p.leaps.get(&self.f.address).is_some_and(|x| x.contains(&op.at)) }

    fn leap(&self, to: &str, known: &Values) -> Vec<String> {
        let sets = |r: u32| self.ops.iter().filter_map(|op| op.out.as_ref()).any(|o| o.space == Space::Register && self.variable(o).is_ok_and(|v| v.0 == r));
        let set: u32 = self.p.is.all.iter().enumerate().map(|(i, r)| (sets(*r) as u32) << i).sum();
        vec![format!("m.leap(sp, {to}, 0x{set:x}, {});", self.list_of(&Set::of(&self.p.is.all), known))]
    }

    /// Where a pointer leads. In RAM the port cannot see that there is only a bridge (`bx pc` in front of ARM code), so it is told.
    fn pointer(&self, to: &str) -> String {
        let here = |a: u64| roms::overlay_of(a).is_none() || self.p.seen(self.f.address, self.p.place(a)) == a;
        let bridges: Vec<(u64, u64)> = self.p.bridges.iter().filter(|b| self.p.overlays.is_empty() || here(b.0)).map(|b| (self.p.place(b.0), self.p.place(b.1))).collect();
        let number = to.strip_suffix("u32").and_then(|x| x.strip_prefix("0x")).and_then(|x| u64::from_str_radix(x, 16).ok());
        match number {
            Some(n) => bridges.iter().find(|b| b.0 == n & !1).map_or_else(|| format!("m.real({to})"), |b| format!("m.real(0x{:x}u32)", b.1)),
            None if bridges.is_empty() => format!("m.real({to})"),
            None => format!("m.real(m.over({to}, &[{}]))", bridges.iter().map(|b| format!("0x{:x}", b.0)).collect::<Vec<_>>().join(", ")),
        }
    }

    /// A Thumb literal load followed by bx through the same register.
    fn thumb_stub(&self, at: u64) -> Option<(usize, u64)> {
        let load = (self.rom)(at, 2)?;
        if load & 0xf800 != 0x4800 || (self.rom)(at + 2, 2)? != 0x4700 | ((load >> 8 & 7) << 3) {
            return None;
        }
        let pointer = (self.rom)(((at + 4) & !3) + (load & 255) * 4, 4)?;
        let target = self.p.seen(at, pointer & !1);
        (self.known.contains_key(&target) || self.p.same.contains_key(&target)).then_some(((load >> 8 & 7) as usize, pointer))
    }

    /// The function that a call reaches.
    fn called(&self, op: &Op) -> Target {
        let mut a = op.into[0].offset;
        for _ in 0..20 {
            if let Some(v) = self.p.via.get(&a) { return Target::In(*v) }
            if let Some(to) = self.p.same.get(&a) {
                a = *to;
            } else if !self.known.contains_key(&a) && let Some((_, to)) = self.thumb_stub(a) {
                a = self.p.seen(a, to & !1);
            } else {
                break;
            }
        }
        Target::At(a)
    }

    /// The function leaves alone what its caller has in the register of the second half of a result.
    fn keeps_second(&self, target: Target) -> bool { matches!(target, Target::At(a) if self.p.steady.contains(&a)) }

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
                reads.add(&self.forward);
                sets.add(&self.forward);
                reads.add(&self.takes(target));
                if let Some((reg, pointer)) = self.thumb_stub(op.into[0].offset) {
                    sets.put(is.all[reg]);
                    if self.p.arm_entries.contains(&pointer) {
                        reads.put(is.flags[1]);
                        reads.put(is.all[0]);
                        reads.put(is.all[4]);
                        sets.put(is.all[4]);
                    }
                }
                reads.put(is.sp);
                sets.add(&Set::of(if self.keeps_second(target) { &is.result[..1] } else { &is.result }));
                sets.add(&Set::of(&is.flags));
                match target {
                    Target::In(v) => reads.put(v),
                    Target::At(a) => {
                        if let Some(x) = self.p.wants.get(&a) { reads.add(x); }
                        if let Some(x) = self.p.leaves.get(&a) { sets.add(x); }
                        if let Some(x) = self.p.tells.borrow().get(&a) {
                            // Extra results may be unchanged along some paths. Keep the
                            // caller's writes live until the helper has received them.
                            reads.add(&x.and(&Set::of(&is.free)).without(&Set::of(&is.result)));
                            // One that goes on elsewhere may change anything, as far as `answers` knows. What it never writes is still the caller's.
                            sets.add(&x.clone().without(&Set::of(if self.keeps_second(target) { &is.result[1..2] } else { &[] })));
                        }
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
                let mut known = ((self.f.result + 3) / 4).clamp(0, 2) as usize;
                // Ghidra stops at a jump from Thumb to ARM code in the middle: then it knows no result, and nothing would be needed for it.
                if known == 0 && self.asks.is_some() && self.code.jumps.values().any(|to| to.len() == 1) { known = 1; }
                reads.add(&Set::of(if self.strict { &is.result[..known] } else { &is.result }));
            }
            name if name.strip_prefix("CALLOTHER ") == Some(self.p.processor.system) => {
                reads.add(&Set::of(if self.asks.is_none() { &is.arguments } else { &is.arguments[..BIOS_TAKES.get(if self.p.nds { on_gba(Self::system(op)) } else { Self::system(op) }).copied().unwrap_or(0)] }));
                reads.put(is.sp);
            }
            _ => {}
        }
        if self.asks.is_some() && matches!(&*op.name, "CALL" | "CALLIND") { // a call leaves nothing in these
            let keeps = &*op.name == "CALL" && self.keeps_second(self.called(op));
            sets.add(&Set::of(&is.arguments).without(&Set::of(if keeps { &is.result[1..2] } else { &[] })));
        }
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

    fn shared_targets(&self) -> Vec<u64> {
        let mut out = vec![];
        if self.p.shared_ends.iter().any(|&(_, entry)| entry == self.f.address) {
            out.push(self.f.address);
        }
        for &(caller, entry) in &self.p.shared_ends {
            if caller == self.f.address && !out.contains(&entry) { out.push(entry); }
        }
        out
    }

    /// Disjoint entry points inside this function's own body (plus shared tails and ROM jump tables),
    /// so a computed `mov pc, rN` without Ghidra `J` entries dispatches locally instead of calling out.
    fn local_jump_targets(&self) -> Vec<u64> {
        let mut out = self.shared_targets();
        let mut linked: HashSet<u64> = HashSet::new();
        for (&at, step) in &self.code.steps {
            let last = self.ops[step.first..].iter().take_while(|o| o.at == at).last();
            if let Some(op) = last && !matches!(&*op.name, "BRANCH" | "BRANCHIND" | "RETURN")
                && let Some(next) = step.after
            {
                linked.insert(next);
            }
            if let Some(op) = last && matches!(&*op.name, "BRANCH" | "CBRANCH") && op.into[0].space == Space::Constant {
                linked.insert(op.into[0].offset);
            }
        }
        for &at in self.code.steps.keys() {
            if at != self.f.address && !linked.contains(&at) && !out.contains(&at) {
                out.push(at);
            }
        }
        // Also scan inline Thumb/ARM pointer tables (`ldr rT, [rIdx<<2 + table]; mov pc, rT`)
        // whose entries land inside this function's steps (even when preceded by fallthrough).
        for op in self.ops {
            if &*op.name != "INT_ADD" || op.into.len() != 2 { continue }
            let Some(table) = op.into.iter().find(|v| v.space == Space::Constant && (0x0800_0000..0x0a00_0000).contains(&v.offset) && v.offset & 3 == 0) else { continue };
            for i in 0..64u64 {
                let Some(raw) = (self.rom)(table.offset + i * 4, 4) else { break };
                if !(0x0800_0000..0x0a00_0000).contains(&raw) { break }
                let target = raw & !self.p.processor.code as u64;
                if target != self.f.address && self.code.steps.contains_key(&target) && !out.contains(&target) {
                    out.push(target);
                }
            }
        }
        out
    }

    /// The operations that can come after the last one of a block.
    fn after(&self, last: usize) -> Vec<usize> {
        let (op, mut out) = (&self.ops[last], vec![]);
        if matches!(&*op.name, "BRANCH" | "CBRANCH") { out.push(self.goal(op, last, &op.into[0])); }
        if &*op.name == "BRANCHIND" {
            out.extend(self.code.jumps.get(&op.at).into_iter().flatten().map(|a| self.place(*a)));
            out.extend(self.local_jump_targets().into_iter().map(|a| self.place(a)));
        }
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
        let lands: Vec<usize> = self.landings().iter().filter_map(|a| if let Goal::Op(n) = self.place(*a) { start_of.get(&n).copied() } else { None }).collect();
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
                    // A call can also end at another place in this function. What is read there has to be right before the call.
                    if matches!(&*self.ops[n].name, "CALL" | "CALLIND") { for i in &lands { live.add(&live_in[*i]); } }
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
        todo.extend(self.landings().iter().filter_map(|a| if let Goal::Op(n) = self.place(*a) { Some(number[&n]) } else { None }));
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
        let ip_reg = is.all.get(12).copied();
        let ip_return = ip_reg.and_then(|ip| p.registers.iter().find(|r| r.2 == ip).map(|r| (ip, r.0))).is_some_and(|(_, off)| {
            let (mut saw_add, mut saw_branch) = (false, false);
            for op in self.ops {
                if op.out.is_some_and(|o| o.space == Space::Register && o.offset == off) {
                    if &*op.name == "INT_ADD" && op.into.len() == 2 && op.into[0].space == Space::Register && op.into[0].offset == off && op.into[1].space == Space::Constant && op.into[1].offset == 1 {
                        saw_add = true;
                    } else {
                        return false;
                    }
                }
                if &*op.name == "BRANCHIND" { saw_branch = true; }
            }
            saw_add && saw_branch
        });
        let mut out = vec![];
        for (name, v, size) in used {
            let at = is.all.iter().position(|r| *r == v);
            let start = if ip_return && Some(v) == ip_reg && !given.contains_key(name) {
                "in_lr & !1u32".into() // the call left the return address there, and record.c does the same: isIpReturn
            } else if let Some(i) = at && !given.contains_key(name) && asked.has(v) && v != is.sp && v != is.link && size != 8
                && (is.arguments.contains(&v) || !(wants.is_some_and(|w| w.has(v)) || self.forward.has(v))) {
                format!("m.left_over({i})")
            } else if v == is.sp {
                "m.sp".into()
            } else if v == is.link {
                "in_lr".into()
            } else {
                given.get(name).cloned().unwrap_or("0".into())
            };
            let start = match at { Some(i) if start == "0" && size != 8 && (wants.is_some_and(|w| w.has(v)) || self.forward.has(v)) => format!("m.kept[{i}]"), _ => start };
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

    fn pass_kept(&self, target: u64, known: &Values, lines: &mut Vec<String>) {
        if let Some(wants) = self.p.wants.get(&target) {
            for (j, &reg) in self.p.is.all.iter().enumerate() {
                if wants.has(reg) { lines.push(format!("m.kept[{j}] = {};", self.now(reg, known))); }
            }
        }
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
                    None => {
                        let mut lines = vec![];
                        self.pass_kept(a, known, &mut lines);
                        lines.extend(self.leave(&format!("0x{:08x}", self.p.place(a)), known));
                        lines
                    }
                }
            }
            Goal::Nowhere => vec![self.give(known, true)],
        }
    }

    /// A jump to an address that is calculated: back to the caller, to a place in this function, or to another one.
    fn computed(&self, to: &str, known: &Values, places: &[u64]) -> Vec<String> {
        let code = self.p.processor.code;
        let mut lines = vec![format!("let to = {to};"), format!("if to & !{code} == in_lr & !{code} {{ {} }}", self.give(known, true))];
        let mut seen = BTreeSet::new();
        let inside: Vec<(u64, Goal)> = places.iter().copied().chain(self.local_jump_targets())
            .filter(|a| seen.insert(*a))
            .map(|a| (a, self.place(a)))
            .filter(|x| matches!(x.1, Goal::Op(_)))
            .collect();
        if !inside.is_empty() {
            lines.push(format!("match to & !{code} {{"));
            lines.extend(inside.iter().map(|(a, g)| format!("    0x{:08x} => {{ {} }}", self.p.place(*a), self.go(*g, known)[0])));
            lines.extend(["    _ => {}".into(), "}".into()]);
        }
        lines.extend(self.leave(&self.pointer("to"), known));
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

    /// Infer per-instruction Thumb/ARM mode for ARM7 timing.
    /// Mixed Thumb/ARM functions (such as m4a SoundMainRAM) enter in Thumb and
    /// `bx` into an ARM body, so the function-entry mode alone mis-tags ARM steps.
    fn arm7_step_modes(&self, entry_thumb: bool) -> HashMap<u64, bool> {
        let mut modes: HashMap<u64, bool> = HashMap::with_capacity(self.code.steps.len());
        let mut fall_from: HashMap<u64, Vec<u64>> = HashMap::new();
        for (&pc, step) in &self.code.steps {
            if let Some(next) = step.after {
                fall_from.entry(next).or_default().push(pc);
            }
            if pc & 3 != 0 {
                modes.insert(pc, true);
            } else if step.after == Some(pc + 2) {
                modes.insert(pc, true);
            } else if step.after == Some(pc + 4) {
                let h0 = self.code_at(pc, 2).unwrap_or(0);
                let h1 = self.code_at(pc + 2, 2).unwrap_or(0);
                let thumb_bl = h0 & 0xf800 == 0xf000 && h1 & 0xf800 == 0xf800;
                modes.insert(pc, thumb_bl);
            }
        }
        loop {
            let mut changed = false;
            for &pc in self.code.steps.keys() {
                if modes.contains_key(&pc) { continue; }
                if let Some(m) = fall_from.get(&pc).and_then(|ps| ps.iter().find_map(|p| modes.get(p).copied())) {
                    modes.insert(pc, m);
                    changed = true;
                }
            }
            if !changed { break; }
        }
        for &pc in self.code.steps.keys() {
            if modes.contains_key(&pc) { continue; }
            if pc & 3 == 0 && !self.code.steps.contains_key(&pc.wrapping_sub(2)) {
                let arm_neighbor = modes.get(&pc.wrapping_sub(4)) == Some(&false)
                    || modes.get(&pc.wrapping_add(4)) == Some(&false);
                if arm_neighbor {
                    modes.insert(pc, false);
                    continue;
                }
            }
            modes.insert(pc, entry_thumb);
        }
        modes
    }

    /// The functions in tables that this one has the address of, that change registers which every other function puts back: which.
    fn leaving(&self) -> Vec<(u64, Set)> {
        if self.p.nds || self.p.leaves.is_empty() { return vec![] }
        let mut found = BTreeMap::new();
        let starts: BTreeSet<u64> = self.ops.iter().flat_map(|op| &op.into).filter(|v| v.space == Space::Constant && v.size == 4 && v.offset % 4 == 0 && v.offset >> 24 != 0).map(|v| v.offset).collect();
        for start in starts {
            for i in 0..8 {
                let Some(a) = self.code_at(start + i * 4, 4).map(|a| a & !1).filter(|a| self.code_at(*a, 2).is_some()) else { break };
                if let Some(x) = self.p.leaves.get(&a) {
                    let x = Set::of(&self.p.is.kept.iter().copied().filter(|r| x.has(*r)).collect::<Vec<_>>());
                    if !x.is_empty() { found.insert(a, x); }
                }
            }
        }
        found.into_iter().collect()
    }

    /// An instruction, in the cartridge or in the memory. Only for its time: what the program reads from the memory can change.
    fn code_at(&self, a: u64, size: u64) -> Option<u64> {
        (self.rom)(a, size).or_else(|| {
            let (base, bytes) = self.p.ram.iter().find(|x| x.0 >> 24 == a >> 24)?;
            let at = (a - base) as usize;
            Some(bytes.get(at..at + size as usize)?.iter().rev().fold(0, |v, b| v << 8 | *b as u64))
        })
    }

    // Charge an instruction once, at its first p-code operation. Include
    // eliminated arithmetic and materialise delayed reads before advancing.
    fn timing(&self, out: &mut Vec<String>, known: &mut Values, range: std::ops::Range<usize>) {
        let Some(&entry_thumb) = self.p.arm7_modes.get(&self.f.address) else { return };
        let modes = self.arm7_step_modes(entry_thumb);
        for i in range {
            let pc = self.ops[i].at;
            if self.code.steps[&pc].first != i { continue; }
            let thumb = modes.get(&pc).copied().unwrap_or(entry_thumb);
            self.settle(out, known, |_, e| e.memory);
            let op = self.code_at(pc, if thumb { 2 } else { 4 }).unwrap_or(0) as u32;
            let mul = if thumb && op & 0xffc0 == 0x4340 { Some(op & 7) }
                else if !thumb && (op & 0x0fc0_00f0 == 0x90 || op & 0x0f80_00f0 == 0x0080_0090) { Some(op >> 8 & 15) }
                else { None };
            let rs = mul.and_then(|r| self.p.is.all.get(r as usize)).map_or_else(|| "0".to_string(), |r| self.now(*r,known));
            out.push(format!("m.arm7_step(0x{pc:08x}, {thumb}, 0x{op:x}, {rs});"));
            // The lifter resolves linker veneers directly to the callee.
            // Preserve their fetches and mode switches in the clock.
            if thumb && op & 0xf800 == 0xf000
                && let Some(lo) = self.code_at(pc + 2, 2).filter(|v| v & 0xf800 == 0xf800)
            {
                let displacement = (((op as i32 & 0x7ff) << 21) >> 9) + ((lo as i32 & 0x7ff) << 1);
                let target = (pc as u32).wrapping_add(4).wrapping_add_signed(displacement) as u64;
                if self.known.contains_key(&target) && !self.p.via.contains_key(&target) && !self.p.same.contains_key(&target) { continue; }
                if let Some(bx) = self.code_at(target,2).filter(|v| v & 0xff87 == 0x4700) {
                    out.push(format!("m.arm7_step(0x{target:08x}, true, 0x{bx:x}, 0);"));
                    let arm = (target+4) & !3;
                    if bx == 0x4778 && (self.rom)(arm,4) == Some(0xe51ff004) {
                        out.push(format!("m.arm7_step(0x{arm:08x}, false, 0xe51ff004, 0);"));
                        out.push(format!("m.arm7_data(0x{:08x}, 4, true);",arm+4));
                    }
                } else if self.thumb_stub(target).is_some() {
                    for addr in [target,target+2] {
                        out.push(format!("m.arm7_step(0x{addr:08x}, true, 0x{:x}, 0);",(self.rom)(addr,2).unwrap()));
                    }
                }
            }
        }
    }

    /// A `bx rN` that belongs to another function is written as a jump of this one. It takes its time too.
    fn on_the_way(&self, goal: Goal, out: &mut Vec<String>, known: &mut Values) {
        let Goal::Away(a) = goal else { return };
        if !self.p.arm7_modes.contains_key(&self.f.address) || !self.p.via.contains_key(&a) { return }
        if let Some(bx) = self.code_at(a, 2).filter(|v| v & 0xff87 == 0x4700) {
            self.settle(out, known, |_, e| e.memory);
            out.push(format!("m.arm7_step(0x{a:08x}, true, 0x{bx:x}, 0);"));
        }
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
        let mut timed = first;
        for (i, (n, reads, sets, _)) in uses.iter().enumerate() {
            self.timing(&mut out, &mut known, timed..*n+1);
            timed = *n+1;
            let op = &self.ops[*n];
            let word = op.name.split_once(' ').map_or("", |x| x.1);
            if word == cpu.ignore { continue }
            let (work, load) = (works(&op.name), &*op.name == "LOAD");
            if work || load || op.out.is_some_and(|o| o.space == Space::Memory) || op.into.iter().any(|v| v.space == Space::Memory) { self.settle(&mut out, &mut known, |k, e| e.memory && !reads.has(k)); }
            match &*op.name {
                _ if !work => {
                    let to = op.out.ok_or_else(unusual)?;
                    let mut e = if load {
                        let addr = self.read(&op.into[1], &known)?;
                        let e = self.memory(&addr, to.size, op.into[1].space == Space::Constant)?;
                        if self.p.arm7_modes.contains_key(&self.f.address) && e.value.is_some() && let Some(at) = addr.value {
                            out.push(format!("m.arm7_data(0x{at:x}, {}, true);", to.size));
                        }
                        e
                    } else { calculate(&op.name, to.size, &op.into.iter().map(|v| self.read(v, &known)).collect::<Fit<Vec<_>>>()?)? };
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
                "BRANCH" if self.is_leap(op) => { out.extend(self.leap(&format!("0x{:08x}", self.p.place(op.into[0].offset)), &known)); return Ok(out) }
                "BRANCH" => {
                    let goal = self.goal(op, *n, &op.into[0]);
                    if self.code_at(op.at, 2).is_some_and(|v| v & 0xf800 == 0xe000) { self.on_the_way(goal, &mut out, &mut known); } // the steps of a `bl` have it already
                    out.extend(self.go(goal, &known));
                    return Ok(out)
                }
                "BRANCHIND" => {
                    let to = self.read(&op.into[0], &known)?.number();
                    if self.is_leap(op) { out.extend(self.leap(&format!("{to} & !{}", cpu.code), &known)); return Ok(out) }
                    out.extend(self.computed(&to, &known, self.code.jumps.get(&op.at).map_or(&[], |x| x)));
                    return Ok(out);
                }
                "RETURN" => { out.push(self.give(&known, true)); return Ok(out) }
                _ => { // a call
                    if &*op.name == "CALL" && let Some((reg, pointer)) = self.thumb_stub(op.into[0].offset) {
                        self.settle(&mut out, &mut known, |_, e| e.reads.has(is.all[reg]));
                        known.insert(is.all[reg], constant(pointer as u128, 4));
                        let read = often(is.all[reg], i + 1);
                        if reg >= 4 && read > 0 || read >= 9 { // 9: also after this block
                            out.push(format!("r{reg} = 0x{pointer:x}u32;"));
                        }
                        // In ARM mode the same bytes as Thumb bx pc execute andeq r4,r0,#0x1e00000.
                        if self.p.arm_entries.contains(&pointer) {
                            self.settle(&mut out, &mut known, |k, e| k == is.all[4] || e.reads.has(is.all[4]) || e.memory);
                            out.push(format!("if {} != 0 {{ r4 = ({}) & 0x1e00000; }}", self.now(is.flags[1], &known), self.now(is.all[0], &known)));
                        }
                    }
                    self.settle(&mut out, &mut known, |k, e| !reads.has(k) && e.reads.0.iter().zip(&sets.0).any(|(a, b)| a & b != 0));
                    let mut given: Vec<(u32, String)> = vec![];
                    if op.name.starts_with("CALLOTHER") {
                        if word != cpu.system || op.into[1].space != Space::Constant { return Err(format!("{} at 0x{:08x}", if word.is_empty() { "an operation of the processor" } else { word }, self.p.place(op.at))) }
                        let which = Self::system(op);
                        out.push(format!("let r = m.bios({which}, &[{}]);", is.arguments.iter().map(|r| self.now(*r, &known)).collect::<Vec<_>>().join(", ")));
                        let registers = [is.all[0], is.all[1], is.all[3]];
                        let many = match if self.p.nds { on_gba(which) } else { which } { 32 => 1, 6 | 7 => 3, 8..=10 | 31 => 1, _ => 0 };
                        given.extend(registers[..many].iter().enumerate().map(|(j, r)| (*r, format!("r[{j}]"))));
                    } else {
                        let mut left = Set::default();
                        if !self.landings().is_empty() { self.settle(&mut out, &mut known, |k, _| all.has(k)); }
                        if &*op.name == "CALL" {
                            left.add(&self.forward);
                            for (j, &reg) in is.all.iter().enumerate() {
                                if self.forward.has(reg) { out.push(format!("m.kept[{j}] = {};", self.now(reg, &known))); }
                            }
                        }
                        let (to, wanted) = if &*op.name == "CALLIND" { (self.pointer(&self.read(&op.into[0], &known)?.number()), all.clone()) } else {
                            let target = self.called(op);
                            let to = match target {
                                Target::At(a) => {
                                    if let Some(x) = self.p.leaves.get(&a) { left.add(x); }
                                    let told = self.p.tells(a);
                                    for (j, &reg) in is.all.iter().enumerate() {
                                        if told.has(reg) && is.free.contains(&reg) && !is.result.contains(&reg) && !self.forward.has(reg) {
                                            out.push(format!("m.kept[{j}] = {};", self.now(reg, &known)));
                                        }
                                    }
                                    left.add(&told);
                                    format!("0x{:08x}", self.p.place(a))
                                }
                                Target::In(v) => self.pointer(&self.now(v, &known)),
                            };
                            (to, self.takes(target))
                        };
                        // Hand-written code can jump through a table to a part that changes registers for it, which a normal function would put back.
                        let leaving = if &*op.name == "CALLIND" { self.leaving() } else { vec![] };
                        if !leaving.is_empty() { self.settle(&mut out, &mut known, |k, e| leaving.iter().any(|(_, x)| x.has(k) || e.reads.0.iter().zip(&x.0).any(|(a, b)| a & b != 0))); }
                        let all = self.list_of(&wanted, &known);
                        let to = if leaving.is_empty() { to } else { out.push(format!("let to = {to};")); "to".into() };
                        let places: Vec<String> = self.landings().iter().filter_map(|a| if let Goal::Op(n) = self.place(*a) { Some(format!("0x{:08x} => {}, ", self.p.place(*a), self.number[&n])) } else { None }).collect();
                        if places.is_empty() {
                            out.push(format!("let r = m.reach(sp, {to}, {all}, crate::rom_calls::takes);"));
                        } else {
                            let sets: String = is.all.iter().enumerate().map(|(i, r)| format!("if set & 0x{:x} != 0 {{ {} = k[{i}]; }} ", 1 << i, self.name(*r))).collect();
                            out.push(format!("let r = match m.reach_or_land(sp, {to}, {all}, crate::rom_calls::takes) {{"));
                            out.push("    Ok(r) => r,".into());
                            out.push(format!("    Err((to, set, k)) => {{ {sets}at = match to {{ {}_ => m.nowhere(to) }}; continue; }}", places.concat()));
                            out.push("};".into());
                        }
                        for (a, x) in &leaving {
                            let sets: Vec<String> = is.all.iter().enumerate().filter(|(_, r)| x.has(**r)).map(|(j, r)| format!("{} = m.kept[{j}];", self.name(*r))).collect();
                            out.push(format!("if to & !1 == 0x{:08x} {{ {} }}", self.p.place(*a), sets.join(" ")));
                        }
                        given.push((is.result[0], "r as u32".into()));
                        if &*op.name != "CALL" || !self.keeps_second(self.called(op)) { given.push((is.result[1], "(r >> 32) as u32".into())); }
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
        self.timing(&mut out, &mut known, timed..end);
        let goal = self.follow(end - 1);
        self.on_the_way(goal, &mut out, &mut known);
        out.extend(self.go(goal, &known));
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
        let mut all = Set::of(&c.ops.iter().filter_map(|op| op.out.filter(|o| o.space == Space::Register)).filter_map(|o| starts.get(&o.offset).copied()).collect::<Vec<_>>());
        // The console's own divisions give a third result, in r3. The code does not show it.
        let divides = |op: &Op| op.name.strip_prefix("CALLOTHER ") == Some(p.processor.system) && matches!(if p.nds { on_gba(Writer::system(op)) } else { Writer::system(op) }, 6 | 7);
        if c.ops.iter().any(divides) { all.put(p.is.all[3]); }
        all
    };
    let mut changed: BTreeSet<u64> = known.keys().copied().collect();
    while !changed.is_empty() {
        let todo = std::mem::take(&mut changed);
        for a in todo {
            if p.functions.get(&a).is_none_or(|c| c.ops.is_empty()) { continue }
            let Ok(w) = Writer::new(p, &known[&a], known, &|_, _| None, true) else { continue }; // `lift` says why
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
            let Ok(mut w) = Writer::new(p, &known[&a], known, &|_, _| None, true) else { continue };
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

/// The body of `f` when entered directly at `entry` (an alternate mid-function entry point inside `f`'s instructions).
pub fn lift_entry(program: &Program, f: &Known, known: &BTreeMap<u64, Known>, rom: Rom, entry: u64) -> Fit<String> {
    let mut w = Writer::new(program, f, known, rom, false)?;
    let Goal::Op(start) = w.place(entry) else { return Err("it has no instructions".into()) };
    w.start = start;
    w.write()
}

/// Alternate mid-function entries targeted by cross-function jumps (e.g. memset vs memset0,
/// where the entry skips a short straight-line prefix that sets an argument register).
/// Returns `(entry, arg_count, result_size, body)`.
pub fn alternate_entries(program: &Program, known: &BTreeMap<u64, Known>, ported: &BTreeMap<u64, String>, rom: Rom) -> Vec<(u64, usize, i64, String)> {
    let mut targets = BTreeSet::new();
    for (&caller, code) in &program.functions {
        for &raw in code.jumps.values().flatten() {
            let t = raw & !1;
            if t != caller && !ported.contains_key(&t) && !known.contains_key(&t) {
                targets.insert((t, caller));
            }
        }
    }
    let arg_regs = &program.is.arguments;
    let reg_map: HashMap<u64, u32> = program.registers.iter().map(|&(o, _, id)| (o, id)).collect();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (entry, caller) in targets {
        if !seen.insert(entry) { continue; }
        let near = ported.range(entry.saturating_sub(8)..entry).filter_map(|(a, _)| program.functions.get_full(a)); // not all functions for each jump: a DS game has 34,000
        let Some((_, &owner, code)) = near.filter(|(_, a, c)| **a != caller && known.contains_key(*a) && c.steps.contains_key(&entry)).min_by_key(|x| x.0) else { continue; };
        // Walk the skipped prefix from owner to entry; require straight-line register writes.
        let (mut at, mut steps, mut ok, mut written) = (owner, 0usize, true, BTreeSet::new());
        while at != entry {
            steps += 1;
            let Some(step) = code.steps.get(&at) else { ok = false; break; };
            let Some(next) = step.after else { ok = false; break; };
            if steps > 4 || next > entry { ok = false; break; }
            for op in code.ops[step.first..].iter().take_while(|op| op.at == at) {
                if matches!(&*op.name, "LOAD" | "STORE" | "CALL" | "CALLIND" | "BRANCH" | "CBRANCH" | "BRANCHIND" | "RETURN") {
                    ok = false; break;
                }
                if let Some(o) = op.out.filter(|o| o.space == Space::Register)
                    && let Some(&id) = reg_map.get(&o.offset)
                    && let Some(idx) = arg_regs.iter().position(|&r| r == id) {
                    written.insert(idx);
                }
            }
            if !ok { break; }
            at = next;
        }
        if !ok || written.is_empty() { continue; }
        let mut alt = known[&owner].clone();
        let have: HashSet<String> = alt.arguments.iter().flatten().map(|s| slot(s).to_string()).collect();
        for idx in written {
            let name = program.processor.arguments[idx];
            if !have.contains(name) {
                alt.arguments.push(vec![format!("{name}:4")]);
            }
        }
        let arg_count = alt.arguments.len();
        if let Ok(body) = lift_entry(program, &alt, known, rom, entry) {
            out.push((entry, arg_count, alt.result, body));
        }
    }
    out
}

/// Constants in read-only memory.
pub fn reader(rom: &[u8], base: u64) -> impl Fn(u64, u64) -> Option<u64> + '_ {
    move |address, size| {
        let at = address.checked_sub(base).filter(|_| base == 0x0800_0000)? as usize;
        Some(rom.get(at..at + size as usize)?.iter().rev().fold(0, |v, b| v << 8 | *b as u64))
    }
}

/// The same for a program in RAM: the parts of it with their addresses.
pub fn reader_of(parts: Vec<(u32, Vec<u8>)>) -> impl Fn(u64, u64) -> Option<u64> {
    move |address, size| {
        let (from, bytes) = parts.iter().find(|x| address >= x.0 as u64 && address < x.0 as u64 + x.1.len() as u64)?;
        let at = (address - *from as u64) as usize;
        Some(bytes.get(at..at + size as usize)?.iter().rev().fold(0, |v, b| v << 8 | *b as u64))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arm_program(pcode: &str) -> Program {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("pcode.tsv"), pcode).unwrap();
        load(tmp.path()).unwrap()
    }

    #[test]
    fn computed_jump_dispatches_to_unlinked_internal_block() {
        let pcode = "\
E\tlittle\tARM:LE:32:v4t
R\t20\t4\tr0
R\t24\t4\tr1
R\t44\t4\tr9
R\t54\t4\tsp
R\t58\t4\tlr
F\t08000000\tFUN_08000000
I\t08000000\t08000010\tmov pc,r0
P\tBRANCHIND\t-\tr:20:4
I\t08000010\t-\tmov r0,r1
P\tCOPY\tr:20:4\tr:24:4
P\tRETURN\t-\tr:58:4
";
        let p = arm_program(pcode);
        let f = Known { address: 0x0800_0000, arguments: vec![vec!["r0:4".into()], vec!["r1:4".into()]], result: 4 };
        let known = BTreeMap::from([(f.address, f.clone())]);
        let code = lift(&p, &f, &known, &|_, _| None).unwrap();
        assert!(code.contains("0x08000010 => { at = 1; continue; }"), "missing local jump dispatch:\n{code}");
    }

    #[test]
    fn a_call_into_the_own_body_comes_back_behind_it() {
        // mov r12,lr; bl part; str r3,[r0]; bx r12. The part: mov r3,#7; bx lr
        let pcode = |end: &str| format!("\
E\tlittle\tARM:LE:32:v4t
R\t20\t4\tr0
R\t2c\t4\tr3
R\t50\t4\tr12
R\t54\t4\tsp
R\t58\t4\tlr
R\t5c\t4\tpc
F\t08000000\tFUN_08000000
I\t08000000\t08000002\tmov r12,lr
P\tCOPY\tr:50:4\tr:58:4
I\t08000002\t-\tbl 0x8000010
P\tINT_OR\tr:58:4\tc:8000006:4\tc:1:4
P\tBRANCH\t-\tm:8000010:4
I\t08000006\t08000008\tstr r3,[r0]
P\tSTORE\t-\tc:1:4\tr:20:4\tr:2c:4
I\t08000008\t-\tbx r12
P\tINT_AND\tr:5c:4\tr:50:4\tc:fffffffe:4
P\tBRANCHIND\t-\tr:5c:4
I\t08000010\t08000012\tmov r3,#0x7
P\tCOPY\tr:2c:4\tc:7:4
I\t08000012\t-\tbx lr
P\tINT_AND\tr:5c:4\tr:{end}:4\tc:fffffffe:4
P\tRETURN\t-\tr:5c:4
");
        let f = Known { address: 0x0800_0000, arguments: vec![vec!["r0:4".into()]], result: 0 };
        let known = BTreeMap::from([(f.address, f.clone())]);
        let write = |end| lift(&arm_program(&pcode(end)), &f, &known, &|_, _| None).unwrap();
        let code = write("58"); // bx lr
        assert!(code.contains("let to = lr & 0xfffffffeu32;") && code.contains("0x08000006 => { at = 1; continue; }"), "the end of the part must go back behind the call:\n{code}");
        let code = write("2c"); // bx r3, with the way back from elsewhere: an end as always
        assert!(!code.contains("let to = r3"), "{code}");
        // The part keeps its way back in r3: mov r3,lr; bx r3
        let own = pcode("2c").replace("mov r3,#0x7\nP\tCOPY\tr:2c:4\tc:7:4", "mov r3,lr\nP\tCOPY\tr:2c:4\tr:58:4");
        let code = lift(&arm_program(&own), &f, &known, &|_, _| None).unwrap();
        assert!(code.contains("0x08000006 => { at = 1; continue; }"), "the part goes back through its own register:\n{code}");
    }

    #[test]
    fn a_register_that_the_helper_never_writes_is_still_the_callers() {
        // bl helper; str r0,[r1]; bx r12. The helper: bl deeper; bx r12. Deeper: mov r0,#7 or mov r1,#7; bx lr
        let pcode = |to: &str| format!("\
E\tlittle\tARM:LE:32:v4t
R\t20\t4\tr0
R\t24\t4\tr1
R\t50\t4\tr12
R\t54\t4\tsp
R\t58\t4\tlr
F\t08000000\tFUN_08000000
I\t08000000\t08000004\tbl 0x08000010
P\tCALL\t-\tm:8000010:4
I\t08000004\t08000006\tstr r0,[r1]
P\tSTORE\t-\tc:1:4\tr:24:4\tr:20:4
I\t08000006\t-\tbx r12
P\tRETURN\t-\tr:50:4
F\t08000010\tFUN_08000010
I\t08000010\t08000014\tbl 0x08000020
P\tCALL\t-\tm:8000020:4
I\t08000014\t-\tbx r12
P\tRETURN\t-\tr:50:4
F\t08000020\tFUN_08000020
I\t08000020\t08000022\tmov r0,#0x7
P\tCOPY\tr:{to}:4\tc:7:4
I\t08000022\t-\tbx lr
P\tRETURN\t-\tr:58:4
");
        let one = |address, arguments: &[&str], result| Known { address, arguments: arguments.iter().map(|a| vec![a.to_string()]).collect(), result };
        let known = BTreeMap::from([(0x0800_0000, one(0x0800_0000, &["r0:4", "r1:4"], 0)), (0x0800_0010, one(0x0800_0010, &[], 4)), (0x0800_0020, one(0x0800_0020, &[], 4))]);
        let write = |to| lift(&arm_program(&pcode(to)), &known[&0x0800_0000], &known, &|_, _| None).unwrap();
        assert!(!write("20").contains("r >> 32"), "{}", write("20"));
        assert!(write("24").contains("r >> 32"), "{}", write("24"));
    }

    #[test]
    fn a_helper_can_return_its_incoming_scratch_registers() {
        let regs: String = (0..13).map(|i| format!("R\t{:x}\t4\tr{i}\n", 0x20 + i * 4)).collect();
        let p = arm_program(&format!("\
E\tlittle\tARM:LE:32:v4t
{regs}R\t54\t4\tsp
R\t58\t4\tlr
F\t08000000\tFUN_08000000
I\t08000000\t08000002\tmov r12,lr
P\tCOPY\tr:50:4\tr:58:4
I\t08000002\t08000004\tldr r3,[r0]
P\tLOAD\tr:2c:4\tc:1:4\tr:20:4
I\t08000004\t08000008\tbl 0x08000010
P\tCALL\t-\tm:8000010:4
I\t08000008\t0800000a\tstr r3,[r0]
P\tSTORE\t-\tc:1:4\tr:20:4\tr:2c:4
I\t0800000a\t0800000c\tmov r0,r12
P\tCOPY\tr:20:4\tr:50:4
I\t0800000c\t-\tbx lr
P\tRETURN\t-\tr:58:4
F\t08000010\tFUN_08000010
I\t08000010\t-\tbx lr
P\tRETURN\t-\tr:58:4
"));
        // Other callers requested these extra outputs. This path leaves both unchanged.
        p.tells.borrow_mut().insert(0x08000010, p.set_of(&["r3".into(), "r12".into()]));
        let known = BTreeMap::from([0x08000000, 0x08000010].map(|address|
            (address, Known { address, arguments: vec![vec!["r0:4".into()]], result: 4 })));
        let code = lift(&p, &known[&0x08000000], &known, &|_, _| None).unwrap();
        let (before, after) = code.split_once("m.reach(").unwrap();
        for reg in [3, 12] {
            assert!(before.contains(&format!("m.kept[{reg}] = ")), "{code}");
            assert!(after.contains(&format!("m.kept[{reg}]")), "{code}");
        }
    }

    #[test]
    fn a_number_in_r1_survives_a_helper_that_goes_on_elsewhere() {
        // Golden Sun, the table of the sound driver: mov r1,#0x24; bl helper; str r3,[r0]; str r1,[r0]; bx r12. The helper: b there. There: mov r3,#7; bx lr
        let regs: String = (0..13).map(|i| format!("R\t{:x}\t4\tr{i}\n", 0x20 + i * 4)).collect();
        let mut p = arm_program(&format!("\
E\tlittle\tARM:LE:32:v4t
{regs}R\t54\t4\tsp
R\t58\t4\tlr
F\t08000000\tFUN_08000000
I\t08000000\t08000002\tmov r1,#0x24
P\tCOPY\tr:24:4\tc:24:4
I\t08000002\t08000006\tbl 0x08000010
P\tCALL\t-\tm:8000010:4
I\t08000006\t08000008\tstr r3,[r0]
P\tSTORE\t-\tc:1:4\tr:20:4\tr:2c:4
I\t08000008\t0800000a\tstr r1,[r0]
P\tSTORE\t-\tc:1:4\tr:20:4\tr:24:4
I\t0800000a\t-\tbx r12
P\tRETURN\t-\tr:50:4
F\t08000010\tFUN_08000010
I\t08000010\t-\tb 0x08000020
P\tBRANCH\t-\tm:8000020:4
F\t08000020\tFUN_08000020
I\t08000020\t08000022\tmov r3,#0x7
P\tCOPY\tr:2c:4\tc:7:4
I\t08000022\t-\tbx lr
P\tRETURN\t-\tr:58:4
"));
        let one = |address| Known { address, arguments: vec![vec!["r0:4".into()]], result: 4 };
        let known = BTreeMap::from([0x0800_0000, 0x0800_0010, 0x0800_0020].map(|a| (a, one(a))));
        answers(&mut p, &known).unwrap();
        let code = lift(&p, &known[&0x0800_0000], &known, &|_, _| None).unwrap();
        assert!(code.contains("r3 = m.kept[3];"), "{code}");
        assert!(code.contains("36u32") || code.contains("0x24u32"), "{code}");
    }

    #[test]
    fn a_jump_that_throws_the_stack_away() {
        // The first keeps sp at [r1], calls the second, and goes on: str r4,[r2]; bx r12. r4 was set before the call. The second: ldr sp,[r1]; b into the first, behind the store of sp.
        let regs: String = (0..13).map(|i| format!("R\t{:x}\t4\tr{i}\n", 0x20 + i * 4)).collect();
        let pcode = format!("\
E\tlittle\tARM:LE:32:v4t
{regs}R\t54\t4\tsp
R\t58\t4\tlr
F\t08000000\tFUN_08000000
I\t08000000\t08000002\tmov r4,#0x9
P\tCOPY\tr:30:4\tc:9:4
I\t08000002\t08000004\tstr sp,[r1]
P\tSTORE\t-\tc:1:4\tr:24:4\tr:54:4
I\t08000004\t08000008\tbl 0x08000020
P\tCALL\t-\tm:8000020:4
I\t08000008\t0800000c\tmov r0,#0x1
P\tCOPY\tr:20:4\tc:1:4
I\t0800000c\t08000010\tstr r4,[r2]
P\tSTORE\t-\tc:1:4\tr:28:4\tr:30:4
I\t08000010\t-\tbx r12
P\tRETURN\t-\tr:50:4
F\t08000020\tFUN_08000020
I\t08000020\t08000024\tldr sp,[r1]
P\tLOAD\tr:54:4\tc:1:4\tr:24:4
I\t08000024\t-\tb 0x0800000c
P\tBRANCH\t-\tm:800000c:4
");
        let p = arm_program(&pcode);
        let one = |address| Known { address, arguments: vec![vec!["r0:4".into()], vec!["r1:4".into()], vec!["r2:4".into()]], result: 0 };
        let known = BTreeMap::from([(0x0800_0000, one(0x0800_0000)), (0x0800_0020, one(0x0800_0020))]);
        let code = |a| lift(&p, &known[&a], &known, &|_, _| None).unwrap();
        let (keeper, thrower) = (code(0x0800_0000), code(0x0800_0020));
        assert!(thrower.contains("m.leap(sp, 0x0800000c, 0x0, [r0, r1, r2,") && !thrower.contains("m.reach"), "{thrower}");
        assert!(keeper.contains("m.reach_or_land(sp, 0x08000020") && keeper.contains("if set & 0x1 != 0 { r0 = k[0]; }") && keeper.contains("0x0800000c => 1, _ => m.nowhere(to)"), "{keeper}");
        assert!(keeper.find("r4 = 9u32;").is_some_and(|x| x < keeper.find("m.reach_or_land").unwrap()), "{keeper}");
    }

    #[test]
    fn a_call_through_a_jump_in_the_own_body() {
        // bl jump; str r0,[r1]; bx r12. The jump: bx r3
        let pcode = "\
E\tlittle\tARM:LE:32:v4t
R\t20\t4\tr0
R\t24\t4\tr1
R\t2c\t4\tr3
R\t50\t4\tr12
R\t54\t4\tsp
R\t58\t4\tlr
R\t5c\t4\tpc
F\t08000000\tFUN_08000000
I\t08000000\t-\tbl 0x08000010
P\tINT_OR\tr:58:4\tc:8000004:4\tc:1:4
P\tBRANCH\t-\tm:8000010:4
I\t08000004\t08000006\tstr r0,[r1]
P\tSTORE\t-\tc:1:4\tr:24:4\tr:20:4
I\t08000006\t-\tbx r12
P\tRETURN\t-\tr:50:4
I\t08000010\t-\tbx r3
P\tINT_AND\tu:0:4\tr:2c:4\tc:1:4
P\tINT_AND\tr:5c:4\tr:2c:4\tc:fffffffe:4
P\tBRANCHIND\t-\tr:5c:4
";
        let f = Known { address: 0x0800_0000, arguments: vec![vec!["r0:4".into()], vec!["r1:4".into()]], result: 0 };
        let known = BTreeMap::from([(f.address, f.clone())]);
        let code = lift(&arm_program(pcode), &f, &known, &|_, _| None).unwrap();
        let call = code.find("m.reach(sp, m.real(r3)").unwrap_or_else(|| panic!("{code}"));
        assert!(code[call..].contains("m.store32(") && !code.contains("in_lr &"), "it goes on behind the call:\n{code}");
    }

    #[test]
    fn a_function_that_changes_to_arm_code_still_takes_its_arguments() {
        // Another function calls: adr r2,here; bx r2; here (ARM): add r0,r0,r1; bx lr. Ghidra says that it takes nothing and gives nothing.
        let pcode = "\
E\tlittle\tARM:LE:32:v4t
R\t20\t4\tr0
R\t24\t4\tr1
R\t28\t4\tr2
R\t50\t4\tr12
R\t54\t4\tsp
R\t58\t4\tlr
R\t5c\t4\tpc
F\t08000000\tFUN_08000000
I\t08000000\t08000002\tadr r2,[0x8000004]
P\tCOPY\tr:28:4\tc:8000004:4
I\t08000002\t-\tbx r2
P\tINT_AND\tr:5c:4\tr:28:4\tc:fffffffe:4
P\tBRANCHIND\t-\tr:5c:4
J\t08000004
I\t08000004\t08000008\tadd r0,r0,r1
P\tINT_ADD\tr:20:4\tr:20:4\tr:24:4
I\t08000008\t-\tbx lr
P\tRETURN\t-\tr:58:4
F\t08000020\tFUN_08000020
I\t08000020\t08000024\tbl 0x08000000
P\tCALL\t-\tm:8000000:4
I\t08000024\t-\tbx r12
P\tRETURN\t-\tr:50:4
";
        let p = arm_program(pcode);
        let known: BTreeMap<u64, Known> = [0x0800_0000, 0x0800_0020].map(|address| (address, Known { address, arguments: vec![], result: 0 })).into();
        let found = overlooked(&p, &known).unwrap();
        assert_eq!(found.get(&0x0800_0000), Some(&3));
        assert_eq!(p.callers(&HashSet::from([0x0800_0000])), HashSet::from([0x0800_0020]));
    }

    #[test]
    fn a_part_that_keeps_its_return_address_goes_back_behind_its_call() {
        // push {lr}; bl part; mov r0,#1; pop {pc}. The part: push {lr}; mov r0,#3; pop {pc}
        let pcode = "\
E\tlittle\tARM:LE:32:v4t
R\t20\t4\tr0
R\t24\t4\tr1
R\t54\t4\tsp
R\t58\t4\tlr
R\t5c\t4\tpc
F\t08000000\tFUN_08000000
I\t08000000\t08000002\tpush {lr}
P\tINT_SUB\tr:54:4\tr:54:4\tc:4:4
P\tSTORE\t-\tc:1:4\tr:54:4\tr:58:4
I\t08000002\t-\tbl 0x08000010
P\tINT_OR\tr:58:4\tc:8000006:4\tc:1:4
P\tBRANCH\t-\tm:8000010:4
I\t08000006\t08000008\tmov r0,#0x1
P\tCOPY\tr:20:4\tc:1:4
I\t08000008\t-\tpop {pc}
P\tLOAD\tr:5c:4\tc:1:4\tr:54:4
P\tINT_ADD\tr:54:4\tr:54:4\tc:4:4
P\tRETURN\t-\tr:5c:4
I\t08000010\t08000012\tpush {lr}
P\tINT_SUB\tr:54:4\tr:54:4\tc:4:4
P\tSTORE\t-\tc:1:4\tr:54:4\tr:58:4
I\t08000012\t08000014\tmov r0,#0x3
P\tCOPY\tr:20:4\tc:3:4
I\t08000014\t-\tpop {pc}
P\tLOAD\tr:5c:4\tc:1:4\tr:54:4
P\tINT_ADD\tr:54:4\tr:54:4\tc:4:4
P\tRETURN\t-\tr:5c:4
";
        let f = Known { address: 0x0800_0000, arguments: vec![], result: 4 };
        let known = BTreeMap::from([(f.address, f.clone())]);
        let code = lift(&arm_program(pcode), &f, &known, &|_, _| None).unwrap();
        assert!(code.contains("0x08000006 => { at = "), "the part must go back behind the call:\n{code}");
        // A far jump into code that keeps nothing: its end is the end of all.
        let far = pcode.replace("P\tSTORE\t-\tc:1:4\tr:54:4\tr:58:4\nI\t08000012", "P\tCOPY\tr:24:4\tc:0:4\nI\t08000012");
        let code = lift(&arm_program(&far), &f, &known, &|_, _| None).unwrap();
        assert!(!code.contains("0x08000006 =>"), "{code}");
    }

    #[test]
    fn a_table_leads_to_a_part_that_changes_a_register() {
        // ldr r3,[table,r2]; bx r3; mov r0,r6. The table has 0x08000010: add r6,r6,#8; bx lr
        let pcode = "\
E\tlittle\tARM:LE:32:v4t
R\t20\t4\tr0
R\t28\t4\tr2
R\t2c\t4\tr3
R\t38\t4\tr6
R\t54\t4\tsp
R\t58\t4\tlr
R\t5c\t4\tpc
F\t08000000\tFUN_08000000
I\t08000000\t08000004\tldr r3,[r2,#0x8000020]
P\tINT_ADD\tu:0:4\tr:28:4\tc:8000020:4
P\tLOAD\tr:2c:4\tc:1:4\tu:0:4
I\t08000004\t08000008\tbx r3
P\tCALLIND\t-\tr:2c:4
I\t08000008\t0800000c\tmov r0,r6
P\tCOPY\tr:20:4\tr:38:4
I\t0800000c\t-\tbx lr
P\tRETURN\t-\tr:58:4
F\t08000010\tFUN_08000010
I\t08000010\t08000014\tadd r6,r6,#8
P\tINT_ADD\tr:38:4\tr:38:4\tc:8:4
I\t08000014\t-\tbx lr
P\tRETURN\t-\tr:58:4
";
        let p = arm_program(pcode);
        let known: BTreeMap<u64, Known> = [0x0800_0000, 0x0800_0010].map(|address| (address, Known { address, arguments: vec![], result: 4 })).into();
        let mut rom = vec![0; 0x28];
        rom[0x20..0x24].copy_from_slice(&0x0800_0010u32.to_le_bytes());
        let code = lift(&p, &known[&0x0800_0000], &known, &reader(&rom, 0x0800_0000)).unwrap();
        assert!(code.contains("if to & !1 == 0x08000010 { r6 = m.kept[6]; }"), "{code}");
        // No table, no question.
        let code = lift(&p, &known[&0x0800_0000], &known, &reader(&rom[..0x20], 0x0800_0000)).unwrap();
        assert!(!code.contains("0x08000010"), "{code}");
    }

    #[test]
    fn a_helper_that_divides_also_gives_r3() {
        // bl helper; str r3,[r1]; bx r12. The helper: svc 6; bx lr
        let pcode = "\
E\tlittle\tARM:LE:32:v4t
R\t20\t4\tr0
R\t24\t4\tr1
R\t2c\t4\tr3
R\t50\t4\tr12
R\t54\t4\tsp
R\t58\t4\tlr
F\t08000000\tFUN_08000000
I\t08000000\t08000004\tbl 0x08000010
P\tCALL\t-\tm:8000010:4
I\t08000004\t08000006\tstr r3,[r1]
P\tSTORE\t-\tc:1:4\tr:24:4\tr:2c:4
I\t08000006\t-\tbx r12
P\tRETURN\t-\tr:50:4
F\t08000010\tFUN_08000010
I\t08000010\t08000012\tsvc 0x6
P\tCALLOTHER software_interrupt\t-\tc:40:4\tc:6:4
I\t08000012\t-\tbx lr
P\tRETURN\t-\tr:58:4
";
        let mut p = arm_program(pcode);
        let one = |address, result| Known { address, arguments: vec![vec!["r0:4".into()], vec!["r1:4".into()]], result };
        let known = BTreeMap::from([(0x0800_0000, one(0x0800_0000, 0)), (0x0800_0010, one(0x0800_0010, 4))]);
        let told = answers(&mut p, &known).unwrap();
        assert_eq!(told.get(&0x0800_0010), Some(&vec!["r3".to_string()]));
        let code = |a| lift(&p, &known[&a], &known, &|_, _| None).unwrap();
        let helper = code(0x0800_0010);
        assert!(helper.contains("r3 = r[2];") && helper.contains("m.kept[3] = r3;"), "{helper}");
        assert!(code(0x0800_0000).contains("m.kept[3]"), "{}", code(0x0800_0000));
    }

    #[test]
    fn leftover_high_register_uses_left_over_when_read_before_write() {
        let pcode = "\
E\tlittle\tARM:LE:32:v4t
R\t20\t4\tr0
R\t38\t4\tr6
R\t44\t4\tr9
R\t54\t4\tsp
R\t58\t4\tlr
F\t08000000\tFUN_08000000
I\t08000000\t-\tmov r6,r9
P\tCOPY\tr:38:4\tr:44:4
I\t08000004\t-\tstr r6,[r0]
P\tSTORE\t-\tc:1:4\tr:20:4\tr:38:4
P\tRETURN\t-\tr:58:4
";
        let p = arm_program(pcode);
        let f = Known { address: 0x0800_0000, arguments: vec![vec!["r0:4".into()]], result: 0 };
        let known = BTreeMap::from([(f.address, f.clone())]);
        let code = lift(&p, &f, &known, &|_, _| None).unwrap();
        assert!(code.contains("let mut r9: u32 = m.left_over(9);"), "expected r9 to initialize from m.left_over(9):\n{code}");
    }

    #[test]
    fn a_jump_that_belongs_to_another_function_takes_time() {
        // pop {r3}, and right behind it bx r3, which others call: a function of its own
        let pcode = "\
E\tlittle\tARM:LE:32:v4t
R\t20\t4\tr0
R\t2c\t4\tr3
R\t54\t4\tsp
R\t58\t4\tlr
F\t08000000\tFUN_08000000
I\t08000000\t08000002\tpop {r3}
P\tLOAD\tr:2c:4\tc:1:4\tr:54:4
P\tINT_ADD\tr:54:4\tr:54:4\tc:4:4
V\t08000002\t2c
";
        let mut p = arm_program(pcode);
        p.arm7_modes.insert(0x0800_0000, true);
        let f = Known { address: 0x0800_0000, arguments: vec![], result: 0 };
        let known = BTreeMap::from([(f.address, f.clone())]);
        let code = lift(&p, &f, &known, &reader(&[0x08, 0xbc, 0x18, 0x47], 0x0800_0000)).unwrap();
        let at = |x: &str| code.find(x).unwrap_or_else(|| panic!("no {x}:\n{code}"));
        assert!(at("m.arm7_step(0x08000000, true, 0xbc08, 0);") < at("m.load32(") && at("m.load32(") < at("m.arm7_step(0x08000002, true, 0x4718, 0);"));
        assert!(at("m.arm7_step(0x08000002") < at("let to = "), "{code}");
        // The same when the program has copied it to the memory: the instructions are in the picture of the memory.
        let mut p = arm_program(&pcode.replace("0800000", "0300000"));
        p.arm7_modes.insert(0x0300_0000, true);
        p.ram = vec![(0x0300_0000, vec![0x08, 0xbc, 0x18, 0x47])];
        let f = Known { address: 0x0300_0000, ..f };
        let code = lift(&p, &f, &BTreeMap::from([(f.address, f.clone())]), &|_, _| None).unwrap();
        assert!(code.contains("m.arm7_step(0x03000000, true, 0xbc08, 0);") && code.contains("m.arm7_step(0x03000002, true, 0x4718, 0);"), "{code}");
        let p = { let mut p = arm_program(pcode); p.arm7_modes.insert(0x0800_0000, true); p };
        assert_eq!(p.passes(), [(0x0800_0000, 0x0800_0000, 0x0800_0002)]);
    }

    #[test]
    fn mixed_thumb_arm_timing_tags_arm_body_as_arm() {
        let pcode = "\
E\tlittle\tARM:LE:32:v4t
R\t20\t4\tr0
R\t24\t4\tr1
R\t54\t4\tsp
R\t58\t4\tlr
F\t08000000\tFUN_08000000
I\t08000000\t08000002\tadd r0,pc,#4
P\tCOPY\tr:20:4\tc:08000004:4
I\t08000002\t-\tbx r0
P\tBRANCHIND\t-\tr:20:4
I\t08000004\t08000008\tadd r0,r1,#1
P\tINT_ADD\tr:20:4\tr:24:4\tc:1:4
I\t08000008\t-\tbx lr
P\tRETURN\t-\tr:58:4
";
        let mut p = arm_program(pcode);
        p.arm7_modes.insert(0x0800_0000, true);
        let f = Known { address: 0x0800_0000, arguments: vec![vec!["r0:4".into()], vec!["r1:4".into()]], result: 4 };
        let known = BTreeMap::from([(f.address, f.clone())]);
        let rom_bytes = [
            0x00, 0xa0, // 08000000: adr r0, +4 (Thumb)
            0x00, 0x47, // 08000002: bx r0 (Thumb)
            0x01, 0x00, 0x81, 0xe2, // 08000004: add r0, r1, #1 (ARM)
            0x1e, 0xff, 0x2f, 0xe1, // 08000008: bx lr (ARM)
        ];
        let code = lift(&p, &f, &known, &reader(&rom_bytes, 0x0800_0000)).unwrap();
        assert!(code.contains("m.arm7_step(0x08000000, true, 0xa000, 0);"), "missing Thumb entry step:\n{code}");
        assert!(code.contains("m.arm7_step(0x08000002, true, 0x4700, 0);"), "missing Thumb bx step:\n{code}");
        assert!(code.contains("m.arm7_step(0x08000004, false, 0xe2810001, 0);"), "ARM body should emit thumb=false and full 32-bit opcode:\n{code}");
        assert!(code.contains("m.arm7_step(0x08000008, false, 0xe12fff1e, 0);"), "ARM return should emit thumb=false:\n{code}");
    }
}
