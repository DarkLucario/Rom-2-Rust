//! What a compiler offers for the processor itself: rows of 128 bits, `cpuid` and exchanges that no thread can disturb.

/// Rows of 128 bits, which every processor can then work with.
pub const ROWS: [(&str, &str); 2] = [
    ("m128i", "#[derive(Clone, Copy, Default)]\n#[repr(C, align(16))]\npub struct m128i(pub [u8; 16]);"),
    ("m128", "#[derive(Clone, Copy, Default)]\n#[repr(C, align(16))]\npub struct m128(pub [f32; 4]);"),
];

pub fn made(ty: &str, given: &[String]) -> Option<String> {
    (ty.ends_with("::m128") && given.len() == 1 && given[0] == "[f32; 4]").then(|| "crate::cpp::library::m128(p0)".into())
}

/// `_mm_min_epu8` and its like, worked out number by number.
fn rows(name: &str, given: &[String], result: &str) -> Option<String> {
    let row = |t: &str| t.ends_with("::m128i");
    let (n, two) = (given.len(), given.len() == 2 && given.iter().all(|t| row(t)));
    let new = |value: &str| format!("crate::cpp::library::m128i({value})");
    // One number of the result from the numbers at the same place, or `x` and the number `p1`.
    let each = |of: &str, does: &str| {
        let size = of[1..].parse::<usize>().unwrap_or(8) / 8;
        let second = if two { format!("let y = {of}::from_le_bytes(p1.0[i..i + {size}].try_into().unwrap()); ") } else { String::new() };
        new(&format!("{{ let mut out = [0u8; 16]; let mut i = 0; while i < 16 {{ let x = {of}::from_le_bytes(p0.0[i..i + {size}].try_into().unwrap()); {second}let z: {of} = {does}; out[i..i + {size}].copy_from_slice(&z.to_le_bytes()); i += {size}; }} out }}"))
    };
    // Numbers of `size` bytes from both by turns, from the byte `from` on.
    let turns = |size: usize, from: usize| new(&format!("std::array::from_fn(|i| {{ let k = i / {size}; let at = {from} + k / 2 * {size} + i % {size}; if k % 2 == 0 {{ p0.0[at] }} else {{ p1.0[at] }} }})"));
    let what = name.strip_prefix("_mm_")?;
    if !row(result) {
        return Some(match what {
            "testc_si128" if two => "p0.0.iter().zip(p1.0).all(|(x, y)| !x & y == 0) as i32".into(),
            "storeu_si128" | "store_si128" if n == 2 && row(&given[1]) => "p0.write_unaligned(p1);".into(),
            "storel_epi64" if n == 2 && row(&given[1]) => "std::ptr::copy_nonoverlapping(p1.0.as_ptr(), p0.cast::<u8>(), 8);".into(),
            "movemask_epi8" if n == 1 && row(&given[0]) => "p0.0.iter().enumerate().fold(0, |all, (i, x)| all | ((x >> 7) as i32) << i)".into(),
            "movemask_ps" if n == 1 && given[0].ends_with("::m128") => "p0.0.iter().enumerate().fold(0, |all, (i, x)| all | ((x.to_bits() >> 31) as i32) << i)".into(),
            "castsi128_ps" if n == 1 && row(&given[0]) => "crate::cpp::library::m128(std::array::from_fn(|i| f32::from_bits(u32::from_le_bytes(p0.0[i * 4..i * 4 + 4].try_into().unwrap()))))".into(),
            _ => return None,
        });
    }
    let one = n == 1 && !given[0].ends_with("m128i");
    let shift = n == 2 && row(&given[0]) && given[1] == "i32";
    Some(match what {
        "setzero_si128" if n == 0 => new("[0; 16]"),
        "set1_epi8" if one => new("[p0 as u8; 16]"),
        "set1_epi16" if one => new("std::array::from_fn(|i| (p0 as i16).to_le_bytes()[i % 2])"),
        "set1_epi32" if one => new("std::array::from_fn(|i| (p0 as i32).to_le_bytes()[i % 4])"),
        "loadu_si128" | "load_si128" if n == 1 && given[0].starts_with("*const") => "p0.read_unaligned()".into(),
        "loadl_epi64" if n == 1 && given[0].starts_with("*const") => format!("let mut all = [0u8; 16]; std::ptr::copy_nonoverlapping(p0.cast::<u8>(), all.as_mut_ptr(), 8); {}", new("all")),
        "and_si128" if two => each("u8", "x & y"),
        "or_si128" if two => each("u8", "x | y"),
        "xor_si128" if two => each("u8", "x ^ y"),
        "andnot_si128" if two => each("u8", "!x & y"),
        "adds_epu8" if two => each("u8", "x.saturating_add(y)"),
        "subs_epu8" if two => each("u8", "x.saturating_sub(y)"),
        "min_epu8" if two => each("u8", "x.min(y)"),
        "max_epu8" if two => each("u8", "x.max(y)"),
        "min_epu16" if two => each("u16", "x.min(y)"),
        "max_epu16" if two => each("u16", "x.max(y)"),
        "add_epi8" if two => each("u8", "x.wrapping_add(y)"),
        "add_epi16" if two => each("u16", "x.wrapping_add(y)"),
        "add_epi32" if two => each("u32", "x.wrapping_add(y)"),
        "sub_epi16" if two => each("u16", "x.wrapping_sub(y)"),
        "sub_epi32" if two => each("u32", "x.wrapping_sub(y)"),
        "cmpeq_epi8" if two => each("u8", "if x == y { u8::MAX } else { 0 }"),
        "cmpeq_epi16" if two => each("u16", "if x == y { u16::MAX } else { 0 }"),
        "cmpeq_epi32" if two => each("u32", "if x == y { u32::MAX } else { 0 }"),
        "sign_epi16" if two => each("i16", "if y < 0 { x.wrapping_neg() } else if y == 0 { 0 } else { x }"),
        "slli_epi16" if shift => each("u16", "if p1 as u32 > 15 { 0 } else { x << p1 }"),
        "srli_epi16" if shift => each("u16", "if p1 as u32 > 15 { 0 } else { x >> p1 }"),
        "shuffle_epi8" if two => new("std::array::from_fn(|i| if p1.0[i] & 128 != 0 { 0 } else { p0.0[(p1.0[i] & 15) as usize] })"),
        "unpacklo_epi8" if two => turns(1, 0),
        "unpackhi_epi8" if two => turns(1, 8),
        "unpacklo_epi16" if two => turns(2, 0),
        "unpackhi_epi16" if two => turns(2, 8),
        "unpacklo_epi32" if two => turns(4, 0),
        "unpackhi_epi32" if two => turns(4, 8),
        "unpacklo_epi64" if two => turns(8, 0),
        "unpackhi_epi64" if two => turns(8, 8),
        _ => return None,
    })
}

pub fn free(name: &str, given: &[String], result: &str) -> Option<String> {
    if let Some(body) = rows(name, given, result) {
        return Some(body);
    }
    let ty = |i: usize| given.get(i).map_or("", String::as_str);
    let asks = |leaf: &str, sub: &str| format!("#[cfg(target_arch = \"x86_64\")] let all = {{ let r = std::arch::x86_64::__cpuid_count({leaf} as u32, {sub} as u32); [r.eax, r.ebx, r.ecx, r.edx] }}; #[cfg(not(target_arch = \"x86_64\"))] let all = [0u32; 4]; std::ptr::copy_nonoverlapping(all.as_ptr(), p0.cast::<u32>(), 4);");
    Some(match (name, given.len()) {
        ("__cpuid", 2) if ty(0) == "*mut i32" => asks("p1", "0"),
        ("__cpuidex", 3) if ty(0) == "*mut i32" => asks("p1", "p2"),
        ("_xgetbv", 1) if result == "u64" => "#[cfg(target_arch = \"x86_64\")] { let (low, high): (u32, u32); std::arch::asm!(\"xgetbv\", in(\"ecx\") p0, out(\"eax\") low, out(\"edx\") high); (high as u64) << 32 | low as u64 } #[cfg(not(target_arch = \"x86_64\"))] { 0 }".into(),
        ("_BitScanReverse" | "_BitScanReverse64", 2) if ty(0) == "*mut u32" => "if p1 == 0 { 0 } else { *p0 = p1.ilog2(); 1 }".into(),
        ("_BitScanForward" | "_BitScanForward64", 2) if ty(0) == "*mut u32" => "if p1 == 0 { 0 } else { *p0 = p1.trailing_zeros(); 1 }".into(),
        ("_InterlockedCompareExchange8" | "_InterlockedCompareExchange16" | "_InterlockedCompareExchange" | "_InterlockedCompareExchange64", 3) if ty(0).strip_prefix("*mut ") == Some(result) && matches!(result, "i8" | "i16" | "i32" | "i64") =>
            format!("match std::sync::atomic::AtomicI{}::from_ptr(p0).compare_exchange(p2, p1, std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst) {{ Ok(old) | Err(old) => old }}", &result[1..]),
        // Not every processor can do this in one step. All exchanges of this size come here.
        ("_InterlockedCompareExchange128", 4) if ty(0) == "*mut i64" && ty(3) == "*mut i64" =>
            "static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(()); let _one = ONE.lock().unwrap_or_else(|e| e.into_inner()); let is = [*p0, *p0.add(1)]; if is == [*p3, *p3.add(1)] { *p0 = p2; *p0.add(1) = p1; 1 } else { *p3 = is[0]; *p3.add(1) = is[1]; 0 }".into(),
        _ => return None,
    })
}

#[test]
fn rows_do_what_the_processor_does() {
    // Every body beside the instruction itself, with numbers of all kinds.
    let row = "crate::cpp::library::m128i".to_owned();
    let mut program = format!("#![allow(warnings)]\nmod cpp {{ pub mod library {{ {} {} }} }}\nuse cpp::library::m128i; use std::arch::x86_64::*;\n", ROWS[0].1, ROWS[1].1);
    let mut checks = String::new();
    for name in ["and_si128", "or_si128", "xor_si128", "andnot_si128", "adds_epu8", "subs_epu8", "min_epu8", "max_epu8", "min_epu16", "max_epu16", "add_epi8", "add_epi16", "add_epi32", "sub_epi16", "sub_epi32", "cmpeq_epi8", "cmpeq_epi16", "cmpeq_epi32", "sign_epi16", "shuffle_epi8",
        "unpacklo_epi8", "unpackhi_epi8", "unpacklo_epi16", "unpackhi_epi16", "unpacklo_epi32", "unpackhi_epi32", "unpacklo_epi64", "unpackhi_epi64"] {
        let body = free(&format!("_mm_{name}"), &[row.clone(), row.clone()], &row).unwrap();
        program += &format!("unsafe fn c_{name}(p0: m128i, p1: m128i) -> m128i {{ {body} }}\n");
        checks += &format!("assert_eq!(c_{name}(a, b).0, out(_mm_{name}(x, y)), \"{name}\");\n");
    }
    for name in ["slli_epi16", "srli_epi16"] {
        let body = free(&format!("_mm_{name}"), &[row.clone(), "i32".into()], &row).unwrap();
        program += &format!("unsafe fn c_{name}(p0: m128i, p1: i32) -> m128i {{ {body} }}\n");
        checks += &format!("assert_eq!(c_{name}(a, 3).0, out(_mm_{name}::<3>(x))); assert_eq!(c_{name}(a, 16).0, out(_mm_{name}::<16>(x)));\n");
    }
    let old = |t: &str| free("_InterlockedCompareExchange128", &["*mut i64".into(), "i64".into(), "i64".into(), "*mut i64".into()], t).unwrap();
    program += &format!("unsafe fn c_testc(p0: m128i, p1: m128i) -> i32 {{ {} }}\nunsafe fn c_mask(p0: m128i) -> i32 {{ {} }}\nunsafe fn c_cpuid(p0: *mut i32, p1: i32) {{ {} }}\nunsafe fn c_wide(p0: *mut i64, p1: i64, p2: i64, p3: *mut i64) -> u8 {{ {} }}\n",
        free("_mm_testc_si128", &[row.clone(), row.clone()], "i32").unwrap(), free("_mm_movemask_epi8", &[row.clone()], "i32").unwrap(), free("__cpuid", &["*mut i32".into(), "i32".into()], "()").unwrap(), old("u8"));
    program += &format!("fn out(x: __m128i) -> [u8; 16] {{ unsafe {{ std::mem::transmute(x) }} }}\n#[target_feature(enable = \"sse4.1,ssse3\")] unsafe fn all() {{ let mut seed = 7u64; for round in 0..200 {{\n let mut next = || {{ let mut r = [0u8; 16]; for v in &mut r {{ seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1); *v = match (seed >> 40) % 5 {{ 0 => 0, 1 => 255, 2 => 128, _ => (seed >> 33) as u8 }}; }} m128i(r) }};
 let (a, b) = (next(), next()); let (x, y): (__m128i, __m128i) = (std::mem::transmute(a.0), std::mem::transmute(b.0));\n{checks} assert_eq!(c_testc(a, b), _mm_testc_si128(x, y)); assert_eq!(c_testc(a, a), 1); assert_eq!(c_mask(a), _mm_movemask_epi8(x)); }}
 let mut r = [0i32; 4]; c_cpuid(r.as_mut_ptr(), 0); assert_eq!(r[1] as u32, __cpuid(0).ebx);
 let (mut at, mut was) = ([1i64, 2], [1i64, 3]); assert_eq!((c_wide(at.as_mut_ptr(), 9, 8, was.as_mut_ptr()), at, was), (0, [1, 2], [1, 2])); assert_eq!((c_wide(at.as_mut_ptr(), 9, 8, was.as_mut_ptr()), at), (1, [8, 9])); }}\nfn main() {{ unsafe {{ all() }} }}\n");
    let tmp = tempfile::tempdir().unwrap();
    let (at, exe) = (tmp.path().join("m.rs"), tmp.path().join("m.exe"));
    std::fs::write(&at, &program).unwrap();
    let made = std::process::Command::new("rustc").args(["--edition=2024", "-o"]).arg(&exe).arg(&at).output().unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let ran = std::process::Command::new(&exe).output().unwrap();
    assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
}
