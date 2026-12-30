//! Complete an ARM block transfer when the export stops at its computed entry.
//! Accept only bounded entries, supported instructions and a closed branch graph.
use super::*;

fn immediate(word: u32) -> u32 {
    (word & 255).rotate_right((word >> 8 & 15) * 2)
}

pub(super) fn recover(p: &mut Program, base: u64, data: &[u8]) {
    if p.big { return }
    let register = |id| p.registers.iter().find(|r| r.2 == id).map(|r| Place {
        space: Space::Register, offset: r.0, size: r.1,
    });
    let ids = p.is.all.iter().copied().chain([p.is.sp, p.is.link]).chain(p.is.flags.iter().copied());
    let Some(regs) = ids.map(register).collect::<Option<Vec<_>>>() else { return };
    let fetch = |at: u64| {
        let i = at.checked_sub(base)? as usize;
        Some(u32::from_le_bytes(data.get(i..i + 4)?.try_into().ok()?))
    };
    let entries: HashSet<_> = p.functions.keys().copied().collect();
    for (&start, code) in &mut p.functions {
        if start >> 24 != base >> 24 || start % 4 != 0 { continue }
        let Some(last) = code.ops.last().filter(|op| &*op.name == "BRANCHIND") else { continue };
        let at = last.at;
        if code.jumps.contains_key(&at) || (start..=at).step_by(4).any(|a| !code.steps.contains_key(&a)) { continue }
        let Some((targets, mut tail, end)) = decode(at, &fetch, &regs) else { continue };
        if tail.steps.keys().any(|a| entries.contains(a) || code.steps.contains_key(a)) { continue }
        for step in tail.steps.values_mut() { step.first += code.ops.len(); }
        code.jumps.insert(at, targets);
        code.steps.extend(tail.steps);
        code.ops.extend(tail.ops);
        p.transfer_ends.insert(start, end);
    }
}

fn decode(at: u64, fetch: &impl Fn(u64) -> Option<u32>, regs: &[Place]) -> Option<(Vec<u64>, Code, u64)> {
    let (mask, reverse, jump) = (fetch(at - 8)?, fetch(at - 4)?, fetch(at)?);
    // ANDS tmp, count, #mask; RSB tmp, tmp, #limit; ADD pc, pc, tmp, LSR #n
    let tmp = jump & 15;
    if jump & 0xffff_f070 != 0xe08f_f020 || tmp >= 13
        || mask & 0xfff0_f000 != 0xe210_0000 | tmp << 12
        || reverse & 0xffff_f000 != 0xe260_0000 | tmp << 16 | tmp << 12 { return None }
    let (bits, limit, shift) = (immediate(mask), immediate(reverse), jump >> 7 & 31);
    if shift == 0 || bits > limit || limit > 4096 { return None }
    let targets: BTreeSet<_> = (0..=bits).filter(|v| v & !bits == 0)
        .map(|v| at + 8 + (((limit - v) >> shift) & !3) as u64).collect();
    let mut code = Code::default();
    let mut destinations = vec![];
    let mut transferred = false;
    let c = |v: u32| Place { space: Space::Constant, offset: v as u64, size: 4 };
    let (ng, zr, cy, ov) = (regs[15], regs[16], regs[17], regs[18]);
    let test = Place { space: Space::Unique, offset: 0x70000000, size: 1 };
    for i in 1..=128 {
        let pc = at + i * 4;
        let w = fetch(pc)?;
        code.steps.insert(pc, Step { first: code.ops.len(), after: Some(pc + 4) });
        let mut emit = |name: &str, out, into| code.ops.push(Op { at: pc, name: name.into(), out, into });
        let rn = (w >> 16 & 15) as usize;
        let rd = (w >> 12 & 15) as usize;
        if w == 0xe12fff1e {
            if !transferred || targets.iter().chain(&destinations).any(|a| !code.steps.contains_key(a)) { return None }
            emit("RETURN", None, vec![regs[14]]);
            code.steps.get_mut(&pc)?.after = None;
            return Some((targets.into_iter().collect(), code, pc + 3));
        } else if w & 0xffe00000 == 0xe8a00000 {
            // STMIA/LDMIA with writeback. Reject PC, empty masks and base aliasing.
            if rn >= 14 || w & 0x8000 != 0 || w & 0xffff == 0 || w & (1 << rn) != 0 { return None }
            let base = regs[rn];
            let load = w & (1 << 20) != 0;
            for (n, &reg) in regs[..15].iter().enumerate() {
                if w & (1 << n) == 0 { continue }
                if load { emit("LOAD", Some(reg), vec![c(0), base]); }
                else { emit("STORE", None, vec![c(0), base, reg]); }
                emit("INT_ADD", Some(base), vec![base, c(4)]);
            }
            transferred = true;
        } else if matches!(w >> 20, 0xe25 | 0xe21) && rn < 13 && rd < 13 {
            let imm = c(immediate(w));
            if w >> 20 == 0xe25 {
                emit("INT_SBORROW", Some(ov), vec![regs[rn], imm]);
                emit("INT_LESSEQUAL", Some(cy), vec![imm, regs[rn]]);
                emit("INT_SUB", Some(regs[rd]), vec![regs[rn], imm]);
            } else {
                if w & 0xf00 != 0 { return None }
                emit("INT_AND", Some(regs[rd]), vec![regs[rn], imm]);
            }
            emit("INT_SLESS", Some(ng), vec![regs[rd], c(0)]);
            emit("INT_EQUAL", Some(zr), vec![regs[rd], c(0)]);
        } else if w >> 24 & 15 == 10 {
            let target = (pc + 8).checked_add_signed((((w << 8) as i32) >> 6) as i64)?;
            destinations.push(target);
            let yes = match w >> 28 {
                0 => zr,
                5 => { emit("BOOL_NEGATE", Some(test), vec![ng]); test }
                12 => {
                    emit("INT_NOTEQUAL", Some(test), vec![ng, ov]);
                    emit("BOOL_OR", Some(test), vec![test, zr]);
                    emit("BOOL_NEGATE", Some(test), vec![test]);
                    test
                }
                _ => return None,
            };
            emit("CBRANCH", None, vec![Place { space: Space::Memory, offset: target, size: 4 }, yes]);
        } else { return None }
    }
    None
}
