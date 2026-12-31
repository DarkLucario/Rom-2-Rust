//! Streams, futures, random numbers, checksums and ring buffers, which `flows.rs` has in Rust.
use super::{Ctx, bodies, keys, types};

/// The Rust type of one of them.
pub fn kind(base: &str, ctx: &Ctx<'_>) -> Option<String> {
    let own = |n: &str| Some(ctx.own(n));
    let args = |rest: &str| -> Option<Vec<String>> { Some(types::split_top(rest.strip_suffix('>')?, ",").into_iter().map(|t| t.trim().to_owned()).collect()) };
    if let Some(own) = super::archive::kind(base, ctx) {
        return Some(own);
    }
    if let Some(rest) = base.strip_prefix("boost::") {
        let (name, rest) = rest.split_once('<').unwrap_or((rest, ""));
        return match name {
            "circular_buffer" => Some(format!("{}<{}>", ctx.own("CppRing"), types::map_held(args(rest)?.first()?, ctx))),
            "crc_32_type" if rest.is_empty() => Some(format!("{}<32, 0x04C11DB7, 0xFFFFFFFF, 0xFFFFFFFF, true, true>", ctx.own("CppCrc"))),
            "crc_optimal" => {
                let mut all = args(rest)?;
                // Clang leaves out what the template itself gives.
                for own in ["0", "0", "0", "0", "false", "false"].iter().skip(all.len()) { all.push((*own).to_owned()) }
                let plain: Vec<&str> = all.iter().map(|a| a.trim_end_matches(['U', 'L', 'u', 'l'])).collect();
                (plain.len() == 6 && plain[..4].iter().all(|a| a.parse::<u64>().is_ok()) && plain[0].parse::<u32>().is_ok_and(|n| (8..=64).contains(&n))).then(|| format!("{}<{}>", ctx.own("CppCrc"), plain.join(", ")))
            }
            "iostreams::file_descriptor_source" | "iostreams::file_descriptor_sink" => own("CppFd"),
            "iostreams::stream" if rest.contains("file_descriptor_") && rest.ends_with('>') => own("CppStream"),
            _ => None,
        };
    }
    let bare = base.strip_prefix("std::").unwrap_or(base);
    if ["_Smanip<", "_Fillobj<", "_Timeobj<", "__iom_t"].iter().any(|n| bare.starts_with(n)) {
        return own("CppTell");
    }
    let (name, rest) = bare.split_once('<').unwrap_or((bare, ""));
    // The library's own headers say these names without `std`.
    let letters = rest.is_empty() && !name.starts_with("basic_") && bare != base || rest.starts_with("char") && !rest.starts_with("char16") && !rest.starts_with("char32") && !rest.starts_with("char8") && rest.ends_with('>');
    if letters && types::split_top(rest, "::").len() <= 1 + rest.matches("std::").count()
        && matches!(name.trim_start_matches("basic_"), "ios" | "ios_base" | "istream" | "ostream" | "iostream" | "stringstream" | "istringstream" | "ostringstream" | "ifstream" | "ofstream" | "fstream" | "streambuf" | "filebuf" | "stringbuf") {
        return own("CppStream");
    }
    if bare == "ios_base" && ctx.known.places.project {
        return own("CppStream");
    }
    if bare == base {
        return None;
    }
    match name {
        "future" | "promise" if !rest.is_empty() => Some(format!("{}<{}>", ctx.own(if name == "future" { "CppFuture" } else { "CppPromise" }), given_back(args(rest)?.first()?, ctx))),
        "packaged_task" => {
            let whole = rest.strip_suffix('>')?;
            let of = whole.strip_suffix("()").or_else(|| whole.strip_suffix("(void)"))?.trim();
            Some(format!("{}<{}>", ctx.own("CppTask"), given_back(of, ctx)))
        }
        "mt19937" => own("CppTwist"),
        "mersenne_twister_engine" if ["unsigned int, 32", "unsigned long, 32", "uint_fast32_t, 32"].iter().any(|t| rest.starts_with(t)) => own("CppTwist"),
        "random_device" => own("CppChance"),
        "uniform_int_distribution" => own("CppEven"),
        _ => None,
    }
}

fn given_back(of: &str, ctx: &Ctx<'_>) -> String {
    if of == "void" { "()".into() } else { types::map_held(of, ctx) }
}

const ALL: [&str; 17] = ["CppReads", "CppSaver", "CppLoader", "CppExport", "CppBytes", "CppStream", "CppTell", "CppFd", "CppFuture", "CppPromise", "CppTask", "CppTwist", "CppChance", "CppEven", "CppCrc", "CppRing", "CppSink"];

/// If a type is one of them.
pub fn is(ty: &str) -> bool {
    keys::own_name(ty).is_some_and(|n| ALL.contains(&n))
}

fn bare(ty: &str) -> &str {
    ty.strip_prefix("*const ").or_else(|| ty.strip_prefix("*mut ")).or_else(|| ty.strip_prefix('&')).unwrap_or(ty)
}

fn own(ty: &str) -> &str {
    keys::own_name(bare(ty)).unwrap_or("")
}

fn number(ty: &str) -> bool {
    matches!(ty, "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64")
}

/// Letters of a value of the type `ty`.
fn letters(value: &str, ty: &str) -> Option<String> {
    Some(match ty {
        "String" | "&String" | "&'static str" => format!("{value}.as_bytes()"),
        "*const String" | "*mut String" | "*const &'static str" => format!("(*{value}).as_bytes()"),
        "*const i8" | "*mut i8" => format!("std::ffi::CStr::from_ptr({value}).to_bytes()"),
        _ => return None,
    })
}

/// One of them made from `given`: the values and their types. `said` is the type as C++ says it.
pub fn made(ty: &str, said: &str, given: &[(String, String)]) -> Option<String> {
    let name = ty.split('<').next()?.replacen('<', "", 1);
    let turbo = ty.replacen('<', "::<", 1);
    let mode = |i: usize| given.get(i).map_or_else(|| "0".to_owned(), |g| g.0.clone());
    Some(match (keys::own_name(ty)?, given) {
        ("CppEven", []) => format!("{name}(0, i32::MAX as i128)"),
        ("CppEven", [(a, _)]) => format!("{name}(({a}) as i128, i32::MAX as i128)"),
        ("CppEven", [(a, _), (b, _)]) => format!("{name}(({a}) as i128, ({b}) as i128)"),
        ("CppStream", _) if said.contains("fstream") => match given {
            [] => format!("{name}::default()"),
            [(path, is), ..] => {
                let how = mode(1);
                let (reads, adds) = if given.len() < 2 { ((!said.contains("ofstream")).to_string(), "false".to_owned()) } else { let r = format!("{}(({how}) as i32", ty.replace("CppStream", "cpp_open_mode")); (if said.contains("ofstream") { "false".into() } else { format!("!{r}, true)") }, format!("{r}, false)")) };
                format!("unsafe {{ {name}::of_file({}, {reads}, {adds}) }}", letters(path, is)?)
            }
        },
        // How the stream is opened changes nothing for a text.
        ("CppStream", [(_, is)]) if number(is) => format!("{name}::default()"),
        ("CppStream", [(text, is), ..]) => format!("unsafe {{ {name}::new({}) }}", letters(&format!("({text})"), is)?),
        ("CppSaver" | "CppLoader" | "CppReads", [(stream, is), ..]) if own(is) == "CppStream" => format!("{name}::new({})", super::expr::address(stream, "T &")),
        ("CppFd", [(fd, is), ..]) if is == "i32" => format!("{name}({fd}, {})", said.contains("sink")),
        ("CppTwist", [(seed, is)]) if number(is) => format!("{name}::new(({seed}) as u32)"),
        ("CppRing", [(most, is)]) if number(is) => format!("{turbo}::new(({most}) as usize)"),
        ("CppTask", [(run, is)]) if is.starts_with(types::FUNCTION) => format!("{turbo}::new(({run}).clone())"),
        (_, []) => format!("<{ty}>::default()"),
        _ => return None,
    })
}

/// What a stream does with the value `p1` of the type `ty`, which C++ calls `said`.
fn say(ty: &str, said: &str) -> Option<String> {
    let (value, of) = if matches!(ty.strip_prefix("*const ").or_else(|| ty.strip_prefix('&')), Some(t) if t != "i8" && t != "()") && ty != "&'static str" { ("(*p1)", bare(ty)) } else { ("p1", ty) };
    if let Some(text) = letters("p1", ty) {
        return Some(format!("let text = {text}.to_vec(); (*p0).say(&text);"));
    }
    Some(match of {
        _ if keys::own_name(of) == Some("CppTell") => format!("(*p0).tell(&{value});"),
        _ if ty.starts_with("*mut ") && own(ty) == "CppStream" => "(*p0).say_all(p1);".into(),
        _ if ty.starts_with("Option<fn(") && ty.contains("CppStream") => "(p1.unwrap())(p0);".into(),
        "i8" | "u8" => format!("(*p0).say(&[{value} as u8]);"),
        "bool" => format!("(*p0).say_bool({value});"),
        "f32" | "f64" => format!("(*p0).say_real({value} as f64);"),
        "*const ()" => "(*p0).say(format!(\"{:016X}\", p1 as usize).as_bytes());".into(),
        _ if number(of) => format!("(*p0).say_number({value}.to_string(), {value} as u{} as u64);", &of[1..]),
        _ => { _ = said; return None }
    })
}

fn hear(ty: &str) -> Option<String> {
    let to = if ty.starts_with("&mut ") { "p1" } else { ty.strip_prefix("*mut ").map(|_| "(&mut *p1)")? };
    let of = bare(ty).trim_start_matches("mut ");
    Some(match of {
        "String" => format!("(*p0).word({to});"),
        "i8" | "u8" => format!("if let Some(b) = (*p0).letter() {{ *p1 = b as {of}; }}"),
        "f32" | "f64" => format!("let v = (*p0).real(); if !(*p0).bad {{ *p1 = v as {of}; }}"),
        _ if number(of) => format!("let v = (*p0).number(); *p1 = v as {of};"),
        _ => return None,
    })
}

/// The methods. `p0` is a pointer to the object.
pub fn method(owner: &str, name: &str, given: &[String], result: &str) -> Option<String> {
    let kind = keys::own_name(owner).filter(|n| ALL.contains(n))?;
    let ty = |i: usize| given.get(i).map_or("", String::as_str);
    let n = given.len();
    let me = |does: String| if result == "()" { does } else { format!("{does} p0") };
    let value = |i: usize| if ty(i).starts_with(['&', '*']) { format!("(*p{i})") } else { format!("p{i}") };
    let elem = owner.split_once('<').and_then(|(_, t)| t.strip_suffix('>')).unwrap_or("");
    let of = |i: usize| if bare(ty(i)) == elem && !(ty(i) == elem) { format!("(*p{i}).clone()") } else { format!("p{i}") };
    Some(match (kind, name) {
        ("CppStream", "operator<<") if n == 2 => me(say(ty(1), "")?),
        ("CppStream", "operator>>") if n == 2 && ty(1).starts_with("Option<fn(") => me("(p1.unwrap())(p0);".into()),
        ("CppStream", "operator>>") if n == 2 => me(hear(ty(1))?),
        ("CppStream", "str") if n == 1 && result == "String" => "(*p0).text()".into(),
        ("CppStream", "str") if n == 2 => format!("let text = {}.to_vec(); (*p0).set(&text);", letters("p1", ty(1))?),
        ("CppStream", "good") if n == 1 => "(*p0).good()".into(),
        ("CppStream", "eof") if n == 1 => "(*p0).end".into(),
        ("CppStream", "fail" | "bad" | "operator!") if n == 1 => "(*p0).bad".into(),
        ("CppStream", "operator bool") if n == 1 => "!(*p0).bad".into(),
        ("CppStream", "clear") => "(*p0).clear();".into(),
        ("CppStream", "is_open") if n == 1 => "(*p0).is_open()".into(),
        ("CppStream", "close") if n == 1 => "(*p0).close();".into(),
        ("CppStream", "flush") if n == 1 => me(String::new()),
        ("CppStream", "rdbuf") if n == 1 && result.starts_with('*') => format!("p0 as {result}"),
        ("CppStream", "open") if n >= 2 && own(ty(1)) == "CppFd" => format!("(*p0).open_fd({});", value(1)),
        ("CppStream", "open") if n == 3 && number(ty(2)) => format!("let path = {}.to_vec(); (*p0).open_file(&path, !cpp_open_mode(p2 as i32, true), cpp_open_mode(p2 as i32, false));", letters("p1", ty(1))?),
        ("CppStream", "read") if n == 3 => me("(*p0).read(p1, p2 as i64);".into()),
        ("CppStream", "write") if n == 3 => me("let bytes = std::slice::from_raw_parts(p1.cast::<u8>(), p2 as usize); (*p0).write(bytes);".into()),
        ("CppStream", "put") if n == 2 => me("(*p0).write(&[p1 as u8]);".into()),
        ("CppStream", "get" | "peek") if n == 1 => format!("(*p0).get({})", name == "peek"),
        ("CppStream", "ignore") if n <= 3 => me(format!("(*p0).ignore({}, {});", if n > 1 { "p1 as i64" } else { "1" }, if n > 2 { "p2" } else { "-1" })),
        ("CppStream", "gcount") if n == 1 => format!("(*p0).got() as {result}"),
        ("CppStream", "tellg" | "tellp") if n == 1 && number(result) => format!("(*p0).place({}) as {result}", name == "tellp"),
        ("CppStream", "seekg" | "seekp") if (2..=3).contains(&n) && number(ty(1)) => me(format!("(*p0).go({}, p1 as i64, {});", name == "seekp", if n == 3 { "p2 as i32" } else { "0" })),
        ("CppStream", "precision") if n == 2 => "let old = (*p0).precise; (*p0).precise = p1 as i64; old as _".into(),
        ("CppExport", "export_guid") if n == 1 => format!("cpp_export::<{elem}>(); p0"),
        ("CppSaver", "save_binary") if n == 3 => "(*p0).bytes(std::slice::from_raw_parts(p1.cast::<u8>(), p2 as usize));".into(),
        ("CppLoader", "load_binary") if n == 3 => "(*p0).bytes(p1.cast::<u8>(), p2 as usize);".into(),
        ("CppFuture", "valid" | "wait") if n == 1 => format!("(*p0).{name}(){}", if name == "wait" { ";" } else { "" }),
        ("CppFuture", "get") if n == 1 && !result.starts_with('*') => "(*p0).get()".into(),
        ("CppFuture", "wait_for") if n == 2 && own(ty(1)) == "CppTime" && number(result) => format!("if (*p0).wait_for(std::time::Duration::from_nanos({}.cast::<i64, 1, 1000000000>().0.max(0) as u64)) {{ 0 }} else {{ 1 }}", value(1)),
        ("CppPromise", "get_future") if n == 1 => "(*p0).future()".into(),
        ("CppPromise", "set_value") if n == 1 => "(*p0).set(());".into(),
        ("CppPromise", "set_value") if n == 2 && bare(ty(1)) == elem => format!("(*p0).set({});", of(1)),
        ("CppTask", "get_future") if n == 1 => "(*p0).future()".into(),
        ("CppTask", "valid") if n == 1 => "(*p0).valid()".into(),
        ("CppTask", "operator()") if n == 1 => "(*p0).run();".into(),
        ("CppTwist" | "CppChance", "operator()") if n == 1 => format!("(*p0).next() as {result}"),
        ("CppTwist", "seed") if n == 2 && number(ty(1)) => "*p0 = CppTwist::new(p1 as u32);".into(),
        ("CppEven", "operator()") if n == 2 && matches!(own(ty(1)), "CppTwist" | "CppChance") => format!("(*p0).pick(|| (*(&raw const *p1).cast_mut()).next()) as {result}"),
        ("CppCrc", "process_bytes") if n == 3 => "(*p0).add(std::slice::from_raw_parts(p1.cast::<u8>(), p2 as usize));".into(),
        ("CppCrc", "process_block") if n == 3 => "(*p0).add(std::slice::from_raw_parts(p1.cast::<u8>(), p2.cast::<u8>().offset_from(p1.cast::<u8>()) as usize));".into(),
        ("CppCrc", "process_byte" | "operator()") if n == 2 => "(*p0).add(&[p1 as u8]);".into(),
        ("CppCrc", "checksum" | "operator()") if n == 1 && number(result) => format!("(*p0).sum() as {result}"),
        ("CppCrc", "reset") if n == 1 => "*p0 = Default::default();".into(),
        ("CppRing", "push_back" | "push_front") if n == 2 && bare(ty(1)) == elem => format!("(*p0).{}({});", if name == "push_back" { "push" } else { "push_first" }, of(1)),
        ("CppRing", "pop_back" | "pop_front") if n == 1 => format!("(*p0).all.{name}();"),
        ("CppRing", "clear") if n == 1 => "(*p0).all.clear();".into(),
        ("CppRing", "size") if n == 1 => format!("(*p0).all.len() as {result}"),
        ("CppRing", "capacity") if n == 1 => format!("(*p0).most as {result}"),
        ("CppRing", "empty") if n == 1 => "(*p0).all.is_empty()".into(),
        ("CppRing", "full") if n == 1 => "(*p0).all.len() == (*p0).most".into(),
        ("CppRing", "front" | "back") if n == 1 && result.starts_with('*') => format!("(&raw mut *(*p0).all.{name}_mut().unwrap()) as {result}"),
        ("CppRing", "operator[]" | "at") if n == 2 && number(ty(1)) && result.starts_with('*') => format!("(&raw mut (*p0).all[p1 as usize]) as {result}"),
        _ => return None,
    })
}

/// The functions around them.
pub fn free(name: &str, says: &[&str], given: &[String], result: &str) -> Option<String> {
    let ty = |i: usize| given.get(i).map_or("", String::as_str);
    let n = given.len();
    if own(result) == "CppTell" {
        return Some(match name {
            "setw" if n == 1 => "CppTell::Wide(p0 as i64)".into(),
            "setprecision" if n == 1 => "CppTell::Precise(p0 as i64)".into(),
            "setbase" if n == 1 => "CppTell::Base(p0 as i32)".into(),
            "setfill" if n == 1 && matches!(ty(0), "i8" | "u8") => "CppTell::Fill(p0 as u8)".into(),
            "put_time" if n == 2 => "let mut text = vec![0u8; 512]; let n = cpp_date_text(text.as_mut_ptr().cast(), 512, p1, p0); text.truncate(n as usize); CppTell::Text(text)".into(),
            _ => return None,
        });
    }
    match (name, n) {
        ("get_mutable_instance", 0) if own(result) == "CppExport" => return Some("Box::leak(Box::default())".into()),
        ("make_binary_object", 2) if own(result) == "CppBytes" => return Some("CppBytes(p0 as *mut (), p1 as u64)".into()),
        ("make_nvp", 2) if own(result) == "CppRef" && ty(1).starts_with(['*', '&']) => return Some("CppRef(p1 as *const _ as *mut _)".into()),
        _ => {}
    }
    if name == "async" && own(result) == "CppFuture" {
        let from = usize::from(!ty(0).contains("Fn(") && !ty(0).contains("fn("));
        let call = ty(from);
        let takes = bodies::takes(call).unwrap_or_default();
        // What only stands there for the call is read before the thread begins.
        let kept: String = (from + 1..n).filter(|i| ty(*i).starts_with('*') && own(ty(*i)) == "CppRef").map(|i| format!("let p{i} = *p{i}; ")).collect();
        let args = (from + 1..n).enumerate().map(|(k, i)| match takes.get(k) {
            Some(t) if own(ty(i)) == "CppRef" => if t.starts_with("&mut ") { format!("&mut *p{i}.0") } else if t.starts_with('&') { format!("&*p{i}.0") } else { format!("p{i}.0") },
            Some(t) if t == ty(i) => format!("p{i}"),
            Some(t) if t.starts_with("&mut ") && ty(i).starts_with('*') => format!("&mut *(p{i} as *mut _)"),
            Some(t) if t.starts_with('*') && bare(t) == ty(i) => format!("&raw const p{i} as *mut _ as _"),
            _ => "?".into(),
        }).collect::<Vec<_>>().join(", ");
        return if args.contains('?') { None } else { Some(format!("{kept}cpp_async(move || {})", bodies::called(&format!("p{from}"), call, &args)?)) };
    }
    if own(ty(0)) != "CppStream" {
        return None;
    }
    let me = |does: &str| Some(if result == "()" { does.to_owned() } else { format!("{does} p0") });
    let set = |field: &str| me(&format!("(*p0).{field};"));
    match (name, n) {
        ("operator<<", 2) => me(&say(ty(1), says.get(1).copied().unwrap_or(""))?),
        ("operator>>", 2) => me(&hear(ty(1))?),
        ("getline", 2 | 3) if bare(ty(1)) == "String" => me(&format!("(*p0).line(&mut *p1, {});", if n == 3 { "p2 as u8" } else { "b'\\n'" })),
        ("hex", 1) => set("base = 16"),
        ("dec", 1) => set("base = 10"),
        ("oct", 1) => set("base = 8"),
        ("uppercase" | "nouppercase", 1) => set(&format!("upper = {}", name == "uppercase")),
        ("showbase" | "noshowbase", 1) => set(&format!("prefix = {}", name == "showbase")),
        ("boolalpha" | "noboolalpha", 1) => set(&format!("words = {}", name == "boolalpha")),
        ("skipws" | "noskipws", 1) => set(&format!("skip = {}", name == "skipws")),
        ("left" | "right", 1) => set(&format!("left = {}", name == "left")),
        ("fixed", 1) => set("float = 'f'"),
        ("scientific", 1) => set("float = 'e'"),
        ("defaultfloat", 1) => set("float = 'g'"),
        ("endl", 1) => me("(*p0).write(b\"\\n\");"),
        ("flush", 1) => me(""),
        _ => None,
    }
}
