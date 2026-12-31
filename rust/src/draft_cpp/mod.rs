//! Deterministic C++ AST-to-Rust auto-drafter (Phases 2–4).
//!
//! Lowers clang++ `-ast-dump=json` subtrees (namespaces, `enum class`, refs, expressions,
//! range-for, classes, ctors/dtors/RAII, operator overloads, concrete template instantiations,
//! lambdas, inheritance/vtables, and exceptions) into readable Rust without requiring an AI model.
use std::collections::{HashMap, HashSet};

use crate::ast::N;

mod bodies;
mod keys;
pub(crate) mod alike;
pub(crate) use library::SAVED;
mod archive;
mod streams;
mod wide;
mod ranges;
mod crypto;
#[cfg(test)]
mod ciphers_test;
#[cfg(test)]
mod locks_test;
#[cfg(test)]
mod half_test;
mod files_free;
mod machine;
mod rest;
mod variants;
pub mod class;
pub mod dispatch;
pub mod expr;
mod known;
pub mod library;
pub mod places;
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
    /// Where the item being written stands in C++, as `A::B::`, and its namespaces.
    pub scope: String,
    inside: Vec<&'a str>,
    /// `Outer_` for what stands in a class.
    prefix: String,
    /// False while the versions of a header's templates are left to `draft_versions`.
    versions: bool,
    /// What each namespace holds. C++ opens one as often as it likes, Rust once.
    spaces: Vec<(Vec<&'a str>, Vec<String>)>,
    pub out: Vec<String>,
    pub indent: usize,
    pub drafted: Vec<String>,
    pub deferred: Vec<(String, String)>,
    /// Local references that hold the value itself, since nobody else does.
    pub by_value: HashSet<&'a str>,
    /// Local variable names that are mutable.
    pub mut_locals: HashSet<String>,
    /// Current class name when lowering a method/ctor/dtor body.
    pub current_class: Option<String>,
    /// Current method is `const` (`&self`) vs mutable (`&mut self`).
    pub current_method_const: bool,
    /// Inside a `try`, whose closure gives `Some` of what the function returns.
    pub in_try: bool,
    /// Errors of libraries that a handler caught.
    pub caught: HashSet<&'a str>,
    /// `using T = Settings;` in the function being written: what the name stands for.
    pub local_names: HashMap<String, String>,
    /// Known class base relationships: `Derived -> Vec<Base>`.
    pub bases: HashMap<String, Vec<String>>,
    /// Known concrete template instantiation Rust names keyed by clang decl id.
    pub template_names: HashMap<&'a str, String>,
    /// Emitted top-level item names to avoid duplicates across forward decls / re-decls.
    pub emitted: HashSet<String>,
    /// While it is worked out which constructor takes a value.
    pub expanding_ctor: bool,
    /// Where the object that is drafted next will stand, for a constructor that has to know.
    pub place: Option<String>,
    /// A label, by its id and its name -> the variable and the loop of its block, and its arm.
    gotos: HashMap<&'a str, (String, String, usize)>,
    /// The body of the function that is being drafted, and the labels in it whose code is being repeated.
    whole_body: Option<N<'a>>,
    following: Vec<&'a str>,
    /// A label, the `if` around it and its jumps, and the name of the block that this `if` stands in.
    joins: Vec<(&'a str, N<'a>, String)>,
    /// Finished arms of blocks with labels.
    arms: Vec<Vec<String>>,
    /// What `break` and `continue` are here, and how many names loops have so far.
    on_break: Option<String>,
    on_continue: Option<String>,
    /// The result of the function when it is a reference.
    gives: Option<String>,
    /// Its constants with their values, and those that a type inside of it can name.
    pub constants: HashMap<&'a str, String>,
    pub constants_here: HashMap<&'a str, String>,
    /// Types that the function itself declares.
    pub types_here: HashSet<String>,
    /// Those of them that are a function -> the pointer to it.
    pub calls_here: HashMap<String, String>,
    /// A version of a lambda with `auto` -> the name of its closure.
    pub said_as: HashMap<&'a str, String>,
    /// `impl Fn(A) -> R` for the variables that hold a lambda.
    pub lambdas: HashMap<&'a str, String>,
    /// Parameters whose name stands twice in the list of a function: `args...` has one name in C++.
    locals: HashMap<&'a str, String>,
    labels: usize,
    /// What `*this` is called here: `self`, `this` in a constructor, `(*__this)` in a lambda.
    me: &'static str,
    /// In a constructor itself, where `return;` gives the object.
    making: bool,
    /// The next expression is only asked whether it is so. See `expr::truth`.
    truth: bool,
    /// Variables that a lambda uses by reference, with the pointer to each.
    refs: HashMap<&'a str, String>,
    /// In the body of a function, where Rust can work out a type that has no name here.
    body: bool,
    /// The names in `auto& [a, b] = x`, and `x` itself: where each stands.
    parts: HashMap<&'a str, String>,
    /// How many arguments stand for the `T...` of the template that is drafted.
    pack: Option<usize>,
    /// What the template around it, whose packs these are, calls its parameters.
    pack_names: Vec<&'a str>,
}

/// What a function has for itself: see `me`, `making`, `mut_locals`, `current_class` and so on.
pub type FnScope = (&'static str, bool, HashSet<String>, Option<String>, bool, bool);

impl<'a> Ctx<'a> {
    pub fn new() -> Self {
        Self {
            known: Default::default(),
            expanding: Default::default(),
            scope: String::new(),
            inside: Vec::new(),
            prefix: String::new(),
            versions: true,
            spaces: Vec::new(),
            out: Vec::new(),
            indent: 0,
            drafted: Vec::new(),
            deferred: Vec::new(),
            by_value: HashSet::new(),
            mut_locals: HashSet::new(),
            current_class: None,
            current_method_const: false,
            in_try: false,
            caught: HashSet::new(),
            local_names: HashMap::new(),
            bases: HashMap::new(),
            template_names: HashMap::new(),
            emitted: HashSet::new(),
            expanding_ctor: false,
            place: None,
            gotos: HashMap::new(),
            whole_body: None,
            following: Vec::new(),
            joins: Vec::new(),
            arms: Vec::new(),
            on_break: None,
            on_continue: None,
            gives: None,
            constants: HashMap::new(), constants_here: HashMap::new(),
            types_here: HashSet::new(), calls_here: HashMap::new(), said_as: HashMap::new(), lambdas: HashMap::new(),
            locals: HashMap::new(),
            labels: 0,
            me: "self",
            making: false,
            truth: false,
            refs: HashMap::new(),
            body: false,
            parts: HashMap::new(),
            pack: None,
            pack_names: Vec::new(),
        }
    }

    fn child(&self) -> Self {
        Self {
            known: self.known.clone(), expanding: self.expanding.clone(), scope: self.scope.clone(), inside: self.inside.clone(),
            prefix: self.prefix.clone(), versions: self.versions, locals: self.locals.clone(), types_here: self.types_here.clone(), calls_here: self.calls_here.clone(), said_as: self.said_as.clone(), lambdas: self.lambdas.clone(), by_value: self.by_value.clone(), caught: self.caught.clone(), local_names: self.local_names.clone(),
            constants: self.constants.clone(), constants_here: self.constants_here.clone(),
            me: self.me, making: self.making, refs: self.refs.clone(), body: self.body, parts: self.parts.clone(), pack: self.pack, pack_names: self.pack_names.clone(), ..Self::new()
        }
    }

    /// A fresh draft that keeps what `index` learned about the whole unit.
    pub(crate) fn fork(&self) -> Self {
        Self { template_names: self.template_names.clone(), ..self.child() }
    }

    /// Where the type for a variable stands that C++ makes when the program starts.
    pub fn global(&self) -> &'static str {
        if self.known.places.project { "crate::cpp::library::CppGlobal" } else { "crate::CppGlobal" }
    }

    /// Where the pointers of `own.rs` stand.
    pub fn own(&self, name: &str) -> String {
        format!("crate::{}{name}", if self.known.places.project { "cpp::cpp_own::" } else { "" })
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

    /// The Rust name of parameter `i`.
    fn param(&mut self, i: usize, p: N<'a>, before: &[N<'a>]) -> String {
        if p.name().is_empty() {
            // The compiler's own copying names what has no name.
            let name = format!("p{i}");
            self.parts.insert(p.id, if types::held(p.plain_type()).is_some() { format!("(*{name})") } else { name.clone() });
            return name;
        }
        let same = before.iter().filter(|b| b.name() == p.name()).count();
        if same == 0 {
            return crate::types::ident(p.name());
        }
        let name = format!("{}_{same}", p.name());
        self.locals.insert(p.id, name.clone());
        name
    }

    fn keep_arm(&mut self, lines: Vec<String>) {
        self.arms.push(lines);
    }

    /// Lines for the namespace that is being written.
    fn keep(&mut self, mut lines: Vec<String>) {
        match self.spaces.iter_mut().find(|s| s.0 == self.inside) {
            Some(space) => space.1.append(&mut lines),
            None => self.spaces.push((self.inside.clone(), lines)),
        }
    }

    /// Goes into a namespace. `leave` takes what this returns.
    fn enter(&mut self, namespace: N<'a>) -> (String, usize) {
        let old = (self.scope.clone(), self.inside.len());
        if !namespace.name().is_empty() && !namespace.inline {
            self.scope.push_str(namespace.name());
            self.scope.push_str("::");
            self.inside.push(namespace.name());
        }
        old
    }

    fn leave(&mut self, old: (String, usize)) {
        self.scope = old.0;
        self.inside.truncate(old.1);
    }

    /// Writes what belongs to a class while its scope and prefix are set.
    fn within<T>(&mut self, scope: String, prefix: String, f: impl FnOnce(&mut Self) -> T) -> T {
        let old = (std::mem::replace(&mut self.scope, scope), std::mem::replace(&mut self.prefix, prefix));
        let out = f(self);
        (self.scope, self.prefix) = old;
        out
    }

    pub fn finish(mut self) -> DraftReport {
        if self.out.iter().any(|l| l.contains("crate::CppGlobal")) {
            self.out.push(library::GLOBAL.to_owned());
        }
        if ["CppShared", "CppUnique", "CppWeak", "CppKnown", "CppThrown", "cpp_here", "cpp_with", "cpp_place", "cpp_settle", "cpp_made", "cpp_new", "cpp_letters", "cpp_view", "cpp_wide", "cpp_length", "cpp_between", "CppSpan", "CppBit", "CppBack", "CppRange"].iter().any(|p| self.out.iter().any(|l| l.contains(&format!("crate::{p}")))) {
            self.out.push(library::OWN.to_owned());
        }
        DraftReport {
            rust_code: self.out.join("\n"),
            drafted_items: self.drafted,
            deferred: self.deferred,
        }
    }

    pub fn enter_fn_scope(&mut self, class: Option<String>, is_const: bool) -> FnScope {
        let saved = (
            std::mem::replace(&mut self.me, "self"),
            std::mem::replace(&mut self.making, false),
            std::mem::take(&mut self.mut_locals),
            std::mem::replace(&mut self.current_class, class),
            std::mem::replace(&mut self.current_method_const, is_const),
            std::mem::replace(&mut self.in_try, false),
        );
        saved
    }

    pub fn leave_fn_scope(&mut self, saved: FnScope) {
        (self.me, self.making, self.mut_locals, self.current_class, self.current_method_const, self.in_try) = saved;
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
    draft_indexed(root,&want,index(root, None))
}

pub(crate) fn index<'a>(root:N<'a>, home: Option<&places::Home>) -> Ctx<'a> {
    let mut ctx = Ctx::new();
    templates::learn(root);
    templates::index_instantiations(root, &mut ctx);
    let mut known = known::Known::read(root, &ctx);
    known.places = places::Places::read(root, home, &known.before, &ctx.template_names);
    ctx.known = std::rc::Rc::new(known);
    ctx.versions = home.is_none();
    let known = ctx.known.clone();
    for (path, node, scope) in &known.places.aliases {
        ctx.scope.clone_from(scope);
        let ty = types::map_cpp_type(node.plain_type(), &ctx);
        if (known::is_plain(&ty) && !ty.contains("crate::")) || (types::is_call(&ty) && types::function_type(node.plain_type())) {
            known.places.numbers.borrow_mut().insert(path.clone(), ty);
        }
    }
    ctx.scope.clear();
    drop(known);
    // Only now is it known what `U32` in `U32 all[4]` stands for.
    let plain: Vec<&str> = ctx.known.fields.iter().filter(|(_, f)| f.wrapped && f.said.ends_with(']') && known::is_plain(&types::map_held(f.said, &ctx))).map(|(id, _)| *id).collect();
    if let Some(known) = std::rc::Rc::get_mut(&mut ctx.known) {
        plain.into_iter().for_each(|id| if let Some(f) = known.fields.get_mut(id) { f.wrapped = false });
    }
    ctx
}

impl Ctx<'_> {
    pub fn needs(&self) -> library::Needs {
        self.known.needs.borrow().clone()
    }
}

/// One version of a template of a header, for the module that gathers them.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Version {
    pub module: String,
    pub inside: Vec<String>,
    pub name: String,
    pub code: String,
    pub deferred: Vec<(String, String)>,
}

/// All versions of the project's own header templates that this unit makes.
pub(crate) fn draft_versions<'a>(root: N<'a>, home: &places::Home, ctx: &mut Ctx<'a>) -> Vec<Version> {
    fn go<'a>(scope: N<'a>, home: &places::Home, ctx: &mut Ctx<'a>, out: &mut Vec<Version>) {
        for n in scope.inner() {
            match n.kind {
                "NamespaceDecl" => {
                    let old = ctx.enter(n);
                    go(n, home, ctx, out);
                    ctx.leave(old);
                }
                "LinkageSpecDecl" | "CXXRecordDecl" => {
                    if n.kind == "CXXRecordDecl" && n.complete && let Some(module) = home(n.loc.file).filter(|_| !places::is_unit(n.loc.file)) {
                        let mut own = ctx.fork();
                        if let Some(path) = class::draft_member_versions(n, &mut own) {
                            let done = own.finish();
                            out.push(Version { module: places::version_module(&module, n.loc.file), inside: Vec::new(), name: format!("impl {path}"), code: done.rust_code, deferred: done.deferred });
                        }
                    }
                    let around = ctx.known.places.class(n.id).map(|c| (format!("{}::", c.full), format!("{}_", c.path.rsplit("::").next().unwrap_or_default())));
                    match around {
                        Some((scope, prefix)) if n.kind == "CXXRecordDecl" => ctx.within(scope, prefix, |ctx| go(n, home, ctx, out)),
                        _ => go(n, home, ctx, out),
                    }
                }
                "FriendDecl" => {
                    let known = ctx.known.clone();
                    for t in n.inner().iter().filter(|k| k.kind == "ClassTemplateDecl") {
                        let Some((inside, around)) = known.places.namespaces.get(t.parent).cloned() else { continue };
                        let old = (std::mem::replace(&mut ctx.inside, inside), std::mem::replace(&mut ctx.scope, around));
                        go(n, home, ctx, out);
                        (ctx.inside, ctx.scope) = old;
                    }
                }
                // `template <class T> List<T> Factory<T>::list;` gives each version of the class its own.
                "VarDecl" if !places::is_unit(n.loc.file) && of_version(n, ctx) => {
                    let Some(module) = home(n.loc.file) else { continue };
                    let mut own = ctx.fork();
                    draft_global_var(n, &mut own);
                    if own.out.is_empty() && own.deferred.is_empty() {
                        continue;
                    }
                    let name = ctx.known.places.value(n.id).map_or_else(|| n.name().to_owned(), |p| places::bare_name(p).to_owned());
                    let done = own.finish();
                    out.push(Version { module: places::version_module(&module, n.loc.file), inside: ctx.inside.iter().map(|s| (*s).to_owned()).collect(), name, code: done.rust_code, deferred: done.deferred });
                }
                // `draft_member_versions` has them.
                "FunctionTemplateDecl" if scope.kind == "CXXRecordDecl" => {}
                "ClassTemplateDecl" | "FunctionTemplateDecl" | "ClassTemplateSpecializationDecl" => {
                    let kids = if n.kind == "ClassTemplateSpecializationDecl" { std::slice::from_ref(n) } else { n.inner() };
                    for v in kids.iter().filter(|v| !v.is_implicit) {
                        // The body can stand in a `.cpp` file that makes the versions for all others.
                        let file = if v.kind == "FunctionDecl" && places::is_unit(v.loc.file) { n.loc.file } else { v.loc.file };
                        let Some(module) = home(file).filter(|_| !places::is_unit(file)) else { continue };
                        let mut own = ctx.fork();
                        let name = match v.kind {
                            "ClassTemplateSpecializationDecl" if v.complete => {
                                templates::draft_class_spec(v, &mut own);
                                templates::spec_name(v)
                            }
                            "FunctionDecl" => {
                                templates::draft_fn_spec(n, v, &mut own);
                                ctx.template_names.get(v.id).cloned().unwrap_or_default()
                            }
                            _ => continue,
                        };
                        if own.out.is_empty() && own.deferred.is_empty() {
                            continue;
                        }
                        let done = own.finish();
                        out.push(Version {
                            module: places::version_module(&module, file),
                            inside: ctx.inside.iter().map(|s| (*s).to_owned()).collect(),
                            name, code: done.rust_code, deferred: done.deferred,
                        });
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    ctx.versions = true;
    go(root, home, ctx, &mut out);
    out
}

pub(crate) fn draft_indexed<'a>(root:N<'a>,want:&str,mut ctx:Ctx<'a>) -> DraftReport {
    ctx.push("// Auto-drafted from C++ AST by rom2rust draft_cpp.");
    ctx.push("#![allow(dead_code, unused_variables, unused_mut, non_snake_case, non_camel_case_types, non_upper_case_globals, static_mut_refs, dangerous_implicit_autorefs, overflowing_literals, invalid_from_utf8_unchecked)]");
    let head = std::mem::take(&mut ctx.out);
    draft_scope(root, want, &mut ctx);
    let known = ctx.known.clone();
    for lifted in known.places.lifted.iter().filter(|n| in_target(**n, want)) {
        let prefix = std::mem::replace(&mut ctx.prefix, places::LIFTED.into());
        class::draft_placed(*lifted, &mut ctx);
        ctx.prefix = prefix;
    }
    let mut spaces = Space::default();
    spaces.lines = std::mem::take(&mut ctx.out);
    for (path, lines) in std::mem::take(&mut ctx.spaces) {
        spaces.at(&path).lines.extend(lines);
    }
    ctx.out = head;
    ctx.push(format!("{NAMESPACES}{}", spaces.names().join(" ")));
    ctx.push("");
    spaces.write(0, &mut ctx.out);
    ctx.finish()
}

/// The line of a draft that lists its namespaces.
pub const NAMESPACES: &str = "// Namespaces: ";

/// A namespace: what stands in it, and those in it.
#[derive(Default)]
pub(crate) struct Space {
    pub lines: Vec<String>,
    below: std::collections::BTreeMap<String, Space>,
}

impl Space {
    pub fn at<S: AsRef<str>>(&mut self, path: &[S]) -> &mut Self {
        path.iter().fold(self, |s, part| s.below.entry(part.as_ref().to_owned()).or_default())
    }

    /// `A`, `A::B`...
    pub fn names(&self) -> Vec<String> {
        self.below.iter().flat_map(|(name, s)| {
            std::iter::once(name.clone()).chain(s.names().into_iter().map(move |n| format!("{name}::{n}")))
        }).collect()
    }

    pub fn write(&self, depth: usize, out: &mut Vec<String>) {
        out.extend(self.lines.iter().cloned());
        let pad = "    ".repeat(depth);
        for (name, s) in &self.below {
            out.push(format!("{pad}pub mod {} {{", places::space(name)));
            s.write(depth + 1, out);
            out.push(format!("{pad}}}"));
            out.push(String::new());
        }
    }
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
        draft_node(node, want, ctx);
    }
}

/// Something in the namespace to which it belongs: `int A::f() {}` outside of `A` goes back into it.
fn draft_node<'a>(node: N<'a>, want: &str, ctx: &mut Ctx<'a>) {
    let place = ctx.known.places.namespaces.get(node.parent).filter(|p| p.0 != ctx.inside).cloned();
    let Some((inside, scope)) = place else { return draft_item(node, want, ctx) };
    let old = (std::mem::replace(&mut ctx.inside, inside), std::mem::replace(&mut ctx.scope, scope), ctx.indent, std::mem::take(&mut ctx.out));
    ctx.indent = ctx.inside.len();
    draft_item(node, want, ctx);
    let lines = std::mem::replace(&mut ctx.out, old.3);
    ctx.keep(lines);
    (ctx.inside, ctx.scope, ctx.indent) = (old.0, old.1, old.2);
}

/// A static member of a version of a class template, where it gets its value outside of the class.
fn of_version(var: N<'_>, ctx: &Ctx<'_>) -> bool {
    !var.parent.is_empty() && ctx.known.places.class(var.parent).is_some_and(|c| templates::is_class_version(c.node))
}

fn draft_item<'a>(node: N<'a>, want: &str, ctx: &mut Ctx<'a>) {
    match node.kind {
        "NamespaceDecl" => {
            // `namespace A::B {` that has the file in it by `#include` is two of them.
            fn holds(space: N<'_>, want: &str) -> bool {
                space.inner().iter().any(|k| in_target(k, want) || k.kind == "NamespaceDecl" && holds(k, want))
            }
            if !in_target(node, want) && !holds(node, want) {
                return;
            }
            let raw_name = node.name();
            let old = ctx.enter(node);
            if raw_name.is_empty() || node.inline {
                // Anonymous namespace: inline contents into current module.
                draft_scope(node, want, ctx);
            } else {
                let before = std::mem::take(&mut ctx.out);
                ctx.indent += 1;
                draft_scope(node, want, ctx);
                ctx.indent -= 1;
                let lines = std::mem::replace(&mut ctx.out, before);
                ctx.keep(lines);
            }
            ctx.leave(old);
        }
        "LinkageSpecDecl" => draft_scope(node, want, ctx),
        "EnumDecl" => draft_enum(node, ctx),
        "CXXRecordDecl" | "RecordDecl" => {
            if node.complete {
                let friends = node.inner().iter().filter(|k| k.kind == "FriendDecl").flat_map(|k| k.inner()).filter(|k| k.kind == "ClassTemplateDecl");
                for t in friends {
                    draft_node(t, want, ctx); // its versions are listed here
                }
                class::draft_placed(node, ctx);
            }
        }
        "ClassTemplateDecl" | "ClassTemplateSpecializationDecl" | "FunctionTemplateDecl" if !ctx.versions && !places::is_unit(node.loc.file) => {}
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
        "CXXMethodDecl" | "CXXConversionDecl" | "CXXConstructorDecl" | "CXXDestructorDecl" => {
            // Defined outside its class (e.g. `void Csnd::SetCnt(...)`): it goes back into it.
            if node.inner().iter().any(|k| k.kind == "CompoundStmt") && !node.is_deleted {
                class::draft_outside(node, ctx);
            }
        }
        "VarDecl" => {
            let gathered = !places::is_unit(node.loc.file) && of_version(node, ctx);
            if !node.name().is_empty() && node.storage != "extern" && !gathered && !ctx.known.places.patterns.contains(node.parent) {
                draft_global_var(node, ctx);
            }
        }
        "TypedefDecl" | "TypeAliasDecl" => {
            draft_type_alias(node, ctx);
        }
        _ => {}
    }
}

/// What a type of a function has in it. An enum is its number, as the library gets to see the type too.
fn inside_local<'a>(node: N<'a>, scope: &str, prefix: &str, ctx: &mut Ctx<'a>) {
    let said = format!("{scope}{}", node.name());
    let path = places::member(prefix, node.name());
    if node.kind == "EnumDecl" {
        let number = node.part("fixedUnderlyingType").first().map_or_else(|| "i32".to_owned(), |t| types::map_cpp_type(t.plain_type(), ctx));
        ctx.calls_here.insert(said, number);
        for c in node.inner().iter().filter(|c| c.kind == "EnumConstantDecl") {
            ctx.template_names.insert(c.id, places::constant(prefix, node, *c));
        }
        return;
    }
    if !scope.is_empty() {
        ctx.calls_here.insert(said.clone(), path.clone());
    }
    for k in node.inner().iter().filter(|k| !k.is_implicit && !k.name().is_empty() && matches!(k.kind, "EnumDecl" | "CXXRecordDecl" | "RecordDecl")) {
        inside_local(*k, &format!("{said}::"), &format!("{path}_"), ctx);
    }
}

/// A type declared inside a function: Rust keeps it there too, so its name is free elsewhere.
pub(crate) fn draft_local_type<'a>(node: N<'a>, ctx: &mut Ctx<'a>) {
    if ctx.known.places.lifted.iter().any(|n| n.id == node.id) {
        return;
    }
    let outside = std::mem::take(&mut ctx.emitted);
    let prefix = std::mem::take(&mut ctx.prefix);
    let constants = ctx.constants.clone();
    let constants = std::mem::replace(&mut ctx.constants_here, constants);
    // One that a version of a template has too is known by its path already.
    if !node.name().is_empty() && ctx.known.places.class(node.id).is_none() {
        ctx.types_here.insert(node.name().to_owned());
        ctx.calls_here.remove(node.name());
        // Another name for a type is that type wherever it is said, so that both compare as one.
        if node.kind.starts_with("Type") && !node.plain_type().contains(" at ") && node.plain_type() != node.name() {
            let is = types::map_cpp_type(node.plain_type(), ctx);
            if !is.contains("lambda") && is != "_" {
                ctx.calls_here.insert(node.name().to_owned(), is);
            }
        }
        inside_local(node, "", "", ctx);
    }
    match node.kind {
        "EnumDecl" => draft_enum(node, ctx),
        "TypedefDecl" | "TypeAliasDecl" => draft_type_alias(node, ctx),
        _ if !node.complete => {}
        _ => class::draft_placed(node, ctx),
    }
    ctx.emitted = outside;
    ctx.prefix = prefix;
    ctx.constants_here = constants;
}

/// Every C++ enum can hold any number of its type, so it is that number in Rust too.
pub(crate) fn draft_enum<'a>(node: N<'a>, ctx: &mut Ctx<'a>) {
    let name = places::member(&ctx.prefix, node.name());
    let given = node.part("fixedUnderlyingType").first().map(|t| types::map_cpp_type(t.plain_type(), ctx));
    let ty = given.unwrap_or_else(|| "i32".into());
    let shown = if node.name().is_empty() { ty.clone() } else { name.clone() };
    if !node.name().is_empty() {
        if !ctx.emitted.insert(format!("enum:{}{name}", ctx.scope)) {
            return;
        }
        ctx.push(format!("pub type {name} = {ty};"));
    }
    let mut next_val: i128 = 0;
    for c in node.inner().iter().filter(|k| k.kind == "EnumConstantDecl") {
        let val = expr::enum_const_val(c).unwrap_or(next_val);
        next_val = val + 1;
        // `-1` in an unsigned type and `0xFFFFFFFF` in a signed one mean their bits.
        let fits = match ty.as_str() {
            "u8" => val as u8 as i128, "i8" => val as i8 as i128, "u16" => val as u16 as i128, "i16" => val as i16 as i128,
            "u32" => val as u32 as i128, "i32" => val as i32 as i128, "u64" => val as u64 as i128, "i64" => val as i64 as i128,
            "bool" => { ctx.push(format!("pub const {}: {shown} = {};", places::constant(&ctx.prefix, node, c), val != 0)); continue }
            _ => val,
        };
        ctx.push(format!("pub const {}: {shown} = {fits};", places::constant(&ctx.prefix, node, c)));
    }
    ctx.push("");
    if let Some(what) = std::iter::once(&node).chain(node.inner()).find(|n| !n.name().is_empty()) {
        ctx.drafted.push(what.name().to_owned());
    }
}

fn draft_type_alias<'a>(node: N<'a>, ctx: &mut Ctx<'a>) {
    let raw = node.name();
    if raw.is_empty() {
        return;
    }
    let name = places::member(&ctx.prefix, raw);
    let full = format!("{}{raw}", ctx.scope);
    let own = ctx.known.places.type_(&full, "").cloned();
    // `typedef struct {...} Name;`: Clang calls the struct itself `Name`.
    let unnamed = crate::ast::walk(node).flat_map(|t| t.part("ownedTagDecl").iter().chain(t.part("decl"))).find(|d| d.name().is_empty() && !d.id.is_empty())
        .and_then(|d| ctx.known.places.class(d.id)).map(|c| c.path.clone());
    // `typedef enum { … } Name;` in C, where the enum has no name either.
    let number = crate::ast::walk(node).flat_map(|t| t.part("ownedTagDecl").iter().chain(t.part("decl"))).find(|d| d.kind == "EnumDecl" && d.name().is_empty())
        .map(|_| own.as_ref().and_then(|path| ctx.known.places.enum_numbers.get(path)).map_or_else(|| "i32".to_owned(), |of| types::map_cpp_type(of, ctx)));
    let unnamed = unnamed.or(number);
    let rust_ty = types::map_cpp_type(node.plain_type(), ctx);
    let rust_ty = if own.as_ref() == Some(&rust_ty) || rust_ty == name {
        match unnamed { Some(path) if path != rust_ty => path, _ => return }
    } else {
        rust_ty
    };
    if !ctx.types_here.contains(raw) && ctx.known.places.records_as(&full, &name) {
        return; // `typedef struct Name Name;`
    }
    if ctx.emitted.insert(format!("type:{}{name}", ctx.scope)) {
        ctx.push(format!("pub type {name} = {rust_ty};"));
        ctx.drafted.push(raw.to_owned());
    }
}

fn draft_global_var<'a>(node: N<'a>, ctx: &mut Ctx<'a>) {
    // A static member that gets its value outside of its class has the class before its name.
    let path = ctx.known.places.value(node.id).cloned().unwrap_or_default();
    let placed = (!node.parent.is_empty() && !path.is_empty()).then(|| places::bare_name(&path).to_owned());
    let name = placed.unwrap_or_else(|| places::member(&ctx.prefix, node.name()));
    // A member of a version of a template that nothing in this file uses: Clang did not work out its
    // value. A file that does use it writes it.
    if (node.constexpr || (ctx.versions && node.inline)) && node.inner().iter().all(|k| k.kind.ends_with("Comment") || k.kind.ends_with("Attr")) {
        return;
    }
    if !ctx.emitted.insert(format!("var:{}{name}", ctx.scope)) {
        return;
    }
    let mut ty = types::map_held(node.plain_type(), ctx);
    // Other files only know it as `T name[]`, a list of a length that is not said.
    let list = Some(&ty).filter(|_| path.ends_with(".at())") && ctx.known.places.unlimited.contains(node.id))
        .and_then(|t| Some(format!("Vec<{}>", t.strip_prefix('[')?.rsplit_once(';')?.0)));
    let room = (path.ends_with(".at())") && list.is_none()).then(|| format!("{name}.room()"));
    let value = global_value(node, &ty, room, ctx).map(|v| if list.is_some() { format!("({v}).to_vec()") } else { v });
    ty = list.unwrap_or(ty);
    match value {
        Ok(val) => {
            ctx.drafted.push(node.name().to_owned());
            if path.ends_with(".at())") {
                ctx.push(format!("pub static {name}: {0}<{ty}> = {0}::new(|| {val});", ctx.global()));
            } else {
                ctx.push(format!("pub static {name}: {ty} = {val};"));
            }
        }
        Err(reason) => {
            if path.ends_with(".at())") {
                ctx.push(format!("pub static {name}: {0}<{ty}> = {0}::new(|| {1});", ctx.global(), unwritten(&reason)));
            }
            ctx.deferred.push((node.name().to_owned(), reason));
        }
    }
}

/// What stands where a part could not be written: its name stays, and it says so when something uses it.
pub(crate) fn unwritten(reason: &str) -> String {
    format!("unimplemented!(\"{{}}\", {:?})", format!("not translated yet: {reason}"))
}

/// The first value of a variable that outlives its function, as something that can stand in a `static`.
pub(crate) fn global_value<'a>(node: N<'a>, ty: &str, room: Option<String>, ctx: &mut Ctx<'a>) -> Result<String, String> {
    let Some(init) = node.inner().iter().find(|k| !k.kind.ends_with("Comment") && !k.kind.ends_with("Attr")) else {
        return Ok(types::default_value_for(ty));
    };
    let value = match room { Some(at) => class::value_at(init, node.plain_type(), at, ctx)?, None => expr::draft_value(init, ctx)? };
    let value = if types::held(node.plain_type()).is_some() { expr::address(&value, node.plain_type()) } else { value };
    Ok(if expr::is_unsafe(*init, ctx) { format!("unsafe {{ {value} }}") } else { value })
}

/// What a function gives back. Where C++ only writes `decltype(…)`, its first `return` says it.
pub(crate) fn given_back<'a>(said: &'a str, node: N<'a>) -> std::borrow::Cow<'a, str> {
    fn first<'a>(n: N<'a>) -> Option<N<'a>> {
        n.inner().iter().filter(|k| !matches!(k.kind, "LambdaExpr" | "CXXRecordDecl")).find_map(|k| if k.kind == "ReturnStmt" { k.inner().first().copied() } else { first(k) })
    }
    // `typename list_type::const_iterator`, which only means something inside of its class.
    let place = ["::iterator", "::const_iterator"].iter().any(|e| said.trim_end().ends_with(e)) && !said.contains("std::");
    if !said.starts_with("decltype(") && said != "auto" && !place && !types::inner_name(said) {
        return said.into();
    }
    first(node).map_or(said.into(), |e| if e.category == "lvalue" { format!("{} &", e.plain_type()).into() } else { e.plain_type().into() })
}

pub(crate) fn draft_free_fn<'a>(node: N<'a>, override_name: Option<&str>, ctx: &mut Ctx<'a>) {
    let raw_name = override_name.unwrap_or_else(|| node.name());
    let placed = ctx.known.places.value(node.id).and_then(|p| p.rsplit("::").next().map(str::to_owned));
    let name = placed.unwrap_or_else(|| known::function_name(raw_name));
    let body = match node.inner().iter().find(|k| k.kind == "CompoundStmt") {
        Some(b) => *b,
        None => return,
    };
    let ret_raw = crate::compare_cpp::split_fn_signature(node.plain_type())
        .map(|(r, _)| r)
        .unwrap_or("void");
    let ret_ty = types::map_held(&given_back(ret_raw, node), ctx);
    let is_void = ret_ty == "()";

    let saved = ctx.enter_fn_scope(None, false);
    let mut params = Vec::new();
    let given: Vec<N<'a>> = node.inner().iter().filter(|k| k.kind == "ParmVarDecl").copied().collect();
    for (idx, p) in given.iter().enumerate() {
        let pname = ctx.param(idx, p, &given[..idx]);
        let pty = types::map_held(p.plain_type(), ctx);
        // A lambda's Clang type is a source location. Infer the callable
        // signature from its instantiated operator invocation instead.
        let pty = if p.plain_type().starts_with("(lambda at ") && !pty.contains(types::FUNCTION) {
            let call = crate::ast::walk(body).find(|n| n.kind == "CXXOperatorCallExpr"
                && n.inner().get(1).is_some_and(|receiver| receiver.plain_type().contains(p.plain_type())));
            if let Some(call) = call {
                // `const auto& x` takes the place, which only the called version says.
                let says = expr::bare(call.inner()[0]).refers().and_then(|r| crate::compare_cpp::split_fn_signature(r.plain_type())).map_or(vec![], |s| s.1);
                let args = call.inner()[2..].iter().enumerate().map(|(i, a)| match says.get(i) {
                    Some(p) if types::held(p).is_some() => types::map_held(p, ctx),
                    _ => types::map_cpp_type(a.plain_type(), ctx),
                }).collect::<Vec<_>>().join(", ");
                let mark = if matches!(call.category, "lvalue" | "xvalue") { "&" } else { "" };
                format!("impl Fn({args}) -> {}", types::map_held(&format!("{}{mark}", call.plain_type()), ctx))
            } else {
                ctx.deferred.push((raw_name.to_owned(), "cannot infer lambda parameter signature".into()));
                ctx.leave_fn_scope(saved);
                return;
            }
        } else { pty };
        if !types::is_const_qualified(p.plain_type()) {
            ctx.mut_locals.insert(pname.clone());
        }
        params.push(format!("{}{pname}: {pty}", expr::param_mut(p, Some(body))));
    }

    let sig = if is_void {
        format!("pub fn {name}({}) {{", params.join(", "))
    } else {
        format!("pub fn {name}({}) -> {ret_ty} {{", params.join(", "))
    };

    let mut body_ctx = ctx.child();
    body_ctx.body = true;
    body_ctx.indent = ctx.indent + 1;
    body_ctx.mut_locals = ctx.mut_locals.clone();
    body_ctx.bases = ctx.bases.clone();
    body_ctx.template_names = ctx.template_names.clone();

    body_ctx.gives = types::held(ret_raw).map(|_| ret_raw.to_owned());

    match stmt::draft_body(body, !is_void && name != "main", &mut body_ctx) {
        Ok(()) => {
            ctx.push(sig);
            // C++ lets `main` end without saying what it gives: 0.
            if name == "main" && !is_void && body.inner().last().is_none_or(|l| l.kind != "ReturnStmt") {
                body_ctx.push("return 0;");
            }
            let lines = known::guarded(body, ctx.indent + 1, body_ctx.out, ctx);
            ctx.out.extend(lines);
            ctx.push("}");
            ctx.push("");
            ctx.drafted.push(raw_name.to_owned());
        }
        Err(reason) => {
            ctx.push(sig);
            ctx.push(format!("    {}", unwritten(&reason)));
            ctx.push("}");
            ctx.push("");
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
        assert!(rs.contains("!(a.op_eq((&raw const b)))") && rs.contains("repr(align(16))") && rs.contains("scratch.0"), "{rs}");
        assert!(rs.contains("trace((b\"choose\\0\".as_ptr() as *const i8));") && rs.contains("return 7;"), "{rs}");
        assert!(rs.contains("1 | 3 =>"), "{rs}");
        assert!(rs.contains("with_default(n, 17)"), "{rs}");
        assert!(rs.contains("return 0;") && rs.contains("n + n"), "{rs}");
        assert!(rs.contains("values.at()).to_vec()") && rs.contains("vec![Default::default(); (n) as usize]"), "{rs}");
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
        assert!(rs.contains("pub type Mode = i32;") && rs.contains("pub const Mode_Stop: Mode = 2;"), "missing enum class Mode:\n{rs}");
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
        assert!(rs.contains("catch_unwind") && rs.contains("CppThrown"), "missing throw/try:\n{rs}");
    }
}
