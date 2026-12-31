//! C++ comparison harness: compiles original C++ with `clang++` into `shim.cpp` wrapped in `extern "C"` thunks
//! and links it against the existing pure-C `compare_engine/engine.c` driver.
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use crate::ast::N;
use crate::cmd;
use crate::common::{Res, c_headers, write_plain};
use crate::compare::{each, sections};
use crate::leash::output;
use crate::source::re;

/// Supported C++ parameter/return types across the `extern "C"` harness boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CppType {
    Void,
    Bool,
    Char,
    Int { size: i64, signed: bool },
    Float { size: i64 },
    Ptr { to: Box<CppType>, is_const: bool },
    Ref { to: Box<CppType>, is_const: bool },
    PodStruct { name: String },
    StdString,
    StdVecI32,
}

#[derive(Debug, Clone)]
pub struct CppFunc {
    /// Deterministic C-safe wrapper identifier (`rom2rust_wrap_<id>`).
    pub id: String,
    /// Fully qualified C++ call target (e.g. `ns::add` or `math::Vec2::dot`).
    pub qualified_name: String,
    pub display_name: String,
    pub owner_class: Option<String>,
    pub is_const_method: bool,
    pub is_static_method: bool,
    pub is_ctor: bool,
    pub params: Vec<(String, CppType)>,
    pub ret: CppType,
    pub throws_possible: bool,
}

#[derive(Debug, Clone, Default)]
pub struct CppBuildStats {
    pub dll: PathBuf,
    pub funcs: Vec<String>,
    /// Count of sanitizer-coverage branch marks inside each `rom2rust_wrap_*` symbol.
    pub branches: HashMap<String, usize>,
}

fn c_safe(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect()
}

fn strip_cv(s: &str) -> (String, bool) {
    let mut parts = Vec::new();
    let mut is_const = false;
    for tok in s.split_whitespace() {
        match tok {
            "const" => is_const = true,
            "volatile" => {}
            other => parts.push(other),
        }
    }
    (parts.join(" "), is_const)
}

/// Maps a clang C++ `qualType` / `desugaredQualType` string into a harness boundary type.
pub fn parse_cpp_type(raw: &str) -> Result<CppType, String> {
    let t = raw.trim();
    if t.is_empty() {
        return Err("empty C++ type".into());
    }
    if t == "void" {
        return Ok(CppType::Void);
    }
    if let Some(inner) = t.strip_suffix("&&").map(str::trim) {
        return Ok(CppType::Ref { to: Box::new(parse_cpp_type(inner)?), is_const: false });
    }
    if let Some(inner) = t.strip_suffix('&').map(str::trim) {
        let is_const = inner.starts_with("const ") || inner.ends_with(" const");
        return Ok(CppType::Ref { to: Box::new(parse_cpp_type(inner)?), is_const });
    }
    if let Some(inner) = t.strip_suffix('*').map(str::trim) {
        let is_const = inner.starts_with("const ") || inner.ends_with(" const");
        return Ok(CppType::Ptr { to: Box::new(parse_cpp_type(inner)?), is_const });
    }
    let (base, _) = strip_cv(t);
    match base.as_str() {
        "bool" => Ok(CppType::Bool),
        "char" => Ok(CppType::Char),
        "signed char" | "int8_t" => Ok(CppType::Int { size: 1, signed: true }),
        "unsigned char" | "uint8_t" => Ok(CppType::Int { size: 1, signed: false }),
        "short" | "short int" | "signed short" | "int16_t" => Ok(CppType::Int { size: 2, signed: true }),
        "unsigned short" | "unsigned short int" | "uint16_t" => Ok(CppType::Int { size: 2, signed: false }),
        "int" | "signed" | "signed int" | "int32_t" => Ok(CppType::Int { size: 4, signed: true }),
        "unsigned" | "unsigned int" | "uint32_t" => Ok(CppType::Int { size: 4, signed: false }),
        "long" | "long int" | "signed long" => Ok(CppType::Int { size: 4, signed: true }), // LLP64 on Windows
        "unsigned long" | "unsigned long int" => Ok(CppType::Int { size: 4, signed: false }),
        "long long" | "long long int" | "signed long long" | "int64_t" => Ok(CppType::Int { size: 8, signed: true }),
        "unsigned long long" | "unsigned long long int" | "uint64_t" | "size_t" => Ok(CppType::Int { size: 8, signed: false }),
        "float" => Ok(CppType::Float { size: 4 }),
        "double" => Ok(CppType::Float { size: 8 }),
        "std::string" | "std::basic_string<char>" | "class std::basic_string<char>" => Ok(CppType::StdString),
        "std::vector<int>" | "std::vector<int32_t>" | "class std::vector<int>" => Ok(CppType::StdVecI32),
        other if other.starts_with("struct ") || other.starts_with("class ") => {
            Ok(CppType::PodStruct { name: other.to_owned() })
        }
        other => Err(format!("unsupported C++ boundary type: {other}")),
    }
}

/// Splits a clang function type string like `int (const int &, double)` into `(ret, [params])`.
/// Where the list of what a function takes begins. `Box<(lambda at a.cpp:1:2)>` and `decltype(a + b)` before it are types.
pub(crate) fn opens(qual: &str) -> Option<usize> {
    let mut found = Vec::new();
    let mut open: Vec<(char, usize)> = Vec::new();
    for (i, c) in qual.char_indices() {
        match c {
            '<' if !qual[..i].ends_with("operator") => open.push((c, i)),
            '(' => {
                let name = ["(anonymous", "(unnamed", "(lambda"].iter().any(|w| qual[i..].starts_with(w));
                if open.is_empty() && !name && !qual[..i].ends_with("decltype") {
                    found.push(i);
                    break;
                }
                open.push((c, i));
            }
            '>' if !qual[..i].ends_with('-') && open.last().is_some_and(|o| o.0 == '<') => { open.pop(); }
            ')' => {
                while let Some((o, _)) = open.pop() && o != '(' {}
            }
            _ => {}
        }
    }
    found.first().copied().or_else(|| qual.find('('))
}

pub fn split_fn_signature(qual: &str) -> Option<(&str, Vec<&str>)> {
    let open = opens(qual)?;
    // `auto (A) -> decltype(f(x))` says what it gives at the end.
    let mut depth = 0;
    let close = open + qual[open..].char_indices().find(|(_, c)| {
        match c { '(' => depth += 1, ')' => depth -= 1, _ => {} }
        depth == 0
    })?.0;
    let ret = match (qual[..open].trim(), qual[close..].split_once("->")) {
        ("auto", Some((_, later))) => later.trim(),
        (ret, _) => ret,
    };
    let inner = qual[open + 1..close].trim();
    if inner.is_empty() || inner == "void" {
        return Some((ret, Vec::new()));
    }
    let mut params = Vec::new();
    let (mut depth, mut start) = (0usize, 0usize);
    for (i, ch) in inner.char_indices() {
        match ch {
            '<' | '(' => depth += 1,
            '>' | ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                params.push(inner[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    params.push(inner[start..].trim());
    Some((ret, params))
}

fn norm_file(p: &str) -> String {
    p.replace('\\', "/").to_lowercase()
}

/// Discovers testable C++ free functions and class methods defined inside `target_file`.
/// Returns `(supported_funcs, skipped_with_reason)`.
pub fn discover_cpp_funcs(root: N<'_>, target_file: &Path) -> (Vec<CppFunc>, Vec<(String, String)>) {
    let want = norm_file(&target_file.to_string_lossy());
    let mut found = Vec::new();
    let mut skipped = Vec::new();
    let mut seen_ids = HashSet::new();
    visit_scope(root, &[], None, &want, &mut found, &mut skipped, &mut seen_ids);
    (found, skipped)
}

#[allow(clippy::too_many_arguments)]
fn visit_scope(
    scope: N<'_>,
    ns: &[String],
    owner: Option<&str>,
    want_file: &str,
    found: &mut Vec<CppFunc>,
    skipped: &mut Vec<(String, String)>,
    seen_ids: &mut HashSet<String>,
) {
    for node in scope.inner() {
        match node.kind {
            "NamespaceDecl" if !node.name().is_empty() => {
                let mut next = ns.to_vec();
                next.push(node.name().to_owned());
                visit_scope(node, &next, owner, want_file, found, skipped, seen_ids);
            }
            "LinkageSpecDecl" => {
                visit_scope(node, ns, owner, want_file, found, skipped, seen_ids);
            }
            "CXXRecordDecl" | "RecordDecl" if node.complete && !node.name().is_empty() && !node.is_implicit => {
                let class_name = if ns.is_empty() {
                    node.name().to_owned()
                } else {
                    format!("{}::{}", ns.join("::"), node.name())
                };
                visit_scope(node, ns, Some(&class_name), want_file, found, skipped, seen_ids);
            }
            "FunctionDecl" | "CXXMethodDecl" => {
                let in_target = want_file.is_empty()
                    || node.loc.file.is_empty()
                    || norm_file(node.loc.file) == want_file
                    || norm_file(node.loc.file).ends_with(&format!("/{want_file}"));
                let has_body = node.inner().iter().any(|k| k.kind == "CompoundStmt");
                if !in_target || !has_body || node.is_implicit || node.is_deleted || node.is_pure || node.name().is_empty() {
                    continue;
                }
                if node.name().starts_with("operator") {
                    skipped.push((node.name().to_owned(), "operator overload wrapper deferred to Phase 3".into()));
                    continue;
                }
                if node.variadic {
                    skipped.push((node.name().to_owned(), "variadic C++ function".into()));
                    continue;
                }
                let qname = if let Some(cls) = owner {
                    format!("{cls}::{}", node.name())
                } else if ns.is_empty() {
                    node.name().to_owned()
                } else {
                    format!("{}::{}", ns.join("::"), node.name())
                };
                let Some((ret_raw, _param_raws)) = split_fn_signature(node.plain_type()) else {
                    skipped.push((qname, format!("unparsed signature: {}", node.plain_type())));
                    continue;
                };
                let ret = match parse_cpp_type(ret_raw) {
                    Ok(t) => t,
                    Err(e) => {
                        skipped.push((qname, e));
                        continue;
                    }
                };
                let mut params = Vec::new();
                let mut err = None;
                for (idx, p) in node.inner().iter().filter(|k| k.kind == "ParmVarDecl").enumerate() {
                    match parse_cpp_type(p.plain_type()) {
                        Ok(t) => {
                            let pname = if p.name().is_empty() { format!("p{idx}") } else { p.name().to_owned() };
                            params.push((pname, t));
                        }
                        Err(e) => {
                            err = Some(e);
                            break;
                        }
                    }
                }
                if let Some(e) = err {
                    skipped.push((qname, e));
                    continue;
                }
                let base_id = c_safe(&qname);
                let mut id = base_id.clone();
                let mut n = 1;
                while !seen_ids.insert(id.clone()) {
                    n += 1;
                    id = format!("{base_id}_{n}");
                }
                let is_static_method = node.storage == "static" || node.is_static;
                found.push(CppFunc {
                    id,
                    qualified_name: qname.clone(),
                    display_name: qname,
                    owner_class: owner.map(str::to_owned),
                    is_const_method: node.is_const || node.plain_type().trim_end().ends_with(") const"),
                    is_static_method,
                    is_ctor: false,
                    params,
                    ret,
                    throws_possible: true,
                });
            }
            _ => {}
        }
    }
}

impl CppType {
    /// C++ type syntax used for `extern "C"` boundary arguments.
    fn c_abi(&self) -> String {
        match self {
            CppType::Void => "void".into(),
            CppType::Bool => "unsigned char".into(),
            CppType::Char => "char".into(),
            CppType::Int { size, signed } => match (size, signed) {
                (1, true) => "int8_t".into(),
                (1, false) => "uint8_t".into(),
                (2, true) => "int16_t".into(),
                (2, false) => "uint16_t".into(),
                (4, true) => "int32_t".into(),
                (4, false) => "uint32_t".into(),
                (8, true) => "int64_t".into(),
                _ => "uint64_t".into(),
            },
            CppType::Float { size: 4 } => "float".into(),
            CppType::Float { .. } => "double".into(),
            CppType::Ref { to, .. } if matches!(to.as_ref(), CppType::StdString | CppType::StdVecI32) => to.c_abi(),
            CppType::Ptr { to, is_const } | CppType::Ref { to, is_const } => {
                if *is_const { format!("const {}*", to.c_abi()) } else { format!("{}*", to.c_abi()) }
            }
            CppType::PodStruct { name } => format!("{name}*"),
            CppType::StdString => "const char*".into(),
            CppType::StdVecI32 => "const int32_t*".into(),
        }
    }

    fn ty_desc_expr(&self) -> &'static str {
        match self {
            CppType::Void => "nullptr",
            CppType::Bool => "&T_BOOL",
            CppType::Char | CppType::Int { size: 1, signed: true } => "&T_I8",
            CppType::Int { size: 1, signed: false } => "&T_U8",
            CppType::Int { size: 2, signed: true } => "&T_I16",
            CppType::Int { size: 2, signed: false } => "&T_U16",
            CppType::Int { size: 4, signed: true } => "&T_I32",
            CppType::Int { size: 4, signed: false } => "&T_U32",
            CppType::Int { size: 8, signed: true } => "&T_I64",
            CppType::Int { .. } => "&T_U64",
            CppType::Float { size: 4 } => "&T_F32",
            CppType::Float { .. } => "&T_F64",
            CppType::Ptr { .. } | CppType::Ref { .. } | CppType::PodStruct { .. } | CppType::StdString | CppType::StdVecI32 => "&T_PTR",
        }
    }

    fn needs_len_pair(&self) -> bool {
        match self {
            CppType::StdVecI32 => true,
            CppType::Ref { to, .. } => matches!(to.as_ref(), CppType::StdVecI32),
            _ => false,
        }
    }

    fn is_bridged_container(&self) -> bool {
        match self {
            CppType::StdString | CppType::StdVecI32 => true,
            CppType::Ref { to, .. } => matches!(to.as_ref(), CppType::StdString | CppType::StdVecI32),
            _ => false,
        }
    }

    fn size_bytes(&self) -> usize {
        match self {
            CppType::Void => 0,
            CppType::Bool | CppType::Char => 1,
            CppType::Int { size, .. } | CppType::Float { size } => (*size).max(1) as usize,
            CppType::Ptr { .. } | CppType::Ref { .. } | CppType::PodStruct { .. } | CppType::StdString | CppType::StdVecI32 => 8,
        }
    }

    fn cpp_forward(&self, name: &str) -> String {
        match self {
            CppType::Bool => format!("({name} != 0)"),
            CppType::StdString => format!("std::string({name} ? {name} : \"\")"),
            CppType::StdVecI32 => format!("std::vector<int32_t>({name}, {name} + {name}_len)"),
            CppType::Ref { to, .. } if matches!(to.as_ref(), CppType::StdString | CppType::StdVecI32) => to.cpp_forward(name),
            CppType::Ref { .. } => format!("(*{name})"),
            _ => name.to_owned(),
        }
    }
}

/// Resolves `clang++` flags for `source_file` from `compile_commands.json` (when found), or falls back to generic C++20 flags.
pub fn flags_for_file(
    source_file: &Path,
    explicit_cc: Option<&Path>,
    source_root: Option<&Path>,
    clang_pp: &Path,
) -> (Vec<OsString>, Option<PathBuf>) {
    if let Some((cc, unit)) = crate::cmake_graph::load_unit_for_source(source_file, explicit_cc, source_root) {
        return (crate::listing::cpp_flags_from_unit(&unit, clang_pp), Some(cc));
    }
    let mut flags = crate::listing::cpp_target_flags(clang_pp);
    flags.extend(["-w", "-std=c++20", "-fexceptions"].iter().map(Into::into));
    if let Some(root) = source_root {
        flags.extend(cmd!["-I", root]);
        let inc = root.join("include");
        if inc.is_dir() {
            flags.extend(cmd!["-I", inc]);
        }
    }
    flags.extend(c_headers().into_iter().flat_map(|h| cmd!["-isystem", h]));
    (flags, None)
}

/// Emits `shim.cpp` wrapping every function in `funcs` with `extern "C"` thunks compatible with `compare_engine/engine.c`.
pub fn emit_shim_cpp(unit_source: &Path, funcs: &[CppFunc], work: &Path) -> Res<PathBuf> {
    fs::create_dir_all(work).map_err(|e| format!("{}: {e}", work.display()))?;
    let mut lines = vec![
        "// Generated by rom2rust compare_cpp — do not edit.".to_owned(),
        "#include <cstdint>".to_owned(),
        "#include <cstring>".to_owned(),
        "#include <string>".to_owned(),
        "#include <vector>".to_owned(),
        format!("#include \"{}\"", unit_source.to_string_lossy().replace('\\', "/")),
        "extern \"C\" {".to_owned(),
        "#include \"engine.h\"".to_owned(),
        "}".to_owned(),
        String::new(),
        "static const Ty T_I8  = { K_INT, 1, 1, nullptr, nullptr, 0, \"i8\",  nullptr };".to_owned(),
        "static const Ty T_U8  = { K_INT, 1, 0, nullptr, nullptr, 0, \"u8\",  nullptr };".to_owned(),
        "static const Ty T_I16 = { K_INT, 2, 1, nullptr, nullptr, 0, \"i16\", nullptr };".to_owned(),
        "static const Ty T_U16 = { K_INT, 2, 0, nullptr, nullptr, 0, \"u16\", nullptr };".to_owned(),
        "static const Ty T_I32 = { K_INT, 4, 1, nullptr, nullptr, 0, \"i32\", nullptr };".to_owned(),
        "static const Ty T_U32 = { K_INT, 4, 0, nullptr, nullptr, 0, \"u32\", nullptr };".to_owned(),
        "static const Ty T_I64 = { K_INT, 8, 1, nullptr, nullptr, 0, \"i64\", nullptr };".to_owned(),
        "static const Ty T_U64 = { K_INT, 8, 0, nullptr, nullptr, 0, \"u64\", nullptr };".to_owned(),
        "static const Ty T_F32 = { K_FLOAT, 4, 1, nullptr, nullptr, 0, \"f32\", nullptr };".to_owned(),
        "static const Ty T_F64 = { K_FLOAT, 8, 1, nullptr, nullptr, 0, \"f64\", nullptr };".to_owned(),
        "static const Ty T_BOOL = { K_BOOL, 1, 0, nullptr, nullptr, 0, \"bool\", nullptr };".to_owned(),
        "static const Ty T_PTR = { K_PTR, 8, 0, &T_U8, nullptr, 0, \"ptr\", nullptr };".to_owned(),
        String::new(),
    ];

    // Emit extern "C" wrapper thunks.
    let mut fn_entries = Vec::new();
    for f in funcs {
        let mut c_params = Vec::new();
        let mut call_args = Vec::new();
        let mut ty_list = Vec::new();
        if let Some(cls) = &f.owner_class
            && !f.is_static_method
        {
            let qual = if f.is_const_method { format!("const {cls}*") } else { format!("{cls}*") };
            c_params.push(format!("{qual} self_ptr"));
            ty_list.push("T_PTR".to_owned());
        }
        for (i, (_pname, pt)) in f.params.iter().enumerate() {
            let arg_name = format!("a{i}");
            c_params.push(format!("{} {arg_name}", pt.c_abi()));
            if pt.needs_len_pair() {
                c_params.push(format!("int32_t {arg_name}_len"));
            }
            call_args.push(pt.cpp_forward(&arg_name));
            ty_list.push(pt.ty_desc_expr().trim_start_matches('&').to_owned());
        }
        let call_expr = if f.owner_class.is_some() && !f.is_static_method {
            let method = f.qualified_name.rsplit("::").next().unwrap_or(&f.qualified_name);
            format!("self_ptr->{method}({})", call_args.join(", "))
        } else {
            format!("{}({})", f.qualified_name, call_args.join(", "))
        };
        let (ret_abi, write_ret) = match &f.ret {
            CppType::Void => ("void".to_owned(), format!("{call_expr};")),
            CppType::Bool => ("unsigned char".to_owned(), format!("return ({call_expr}) ? 1 : 0;")),
            CppType::StdString => (
                "void".to_owned(),
                format!("auto _r = {call_expr}; if (out_buf && out_cap > 0) {{ auto _n = _r.size() < (size_t)(out_cap - 1) ? _r.size() : (size_t)(out_cap - 1); std::memcpy(out_buf, _r.data(), _n); out_buf[_n] = '\\0'; }}"),
            ),
            CppType::Ref { .. } => (f.ret.c_abi(), format!("return &({call_expr});")),
            CppType::PodStruct { .. } => ("void".to_owned(), format!("*out_val = {call_expr};")),
            _ => (f.ret.c_abi(), format!("return {call_expr};")),
        };
        if matches!(f.ret, CppType::StdString) {
            c_params.push("char* out_buf".to_owned());
            c_params.push("int32_t out_cap".to_owned());
        } else if let CppType::PodStruct { name } = &f.ret {
            c_params.push(format!("{name}* out_val"));
        }
        let body = if f.throws_possible {
            let fallback = if ret_abi == "void" { "return;" } else { "return 0;" };
            format!("try {{ {write_ret} }} catch (...) {{ rom2rust_stops(); {fallback} }}")
        } else {
            write_ret
        };
        lines.push(format!(
            "extern \"C\" __declspec(dllexport) {ret_abi} rom2rust_wrap_{}({}) {{ {body} }}",
            f.id,
            c_params.join(", ")
        ));
        // Emit engine.c-compatible adapter `C_<id>(void *args, void *out)` for direct primitive signatures.
        let mut unpack = Vec::new();
        let mut adapter_args = Vec::new();
        let mut off = 0usize;
        let has_self = f.owner_class.is_some() && !f.is_static_method;
        if has_self {
            let cls = f.owner_class.as_ref().unwrap();
            let qual = if f.is_const_method { format!("const {cls}*") } else { format!("{cls}*") };
            unpack.push(format!("{qual} self_ptr = *reinterpret_cast<{qual}*>(static_cast<char*>(args) + {off});"));
            adapter_args.push("self_ptr".to_owned());
            off += 8;
        }
        let simple_all = !matches!(f.ret, CppType::StdString | CppType::PodStruct { .. })
            && f.params.iter().all(|(_, t)| !t.is_bridged_container() && !matches!(t, CppType::PodStruct { .. }));
        if simple_all {
            for (i, (_, pt)) in f.params.iter().enumerate() {
                let sz = pt.size_bytes();
                let abi = pt.c_abi();
                unpack.push(format!("{abi} a{i} = *reinterpret_cast<{abi}*>(static_cast<char*>(args) + {off});"));
                adapter_args.push(format!("a{i}"));
                off += sz.max(8);
            }
            let call_w = format!("rom2rust_wrap_{}({})", f.id, adapter_args.join(", "));
            let store = match &f.ret {
                CppType::Void => format!("{call_w};"),
                _ => format!("*static_cast<{}*>(out) = {call_w};", f.ret.c_abi()),
            };
            lines.push(format!("static void C_{}(void *args, void *out) {{ {} {store} }}", f.id, unpack.join(" ")));
            let arg_array = if ty_list.is_empty() {
                format!("static const Ty A_{}[1] = {{ T_I32 }};", f.id)
            } else {
                format!("static const Ty A_{}[] = {{ {} }};", f.id, ty_list.join(", "))
            };
            lines.push(arg_array);
            fn_entries.push(format!(
                "  {{ \"{}\", C_{}, A_{}, {}, nullptr, 0, nullptr, 0, nullptr }}",
                f.display_name,
                f.id,
                f.id,
                if matches!(f.ret, CppType::Void) { 0 } else { 1 }
            ));
        }
    }

    lines.push(String::new());
    lines.push("extern \"C\" {".to_owned());
    if fn_entries.is_empty() {
        lines.push("const Fn rom2rust_fns[1] = {{ nullptr, nullptr, nullptr, 0, nullptr, 0, nullptr, 0, nullptr }};".to_owned());
    } else {
        lines.push(format!("const Fn rom2rust_fns[] = {{\n{}\n}};", fn_entries.join(",\n")));
    }
    lines.push(format!("const int rom2rust_nfns = {};", fn_entries.len()));
    lines.push("const Ty *const rom2rust_types[] = { &T_I32 };".to_owned());
    lines.push("const int rom2rust_ntypes = 0;".to_owned());
    lines.push("const Ref rom2rust_globals[] = { { nullptr, nullptr, nullptr, 0, 0 } };".to_owned());
    lines.push("const Ref rom2rust_fakes[] = { { nullptr, nullptr, nullptr, 0, 0 } };".to_owned());
    lines.push("const Ref rom2rust_named[] = { { nullptr, nullptr, nullptr, 0, 0 } };".to_owned());
    lines.push("const int rom2rust_aligns[] = { 1 };".to_owned());
    lines.push("const int rom2rust_nfakes = 0;".to_owned());
    lines.push("const int rom2rust_nnamed = 0;".to_owned());
    lines.push("void *const rom2rust_device = nullptr;".to_owned());
    lines.push("}".to_owned());

    let shim_cpp = work.join("shim.cpp");
    write_plain(&shim_cpp, &lines.join("\n"))?;
    Ok(shim_cpp)
}

fn engine_dir() -> Res<PathBuf> {
    Ok(crate::packed::folder(&crate::common::root()?)?.join("compare_engine"))
}

fn msvc_cpp_linker(flags: &[String]) -> Res<Vec<OsString>> {
    let mut link = crate::compare::linker(flags)?;
    link.push("msvcprt.lib".into());
    Ok(link)
}

/// Compiles `shim.cpp` (with `clang++`, UB/coverage checks) and `engine.c` into `dll_out`,
/// isolating `.data`/`.bss` into `.gdata`/`.gbss` and counting sanitizer-coverage marks per wrapper.
pub fn compile_cpp_dll(
    clang_pp: &Path,
    extra_flags: &[OsString],
    source_root: &Path,
    shim_cpp: &Path,
    dll_out: &Path,
    work: &Path,
) -> Res<CppBuildStats> {
    let engine = engine_dir()?;
    let clang_c = clang_pp.with_file_name("clang.exe");
    let tool = |name: &str| clang_pp.with_file_name(name);
    let sys_headers: Vec<String> = c_headers().into_iter().map(|p| p.to_string_lossy().into_owned()).collect();

    let (shim_obj, engine_obj) = (work.join("shim.obj"), work.join("engine.obj"));
    let checks = [
        "-fstack-protector-strong",
        "-ftrivial-auto-var-init=zero",
        "-fno-inline",
        "-fsanitize-coverage=trace-pc,trace-cmp",
        "-fno-strict-aliasing",
        "-fno-finite-loops",
    ];
    let mut cpp_cmd = cmd![clang_pp, "-w", "-std=c++20", "-fexceptions"];
    cpp_cmd.extend(crate::listing::cpp_target_flags(clang_pp));
    cpp_cmd.extend_from_slice(extra_flags);
    for h in &sys_headers {
        cpp_cmd.extend(cmd!["-isystem", h]);
    }
    cpp_cmd.extend(cmd!["-I", &engine]);
    cpp_cmd.extend(checks.iter().map(Into::into));
    cpp_cmd.extend(cmd!["-O1", "-c", shim_cpp, "-o", &shim_obj]);

    let mut c_cmd = cmd![clang_c, "--target=x86_64-pc-windows-msvc", "-w"];
    for h in &sys_headers {
        c_cmd.extend(cmd!["-isystem", h]);
        if let Some(kit) = h.strip_suffix("ucrt") {
            c_cmd.extend(cmd!["-isystem", format!("{kit}um"), "-isystem", format!("{kit}shared")]);
        }
    }
    c_cmd.extend(cmd!["-I", &engine, "-O2", "-c", engine.join("engine.c"), "-o", &engine_obj]);

    let jobs = [&cpp_cmd, &c_cmd];
    for said in each(2, 2, |i| output(jobs[i], source_root, 180)) {
        let said = said?;
        if said.code != 0 {
            return Err(said.errors());
        }
    }

    // Isolate globals in shim.obj so buffer overruns do not corrupt engine.c state.
    let mut raw = fs::read(&shim_obj).map_err(|e| e.to_string())?;
    for (at, name, _) in sections(&raw) {
        match &name {
            b".data\0\0\0" => raw[at..at + 8].copy_from_slice(b".gdata\0\0"),
            b".bss\0\0\0\0" => raw[at..at + 8].copy_from_slice(b".gbss\0\0\0"),
            _ => {}
        }
    }
    fs::write(&shim_obj, &raw).map_err(|e| e.to_string())?;

    // Collect sanitizer-coverage branch counts per exported wrapper.
    re!(MARK, r"(?m)^([0-9a-f]+) \S+\s+__sanitizer_cov_trace_pc\b");
    re!(START, r"(?m)^([0-9a-f]+) [tT] (rom2rust_wrap_\S+)");
    let num = |x: &str| i64::from_str_radix(x, 16).unwrap_or(0);
    let mut marks: Vec<i64> = MARK
        .captures_iter(&output(&cmd![tool("llvm-objdump.exe"), "-r", &shim_obj], source_root, 120)?.text)
        .map(|m| num(&m[1]) + 4)
        .collect();
    marks.sort();
    let mut starts: Vec<(i64, String)> = START
        .captures_iter(&output(&cmd![tool("llvm-nm.exe"), &shim_obj], source_root, 120)?.text)
        .map(|m| (num(&m[1]), m[2].to_owned()))
        .collect();
    starts.sort();
    let mut branches = HashMap::new();
    let mut funcs = Vec::new();
    for (idx, (addr, sym)) in starts.iter().enumerate() {
        let stop = starts.get(idx + 1).map_or(i64::MAX, |x| x.0);
        let count = marks.iter().filter(|&&m| *addr < m && m <= stop).count();
        funcs.push(sym.clone());
        branches.insert(sym.clone(), count);
    }

    let mut out_arg = OsString::from("/OUT:");
    out_arg.push(dll_out);
    let link_cmd = [msvc_cpp_linker(&sys_headers)?, cmd!["/ENTRY:rom2rust_start", out_arg, &shim_obj, &engine_obj]].concat();
    let linked = output(&link_cmd, work, 120)?;
    if linked.code != 0 {
        return Err(format!("C++ comparison DLL link failed:\n{}", linked.text.lines().take(20).collect::<Vec<_>>().join("\n")));
    }

    Ok(CppBuildStats {
        dll: dll_out.to_path_buf(),
        funcs,
        branches,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cpp_types_and_signatures() {
        assert_eq!(parse_cpp_type("const int &").unwrap(), CppType::Ref { to: Box::new(CppType::Int { size: 4, signed: true }), is_const: true });
        assert_eq!(parse_cpp_type("std::string").unwrap(), CppType::StdString);
        assert_eq!(parse_cpp_type("std::vector<int>").unwrap(), CppType::StdVecI32);
        let (ret, params) = split_fn_signature("int (const int &, std::map<int, int> &, double)").unwrap();
        assert_eq!(ret, "int");
        assert_eq!(params, vec!["const int &", "std::map<int, int> &", "double"]);
    }

    #[test]
    fn real_clangpp_ast_discover_and_dll_build() {
        let Ok(clang_pp) = crate::common::clang_pp() else { return };
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("micro.cpp");
        fs::write(
            &src,
            r#"#include <cstdint>
#include <string>
#include <vector>
namespace math {
int clamp_add(int a, const int& b) {
    int s = a + b;
    if (s > 100) return 100;
    if (s < -100) return -100;
    return s;
}
struct Accum {
    int total;
    int add(int x) { total += x; return total; }
    static int doubled(int x) { return x * 2; }
};
}
std::string shout(const char* s) {
    return std::string(s ? s : "") + "!";
}
int sum_vec(const std::vector<int>& v) {
    int acc = 0;
    for (int x : v) acc += x;
    return acc;
}
"#,
        )
        .unwrap();

        let mut sys_flags = crate::listing::cpp_target_flags(&clang_pp);
        sys_flags.extend(["-w", "-std=c++20", "-fexceptions"].iter().map(Into::into));
        sys_flags.extend(c_headers().into_iter().flat_map(|h| cmd!["-isystem", h]));
        let raw_ast = crate::listing::dump_cpp_ast(&clang_pp, &sys_flags, &src, tmp.path()).unwrap();
        let arena = bumpalo::Bump::new();
        let tree = crate::ast::read(arena.alloc_slice_copy(&raw_ast), &arena).unwrap();
        let (pruned, pstats) = crate::ast::prune_system_headers(tree, tmp.path(), &arena);
        assert!(pstats.dropped_top > 0, "expected STL headers to be pruned: {pstats:?}");

        let (funcs, skipped) = discover_cpp_funcs(pruned, &src);
        let names: Vec<&str> = funcs.iter().map(|f| f.qualified_name.as_str()).collect();
        assert!(names.contains(&"math::clamp_add"), "missing clamp_add in {names:?} (skipped: {skipped:?})");
        assert!(names.contains(&"math::Accum::add"), "missing Accum::add in {names:?}");
        assert!(names.contains(&"math::Accum::doubled"), "missing Accum::doubled in {names:?}");
        assert!(names.contains(&"shout"), "missing shout in {names:?}");
        assert!(names.contains(&"sum_vec"), "missing sum_vec in {names:?}");

        let work = tmp.path().join("work");
        let shim = emit_shim_cpp(&src, &funcs, &work).unwrap();
        let dll = work.join("micro.dll");
        let stats = compile_cpp_dll(&clang_pp, &[], tmp.path(), &shim, &dll, &work).unwrap();
        assert!(dll.is_file(), "expected DLL to be built");
        assert!(stats.funcs.iter().any(|s| s.contains("clamp_add")), "exports: {:?}", stats.funcs);
        assert!(stats.funcs.iter().any(|s| s.contains("Accum__add")), "exports: {:?}", stats.funcs);
        assert!(stats.funcs.iter().any(|s| s.contains("shout")), "exports: {:?}", stats.funcs);
        assert!(stats.funcs.iter().any(|s| s.contains("sum_vec")), "exports: {:?}", stats.funcs);
        assert!(stats.branches["rom2rust_wrap_math__clamp_add"] > 0 || stats.branches["rom2rust_wrap_sum_vec"] > 0, "branches: {:?}", stats.branches);
    }
}
