//! The story scripts of Webfoot's Game Boy Advance games: a small stack language that two games of one maker share.
//!
//! Both games number the commands alike. They differ in how a jump is stored, and the later one has one command more.
//! Command: a number, and for some an operand. 0 pushes a byte. 1 pushes a number of any size: 7 bits a byte, the highest first,
//! the highest bit says that more follows, and the lowest bit of the result is the sign. 2 calls the game's function with that
//! number, 3 and 21 to 26 change a variable, 17 ends, 18 jumps, 19 jumps when the top is zero, 28 loops back, 29 pushes several.
use std::collections::{BTreeMap, HashMap};

use crate::common::Res;

pub struct Dialect {
    pub name: &'static str,
    /// Two bytes, highest first, counted from the operand's start. Otherwise one byte, counted from its end.
    pub wide_jumps: bool,
    /// The highest command number.
    pub last: u8,
}

pub const SHORT: Dialect = Dialect { name: "short", wide_jumps: false, last: 29 };
pub const WIDE: Dialect = Dialect { name: "wide", wide_jumps: true, last: 30 };

#[derive(Clone, PartialEq, Debug)]
pub struct Op {
    pub code: u8,
    /// A jump holds the place of its target in the list.
    pub args: Vec<i128>,
}

fn jumps(code: u8) -> bool {
    matches!(code, 18 | 19 | 28)
}

fn number(data: &[u8], at: &mut usize) -> Res<i128> {
    let mut value: i128 = 0;
    loop {
        let b = *data.get(*at).ok_or("the script is cut off inside a number")?;
        if value >> 119 != 0 {
            return Err("a number in the script is too big".into());
        }
        value = value << 7 | (b & 127) as i128;
        *at += 1;
        if b & 128 == 0 {
            return Ok(if value & 1 == 1 { -(value >> 1) } else { value >> 1 });
        }
    }
}

fn packed(value: i128) -> Vec<u8> {
    let mut rest = value.unsigned_abs() << 1 | (value < 0) as u128;
    let mut out = vec![(rest & 127) as u8];
    while rest >> 7 != 0 {
        rest >>= 7;
        out.push((rest & 127 | 128) as u8);
    }
    out.reverse();
    out
}

/// One command: its number, its operands (a jump's is the address it leads to), and where the next one starts.
type One = (u8, Vec<i128>, usize);

fn one(data: &[u8], start: usize, dialect: &Dialect) -> Res<One> {
    let code = *data.get(start).ok_or_else(|| format!("the script is cut off at byte {start}"))?;
    let mut at = start + 1;
    if code > dialect.last {
        return Err(format!("unknown command {code} at byte {start}"));
    }
    let cut_off = || format!("command {code} at byte {start} is cut off");
    Ok(match code {
        0 | 2 | 3 | 21..=26 => (code, vec![*data.get(at).ok_or_else(cut_off)? as i128], at + 1),
        1 => (code, vec![number(data, &mut at)?], at),
        29 => {
            let count = *data.get(at).ok_or_else(cut_off)?;
            at += 1;
            let values = (0..count).map(|_| number(data, &mut at)).collect::<Res<_>>()?;
            (code, values, at)
        }
        _ if jumps(code) => {
            let size = if dialect.wide_jumps { 2 } else { 1 };
            let distance = data.get(at..at + size).ok_or_else(cut_off)?.iter().fold(0, |n, b| n << 8 | *b as i128);
            let origin = if dialect.wide_jumps { at } else { at + size } as i128;
            (code, vec![if code == 28 { origin - distance } else { origin + distance }], at + size)
        }
        _ => (code, vec![], at),
    })
}

/// The commands in address order, and how many bytes they take. The code ends after the last command that can be reached.
pub fn read_code(data: &[u8], dialect: &Dialect) -> Res<(Vec<Op>, usize)> {
    let (mut found, mut todo): (BTreeMap<usize, One>, Vec<i128>) = (BTreeMap::new(), vec![0]);
    while let Some(at) = todo.pop() {
        let mut at = usize::try_from(at).map_err(|_| "a jump leads in front of the script")?;
        while !found.contains_key(&at) {
            let op = one(data, at, dialect)?;
            if jumps(op.0) {
                todo.push(op.1[0]);
            }
            let (last, after) = (matches!(op.0, 17 | 18), op.2);
            found.insert(at, op);
            if last {
                break;
            }
            at = after;
        }
    }
    let middle = |at: i128| format!("a jump leads into the middle of a command, at byte {at}");
    let (mut end, mut spans) = (0, vec![]);
    for (at, (code, args, after)) in found {
        if at < end {
            return Err(middle(at as i128));
        }
        while end < at { // never reached, but part of the script
            let (code, args, after) = one(data, end, dialect)?;
            if after > at {
                return Err(middle(at as i128));
            }
            spans.push((end, code, args));
            end = after;
        }
        spans.push((at, code, args));
        end = after;
    }
    let place: HashMap<i128, i128> = spans.iter().enumerate().map(|(i, x)| (x.0 as i128, i as i128)).collect();
    let ops = spans.into_iter().map(|(_, code, args)| Ok(Op { code, args: if jumps(code) { vec![*place.get(&args[0]).ok_or_else(|| middle(args[0]))?] } else { args } }));
    Ok((ops.collect::<Res<_>>()?, end))
}

pub fn write_code(ops: &[Op], dialect: &Dialect) -> Res<Vec<u8>> {
    let size = if dialect.wide_jumps { 2 } else { 1 };
    let mut parts: Vec<Vec<u8>> = vec![];
    for op in ops {
        if op.code > dialect.last {
            return Err(format!("command {} does not exist in the {} form", op.code, dialect.name));
        }
        let mut part = vec![op.code];
        match op.code {
            c if jumps(c) => part.resize(1 + size, 0),
            1 => part.extend(packed(op.args[0])),
            29 => {
                part.push(u8::try_from(op.args.len()).map_err(|_| "bytes must be in range(0, 256)")?);
                part.extend(op.args.iter().flat_map(|a| packed(*a)));
            }
            c => {
                for a in &op.args {
                    let shown = op.args.iter().map(i128::to_string).collect::<Vec<_>>().join(", ");
                    part.push(u8::try_from(*a).map_err(|_| format!("command {c} cannot hold ({shown}{})", if op.args.len() == 1 { "," } else { "" }))?);
                }
            }
        }
        parts.push(part);
    }
    let mut starts = vec![0i128];
    parts.iter().for_each(|p| starts.push(starts.last().unwrap() + p.len() as i128));
    for (i, op) in ops.iter().enumerate().filter(|(_, op)| jumps(op.code)) {
        let origin = starts[i] + 1 + if dialect.wide_jumps { 0 } else { size as i128 };
        let to = usize::try_from(op.args[0]).ok().and_then(|n| starts.get(n)).ok_or("a jump leads out of the script")?;
        let distance = if op.code == 28 { origin - to } else { to - origin };
        if !(0..1 << (8 * size)).contains(&distance) {
            return Err(format!("the jump at command {i} is too far for the {} form: {distance} bytes", dialect.name));
        }
        parts[i].truncate(1);
        parts[i].extend(&(distance as u16).to_be_bytes()[2 - size..]);
    }
    Ok(parts.concat())
}

struct Bits<'a> {
    data: &'a [u8],
    word: u32,
    left: u32,
    used: usize,
}

impl Bits<'_> {
    fn bit(&mut self) -> Res<bool> {
        if self.left == 0 {
            self.word = crate::bytes::u32_at(self.data, self.used).ok_or("the packed piece is cut off")?;
            (self.left, self.used) = (32, self.used + 4);
        }
        self.left -= 1;
        Ok(self.word >> self.left & 1 == 1)
    }

    fn number(&mut self, count: u64) -> Res<u64> {
        let mut value = 0;
        for _ in 0..count {
            value = value << 1 | self.bit()? as u64;
        }
        Ok(value)
    }

    fn integer(&mut self) -> Res<u64> {
        let mut value: u64 = 1;
        loop {
            if value >> 62 != 0 {
                return Err("the packed piece has a number that is too big".into());
            }
            value = value << 1 | self.bit()? as u64;
            if !self.bit()? {
                return Ok(value);
            }
        }
    }
}

fn repeat(out: &mut Vec<u8>, back: u64, count: u64) -> Res<()> {
    let from = usize::try_from(back).ok().filter(|b| *b > 0).and_then(|b| out.len().checked_sub(b)).ok_or("the packed piece repeats something before its start")?;
    for i in 0..count as usize {
        out.push(out[from + i]);
    }
    Ok(())
}

/// Contents of a piece packed with JCALG1, and the bytes it takes. Its bits come in words of 32, highest first.
pub fn unpack(data: &[u8]) -> Res<(Vec<u8>, usize)> {
    let mut b = Bits { data, word: 0, left: 0, used: 0 };
    let (mut out, mut last, mut base, mut letter, mut offset) = (vec![], 1u64, 8u64, 0u64, 0u64);
    loop {
        if b.bit()? {
            out.push((b.number(letter)? + offset) as u8);
        } else if b.bit()? {
            let high = b.integer()?;
            if high == 2 {
                let count = b.integer()?;
                repeat(&mut out, last, count)?;
                continue;
            }
            last = (high - 3).checked_mul(1 << base).ok_or("the packed piece repeats something before its start")? + b.number(base)?;
            let count = b.integer()? + match last { 0x10000.. => 3, 0x37FF.. => 2, 0x27F.. => 1, 0..=127 => 4, _ => 0 };
            repeat(&mut out, last, count)?;
        } else if b.bit()? {
            match b.number(4)? {
                1 => out.push(0),
                0 if b.bit()? => loop {
                    for _ in 0..256 {
                        out.push(b.number(8)? as u8);
                    }
                    if !b.bit()? {
                        break;
                    }
                },
                0 => {
                    letter = 7 + b.bit()? as u64;
                    offset = if letter == 8 { 0 } else { b.number(8)? };
                }
                back => repeat(&mut out, back - 1, 1)?,
            }
        } else {
            let (back, count) = (b.number(7)?, 2 + b.number(2)?);
            if back > 0 {
                last = back;
                repeat(&mut out, back, count)?;
            } else if count == 2 {
                return Ok((out, b.used));
            } else {
                base = b.number(count + 1)?;
            }
        }
    }
}

/// A piece that `unpack` and the games read. Simple: letters as they are, and what stood up to 127 bytes earlier.
pub fn pack(data: &[u8]) -> Vec<u8> {
    let mut bits = String::from("001000001"); // letters are 8 bits from here on
    let mut at = 0;
    while at < data.len() {
        let (mut best, mut back) = (0, 0);
        for b in 1..=at.min(127) {
            let n = (at..data.len()).take_while(|i| data[*i] == data[i - b]).count();
            if n > best {
                (best, back) = (n, b);
            }
        }
        if best >= 6 { // the general form, whose count is stored 4 smaller for near places
            bits += &format!("01{}{back:08b}{}", integer(3), integer(best - 4));
        } else if best >= 2 {
            best = best.min(5);
            bits += &format!("000{back:07b}{:02b}", best - 2);
        } else {
            best = 1;
            bits += &format!("1{:08b}", data[at]);
        }
        at += best;
    }
    bits += "000000000000";
    bits.extend(std::iter::repeat_n('0', bits.len().next_multiple_of(32) - bits.len()));
    bits.as_bytes().chunks(32).flat_map(|c| c.iter().fold(0u32, |n, b| n << 1 | (b - b'0') as u32).to_le_bytes()).collect()
}

/// At least 2: its bits behind the first, each followed by whether more come.
fn integer(value: usize) -> String {
    let digits = &format!("{value:b}")[1..];
    digits.chars().enumerate().flat_map(|(i, d)| [d, if i + 1 < digits.len() { '1' } else { '0' }]).collect()
}
