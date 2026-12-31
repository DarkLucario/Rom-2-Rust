//! Bodies of library functions that stand alone: some of the system's, checksums, and rare ones of the standard library.
use super::bodies::called;

fn at(ty: &str) -> Option<&str> {
    ty.strip_prefix("*const ").or_else(|| ty.strip_prefix("*mut "))
}

/// What C itself writes. Visual C++ only has these for programs that ask for them.
const PRINTS: &str = "#[cfg_attr(windows, link(name = \"legacy_stdio_definitions\"))] unsafe extern \"C\" { fn printf(f: *const i8, ...) -> i32; fn fprintf(to: *mut (), f: *const i8, ...) -> i32; }";

/// What can stand for `...` in C.
fn shown(ty: &str) -> bool {
    matches!(ty, "i32" | "u32" | "i64" | "u64" | "f64") || ty.starts_with('*') && !ty.contains('[')
}

pub fn free(name: &str, given: &[String], result: &str) -> Option<String> {
    if let Some(done) = super::crypto::free(name, given, result) {
        return Some(done);
    }
    let ty = |i: usize| given.get(i).map_or("", String::as_str);
    let n = given.len();
    let e = at(ty(0)).unwrap_or("");
    // Two places in one row.
    let row = n >= 2 && !matches!(e, "" | "()" | "_") && at(ty(1)) == Some(e) && ty(0).starts_with("*mut ");
    let asks = |i: usize, args: &str| called(&format!("p{i}"), ty(i), args).filter(|_| ty(i).contains("Fn(*"));
    let shared = |t: &str| t.ends_with('>') && t.split('<').next().is_some_and(|t| t.ends_with("CppShared"));
    if let Some(of) = name.strip_prefix("crc<") {
        let all: Vec<&str> = of.trim_end_matches('>').split(',').map(str::trim).collect();
        let [bits, by, first, last, turn_in, turn_out] = all.as_slice() else { return None };
        return Some(format!("cpp_crc(std::slice::from_raw_parts(p0.cast(), p1 as usize), {bits}, {by}, {first}, {last}, {turn_in}, {turn_out}) as {result}"));
    }
    Some(match (name, n) {
        ("XXH3_64bits", 2) => "cpp_xxh3(if p1 == 0 { &[] } else { std::slice::from_raw_parts(p0.cast(), p1 as usize) })".into(),
        // The system's own words for the one thread, and hints that change nothing that a program could see.
        ("GetCurrentThread", 0) => "std::ptr::null_mut()".into(),
        ("SetThreadPriority" | "SetConsoleTextAttribute", _) => "1".into(),
        ("SetThreadDescription" | "GetConsoleScreenBufferInfo", _) => "0".into(),
        ("OutputDebugStringW" | "OutputDebugStringA", 1) => "let _ = p0;".into(),
        ("qsort" | "qsort_s", 4 | 5) => format!(
            "let size = p2 as usize; let all = std::slice::from_raw_parts_mut(p0.cast::<u8>(), p1 as usize * size); let from = all.to_vec(); let mut order: Vec<&[u8]> = from.chunks_exact(size.max(1)).collect(); let less = p3.unwrap(); cpp_ordered(&mut order, &mut |a, b| less({}a.as_ptr().cast_mut().cast(), b.as_ptr().cast_mut().cast()) > 0); for (to, one) in all.chunks_exact_mut(size.max(1)).zip(order) {{ to.copy_from_slice(one); }}",
            if n == 5 { "p4, " } else { "" }),
        // Hints that a processor or a compiler may leave out, and how fine Windows' clock is.
        ("_mm_prefetch" | "__assume", _) => "".into(),
        ("timeBeginPeriod" | "timeEndPeriod", 1) => "0".into(),
        ("DebugBreak", 0) => "std::process::abort()".into(),
        ("GetStdHandle", 1) => "p0 as usize as *mut ()".into(),
        ("FormatMessageA", 7) => "let text = std::ffi::CString::new(std::io::Error::from_raw_os_error(p2 as i32).to_string()).unwrap_or_default(); let n = text.as_bytes().len(); if p0 & 0x100 != 0 { p4.cast::<*mut i8>().write(text.into_raw().cast()); n as u32 } else if n < p5 as usize { std::ptr::copy_nonoverlapping(text.as_ptr().cast::<u8>(), p4.cast(), n + 1); n as u32 } else { 0 }".into(),
        ("LocalFree", 1) => "if !p0.is_null() { drop(std::ffi::CString::from_raw(p0.cast())); } std::ptr::null_mut()".into(),
        ("GetSystemInfo", 1) => "(*p0).dwPageSize = 4096;".into(),
        ("GlobalMemoryStatusEx", 1) => "#[repr(C)] struct All { len: u32, load: u32, sizes: [u64; 7] } unsafe extern \"system\" { fn GlobalMemoryStatusEx(all: *mut All) -> i32; } let mut all = All { len: 64, load: 0, sizes: [0; 7] }; let done = GlobalMemoryStatusEx(&mut all); (*p0).ullTotalPhys = all.sizes[0]; (*p0).ullTotalPageFile = all.sizes[2]; done".into(),
        ("operator new", 1) if ty(0) == "u64" => "unsafe extern \"C\" { fn malloc(n: usize) -> *mut (); } malloc(p0.max(1) as usize)".into(),
        ("operator delete", 1 | 2) => "unsafe extern \"C\" { fn free(p: *mut ()); } free(p0)".into(),
        // UTF-8. The other code pages are those of the system.
        ("MultiByteToWideChar", 6) => "let all: &[u8] = if p3 < 0 { std::ffi::CStr::from_ptr(p2.cast()).to_bytes_with_nul() } else { std::slice::from_raw_parts(p2.cast(), p3 as usize) }; if p0 != 65001 { unsafe extern \"system\" { fn MultiByteToWideChar(page: u32, how: u32, from: *const u8, n: i32, to: *mut u16, room: i32) -> i32; } return MultiByteToWideChar(p0, p1, all.as_ptr(), all.len() as i32, p4.cast(), p5); } let wide: Vec<u16> = String::from_utf8_lossy(all).encode_utf16().collect(); if p5 != 0 { if wide.len() > p5 as usize { return 0; } std::ptr::copy_nonoverlapping(wide.as_ptr(), p4.cast(), wide.len()); } wide.len() as i32".into(),
        ("WideCharToMultiByte", 8) => "let all: &[u16] = std::slice::from_raw_parts(p2.cast(), if p3 < 0 { (0..).find(|i| *p2.cast::<u16>().add(*i) == 0).unwrap() + 1 } else { p3 as usize }); if p0 != 65001 { unsafe extern \"system\" { fn WideCharToMultiByte(page: u32, how: u32, from: *const u16, n: i32, to: *mut u8, room: i32, other: *const u8, used: *mut i32) -> i32; } return WideCharToMultiByte(p0, p1, all.as_ptr(), all.len() as i32, p4.cast(), p5, p6.cast(), p7.cast()); } let text = String::from_utf16_lossy(all); if p5 != 0 { if text.len() > p5 as usize { return 0; } std::ptr::copy_nonoverlapping(text.as_ptr(), p4.cast(), text.len()); } text.len() as i32".into(),
        ("utf_to_utf", 4) if at(ty(0)) == Some("i8") && result == "Vec<u16>" => "String::from_utf8_lossy(std::slice::from_raw_parts(p0.cast(), p1.offset_from(p0) as usize)).encode_utf16().collect()".into(),
        ("utf_to_utf", 4) if at(ty(0)) == Some("u16") && result == "String" => "String::from_utf16_lossy(std::slice::from_raw_parts(p0.cast(), p1.offset_from(p0) as usize))".into(),
        ("max", 0) if matches!(result, "u8" | "u16" | "u32" | "u64" | "i8" | "i16" | "i32" | "i64") => format!("{result}::MAX"),
        ("eof", 0) if result == "i32" => "-1".into(),
        ("make_unique_for_overwrite", 1) if result.starts_with("Vec<") => "vec![Default::default(); p0 as usize]".into(),
        ("lodepng_error_text", 1) => "c\"the picture cannot be read or written\".as_ptr().cast()".into(),
        ("throw_exception", 1) => "std::panic::panic_any(\"boost::archive::archive_exception\")".into(),
        ("printf", _) if ty(0) == "*const i8" && given[1..].iter().all(|t| shown(t)) => format!("{PRINTS} printf({})", (0..n).map(|i| format!("p{i}")).collect::<Vec<_>>().join(", ")),
        ("fprintf", _) if n > 1 && ty(1) == "*const i8" && given[2..].iter().all(|t| shown(t)) => format!("{PRINTS} fprintf(p0.cast(), {})", (1..n).map(|i| format!("p{i}")).collect::<Vec<_>>().join(", ")),
        ("memccpy", 4) => "for i in 0..p3 as usize { let b = *p1.cast::<u8>().add(i); p0.cast::<u8>().add(i).write(b); if b == p2 as u8 { return p0.cast::<u8>().add(i + 1).cast(); } } std::ptr::null_mut()".into(),
        ("notify_all_at_thread_exit", 2) => "drop(p1); (*p0).notify();".into(),
        ("reverse_copy", 3) if row && ty(2) == ty(0) => "let mut to = p2; let mut i = p1; while i != p0 { i = i.wrapping_sub(1); *to = (*i).clone(); to = to.wrapping_add(1); } to".into(),
        ("swap_ranges", 3) if row && ty(2) == ty(0) => "let (mut i, mut to) = (p0, p2); while i != p1 { std::ptr::swap(i, to); i = i.wrapping_add(1); to = to.wrapping_add(1); } to".into(),
        ("replace", 4) if row && at(ty(2)) == Some(e) && at(ty(3)) == Some(e) => "let (old, new) = ((*p2).clone(), (*p3).clone()); let mut i = p0; while i != p1 { if *i == old { *i = new.clone(); } i = i.wrapping_add(1); }".into(),
        // `boost::replace_all(text, \"a\", \"b\")`
        ("replace_all", 3) if ty(0) == "*mut String" && at(ty(1)).is_some_and(|t| t.starts_with("[i8;")) && at(ty(2)).is_some_and(|t| t.starts_with("[i8;")) => "let word = |p: *const i8| String::from_utf8_unchecked(std::ffi::CStr::from_ptr(p.cast()).to_bytes().to_vec()); *p0 = (*p0).replace(&word(p1.cast()), &word(p2.cast()));".into(),
        ("stable_partition", 3) if row => format!("let all = std::slice::from_raw_parts(p0, p1.offset_from(p0) as usize); let (yes, no): (Vec<_>, Vec<_>) = all.iter().cloned().partition(|a| {}); let mid = p0.wrapping_add(yes.len()); let mut to = p0; for v in yes.into_iter().chain(no) {{ *to = v; to = to.wrapping_add(1); }} mid", asks(2, "a as *const _ as *mut _").map(|c| if ty(2).contains("(*const ") { c.replace(" as *mut _", "") } else { c })?),
        // The first of those for which the lambda says that none comes before it.
        ("min_element" | "max_element", 3) if at(ty(0)) == at(ty(1)) && !e.is_empty() => {
            let (a, b) = if name == "min_element" { ("i", "best") } else { ("best", "i") };
            format!("if p0 == p1 {{ return p1; }} let mut best = p0; let mut i = p0.wrapping_add(1); while i != p1 {{ if {} {{ best = i; }} i = i.wrapping_add(1); }} best", asks(2, &format!("{a}, {b}"))?)
        }
        ("remove", 3) if row && shared(e) && at(ty(2)) == Some(e) => "let v = (*p2).get(); let (mut i, mut to) = (p0, p0); while i != p1 { if (*i).get() != v { if to != i { std::ptr::swap(to, i); } to = to.wrapping_add(1); } i = i.wrapping_add(1); } to".into(),
        ("transform", 4) if row && at(ty(2)).is_some() => format!("let (mut i, mut to) = (p0, p2); while i != p1 {{ *to = {}; i = i.wrapping_add(1); to = to.wrapping_add(1); }} to", asks(3, "i")?),
        ("transform", 5) if row && at(ty(2)).is_some() && at(ty(3)).is_some() => format!("let (mut i, mut j, mut to) = (p0, p2, p3); while i != p1 {{ *to = {}; i = i.wrapping_add(1); j = j.wrapping_add(1); to = to.wrapping_add(1); }} to", asks(4, "i, j")?),
        // How far it goes stands in a type of the library that is only a number.
        ("next" | "prev", 2) if super::keys::place(ty(0)).is_some() && ty(1).contains("iterator_traits_") => format!("p0.by({}(p1 as i64))", if name == "prev" { "-" } else { "" }),
        // `bits[i]` of the program's own: it says itself whether it is set.
        ("exchange", 2) if e == "bool" && result == "bool" && at(ty(1)).is_some_and(|t| t.starts_with("crate::cpp::") && !t.contains("::library::") && !t.contains("::cpp_own::")) => "let new = (*p1).op_to_bool(); std::ptr::replace(p0, new)".into(),
        ("operator|", 2) if ty(0) == "i32" && ty(1) == "i32" && result == "i32" => "p0 | p1".into(),
        ("clamp", 3) if ty(0) == ty(1) && ty(1) == ty(2) && e.contains("CppTime<") => "if *p0 < *p1 { p1 } else if *p2 < *p0 { p2 } else { p0 }".into(),
        ("operator<=>", 2) if e.strip_prefix("Option<").and_then(|t| t.strip_suffix('>')) == at(ty(1)) && result == "f32" => "(*p0).partial_cmp(&Some((*p1).clone())).map_or(f32::NAN, |o| o as i8 as f32)".into(),
        // `ar & x` where the saving and the loading stand apart.
        ("split_free", 3) | ("save_collection", 2) if e.ends_with("CppSaver") && at(ty(1)).is_some() => format!("CppSaved::save(p1{}, &mut *p0);", if ty(1).starts_with("*const ") { ".cast_mut()" } else { "" }),
        ("split_free", 3) | ("load_collection", 2) if e.ends_with("CppLoader") && ty(1).starts_with("*mut ") => "CppSaved::load(p1, &mut *p0);".into(),
        ("make_format_args", _) if n > 0 && given.iter().all(|g| matches!(at(g), Some("Vec<i8>" | "String"))) => format!("CppArgs(vec![{}])", (0..n).map(|i| if at(ty(i)) == Some("String") { format!("(*p{i}).cpp_arg()") } else { format!("std::ffi::CStr::from_ptr((*p{i}).as_ptr().cast()).to_string_lossy().into_owned().cpp_arg()") }).collect::<Vec<_>>().join(", ")),
        // `std::ranges::any_of(list, test)`
        ("operator()", 3) if result == "bool" && e.starts_with("Vec<") && ty(2).ends_with("std_identity") => format!("(*p0).iter().any(|a| {})", asks(1, "a as *const _")?),
        _ => return None,
    })
}

pub fn method(owner: &str, name: &str, given: &[String], result: &str) -> Option<String> {
    let ty = |i: usize| given.get(i).map_or("", String::as_str);
    let n = given.len();
    let own = super::keys::own_name(owner);
    Some(match (owner, name, n) {
        ("String", "assign", 3) if at(ty(1)) == Some("i8") => "let more = std::slice::from_raw_parts(p1.cast::<u8>(), p2 as usize).to_vec(); *p0 = String::from_utf8_unchecked(more); p0".into(),
        ("String", "erase", 3) if at(ty(1)) == Some("i8") && ty(1) == ty(2) => format!("let v = (*p0).as_mut_vec(); let from = p1.cast::<u8>().offset_from(v.as_ptr()) as usize; let to = p2.cast::<u8>().offset_from(v.as_ptr()) as usize; v.drain(from..to); v.as_mut_ptr().wrapping_add(from) as {result}"),
        ("String", "replace", 5) if ty(4) == "i8" => "let v = (*p0).as_mut_vec(); let from = p1 as usize; let to = from + (v.len() - from).min(p2 as usize); v.splice(from..to, std::iter::repeat_n(p4 as u8, p3 as usize)); p0".into(),
        // Nothing here makes one from a pattern, so there only are those without one.
        (o, "empty", 1) if o.ends_with("boost_basic_regex_char") => "let _ = p0; true".into(),
        ("String", "shrink_to_fit", 1) => "(*p0).shrink_to_fit();".into(),
        (_, "cbegin", 1) if owner.starts_with("*const [") || owner.starts_with("*mut [") => format!("(*p0).cast::<{}>()", at(result)?),
        (_, "cend", 1) if owner.starts_with("*const [") || owner.starts_with("*mut [") => format!("(*p0).cast::<{}>().wrapping_add((*p0).len())", at(result)?),
        ("&'static str", _, 1) if result == "*const &'static str" && name.contains("basic_string_view") => "p0".into(),
        (_, "data", 1) if owner.starts_with("Vec<") => "(*p0).as_mut_ptr()".into(),
        (_, "erase", 3) if owner.starts_with("Vec<") && at(ty(1)).is_some() && ty(1) == ty(2) => format!("let v = &mut *p0; let from = p1.offset_from(v.as_ptr().cast()) as usize; let to = p2.offset_from(v.as_ptr().cast()) as usize; v.drain(from..to); v.as_mut_ptr().wrapping_add(from) as {result}"),
        (_, "emplace_back", 3) if owner.starts_with("Vec<") && owner.contains("CppThread>") && ty(1).contains("CppStop, ") => format!("let run = {}.clone(); (*p0).push(CppThread::start(true, move |stop| {})); (*p0).as_mut_ptr().wrapping_add((*p0).len() - 1)", if ty(1).starts_with('&') { "(*p1)" } else { "p1" }, called("run", ty(1).trim_start_matches('&'), "stop, p2")?),
        (_, "operator->" | "get" | "operator*", 1) if own == Some("CppHeld") => "(*p0).get()".into(),
        (_, _, 1) if own == Some("CppHeld") && result == "bool" => "!(*p0).get().is_null()".into(),
        (_, "release", 1) if own == Some("CppHeld") => "(*p0).release()".into(),
        (_, "reset", _) if own == Some("CppHeld") => format!("(*p0).reset({});", if n == 2 { "p1" } else { "std::ptr::null_mut()" }),
        (_, "operator->", 1) if owner.starts_with("Option<") && at(result).is_some_and(|r| owner[7..].strip_suffix('>') == Some(r)) => "(*p0).as_mut().unwrap()".into(),
        (_, "emplace_back", 2) if owner.starts_with("Vec<") && owner.contains("CppBits<") && matches!(ty(1), "i32" | "u32" | "u64") => {
            let words = owner.trim_end_matches('>').rsplit(',').next()?.trim();
            format!("let mut bits = [0u64; {words}]; bits[0] = p1 as u64; (*p0).push(CppBits(bits)); (*p0).last_mut().unwrap()")
        }
        (_, "insert", 3) if owner.starts_with("std::collections::VecDeque<") && ty(1).contains("CppDequeAt<") && ty(2).starts_with("Vec<") => "let mut i = p1.index(); for a in p2 { (*p0).insert(i, a); i += 1; } p1".into(),
        (_, "operator-", 1) if own == Some("CppTime") => "CppTime(-(*p0).0)".into(),
        (_, "operator->" | "get", 1) if matches!(own, Some("CppShared" | "CppUnique")) => "(*p0).get()".into(),
        (_, "operator=", 2) if own == Some("CppUnique") && ty(1) == owner => "*p0 = p1; p0".into(),
        (_, "reset_object_address", 3) if own == Some("CppLoader") => "let _ = (p1, p2);".into(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All bodies stand in one program, which checks what they give.
    #[test]
    fn the_rest_does_what_the_libraries_say() {
        let cases: &[(&str, &str, &[&str], &str, &str)] = &[
            ("crc<16, 4129, 0, 0, false, false>", "", &["*const ()", "u64"], "u16", "assert_eq!(F(b\"123456789\".as_ptr().cast(), 9), 0x31c3);"),
            ("crc<8, 7, 0, 0, false, false>", "", &["*const ()", "u64"], "u8", "assert_eq!(F(b\"123456789\".as_ptr().cast(), 9), 0xf4);"),
            // Worked out with xxHash itself.
            ("XXH3_64bits", "", &["*const ()", "u64"], "u64", "let b: Vec<u8> = (0..3000u32).map(|i| (i * 131 + (i >> 3) * 7 + 1) as u8).collect(); for (n, sum) in [(0, 0x2d06800538d394c2), (2, 0xddc7caa5fb6273e2), (6, 0x4830dff4956eb42d), (12, 0x6111987acb38fdf0), (100, 0xfae8fb48598c4efc), (200, 0xaca286c54721fb4b), (2000, 0xa8f29e29f57bc7f1u64)] { assert_eq!(F(b.as_ptr().cast(), n), sum); }"),
            ("FormatMessageA", "", &["u32", "*const ()", "u32", "u32", "*mut i8", "u32", "*mut ()"], "u32", "let mut at: *mut i8 = std::ptr::null_mut(); let n = F(0x100, std::ptr::null(), 2, 0, (&raw mut at).cast(), 0, std::ptr::null_mut()); assert!(n > 5); drop(std::ffi::CString::from_raw(at.cast()));"),
            ("MultiByteToWideChar", "", &["u32", "u32", "*const i8", "i32", "*mut u16", "i32"], "i32", "let mut to = [0u16; 9]; let t = \"h\\u{e9}\".as_bytes(); assert_eq!(F(65001, 0, t.as_ptr().cast(), 3, std::ptr::null_mut(), 0), 2); assert_eq!(F(65001, 0, t.as_ptr().cast(), 3, to.as_mut_ptr(), 9), 2); assert_eq!(to[..3], [104, 0xe9, 0]);"),
            ("WideCharToMultiByte", "", &["u32", "u32", "*const u16", "i32", "*mut i8", "i32", "*const i8", "*mut i32"], "i32", "let mut to = [0i8; 9]; let t = [104u16, 0xe9, 0]; assert_eq!(F(65001, 0, t.as_ptr(), -1, to.as_mut_ptr(), 9, std::ptr::null(), std::ptr::null_mut()), 4); assert_eq!(to[..4], [104, -61, -87, 0]);"),
            ("utf_to_utf", "", &["*const i8", "*const i8", "i32", "*const ()"], "Vec<u16>", "let t = \"h\\u{e9}\"; assert_eq!(F(t.as_ptr().cast(), t.as_ptr().add(3).cast(), 0, std::ptr::null()), [104, 0xe9]);"),
            ("printf", "", &["*const i8", "i32", "u64", "f64"], "i32", "assert_eq!(F(c\"%d %llx %.1f\\n\".as_ptr().cast(), -5, 1 << 40, 2.5), 19);"),
            ("max", "", &[], "u32", "assert_eq!(F(), u32::MAX);"),
            ("make_unique_for_overwrite", "", &["u64"], "Vec<u8>", "assert_eq!(F(3).len(), 3);"),
            ("memccpy", "", &["*mut ()", "*const ()", "i32", "u64"], "*mut ()", "let mut to = [9u8; 4]; let p = to.as_mut_ptr(); assert_eq!(F(p.cast(), b\"ab\\0c\".as_ptr().cast(), 0, 4), p.add(3).cast()); assert_eq!(to, *b\"ab\\0\\x09\"); assert!(F(to.as_mut_ptr().cast(), b\"abcd\".as_ptr().cast(), 0, 4).is_null());"),
            ("reverse_copy", "", &["*mut u8", "*mut u8", "*mut u8"], "*mut u8", "let mut a = [1u8, 2, 3]; let mut b = [0u8; 3]; let p = a.as_mut_ptr(); let q = b.as_mut_ptr(); assert_eq!(F(p, p.add(3), q), q.add(3)); assert_eq!(b, [3, 2, 1]);"),
            ("swap_ranges", "", &["*mut u8", "*mut u8", "*mut u8"], "*mut u8", "let (mut a, mut b) = ([1u8, 2], [3u8, 4]); let p = a.as_mut_ptr(); F(p, p.add(2), b.as_mut_ptr()); assert_eq!((a, b), ([3, 4], [1, 2]));"),
            ("replace", "", &["*mut i8", "*mut i8", "*const i8", "*const i8"], "()", "let mut a = [1i8, 2, 1]; let p = a.as_mut_ptr(); F(p, p.add(3), &1, &7); assert_eq!(a, [7, 2, 7]);"),
            ("replace_all", "", &["*mut String", "*const [i8; 2]", "*const [i8; 3]"], "()", "let mut a = String::from(\"a-b-c\"); F(&mut a, c\"-\".as_ptr().cast(), c\"__\".as_ptr().cast()); assert_eq!(a, \"a__b__c\");"),
            ("stable_partition", "", &["*mut u32", "*mut u32", "impl Fn(*const u32) -> bool"], "*mut u32", "let mut a = [1u32, 2, 3, 4]; let p = a.as_mut_ptr(); assert_eq!(F(p, p.add(4), |x| *x % 2 == 0), p.add(2)); assert_eq!(a, [2, 4, 1, 3]);"),
            ("max_element", "", &["*const u32", "*const u32", "impl Fn(*const u32, *const u32) -> bool"], "*const u32", "let a = [1u32, 9, 9, 4]; let p = a.as_ptr(); assert_eq!(F(p, p.add(4), |a, b| *a < *b), p.add(1)); assert_eq!(F(p, p, |a, b| *a < *b), p);"),
            ("min_element", "", &["*mut u32", "*mut u32", "impl Fn(*const u32, *const u32) -> bool"], "*mut u32", "let mut a = [5u32, 2, 2, 4]; let p = a.as_mut_ptr(); assert_eq!(F(p, p.add(4), |a, b| *a < *b), p.add(1));"),
            ("transform", "", &["*mut u32", "*mut u32", "*mut u32", "impl Fn(*const u32) -> u32"], "*mut u32", "let mut a = [1u32, 2]; let p = a.as_mut_ptr(); F(p, p.add(2), p, |x| *x * 3); assert_eq!(a, [3, 6]);"),
            ("operator<=>", "", &["*const Option<u64>", "*const u64"], "f32", "assert!(F(&None, &0) < 0.0 && F(&Some(3), &3) == 0.0 && F(&Some(4), &3) > 0.0);"),
            ("operator()", "", &["*mut Vec<u32>", "impl Fn(*const u32) -> bool", "std_identity"], "bool", "assert!(F(&mut vec![1, 5], |x| *x == 5, std_identity));"),
            ("erase", "String", &["*mut String", "*const i8", "*const i8"], "*mut i8", "let mut a = String::from(\"hello\"); let p = a.as_ptr().cast::<i8>(); F(&mut a, p.add(1), p.add(3)); assert_eq!(a, \"hlo\");"),
            ("replace", "String", &["*mut String", "u64", "u64", "u64", "i8"], "*mut String", "let mut a = String::from(\"hello\"); F(&mut a, 1, 2, 4, 45); assert_eq!(a, \"h----lo\");"),
            ("assign", "String", &["*mut String", "*const i8", "u64"], "*mut String", "let mut a = String::from(\"x\"); F(&mut a, b\"abc\".as_ptr().cast(), 2); assert_eq!(a, \"ab\");"),
            ("operator->", "Option<u32>", &["*mut Option<u32>"], "*mut u32", "let mut a = Some(4u32); *F(&mut a) = 5; assert_eq!(a, Some(5));"),
            ("operator|", "", &["i32", "i32"], "i32", "assert_eq!(F(5, 8), 13);"),
            ("cbegin", "*const [u16]", &["*mut *const [u16]"], "*const u16", "let a = [1u16, 2]; let mut p: *const [u16] = &a; assert_eq!(F(&mut p), a.as_ptr());"),
            ("cend", "*const [u16]", &["*mut *const [u16]"], "*const u16", "let a = [1u16, 2]; let mut p: *const [u16] = &a; assert_eq!(F(&mut p), a.as_ptr().add(2));"),
        ];
        let mut program = format!("#![allow(warnings)]\n#[derive(Clone, Copy)] pub struct std_identity;\n{}\n", include_str!("sums.rs"));
        let mut main = String::new();
        for (i, (name, owner, given, result, check)) in cases.iter().enumerate() {
            let given: Vec<String> = given.iter().map(|t| (*t).to_owned()).collect();
            let body = if owner.is_empty() { free(name, &given, result) } else { method(owner, name, &given, result) };
            let body = body.unwrap_or_else(|| panic!("no body for {owner} {name}"));
            let list: Vec<String> = given.iter().enumerate().map(|(i, t)| format!("p{i}: {t}")).collect();
            program += &format!("fn f{i}({}) -> {result} {{ unsafe {{ {body} }} }}\n", list.join(", "));
            main += &format!("    {{ {} }}\n", check.replace("F(", &format!("f{i}(")));
        }
        program += &format!("fn main() {{ unsafe {{\n{main}}} }}\n");
        let tmp = tempfile::tempdir().unwrap();
        let (file, exe) = (tmp.path().join("b.rs"), tmp.path().join("b.exe"));
        std::fs::write(&file, &program).unwrap();
        let made = std::process::Command::new("rustc").args(["--edition=2024", "-o"]).arg(&exe).arg(&file).output().unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        let ran = std::process::Command::new(&exe).output().unwrap();
        assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
    }
}
