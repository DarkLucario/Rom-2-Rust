//! Maps C++ clang `qualType` strings into Rust types for `draft_cpp`.
use super::Ctx;
use crate::types::ident;

pub fn is_const_qualified(raw: &str) -> bool {
    let t = raw.trim();
    t.starts_with("const ") || t.contains(" const") || t.ends_with("const")
}

/// Strips top-level `const`/`volatile` qualifiers from a C++ type string.
pub fn strip_cv(raw: &str) -> String {
    raw.split_whitespace()
        .filter(|tok| !matches!(*tok, "const" | "volatile" | "constexpr" | "struct" | "class" | "enum"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Sanitizes a qualified C++ type name (like `core::Vec2` or `std::vector<int>`) into a Rust type path.
fn clean_type_name(raw: &str) -> String {
    let base = strip_cv(raw);
    if let Some(inner) = base.strip_prefix("std::deque<").and_then(|s| s.strip_suffix('>')) {
        return format!("std::collections::VecDeque<{}>", map_basic(inner));
    }
    if let Some(inner) = base.strip_prefix("std::vector<").and_then(|s| s.strip_suffix('>')) {
        return format!("Vec<{}>", map_basic(inner));
    }
    if let Some(inner) = base.strip_prefix("std::optional<").and_then(|s| s.strip_suffix('>')) {
        return format!("Option<{}>", map_basic(inner));
    }
    if let Some(inner) = base.strip_prefix("std::unique_ptr<").and_then(|s| s.strip_suffix('>')) {
        return format!("Option<Box<{}>>", map_basic(inner));
    }
    if let Some(inner) = base.strip_prefix("std::shared_ptr<").and_then(|s| s.strip_suffix('>')) {
        return format!("Option<std::sync::Arc<{}>>", map_basic(inner));
    }
    if let Some(inner) = base.strip_prefix("std::atomic<").and_then(|s| s.strip_suffix('>')) {
        return format!("std::sync::atomic::Atomic<{}>", map_basic(inner));
    }
    if let Some(inner) = base.strip_prefix("std::array<").and_then(|s| s.strip_suffix('>'))
        && let Some((elem, len)) = inner.rsplit_once(',')
    {
        return format!("[{}; {}]", map_basic(elem.trim()), len.trim());
    }
    if let Some(inner) = base.strip_prefix("std::span<").and_then(|s| s.strip_suffix('>')) {
        return format!("&[{}]", map_basic(inner));
    }
    // `int[4][3]` is four times `int[3]`.
    if base.ends_with(']')
        && let Some((elem, rest)) = base.split_once('[')
        && let Some((len, rest)) = rest.split_once(']')
        && rest.starts_with('[')
    {
        return format!("[{}; {}]", map_basic(&format!("{}{rest}", elem.trim())), len.trim());
    }
    // Array syntax `int[4]`.
    if let Some(open) = base.find('[')
        && let Some(close) = base.rfind(']')
        && close > open
    {
        let elem = map_basic(base[..open].trim());
        let len = base[open + 1..close].trim();
        if !len.is_empty() {
            return format!("[{elem}; {len}]");
        }
        return format!("Vec<{elem}>");
    }
    if let Some(name) = unnamed_type(&base) {
        return name;
    }
    if base.contains('<') && base.ends_with('>') {
        return mangle_template_type(&base);
    }
    base.split("::")
        .filter(|s| !s.is_empty())
        .map(ident)
        .collect::<Vec<_>>()
        .join("::")
}

/// Clang gives a record without a name as `(unnamed struct at C:\\x\\y.h:4:15)`.
pub fn unnamed_type(raw: &str) -> Option<String> {
    let from = raw.find("(anonymous ").or_else(|| raw.find("(unnamed "))?;
    let (kind, place) = raw[from..].split_once(" at ")?;
    if kind.ends_with("enum") {
        return Some("i32".into());
    }
    let place = &place[..place.rfind(')')?];
    let file = place.rsplit(['/', '\\']).next().unwrap_or(place);
    Some(crate::types::plain_name(&format!("Anon_{file}")))
}

pub fn mangle_template_type(raw: &str) -> String {
    // Clang embeds the absolute source path in every lambda type.
    if let Some((prefix, location)) = raw.split_once("(lambda at ")
        && let Some((location, suffix)) = location.split_once(')')
    {
        let file = location.rsplit(['/', '\\']).next().unwrap_or(location);
        return mangle_template_type(&format!("{prefix}lambda_{file}_{suffix}"));
    }
    raw.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect::<String>()
        .split('_')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("_")
}

fn map_basic(raw: &str) -> String {
    let t = raw.trim();
    // A qualifier after the final '*' applies to the pointer binding,
    // independently of constness of the pointee.
    if let Some((pointee, qualifiers)) = t.rsplit_once('*')
        && !qualifiers.is_empty()
        && qualifiers.split_whitespace().all(|q| matches!(q, "const" | "volatile"))
    {
        return map_basic(&format!("{pointee}*"));
    }
    if let Some(inner) = t.strip_suffix("&&").map(str::trim) {
        return format!("&mut {}", map_basic(inner));
    }
    if let Some(inner) = t.strip_suffix('&').map(str::trim) {
        let is_c = is_const_qualified(inner);
        let mapped = map_basic(inner);
        return if is_c { format!("&{mapped}") } else { format!("&mut {mapped}") };
    }
    if let Some(inner) = t.strip_suffix('*').map(str::trim) {
        let is_c = is_const_qualified(inner);
        let mapped = map_basic(inner);
        return if is_c { format!("*const {mapped}") } else { format!("*mut {mapped}") };
    }
    match strip_cv(t).as_str() {
        "void" => "()".into(),
        "bool" => "bool".into(),
        "char" | "signed char" | "int8_t" | "std::int8_t" => "i8".into(),
        "unsigned char" | "uint8_t" | "std::uint8_t" | "std::byte" => "u8".into(),
        "short" | "short int" | "signed short" | "int16_t" | "std::int16_t" => "i16".into(),
        "unsigned short" | "unsigned short int" | "uint16_t" | "std::uint16_t" => "u16".into(),
        "int" | "signed" | "signed int" | "int32_t" | "std::int32_t" => "i32".into(),
        "unsigned" | "unsigned int" | "uint32_t" | "std::uint32_t" => "u32".into(),
        "long" | "long int" | "signed long" => "i32".into(),
        "unsigned long" | "unsigned long int" => "u32".into(),
        "long long" | "long long int" | "signed long long" | "int64_t" | "std::int64_t" => "i64".into(),
        "unsigned long long" | "unsigned long long int" | "uint64_t" | "std::uint64_t" | "size_t" | "std::size_t" => "u64".into(),
        "ptrdiff_t" | "std::ptrdiff_t" | "ssize_t" => "isize".into(),
        "uintptr_t" | "std::uintptr_t" => "usize".into(),
        "float" => "f32".into(),
        "double" => "f64".into(),
        "std::string" | "std::basic_string<char>" => "String".into(),
        "std::string_view" | "std::basic_string_view<char>" => "&'static str".into(),
        "auto" => "_".into(),
        _ => clean_type_name(t),
    }
}

pub fn map_cpp_type(raw: &str, _ctx: &Ctx<'_>) -> String {
    map_basic(raw)
}

/// Returns `(rust_type, is_ref, is_mut_ref)`.
pub fn map_cpp_param(raw: &str, ctx: &Ctx<'_>) -> (String, bool, bool) {
    let t = raw.trim();
    if let Some(inner) = t.strip_suffix("&&").map(str::trim) {
        return (format!("&mut {}", map_cpp_type(inner, ctx)), true, true);
    }
    if let Some(inner) = t.strip_suffix('&').map(str::trim) {
        let is_c = is_const_qualified(inner);
        return (
            if is_c { format!("&{}", map_cpp_type(inner, ctx)) } else { format!("&mut {}", map_cpp_type(inner, ctx)) },
            true,
            !is_c,
        );
    }
    (map_cpp_type(t, ctx), false, false)
}

pub fn default_value_for(rust_ty: &str) -> String {
    match rust_ty {
        "bool" => "false".into(),
        "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64" | "isize" | "usize" => "0".into(),
        "f32" | "f64" => "0.0".into(),
        "String" => "String::new()".into(),
        "()" => "()".into(),
        t if t.starts_with("*const ") => "std::ptr::null()".into(),
        t if t.starts_with("*mut ") => "std::ptr::null_mut()".into(),
        t if t.starts_with("Option<") => "None".into(),
        t if t.starts_with("Vec<") => "Vec::new()".into(),
        // `Default` knows tables of at most 32 places.
        t if t.starts_with('[') => match t[1..].strip_suffix(']').and_then(|t| t.rsplit_once(';')) {
            Some((elem, places)) => {
                let (elem, places) = (elem.trim(), places.trim());
                let value = default_value_for(elem);
                if super::known::is_plain(elem) { format!("[{value}; {places}]") } else { format!("std::array::from_fn(|_| {value})") }
            }
            None => "Default::default()".into(),
        },
        _ => "Default::default()".into(),
    }
}
