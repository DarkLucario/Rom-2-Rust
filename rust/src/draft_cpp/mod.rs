//! Deterministic C++ AST-to-Rust auto-drafter (Phases 2–4).
//!
//! Lowers clang++ `-ast-dump=json` subtrees (namespaces, `enum class`, refs, expressions,
//! range-for, classes, ctors/dtors/RAII, operator overloads, concrete template instantiations,
//! lambdas, inheritance/vtables, and exceptions) into readable Rust without requiring an AI model.
use std::collections::{HashMap, HashSet};

use crate::ast::N;

pub mod class;
pub mod dispatch;
pub mod expr;
mod known;
pub mod stmt;
pub mod templates;
pub mod types;

/// Report produced when drafting a C++ translation unit.
#[derive(Debug, Clone, Default)]
pub struct DraftReport {
    pub rust_code: String,
    pub drafted_items: Vec<String>,
    /// Items that could not be drafted deterministically, with the exact reason.
    pub deferred: Vec<(String, String)>,
}

/// Mutable lowering context shared across `draft_cpp` submodules.
pub struct Ctx<'a> {
    /// What was learned about the whole unit.
    known: std::rc::Rc<known::Known<'a>>,
    expanding: HashSet<(&'a str, usize)>,
    pub out: Vec<String>,
    pub indent: usize,
    pub drafted: Vec<String>,
    pub deferred: Vec<(String, String)>,
    /// Local variable names that are references (require auto-deref on read/write).
    pub ref_locals: HashSet<String>,
    /// Local variable names that are mutable.
    pub mut_locals: HashSet<String>,
    /// Current class name when lowering a method/ctor/dtor body.
    pub current_class: Option<String>,
    /// Current method is `const` (`&self`) vs mutable (`&mut self`).
    pub current_method_const: bool,
    /// Current method returns `Result<T, CppError>` (uses `try`/`throw`).
    pub in_throwing_fn: bool,
    /// Known class base relationships: `Derived -> Vec<Base>`.
    pub bases: HashMap<String, Vec<String>>,
    /// Known virtual methods per class: `Class -> Vec<(method_name, sig)>`.
    pub virtuals: HashMap<String, Vec<dispatch::VirtualMethod>>,
    /// Known concrete template instantiation Rust names keyed by clang decl id.
    pub template_names: HashMap<&'a str, String>,
    /// Emitted top-level item names to avoid duplicates across forward decls / re-decls.
    pub emitted: HashSet<String>,
}

impl<'a> Ctx<'a> {
    pub fn new() -> Self {
        Self {
            known: Default::default(),
            expanding: Default::default(),
            out: Vec::new(),
            indent: 0,
            drafted: Vec::new(),
            deferred: Vec::new(),
            ref_locals: HashSet::new(),
            mut_locals: HashSet::new(),
            current_class: None,
            current_method_const: false,
            in_throwing_fn: false,
            bases: HashMap::new(),
            virtuals: HashMap::new(),
            template_names: HashMap::new(),
            emitted: HashSet::new(),
        }
    }

    fn child(&self) -> Self {
        Self { known:self.known.clone(), expanding:self.expanding.clone(), ..Self::new() }
    }

    /// A fresh draft that keeps what `index` learned about the whole unit.
    pub(crate) fn fork(&self) -> Self {
        Self { template_names: self.template_names.clone(), ..self.child() }
    }

    pub fn push(&mut self, line: impl AsRef<str>) {
        let pad = "    ".repeat(self.indent);
        let s = line.as_ref();
        if s.is_empty() {
            self.out.push(String::new());
        } else {
            self.out.push(format!("{pad}{s}"));
        }
    }

    pub fn finish(self) -> DraftReport {
        DraftReport {
            rust_code: self.out.join("\n"),
            drafted_items: self.drafted,
            deferred: self.deferred,
        }
    }

    pub fn enter_fn_scope(&mut self, class: Option<String>, is_const: bool, throwing: bool) -> (HashSet<String>, HashSet<String>, Option<String>, bool, bool) {
        let saved = (
            std::mem::take(&mut self.ref_locals),
            std::mem::take(&mut self.mut_locals),
            std::mem::replace(&mut self.current_class, class),
            std::mem::replace(&mut self.current_method_const, is_const),
            std::mem::replace(&mut self.in_throwing_fn, throwing),
        );
        saved
    }

    pub fn leave_fn_scope(&mut self, saved: (HashSet<String>, HashSet<String>, Option<String>, bool, bool)) {
        (self.ref_locals, self.mut_locals, self.current_class, self.current_method_const, self.in_throwing_fn) = saved;
    }
}

impl Default for Ctx<'_> {
    fn default() -> Self {
        Self::new()
    }
}

/// Drafts all user declarations in a pruned clang++ `TranslationUnitDecl` into Rust source code.
pub fn draft_unit<'a>(root: N<'a>, target_file: Option<&std::path::Path>) -> DraftReport {
    let want = target_file
        .map(|p| p.to_string_lossy().replace('\\', "/").to_lowercase())
        .unwrap_or_default();
    draft_indexed(root,&want,index(root))
}

pub(crate) fn index<'a>(root:N<'a>) -> Ctx<'a> {
    let mut ctx = Ctx::new();
    ctx.known = std::rc::Rc::new(known::Known::read(root, &ctx));
    templates::index_instantiations(root, &mut ctx);
    ctx
}

pub(crate) fn draft_indexed<'a>(root:N<'a>,want:&str,mut ctx:Ctx<'a>) -> DraftReport {
    ctx.push("// Auto-drafted from C++ AST by rom2rust draft_cpp.");
    ctx.push("#![allow(dead_code, unused_variables, unused_mut, non_snake_case, non_camel_case_types, non_upper_case_globals)]");
    ctx.push("");
    draft_scope(root, want, &mut ctx);
    ctx.finish()
}

pub(crate) fn in_target(node: N<'_>, want: &str) -> bool {
    if want.is_empty() || node.loc.file.is_empty() {
        return true;
    }
    let f = node.loc.file.replace('\\', "/").to_lowercase();
    f == want || f.ends_with(&format!("/{want}"))
}

pub(crate) fn draft_scope<'a>(scope: N<'a>, want: &str, ctx: &mut Ctx<'a>) {
    for node in scope.inner() {
        if !in_target(node, want) && node.kind != "NamespaceDecl" {
            continue;
        }
        if node.is_implicit {
            continue;
        }
        match node.kind {
            "NamespaceDecl" => {
                if !in_target(node, want) && !node.inner().iter().any(|k| in_target(k, want)) {
                    continue;
                }
                let raw_name = node.name();
                if raw_name.is_empty() {
                    // Anonymous namespace: inline contents into current module.
                    draft_scope(node, want, ctx);
                } else {
                    let mod_name = crate::types::ident(raw_name);
                    ctx.push(format!("pub mod {mod_name} {{"));
                    ctx.push("    #[allow(unused_imports)] use super::*;");
                    ctx.indent += 1;
                    draft_scope(node, want, ctx);
                    ctx.indent -= 1;
                    ctx.push("}");
                    ctx.push("");
                }
            }
            "LinkageSpecDecl" => draft_scope(node, want, ctx),
            "EnumDecl" => draft_enum(node, ctx),
            "CXXRecordDecl" | "RecordDecl" => {
                if node.complete && !node.name().is_empty() {
                    class::draft_class(node, ctx);
                } else if node.complete {
                    class::draft_class_as(node, &known::unnamed_record(node), ctx);
                }
            }
            "ClassTemplateDecl" => {
                templates::draft_class_template(node, ctx);
            }
            "ClassTemplateSpecializationDecl" => {
                templates::draft_class_spec(node, ctx);
            }
            "FunctionTemplateDecl" => {
                templates::draft_fn_template(node, ctx);
            }
            "FunctionDecl" => {
                if node.inner().iter().any(|k| k.kind == "CompoundStmt") && !node.is_deleted {
                    draft_free_fn(node, None, ctx);
                }
            }
            "CXXMethodDecl" => {
                // Out-of-line method definition in a .cpp file (e.g. `void Csnd::SetCnt(...)`).
                if node.inner().iter().any(|k| k.kind == "CompoundStmt") && !node.is_deleted && !node.name().is_empty() {
                    draft_out_of_line_method(node, ctx);
                }
            }
            "CXXConstructorDecl" => {
                if node.inner().iter().any(|k| k.kind == "CompoundStmt") && !node.is_deleted && !node.name().is_empty() {
                    draft_out_of_line_method(node, ctx);
                }
            }
            "VarDecl" => {
                if !node.name().is_empty() && node.storage != "extern" {
                    draft_global_var(node, ctx);
                }
            }
            "TypedefDecl" | "TypeAliasDecl" => {
                draft_type_alias(node, ctx);
            }
            _ => {}
        }
    }
}

/// A type declared inside a function: Rust keeps it there too, so its name is free elsewhere.
pub(crate) fn draft_local_type<'a>(node: N<'a>, ctx: &mut Ctx<'a>) {
    let outside = std::mem::take(&mut ctx.emitted);
    match node.kind {
        "EnumDecl" => draft_enum(node, ctx),
        "TypedefDecl" | "TypeAliasDecl" => draft_type_alias(node, ctx),
        _ if !node.complete => {}
        _ if node.name().is_empty() => class::draft_class_as(node, &known::unnamed_record(node), ctx),
        _ => class::draft_class(node, ctx),
    }
    ctx.emitted = outside;
}

fn draft_enum<'a>(node: N<'a>, ctx: &mut Ctx<'a>) {
    let raw_name = node.name();
    if raw_name.is_empty() {
        let mut next_val: i128 = 0;
        for c in node.inner().iter().filter(|k| k.kind == "EnumConstantDecl") {
            let val = expr::enum_const_val(c).unwrap_or(next_val);
            next_val = val + 1;
            ctx.push(format!("pub const {}: i32 = {val};", crate::types::ident(c.name())));
        }
        return;
    }
    let name = crate::types::ident(raw_name);
    if !ctx.emitted.insert(format!("enum:{name}")) {
        return;
    }
    let mut next_val: i128 = 0;
    if node.is_scoped_enum {
        ctx.push("#[repr(i32)]");
        ctx.push("#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]");
        ctx.push(format!("pub enum {name} {{"));
        ctx.indent += 1;
        let mut first = true;
        for c in node.inner().iter().filter(|k| k.kind == "EnumConstantDecl") {
            let val = expr::enum_const_val(c).unwrap_or(next_val);
            next_val = val + 1;
            if first {
                ctx.push("#[default]");
                first = false;
            }
            ctx.push(format!("{} = {val},", crate::types::ident(c.name())));
        }
        ctx.indent -= 1;
        ctx.push("}");
    } else {
        ctx.push(format!("pub type {name} = i32;"));
        for c in node.inner().iter().filter(|k| k.kind == "EnumConstantDecl") {
            let val = expr::enum_const_val(c).unwrap_or(next_val);
            next_val = val + 1;
            ctx.push(format!("pub const {}: {name} = {val};", crate::types::ident(c.name())));
        }
    }
    ctx.push("");
    ctx.drafted.push(raw_name.to_owned());
}

fn draft_type_alias<'a>(node: N<'a>, ctx: &mut Ctx<'a>) {
    let raw = node.name();
    if raw.is_empty() {
        return;
    }
    let rust_ty = types::map_cpp_type(node.plain_type(), ctx);
    let name = crate::types::ident(raw);
    if ctx.emitted.insert(format!("type:{name}")) {
        ctx.push(format!("pub type {name} = {rust_ty};"));
    }
}

fn draft_global_var<'a>(node: N<'a>, ctx: &mut Ctx<'a>) {
    let name = crate::types::ident(node.name());
    if !ctx.emitted.insert(format!("var:{name}")) {
        return;
    }
    let rust_ty = types::map_cpp_type(node.plain_type(), ctx);
    let init = node
        .inner()
        .iter()
        .find(|k| !k.kind.ends_with("Comment") && !k.kind.ends_with("Attr"))
        .map(|e| expr::draft_expr(e, ctx))
        .unwrap_or_else(|| Ok(types::default_value_for(&rust_ty)));
    match init {
        Ok(val) => {
            if node.is_const || node.constexpr || node.qual.starts_with("const ") || node.qual.starts_with("constexpr ") {
                ctx.push(format!("pub const {name}: {rust_ty} = {val};"));
            } else {
                ctx.push(format!("pub static mut {name}: {rust_ty} = {val};"));
            }
        }
        Err(reason) => ctx.deferred.push((node.name().to_owned(), reason)),
    }
}

pub(crate) fn fn_has_throw(node: N<'_>) -> bool {
    crate::ast::walk(node).any(|k| matches!(k.kind, "CXXThrowExpr" | "CXXTryStmt"))
}

pub(crate) fn draft_out_of_line_method<'a>(node: N<'a>, ctx: &mut Ctx<'a>) {
    let raw_name = node.name();
    let is_ctor = node.kind == "CXXConstructorDecl";
    let fn_raw = if is_ctor {
        format!("{}__ctor", raw_name)
    } else if raw_name.starts_with("operator") {
        raw_name.replace("operator", "op_").replace(' ', "_")
    } else {
        raw_name.to_owned()
    };
    let name = crate::types::ident(&fn_raw);
    let body = match node.inner().iter().find(|k| k.kind == "CompoundStmt") {
        Some(b) => *b,
        None => return,
    };
    let is_static = node.is_static || node.storage == "static";
    let is_const = node.is_const || node.plain_type().trim_end().ends_with(") const");
    let throwing = fn_has_throw(body);
    let ret_raw = if is_ctor {
        "void"
    } else {
        crate::compare_cpp::split_fn_signature(node.plain_type())
            .map(|(r, _)| r)
            .unwrap_or("void")
    };
    let ret_base = types::map_cpp_type(ret_raw, ctx);
    let is_void = ret_base == "()";
    let ret_ty = if throwing { format!("Result<{ret_base}, String>") } else { ret_base.clone() };

    let saved = ctx.enter_fn_scope(Some("self".into()), is_const, throwing);
    let mut params = Vec::new();
    if !is_static {
        params.push(if is_const { "self_ptr: &Self" } else { "self_ptr: &mut Self" }.to_owned());
    }
    for (idx, p) in node.inner().iter().filter(|k| k.kind == "ParmVarDecl").enumerate() {
        let pname = if p.name().is_empty() { format!("p{idx}") } else { crate::types::ident(p.name()) };
        let (pty, is_ref, _) = types::map_cpp_param(p.plain_type(), ctx);
        if is_ref {
            ctx.ref_locals.insert(pname.clone());
        }
        params.push(format!("{pname}: {pty}"));
    }

    let mut bctx = ctx.child();
    bctx.indent = ctx.indent + 1;
    bctx.ref_locals = ctx.ref_locals.clone();
    bctx.in_throwing_fn = throwing;
    bctx.bases = ctx.bases.clone();
    bctx.virtuals = ctx.virtuals.clone();
    bctx.template_names = ctx.template_names.clone();

    let sig = if is_void && !throwing {
        format!("pub fn {name}({}) {{", params.join(", "))
    } else {
        format!("pub fn {name}({}) -> {ret_ty} {{", params.join(", "))
    };
    match stmt::draft_compound(body, &mut bctx) {
        Ok(()) => {
            ctx.push(sig);
            for line in known::guarded(body, ctx.indent + 1, bctx.out, ctx) {
                ctx.out.push(line.replace("self.", "self_ptr."));
            }
            if throwing && is_void {
                ctx.push("    Ok(())");
            }
            ctx.push("}");
            ctx.push("");
            ctx.drafted.push(raw_name.to_owned());
        }
        Err(reason) => ctx.deferred.push((raw_name.to_owned(), reason)),
    }
    ctx.leave_fn_scope(saved);
}

pub(crate) fn draft_free_fn<'a>(node: N<'a>, override_name: Option<&str>, ctx: &mut Ctx<'a>) {
    let raw_name = override_name.unwrap_or_else(|| node.name());
    let name = known::function_name(raw_name);
    let body = match node.inner().iter().find(|k| k.kind == "CompoundStmt") {
        Some(b) => *b,
        None => return,
    };
    let throwing = fn_has_throw(body);
    let ret_raw = crate::compare_cpp::split_fn_signature(node.plain_type())
        .map(|(r, _)| r)
        .unwrap_or("void");
    let ret_base = types::map_cpp_type(ret_raw, ctx);
    let is_void = ret_base == "()";
    let ret_ty = if throwing {
        format!("Result<{ret_base}, String>")
    } else {
        ret_base.clone()
    };

    let saved = ctx.enter_fn_scope(None, false, throwing);
    let mut params = Vec::new();
    for (idx, p) in node.inner().iter().filter(|k| k.kind == "ParmVarDecl").enumerate() {
        let pname = if p.name().is_empty() { format!("p{idx}") } else { crate::types::ident(p.name()) };
        let (pty, is_ref, is_mut_ref) = types::map_cpp_param(p.plain_type(), ctx);
        // A lambda's Clang type is a source location. Infer the callable
        // signature from its instantiated operator invocation instead.
        let pty = if p.plain_type().starts_with("(lambda at ") {
            let call = crate::ast::walk(body).find(|n| n.kind == "CXXOperatorCallExpr"
                && n.inner().get(1).is_some_and(|receiver| receiver.plain_type().contains(p.plain_type())));
            if let Some(call) = call {
                let args = call.inner()[2..].iter().map(|a| types::map_cpp_type(a.plain_type(), ctx))
                    .collect::<Vec<_>>().join(", ");
                format!("impl Fn({args}) -> {}", types::map_cpp_type(call.plain_type(), ctx))
            } else {
                ctx.deferred.push((raw_name.to_owned(), "cannot infer lambda parameter signature".into()));
                ctx.leave_fn_scope(saved);
                return;
            }
        } else { pty };
        if is_ref {
            ctx.ref_locals.insert(pname.clone());
        }
        if is_mut_ref || !types::is_const_qualified(p.plain_type()) {
            ctx.mut_locals.insert(pname.clone());
        }
        params.push(format!("{pname}: {pty}"));
    }

    let sig = if is_void && !throwing {
        format!("pub fn {name}({}) {{", params.join(", "))
    } else {
        format!("pub fn {name}({}) -> {ret_ty} {{", params.join(", "))
    };

    let mut body_ctx = ctx.child();
    body_ctx.indent = ctx.indent + 1;
    body_ctx.ref_locals = ctx.ref_locals.clone();
    body_ctx.mut_locals = ctx.mut_locals.clone();
    body_ctx.in_throwing_fn = throwing;
    body_ctx.bases = ctx.bases.clone();
    body_ctx.virtuals = ctx.virtuals.clone();
    body_ctx.template_names = ctx.template_names.clone();

    match stmt::draft_compound(body, &mut body_ctx) {
        Ok(()) => {
            ctx.push(sig);
            let lines = known::guarded(body, ctx.indent + 1, body_ctx.out, ctx);
            ctx.out.extend(lines);
            if throwing && is_void {
                ctx.push("    Ok(())");
            }
            ctx.push("}");
            ctx.push("");
            ctx.drafted.push(raw_name.to_owned());
        }
        Err(reason) => {
            ctx.deferred.push((raw_name.to_owned(), reason));
        }
    }
    ctx.leave_fn_scope(saved);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drafts_branch_hints_generic_lambdas_and_switch_tail() {
        let clang = crate::common::clang_pp().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("branch.cpp");
        std::fs::write(&src, r#"
void trace(const char*);
int with_default(int x, int n=17);
int use_default(int x) { if (int n = x; n > 0) return with_default(n); return 0; }
struct Key { bool operator==(const Key&) const; };
bool different(Key a, Key b) { return a != b; }
int aligned() { alignas(16) int scratch[4]; scratch[0] = 5; return scratch[0]; }
namespace std {
template<class T> struct allocator {};
template<class T> struct deque {
    deque(unsigned, const allocator<T>& = allocator<T>());
};
template<class T> struct vector {
    vector(unsigned, const allocator<T>& = allocator<T>());
    vector(const T*, const T*, const allocator<T>& = allocator<T>());
};
}
struct Values { const int* begin() const; const int* end() const; };
Values values;
std::vector<int> copy_all() { return {values.begin(), values.end()}; }
std::vector<int> zeros(unsigned n) { return std::vector<int>(n); }
std::deque<int> queue(unsigned n) { std::deque<int> result(n); return result; }
int read(const int* const data) { return data[0]; }
int choose(int x) {
    switch (x) {
        case 1: case 3: return 2;
        default: trace(__func__); return 7;
    }
}
int apply(int x) {
    if (x < 0) [[unlikely]] return 0;
    const auto twice = [](auto n) { return n + n; };
    return twice(x);
}
"#).unwrap();
        let mut flags = crate::listing::cpp_target_flags(&clang);
        flags.push("-std=c++20".into());
        let raw = crate::listing::dump_cpp_ast(&clang, &flags, &src, tmp.path()).unwrap();
        let arena = bumpalo::Bump::new();
        let tree = crate::ast::read(arena.alloc_slice_copy(&raw), &arena).unwrap();
        let report = draft_unit(tree, Some(&src));
        assert!(report.deferred.is_empty(), "{:?}", report.deferred);
        let rs = report.rust_code;
        assert!(rs.contains("!((a) == (b))") && rs.contains("repr(align(16))") && rs.contains("scratch.0"), "{rs}");
        assert!(rs.contains("trace(\"choose\");") && rs.contains("return 7;"), "{rs}");
        assert!(rs.contains("1 | 3 =>"), "{rs}");
        assert!(rs.contains("with_default(n, 17)"), "{rs}");
        assert!(rs.contains("return 0;") && rs.contains("n + n"), "{rs}");
        assert!(rs.contains("values.to_vec()") && rs.contains("vec![Default::default(); (n) as usize]"), "{rs}");
        assert!(rs.contains("std::collections::VecDeque<i32>") && rs.contains("as usize].into()"), "{rs}");
        assert!(rs.contains("data: *const i32") && !rs.contains("(lambda at ") && rs.contains("return result;"), "{rs}");
    }

    #[test]
    fn drafts_phase2_to_phase4_cpp_via_real_clangpp() {
        let Ok(clang_pp) = crate::common::clang_pp() else { return };
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("full.cpp");
        std::fs::write(
            &src,
            r#"
namespace core {
enum class Mode { Idle = 0, Run = 1, Stop = 2 };

int clamp_add(int a, const int& b) {
    int sum = a + b;
    if (sum > 10) return 10;
    if (sum < 0) return 0;
    return sum;
}

int sum_range() {
    int arr[4] = {1, 2, 3, 4};
    int acc = 0;
    for (int x : arr) {
        acc += x;
    }
    return acc;
}

struct Vec2 {
    int x;
    int y;
    Vec2(int ax, int ay) : x(ax), y(ay) {}
    int dot(const Vec2& o) const {
        return x * o.x + y * o.y;
    }
    ~Vec2() {}
};

struct Base {
    int id;
    virtual int value() const { return id; }
};

struct Child : public Base {
    int extra;
    int value() const override { return id + extra; }
};

template <typename T>
T add_one(T v) {
    return v + 1;
}

int use_template(int x) {
    return add_one(x);
}

int use_lambda(int x) {
    auto fn = [x](int y) { return x + y; };
    return fn(5);
}

int may_throw(int x) {
    try {
        if (x < 0) throw 1;
        return x * 2;
    } catch (...) {
        return -1;
    }
}
}
"#,
        )
        .unwrap();

        let mut flags = crate::listing::cpp_target_flags(&clang_pp);
        flags.extend(["-w", "-std=c++20", "-fexceptions"].iter().map(Into::into));
        flags.extend(crate::common::c_headers().into_iter().flat_map(|h| crate::cmd!["-isystem", h]));
        let raw = crate::listing::dump_cpp_ast(&clang_pp, &flags, &src, tmp.path()).unwrap();
        let arena = bumpalo::Bump::new();
        let tree = crate::ast::read(arena.alloc_slice_copy(&raw), &arena).unwrap();
        let (pruned, _) = crate::ast::prune_system_headers(tree, tmp.path(), &arena);
        let report = draft_unit(pruned, Some(&src));
        let rs = &report.rust_code;
        assert!(rs.contains("pub mod core"), "missing namespace module:\n{rs}");
        assert!(rs.contains("pub enum Mode"), "missing enum class Mode:\n{rs}");
        assert!(rs.contains("pub fn clamp_add("), "missing clamp_add:\n{rs}");
        assert!(rs.contains("pub fn sum_range("), "missing sum_range:\n{rs}");
        assert!(rs.contains("pub struct Vec2"), "missing Vec2:\n{rs}");
        assert!(rs.contains("impl Drop for Vec2"), "missing Drop for Vec2:\n{rs}");
        assert!(rs.contains("pub fn dot("), "missing Vec2::dot:\n{rs}");
        assert!(rs.contains("pub struct Child"), "missing Child:\n{rs}");
        assert!(rs.contains("base_Base"), "missing embedded base field:\n{rs}");
        assert!(rs.contains("BaseVTable"), "missing explicit vtable:\n{rs}");
        assert!(rs.contains("add_one"), "missing concrete template instantiation:\n{rs}");
        assert!(rs.contains("pub fn use_lambda("), "missing use_lambda:\n{rs}");
        assert!(rs.contains("pub fn may_throw("), "missing may_throw:\n{rs}");
        assert!(rs.contains("Result<"), "missing Result lowering for throw/try:\n{rs}");
    }
}
