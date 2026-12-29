use crate::source::re;
use super::Function;
use std::collections::BTreeMap;

// Match only the exact dispatcher emitted by lift for a guarded block with
// a common exit. The middle block may have a conditional back edge.
pub(super) fn structured(body: &str) -> Option<String> {
    let (prefix, arms) = body
        .split_once("    let mut at = 0;\n    loop {\n        match at {\n            0 => {\n")?;
    let (head, arms) = arms.split_once("\n            }\n            1 => {\n")?;
    let (middle, end) = arms.split_once("\n            }\n            2 => {\n")?;
    let end =
        end.strip_suffix("\n            }\n            _ => unreachable!(),\n        }\n    }")?;
    let head = head.strip_suffix("\n                at = 1; continue;")?;
    let (before, guard) = head.rsplit_once("                if ")?;
    let guard = guard.strip_suffix(" { at = 2; continue; }")?;
    let middle = middle.strip_suffix("\n                at = 2; continue;")?;
    let (work, repeat) = match middle.strip_suffix(" { at = 1; continue; }") {
        Some(looping) => {
            let (work, test) = looping.rsplit_once("                if ")?;
            (work, Some(test))
        }
        None => (middle, None),
    };
    if [before, guard, work, repeat.unwrap_or(""), end]
        .iter()
        .any(|s| s.contains("continue") || s.contains("at = ") || s.contains(" => "))
    {
        return None;
    }
    let mut out = prefix.to_owned();
    let lines = |s: &str, pad: &str| {
        s.lines()
            .map(|line| format!("{pad}{}\n", line.trim_start()))
            .collect::<String>()
    };
    out += &lines(before, "    ");
    out += &format!("    if !({guard}) {{\n");
    if let Some(test) = repeat {
        out += "        loop {\n";
        out += &lines(work, "            ");
        out += &format!("            if !({test}) {{ break; }}\n        }}\n");
    } else {
        out += &lines(work, "        ");
    }
    out += "    }\n";
    out += &lines(end, "    ");
    out.pop();
    Some(out)
}

// Only a direct read whose result is returned gets a purpose name. Retain
// the address-based symbol for callers, records and incremental rebuilds.
pub(super) fn named(f: &Function, code: String) -> String {
    if !f.arguments.is_empty()
        || !(1..=4).contains(&f.result)
        || code.lines().count() != 3
        || !code.starts_with("    let mut r1: u32 = m.left_over(1);\n    let mut sp: u32 = m.sp;\n")
    {
        return code;
    }
    for (reg, purpose) in [
        ("GBA_KEYINPUT", "read_keys"),
        ("GBA_VCOUNT", "read_scanline"),
        ("GBA_DISPSTAT", "read_display_status"),
        ("GBA_IE", "read_enabled_interrupts"),
        ("GBA_IF", "read_pending_interrupts"),
    ] {
        if code.ends_with(&format!("return m.gives(m.load16({reg}), r1) as u32;")) {
            return format!(
                "    fn {purpose}(m: &mut Gba) -> u32 {{\n{}\n    }}\n    {purpose}(m)",
                code.lines()
                    .map(|s| format!("    {s}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            );
        }
    }
    code
}

// Describe observed fields without casting guest memory to host pointers.
// Keep the original load operations for alignment, bus timing and sign extension.
pub(super) fn layout(f: &Function, code: &str) -> Option<String> {
    if !f.arguments.first()?.first()?.starts_with("r0:4*")
        || !code.contains("let mut r0: u32 = param_1;")
        || code.contains("r0 =")
        || code.contains("m.call(")
    {
        return None;
    }
    re!(
        LOAD,
        r"m\.(u8|load16s|load16|load32)\((r0(?:\.wrapping_add\((0x[0-9a-f]+|[0-9]+)u32\))?)\)"
    );
    let mut fields = BTreeMap::new();
    for cap in LOAD.captures_iter(code) {
        let value = cap.get(3).map_or("0", |s| s.as_str());
        let offset: usize = if let Some(hex) = value.strip_prefix("0x") {
            usize::from_str_radix(hex, 16).ok()?
        } else {
            value.parse().ok()?
        };
        let ty = match &cap[1] {
            "u8" => ("u8", 1),
            "load16s" => ("i16", 2),
            "load16" => ("u16", 2),
            _ => ("u32", 4),
        };
        if offset > 4096 || fields.insert(offset, ty).is_some_and(|old| old != ty) {
            return None;
        }
    }
    if fields.len() < 2 {
        return None;
    }
    let mut out = String::from("    #[repr(C, packed)]\n    struct InputLayout {\n");
    let mut pos = 0;
    for (&offset, &(ty, width)) in &fields {
        if offset < pos {
            return None;
        }
        if offset > pos {
            out += &format!("        gap_{pos}: [u8; {}],\n", offset - pos);
        }
        out += &format!("        field_{offset}: {ty},\n");
        pos = offset + width;
    }
    out += "    }\n";
    out += &LOAD.replace_all(code, |c: &regex::Captures<'_>| {
        let n = c.get(3).map_or("0", |s| s.as_str());
        let offset = if let Some(hex) = n.strip_prefix("0x") {
            usize::from_str_radix(hex, 16).unwrap()
        } else {
            n.parse().unwrap()
        };
        format!(
            "m.{}(r0.wrapping_add(core::mem::offset_of!(InputLayout, field_{offset}) as u32))",
            &c[1]
        )
    });
    Some(out)
}
