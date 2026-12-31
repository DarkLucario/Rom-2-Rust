use super::*;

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
