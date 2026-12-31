//! Where each name of a C++ program stands in the Rust one. All drafts of a project are one
//! crate, so a use names the file that defines what it uses: `crate::cpp::<file>::<namespace>::<name>`.
//! Rust has no types inside types, so `Outer::Inner` is `Outer_Inner` next to `Outer`.
use super::{known, templates, types};
use crate::ast::N;
use crate::types::ident;
use std::collections::{HashMap, HashSet};

/// The module of a file. None for a file that is not drafted. Without a project everything
/// stands in one file, at the root of its crate.
pub type Home = std::rc::Rc<dyn Fn(&str) -> Option<String>>;

pub struct Method<'a> {
    pub name: String,
    pub node: N<'a>,
    pub class: &'a str,
}

pub struct Class<'a> {
    pub node: N<'a>,
    /// `A::Outer::Inner`, as C++ says it.
    pub full: String,
    pub path: String,
}

#[derive(Default)]
pub struct Places<'a> {
    /// Declarations that an expression can name.
    values: HashMap<&'a str, String>,
    /// `A::Outer::Inner` -> path
    types: HashMap<String, String>,
    /// Constants whose value Rust knows while it compiles: `A::Outer::Size` -> path.
    constants: HashMap<String, String>,
    /// Last part of a type's name -> its full names.
    ends: HashMap<String, Vec<String>>,
    /// `A::Box` -> the arguments and the full name of each version of it.
    versions: HashMap<String, Vec<(Vec<String>, String)>>,
    pub methods: HashMap<&'a str, Method<'a>>,
    pub classes: HashMap<&'a str, Class<'a>>,
    /// `A::Outer::Inner` -> its class
    by_full: HashMap<String, &'a str>,
    looking: std::cell::RefCell<HashSet<String>>,
    /// The types that the version is made for that is being drafted: Clang says them with less around them.
    pub made_for: std::cell::RefCell<Vec<String>>,
    /// Another declaration of a class -> the one that defines it.
    whole: HashMap<&'a str, &'a str>,
    /// The namespaces around what a namespace holds, and the same as `A::B::`.
    pub namespaces: HashMap<&'a str, (Vec<&'a str>, String)>,
    /// Names of all types that the project itself declares, alone and with what is around each.
    pub declared: HashSet<String>,
    /// Another name of a type, with what is around it -> the type.
    meant: HashMap<String, &'a str>,
    /// The name of a type as the program says it -> the type itself. Empty when it has two meanings.
    sugar: HashMap<&'a str, &'a str>,
    /// The same by the last names alone; an empty one is not clear.
    sugar_ends: HashMap<String, &'a str>,
    /// `using F = void(int&);`: its name, and what it takes and gives. Empty when that is not certain.
    pub calls: HashMap<&'a str, &'a str>,
    /// The type that a version of `std::holds_alternative` asks for.
    pub asked: HashMap<&'a str, &'a str>,
    /// A constant of an enum -> its number, as the arguments of a version have it.
    said: HashMap<String, String>,
    /// A template of the project's -> where its versions stand.
    makes: HashMap<String, String>,
    /// What the parameters of a template are when nothing is said, from the first that has a value.
    pub defaults: HashMap<String, Vec<Option<String>>>,
    /// `around::name` of an enum in a library -> the type of its numbers.
    pub foreign_enums: HashMap<String, &'a str>,
    /// `around::name` of a class that a library defines, which the project may announce too.
    pub foreign: HashSet<String>,
    /// Constants of libraries whose value is written out.
    pub sure: HashMap<&'a str, &'a str>,
    /// Tables that were first said without a length.
    pub unlimited: HashSet<&'a str>,
    /// Constants of files that get no draft, where their value is written out.
    pub outside: HashMap<&'a str, N<'a>>,
    /// An enum that `fmt::formatter<E>` of the project prints as a number -> the type of that number.
    pub printed: HashMap<&'a str, &'a str>,
    /// An enum without a name that says the type of its numbers.
    pub unnamed_enums: HashMap<String, &'a str>,
    /// The Rust name of an enum of the project -> the type of its numbers.
    pub enum_numbers: HashMap<String, &'a str>,
    /// `template <typename T> using Handle = std::shared_ptr<T>;`: its names for types, and what it is. None when two differ.
    pub alias_templates: HashMap<&'a str, Option<(Vec<&'a str>, &'a str)>>,
    /// What `sugar` worked out of those.
    pub worked_out: std::cell::RefCell<HashMap<String, Option<&'static str>>>,
    /// `using Attributes = Regs::OutputAttributes;` in a function. Empty when two of them differ.
    pub local_alias: HashMap<&'a str, &'a str>,
    /// The numbers of all enums.
    pub numbers_of: HashMap<&'a str, i128>,
    /// Methods, variables and constants of the project's files, also those that no draft has.
    pub own: HashSet<&'a str>,
    /// Variables of functions that keep their value.
    pub lasting: HashSet<&'a str>,
    /// `(lambda at file:3:7)` -> what it takes and gives. None when versions of one template differ in it.
    /// What a lambda gives back when its own type only has a name from inside of the library for it.
    pub lambda_gives: HashMap<&'a str, &'a str>,
    pub lambdas: HashMap<&'a str, Option<&'a str>>,
    /// Paths of classes that are only announced here.
    pub announced: HashSet<String>,
    /// Functions with the plain name that C uses.
    pub plain: HashSet<&'a str>,
    /// True when files are modules of one crate, so that libraries have a module too.
    pub project: bool,
    /// Patterns that no program contains: templates as they are written, before a version is made.
    pub patterns: HashSet<&'a str>,
    /// Named types of functions that a template is made for. They stand outside of their function here.
    pub lifted: Vec<N<'a>>,
    /// The call of `std::ranges::any_of`, which is an object, when Clang only says `operator()` -> its name.
    pub ranges: HashMap<&'a str, String>,
    /// See `archive::constructs`.
    pub constructs: Vec<(&'a str, String, &'a str)>,
    /// Other names of types, in their order, with where each stands.
    pub aliases: Vec<(String, N<'a>, String)>,
    /// Path of such a name -> the plain number that it is.
    pub numbers: std::cell::RefCell<HashMap<String, String>>,
}

/// What another file defines and this one only declares: `names.rs` gathers all files.
const ELSEWHERE: &str = "crate::cpp::names";

#[derive(Clone)]
struct At<'a> {
    /// Namespaces.
    inside: Vec<&'a str>,
    /// `Outer_` for what stands in a class, and the class as C++ calls it.
    prefix: String,
    scope: String,
    class: &'a str,
    /// In a version of a template.
    version: bool,
}

struct Reader<'a, 'h> {
    places: Places<'a>,
    home: Option<&'h Home>,
    nodes: HashMap<&'a str, N<'a>>,
    /// Classes that were only announced, with the path that they have when nobody defines them here.
    announced: Vec<(N<'a>, At<'a>)>,
    functions: Vec<(N<'a>, At<'a>)>,
    variables: Vec<(N<'a>, At<'a>)>,
    before: &'h HashMap<&'a str, &'a str>,
}

/// A namespace of C++ as a module. One called `std` would hide Rust's own.
pub fn space(name: &str) -> String {
    if name == "std" { "std_".into() } else { ident(name) }
}

fn joined(base: &str, inside: &[&str], name: &str) -> String {
    let mut out = base.to_owned();
    for part in inside.iter().map(|p| space(p)).chain([name.to_owned()]) {
        out.push_str("::");
        out.push_str(&part);
    }
    out
}

fn normal(arg: &str) -> String {
    let arg = match arg.trim() { "true" => "1", "false" => "0", a => a };
    types::mangle_template_type(arg)
}

/// Collects `around::name` and `name` of all types in the project's files.
fn declared<'a>(node: N<'a>, around: &'a str, home: &Home, out: &mut Places<'a>) {
    let mut numbers = None;
    for n in node.inner().iter().filter(|n| n.kind.ends_with("Decl") && n.kind != "FunctionDecl") {
        let known = n.kind.contains("Record") || n.kind.contains("Class") || n.kind.starts_with("Enum") || n.kind.starts_with("Type");
        let own = home(n.loc.file).is_some();
        let full = || format!("{around}::{}", n.name());
        if n.kind == "EnumDecl" && !own {
            numbers = Some(n.part("fixedUnderlyingType").first().map_or("int", |t| t.plain_type()));
            out.foreign_enums.insert(full(), numbers.unwrap_or("int"));
        } else if let Some(of) = numbers.take().filter(|_| n.kind == "TypedefDecl") && (n.plain_type() == n.name() || n.plain_type().contains("(unnamed enum at") || n.plain_type().starts_with("enum ")) {
            out.foreign_enums.insert(full(), of); // `typedef enum { … } Name;`
        }
        if known && n.complete && !own {
            out.foreign.insert(if n.name().is_empty() { known::unnamed_record(n) } else { full() });
        }
        if !own && n.kind == "CXXRecordDecl" && let Some(name) = n.name().strip_prefix('_').and_then(|t| t.strip_suffix("_fn")) {
            for call in crate::ast::walk(*n).filter(|c| c.kind == "CXXMethodDecl" && c.name() == "operator()") {
                out.ranges.insert(call.id, name.to_lowercase());
            }
        }
        if known && !n.name().is_empty() && own && out.declared.insert(full()) {
            out.declared.insert(n.name().to_owned());
        }
        declared(*n, if n.name().is_empty() || n.kind == "NamespaceDecl" && n.name().starts_with("__") { around } else { n.name() }, home, out);
    }
}

fn defines(n: N<'_>) -> bool {
    n.inner().iter().any(|k| k.kind == "CompoundStmt")
}

/// `0x10ULL` -> `0x10`
fn whole_number(raw: &str) -> Option<String> {
    let n = raw.trim().trim_end_matches(['u', 'U', 'l', 'L']);
    let digits = n.strip_prefix("0x").or_else(|| n.strip_prefix("0X"));
    let good = digits.map_or_else(|| n.bytes().all(|b| b.is_ascii_digit()), |d| d.bytes().all(|b| b.is_ascii_hexdigit()) && !d.is_empty());
    (good && n.starts_with(|c: char| c.is_ascii_digit())).then(|| n.replace("0X", "0x"))
}

/// A number, or a table of them.
fn number(ty: &str) -> bool {
    let ty = types::strip_cv(ty.split('[').next().unwrap_or(ty));
    !ty.is_empty() && ty.split_whitespace().all(|w| matches!(w, "bool" | "char" | "short" | "int" | "long" | "float" | "double" | "signed" | "unsigned" | "char8_t" | "char16_t" | "char32_t" | "wchar_t"))
}

/// `bool_<true>::value` and `integral_constant<bool, false>::value`, from the name that the linker knows it by.
fn yes_or_no(mangled: &str) -> Option<&'static str> {
    let all = ["?value@?$bool_@$00@", "bool_ILb1EE5value", "?value@?$integral_constant@_N$00@", "integral_constantIbLb1EE5value",
        "?value@?$bool_@$0A@@", "bool_ILb0EE5value", "?value@?$integral_constant@_N$0A@@", "integral_constantIbLb0EE5value"];
    all.iter().position(|m| mangled.contains(m)).map(|i| if i < 4 { "true" } else { "false" })
}

/// Constants that Rust can calculate before the program runs. All that use a variable have to come
/// to the same answer, so what only some files see does not count.
fn constants<'a>(variables: &[(N<'a>, At<'a>)]) -> HashSet<&'a str> {
    let mut fixed: HashSet<&'a str> = HashSet::new();
    for (n, _) in variables {
        let ty = n.plain_type();
        let set = n.previous.is_empty() && n.storage != "extern" && n.init && (n.constexpr || n.is_const || ty.starts_with("const ")) && number(ty);
        let simple = |k: N<'a>| match k.kind {
            "DeclRefExpr" => k.refers().is_some_and(|r| r.kind != "VarDecl" || fixed.contains(r.id)),
            kind => !kind.ends_with("CallExpr") && !matches!(kind, "CXXConstructExpr" | "LambdaExpr" | "MemberExpr"),
        };
        if set && crate::ast::walk(*n).all(simple) {
            fixed.insert(n.id);
        }
    }
    fixed
}

/// The object that C++ makes when the program starts: `(*path.at())`. The name alone without that.
pub fn bare_name(path: &str) -> &str {
    let path = path.strip_prefix("(*").and_then(|p| p.strip_suffix(".at())")).unwrap_or(path);
    path.rsplit("::").next().unwrap_or(path)
}

/// True for a variable that has its storage here.
fn stands(n: N<'_>) -> bool {
    n.storage != "extern" || n.init
}

/// `a::Box<b::C>` -> `Box<C>`
fn last_names(said: &str) -> String {
    let (mut out, mut word) = (String::new(), String::new());
    let mut rest = said.chars().peekable();
    while let Some(c) = rest.next() {
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
        } else if c == ':' && rest.next_if_eq(&':').is_some() {
            word.clear();
        } else {
            out.push_str(&std::mem::take(&mut word));
            if !c.is_whitespace() {
                out.push(c);
            }
        }
    }
    out + &word
}

/// `struct formatter<E> : formatter<unsigned char>`, whose `format` only passes the value on.
fn printed<'a>(class: N<'a>) -> Option<(&'a str, &'a str)> {
    let of = class.inner().iter().find(|k| k.kind == "TemplateArgument")?.plain_type();
    let [base] = class.bases() else { return None };
    let number_is = base.plain_type().rsplit_once("formatter<")?.1.split([',', '>']).next()?.trim();
    let format = crate::ast::walk(class).filter(|n| matches!(n.kind, "CXXMethodDecl" | "FunctionTemplateDecl") && n.name() == "format").collect::<Vec<_>>();
    let one = |n: &N<'a>| crate::ast::walk(*n).filter(|b| b.kind == "CompoundStmt").all(|b| matches!(b.inner(), [only] if only.kind == "ReturnStmt"));
    (!of.is_empty() && !number(of) && !matches!(of, "bool" | "char") && number(number_is) && format.iter().all(one)).then_some((of, number_is))
}

const WINDOWS: [(&str, &str); 22] = [
    ("CHAR", "char"), ("WCHAR", "wchar_t"),
    ("LPCWSTR", "const wchar_t *"), ("PCWSTR", "const wchar_t *"), ("LPWSTR", "wchar_t *"), ("PWSTR", "wchar_t *"),
    ("LPCSTR", "const char *"), ("PCSTR", "const char *"), ("LPSTR", "char *"), ("PSTR", "char *"), ("PCHAR", "char *"),
    ("LPCWCH", "const wchar_t *"), ("PCWCH", "const wchar_t *"), ("LPCCH", "const char *"), ("PCCH", "const char *"), ("LPBOOL", "int *"), ("LPDWORD", "unsigned int *"),
    ("SOCKADDR", "sockaddr"), ("SOCKADDR_IN", "sockaddr_in"), ("ADDRINFOA", "addrinfo"), ("PADDRINFOA", "addrinfo *"), ("SOCKET", "unsigned long long"),
];

impl<'a> Places<'a> {
    pub fn read(root: N<'a>, home: Option<&Home>, before: &HashMap<&'a str, &'a str>, template_names: &HashMap<&'a str, String>) -> Self {
        let mut r = Reader {
            places: Places::default(), home, nodes: HashMap::new(), announced: Vec::new(), functions: Vec::new(), variables: Vec::new(), before,
        };
        for n in crate::ast::walk(root).filter(|n| n.kind == "LambdaExpr") {
            let call = n.inner().first().and_then(|r| r.inner().iter().find(|k| k.kind == "CXXMethodDecl" && k.name() == "operator()"));
            let says = call.map(|c| c.plain_type()).filter(|t| !t.contains("auto:"));
            // In a template that is not made yet, Clang does not know what it gives.
            if says.is_some_and(|t| t.starts_with("auto (") && !t.contains(" -> ") || t.ends_with("-> auto") || t.contains("dependent type")) {
                continue;
            }
            if let Some(back) = crate::ast::walk(n).find(|k| k.kind == "ReturnStmt").and_then(|k| k.inner().first()) {
                r.places.lambda_gives.insert(n.plain_type(), back.plain_type());
            }
            let known = r.places.lambdas.entry(n.plain_type()).or_insert(says);
            if *known != says {
                *known = None;
            }
        }
        if home.is_some() {
            for n in crate::ast::walk(root) {
                if matches!(n.kind, "TypeAliasDecl" | "TypedefDecl") && types::function_type(&n.plain_type().replacen("(*)", " ", 1)) {
                    let known = r.places.calls.entry(n.name()).or_insert(n.plain_type());
                    if *known != n.plain_type() {
                        *known = "";
                    }
                }
                if n.kind == "FunctionDecl" && n.name() == "holds_alternative" && let Some(of) = n.inner().iter().find(|a| a.kind == "TemplateArgument") {
                    r.places.asked.insert(n.id, of.plain_type());
                }
                if n.kind == "ClassTemplateSpecializationDecl" && n.name() == "formatter" && let Some((of, number)) = printed(n) {
                    r.places.printed.insert(of, number);
                }
                let Some(is) = n.desugared else { continue };
                let said = n.qual.trim_start_matches("const ");
                // `LPCSTR` is `const char *`: there the word is part of it.
                let is = if is.ends_with('*') && !n.qual.starts_with("const ") { is } else { is.trim_start_matches("const ") };
                // `const F` is `void (T::*const)()`, with the word in the middle.
                if said != is && (!said.contains(['*', '&', '(', '[']) || said.contains("decltype(") && said.ends_with(['>', ')'])) && (said == n.qual || !is.contains('(')) {
                    let known = r.places.sugar.entry(said).or_insert(is);
                    if *known != is {
                        *known = "";
                    }
                    if said.ends_with('>') {
                        let known = r.places.sugar_ends.entry(last_names(said)).or_insert(is);
                        // Both can be the same type, with more or less of the names around it.
                        let (a, b) = (last_names(known), last_names(is));
                        // `Handle<BanList>` and `Handle<pair<…>>`: what is in it can go by its other name.
                        let inside = || a.matches('<').count() > 1 && b.matches('<').count() > 1 && a.split('<').zip(b.split('<')).take(2).all(|(a, b)| a == b);
                        if a != b && !inside() {
                            *known = "";
                        } else if known.len() < is.len() {
                            *known = is;
                        }
                    }
                }
            }
        }
        // Another name that a C library gives a type: `typedef struct A_s A;`, `typedef const char *LPCSTR;`.
        if let Some(home) = home {
            let outer = root.inner().iter().flat_map(|n| if n.kind == "LinkageSpecDecl" { n.inner().iter() } else { std::slice::from_ref(n).iter() });
            for n in outer.filter(|n| n.kind == "TypedefDecl" && !n.is_implicit && !n.plain_type().contains(['(', '[', '<']) && home(n.loc.file).is_none()) {
                if !types::has_word(n.plain_type(), n.name()) {
                    r.places.sugar.entry(n.name()).or_insert(n.plain_type());
                }
            }
            // `typedef unsigned char byte;` in a namespace of a library.
            let mut spaces: Vec<N<'a>> = root.inner().iter().filter(|n| n.kind == "NamespaceDecl" && n.name() != "std").copied().collect();
            while let Some(space) = spaces.pop() {
                spaces.extend(space.inner().iter().filter(|n| n.kind == "NamespaceDecl"));
                for n in space.inner().iter().filter(|n| matches!(n.kind, "TypedefDecl" | "TypeAliasDecl") && number(n.plain_type()) && home(n.loc.file).is_none()) {
                    // `std::byte` always has its namespace with it, so it is not the one that is meant.
                    let known = r.places.sugar.entry(n.name()).or_insert(n.plain_type());
                    if known.is_empty() {
                        *known = n.plain_type();
                    }
                }
            }
        }
        for n in crate::ast::walk(root).filter(|n| n.kind == "TypeAliasTemplateDecl" && home.is_some_and(|h| h(n.loc.file).is_some())) {
            let names: Vec<&str> = n.inner().iter().filter(|k| k.kind == "TemplateTypeParmDecl").map(|k| k.name()).collect();
            let Some(is) = n.inner().iter().find(|k| k.kind == "TypeAliasDecl").map(|k| k.plain_type()) else { continue };
            let whole = (names.len() + 1 == n.inner().iter().filter(|k| k.kind.ends_with("Decl")).count()).then_some((names, is));
            r.places.alias_templates.entry(n.name()).and_modify(|old| if *old != whole { *old = None }).or_insert(whole);
        }
        for k in crate::ast::walk(root).filter(|n| n.kind == "DeclStmt").flat_map(|n| n.inner()).filter(|k| matches!(k.kind, "TypeAliasDecl" | "TypedefDecl")) {
            let is = k.plain_type();
            r.places.local_alias.entry(k.name()).and_modify(|old| if *old != is { *old = "" }).or_insert(is);
        }
        let mut values: HashMap<&str, &str> = HashMap::new();
        let mut same: Vec<(&str, &str)> = Vec::new();
        for n in crate::ast::walk(root).filter(|n| !n.id.is_empty() && n.kind.ends_with("Decl")) {
            r.nodes.entry(n.id).or_insert(n);
            if matches!(n.kind, "CXXMethodDecl" | "CXXConversionDecl" | "CXXDestructorDecl" | "VarDecl" | "EnumConstantDecl")
                && home.is_none_or(|h| h(n.loc.file).is_some()) {
                r.places.own.insert(n.id);
            }
            let bytes = || n.plain_type().trim_start_matches("const ").strip_prefix("unsigned char[").is_some_and(|l| l.len() > 3);
            if n.kind == "VarDecl" && n.init && (n.constexpr || types::is_fixed(n.plain_type()) || bytes()) && home.is_some_and(|h| h(n.loc.file).is_none()) {
                r.places.outside.insert(n.id, n);
            }
            if n.kind == "EnumDecl" && n.name().is_empty() {
                r.places.unnamed_enums.insert(known::unnamed_record(n), n.part("fixedUnderlyingType").first().map_or("int", |of| of.plain_type()));
            }
            if n.kind == "EnumDecl" {
                let mut next = 0;
                for c in n.inner().iter().filter(|c| c.kind == "EnumConstantDecl") {
                    let v = super::expr::enum_const_val(c).unwrap_or(next);
                    r.places.numbers_of.insert(c.id, v);
                    next = v + 1;
                }
            }
            // `is_same<A, B>::value`: the version of the template has it written out.
            if matches!(n.kind, "VarDecl" | "VarTemplateSpecializationDecl") && n.constexpr {
                let mut at = n.inner().iter().rev().find(|k| k.kind.ends_with("Expr") || k.kind.ends_with("Literal")).copied();
                while let Some(e) = at && matches!(e.kind, "SubstNonTypeTemplateParmExpr" | "ConstantExpr" | "ParenExpr" | "ImplicitCastExpr") {
                    at = e.inner().last().copied();
                }
                if let Some(v) = at.and_then(|e| match e.kind { "CXXBoolLiteralExpr" => Some(e.value.unwrap_or("false")), "IntegerLiteral" => e.value, _ => None }) {
                    // `yes_v = yes<T>::value` comes after this one.
                    r.places.sure.insert(n.id, v);
                } else if let Some(of) = at.filter(|e| e.kind == "DeclRefExpr").and_then(|e| e.refers()) {
                    same.push((n.id, of.id));
                } else if n.name() == "is_same_v" && let [a, b, ..] = n.inner() && a.kind == "TemplateArgument" && b.kind == "TemplateArgument" {
                    r.places.sure.insert(n.id, if a.plain_type() == b.plain_type() { "true" } else { "false" });
                }
            }
            // `mpl::int_<2>::value`, `std::integral_constant<int, 2>::value`
            if n.kind == "ClassTemplateSpecializationDecl" && matches!(n.name(), "int_" | "long_" | "size_t" | "bool_" | "integral_c" | "integral_constant")
                && let Some(v) = n.inner().iter().filter(|a| a.kind == "TemplateArgument").last().and_then(|a| a.value) {
                values.insert(n.id, v);
                for k in n.inner().iter().filter(|k| k.kind == "VarDecl" && k.name() == "value") {
                    r.places.sure.insert(k.id, v);
                }
            }
            // Clang puts its definition next to the class, which can stand there without its parts.
            if n.kind == "VarDecl" && n.name() == "value" && let Some(v) = values.get(n.parent).copied().or_else(|| yes_or_no(n.mangled)) {
                r.places.sure.insert(n.id, v);
            }
            if n.kind == "VarDecl" && r.nodes.get(n.previous).is_some_and(|p| p.plain_type().ends_with("[]")) {
                r.places.unlimited.insert(n.id);
            }
            if n.kind == "VarDecl" && n.storage == "static" {
                r.places.lasting.insert(n.id);
            }
            let pattern = match n.kind {
                "ClassTemplateDecl" => n.inner().iter().filter(|k| k.kind == "CXXRecordDecl").copied().collect(),
                "ClassTemplatePartialSpecializationDecl" => vec![n],
                _ => vec![],
            };
            for k in pattern.into_iter().flat_map(crate::ast::walk).filter(|k| k.kind.contains("Record") || k.kind.contains("Specialization")) {
                r.places.patterns.insert(k.id);
            }
        }
        for _ in 0..3 {
            for (id, of) in &same {
                if let Some(v) = r.places.sure.get(of).copied() {
                    r.places.sure.insert(id, v);
                }
            }
        }
        r.places.namespaces.insert(root.id, (vec![], String::new()));
        r.scope(root, &At { inside: vec![], prefix: String::new(), scope: String::new(), class: "", version: false }, template_names);
        r.lift(root);
        if let Some(home) = home {
            declared(root, "", home, &mut r.places);
        }
        r.finish(template_names);
        if let Some(home) = home {
            r.places.constructs = super::archive::constructs(root, &|file| home(file).is_some());
            let Places { declared, foreign, .. } = &mut r.places;
            // Alone the name still counts, as long as the project has another of that name.
            declared.retain(|full| !foreign.contains(full));
            let last: HashSet<String> = declared.iter().filter_map(|d| d.rsplit_once("::")).map(|d| d.1.to_owned()).collect();
            declared.retain(|d| d.contains("::") || last.contains(d));
        }
        r.places.project = home.is_some();
        r.places
    }

    /// What another name of a type stands for, when Clang only gives the name.
    pub fn sugar(&self, name: &str) -> Option<&'a str> {
        let mut found = None;
        let mut at = name;
        for _ in 0..8 {
            // `Room::Handle<Room::State>` is what the class itself calls `Handle<State>`.
            match self.sugar.get(at).or_else(|| self.sugar_ends.get(&last_names(at)).filter(|_| at.ends_with('>') && !at.starts_with("std::"))) {
                Some(is) if !is.is_empty() => (at, found) = (is, Some(*is)),
                // Windows has two names for many things. A file often shows only one, and not that they are the same.
                None if let Some((_, is)) = WINDOWS.iter().find(|w| w.0 == at.trim_start_matches("struct ")) => (at, found) = (is, Some(*is)),
                _ => match self.expanded(at) {
                    Some(is) => (at, found) = (is, Some(is)),
                    None => break,
                },
            }
        }
        found
    }

    /// `Room::Handle<State>` where the file only says what `Handle<T>` is.
    fn expanded(&self, name: &str) -> Option<&'a str> {
        let (outer, given) = name.strip_suffix('>')?.split_once('<')?;
        let (names, is) = self.alias_templates.get(outer.rsplit("::").next()?)?.as_ref()?;
        if let Some(done) = self.worked_out.borrow().get(name) {
            return *done;
        }
        let given = types::split_top(given, ",");
        let done = (given.len() == names.len()).then(|| {
            let mut out = String::new();
            let mut word = String::new();
            for c in is.chars().chain([' ']) {
                if c.is_alphanumeric() || c == '_' {
                    word.push(c);
                } else {
                    out.push_str(names.iter().position(|n| *n == word).map_or(word.as_str(), |i| given[i].trim()));
                    word.clear();
                    out.push(c);
                }
            }
            // As long as the tree itself, and each only once.
            &*Box::leak(out.trim_end().to_owned().into_boxed_str())
        });
        self.worked_out.borrow_mut().insert(name.to_owned(), done);
        done
    }

    /// The class that a declaration of it means.
    pub fn class(&self, id: &str) -> Option<&Class<'a>> {
        self.classes.get(self.whole.get(id).copied().unwrap_or(id))
    }

    /// The very version of a template that a type in `scope` means, or the class.
    pub fn record(&self, raw: &str, scope: &str) -> Option<N<'a>> {
        self.classes.get(self.by_full.get(self.full(&types::strip_cv(raw), scope, 0)?)?).map(|c| c.node)
    }

    /// True when a class or an enum with this name stands there too, under the same Rust name.
    pub fn records_as(&self, full: &str, name: &str) -> bool {
        self.classes.values().any(|c| c.full == full && c.path.rsplit("::").next() == Some(name))
    }

    pub fn value(&self, id: &str) -> Option<&String> {
        self.values.get(id)
    }

    /// A type as it is written somewhere in `scope` (`A::B::`).
    pub fn type_(&self, raw: &str, scope: &str) -> Option<&String> {
        self.types.get(self.full(raw, scope, 0)?)
    }

    /// The same name with all that is around it.
    fn full(&self, raw: &str, scope: &str, depth: usize) -> Option<&String> {
        if depth > 8 {
            return None;
        }
        let parts: Vec<&str> = types::split_top(raw, "::").into_iter().map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with("(anonymous")).collect();
        let mut around = scope;
        loop {
            if let Some(found) = self.named(around, &parts, scope).or_else(|| self.inherited(around, &parts, scope, depth)) {
                return Some(found);
            }
            if around.is_empty() {
                break;
            }
            around = around[..around.len() - 2].rfind("::").map_or("", |i| &around[..i + 2]);
        }
        // Clang sometimes leaves out where a type stands. That is enough when there is only one.
        let last = parts.last()?;
        if let Some((name, _)) = parts[0].split_once('<') {
            let end = format!("::{name}");
            let mut found = self.versions.keys().filter(|full| full.ends_with(&end));
            let first = found.next()?;
            return if found.next().is_none() { self.named(&first[..first.len() - name.len()], &parts, scope) } else { None };
        }
        let end = format!("::{}", parts.join("::"));
        let made = || self.made_for.borrow().iter().find(|t| t.ends_with(&end)).and_then(|t| self.types.get_key_value(t)).map(|t| t.0);
        let Some(ends) = self.ends.get(*last) else { return made() };
        let mut found = ends.iter().filter(|full| full.ends_with(&end));
        let first = found.next()?;
        if found.clone().all(|other| self.types.get(other) == self.types.get(first)) {
            return Some(first);
        }
        let made_for = self.made_for.borrow();
        std::iter::once(first).chain(found).find(|full| made_for.iter().any(|t| t == *full))
    }

    /// A type that a base of the class `around` has.
    fn inherited(&self, around: &str, parts: &[&str], scope: &str, depth: usize) -> Option<&String> {
        let class = self.classes.get(self.by_full.get(around.strip_suffix("::")?)?)?;
        // `class A : Base<A>`: the base names the class whose bases are being looked at.
        if !self.looking.borrow_mut().insert(class.node.id.to_owned()) {
            return None;
        }
        let found = class.node.bases().iter().find_map(|b| {
            let base = format!("{}::", self.full(&types::strip_cv(b.plain_type()), around, depth + 1)?);
            self.named(&base, parts, scope).or_else(|| self.inherited(&base, parts, scope, depth + 1))
        });
        self.looking.borrow_mut().remove(class.node.id);
        found
    }

    /// How many a table has, where C++ gives a number, a constant or a calculation with those.
    pub fn length(&self, raw: &str, scope: &str) -> String {
        if let Some(n) = whole_number(raw) {
            return n;
        }
        // `(int)Event::Last`: a length needs no cast to a whole number.
        let mut plain = raw.trim().to_owned();
        for cast in ["(int)", "(unsigned int)", "(unsigned)", "(size_t)", "(std::size_t)", "(unsigned long long)", "(u32)", "(u64)"] {
            plain = plain.replace(cast, "");
        }
        let (mut out, mut rest) = (String::new(), plain.as_str());
        while let Some(c) = rest.chars().next() {
            let word = |c: char| c.is_alphanumeric() || c == '_';
            if !word(c) {
                out.push(c);
                rest = &rest[c.len_utf8()..];
                continue;
            }
            let mut end = 0;
            while let Some(c) = rest[end..].chars().next() {
                match c {
                    ':' if rest[end..].starts_with("::") => end += 2,
                    c if word(c) => end += c.len_utf8(),
                    _ => break,
                }
            }
            let one = &rest[..end];
            rest = &rest[end..];
            match whole_number(one).or_else(|| self.constant(one, scope).map(|p| format!("({p} as usize)"))) {
                Some(known) => out.push_str(&known),
                None => return raw.trim().to_owned(), // stays a visible error
            }
        }
        out
    }

    fn constant(&self, name: &str, scope: &str) -> Option<&String> {
        let mut around = scope;
        loop {
            if let Some(path) = self.constants.get(&format!("{around}{name}")) {
                return Some(path);
            }
            if around.is_empty() {
                break;
            }
            around = around[..around.len() - 2].rfind("::").map_or("", |i| &around[..i + 2]);
        }
        let end = format!("::{name}");
        let mut found = self.constants.iter().filter(|(full, _)| full.ends_with(&end)).map(|(_, path)| path);
        let first = found.next()?;
        found.all(|other| other == first).then_some(first)
    }

    /// An argument of a template: `u8` and `unsigned char` make the same version.
    fn argument(&self, raw: &str, scope: &str) -> String {
        normal(&self.said_in_full(raw, scope, 0))
    }

    /// A type as Clang writes it in the arguments of a version: every name with all that is around it.
    fn said_in_full(&self, raw: &str, scope: &str, depth: usize) -> String {
        if depth > 8 || raw.contains("(lambda at ") {
            return raw.to_owned();
        }
        if let Some(n) = whole_number(raw) {
            return n;
        }
        // What calculating with two of a type gives is that type, but for those smaller than `int`.
        if let Some(of) = raw.strip_prefix("decltype(").and_then(|r| r.strip_suffix(')')) && let Some((one, rest)) = of.split_once("{}") {
            let one = self.said_in_full(one.trim().trim_start_matches(['-', '(']), scope, depth + 1);
            let small = matches!(one.as_str(), "unsigned char" | "signed char" | "char" | "short" | "unsigned short" | "bool");
            let same = rest.is_empty() || rest.trim_start_matches([' ', '+', '-', '*', '/']).strip_suffix("{}").is_some_and(|two| self.said_in_full(two, scope, depth + 1) == one);
            if same {
                return if small { "int".into() } else { one };
            }
        }
        let word = |c: char| c.is_alphanumeric() || c == '_';
        let (mut out, mut at) = (String::new(), 0);
        while let Some(c) = raw[at..].chars().next() {
            if !word(c) {
                out.push(c);
                at += c.len_utf8();
                continue;
            }
            let mut end = at;
            while let Some(c) = raw[end..].chars().next() {
                if word(c) { end += c.len_utf8() } else if raw[end..].starts_with("::") && raw[end + 2..].starts_with(word) { end += 2 } else { break }
            }
            let name = &raw[at..end];
            at = end;
            let version = raw[at..].starts_with('<');
            let nested = raw[..at].matches('<').count() > raw[..at].matches('>').count();
            let after = out.ends_with("::"); // a part of what stands before it
            let mut around = scope;
            let known = loop {
                let full = format!("{around}{name}");
                if after {
                    break None;
                } else if version {
                    if self.makes.contains_key(&full) { break Some(full) }
                } else if let Some(number) = self.said.get(&full) {
                    if !nested {
                        break Some(number.clone());
                    }
                    // Clang writes `Box<Row<Color::Red>>` as it is, without `Color` when that is no `enum class`.
                    let whole = full.rsplit_once("::").map_or("", |s| s.0).rsplit_once("::").map_or("", |s| s.0);
                    let short = format!("{whole}{}{}", if whole.is_empty() { "" } else { "::" }, name.rsplit("::").next().unwrap_or(name));
                    break Some(if name.contains("::") && self.said.get(&short) == Some(number) { short } else { full });
                } else if let Some(meant) = self.meant.get(&full).filter(|m| **m != name) {
                    break Some(self.said_in_full(&types::strip_cv(meant), around, depth + 1));
                }
                if around.is_empty() {
                    // C has it too, and `std` only takes it over: `std::size_t`.
                    if let Some(meant) = name.strip_prefix("std::").filter(|n| !version && !after && !n.contains("::")).and_then(|n| self.meant.get(n)) {
                        break Some(self.said_in_full(&types::strip_cv(meant), "", depth + 1));
                    }
                    break if version { None } else { self.full(name, scope, depth + 1).filter(|f| !f.contains('<')).cloned() };
                }
                around = around[..around.len() - 2].rfind("::").map_or("", |i| &around[..i + 2]);
            };
            // Clang leaves out `std::` where the library itself says the type.
            if known.is_none() && version && !after && types::STANDARD.contains(&name) {
                out.push_str("std::");
            }
            out.push_str(&known.unwrap_or_else(|| name.to_owned()));
        }
        out
    }

    /// A version that this file only names. The file that uses it makes it, under this name.
    pub fn unmade(&self, raw: &str, scope: &str) -> Option<String> {
        let raw = raw.trim_start_matches("::");
        let (name, args) = raw.split_once('<')?;
        let args = args.strip_suffix('>').filter(|a| types::split_top(a, "::").iter().all(|p| p.matches('<').count() == p.matches('>').count()))?;
        let mut around = scope;
        let (full, path) = loop {
            let full = format!("{around}{name}");
            if let Some(path) = self.makes.get(&full) {
                break (full, path);
            }
            if around.is_empty() {
                return None;
            }
            around = around[..around.len() - 2].rfind("::").map_or("", |i| &around[..i + 2]);
        };
        let mut all: Vec<String> = types::split_top(args, ",").into_iter().filter(|a| !a.trim().is_empty()).map(|a| self.argument(a, scope)).collect();
        for usual in self.defaults.get(&full)?.iter().skip(all.len()) {
            all.push(usual.clone()?);
        }
        Some(format!("{path}_{}", all.join("_")))
    }

    fn named(&self, scope: &str, parts: &[&str], from: &str) -> Option<&String> {
        let mut at = scope.to_owned();
        for (i, part) in parts.iter().enumerate() {
            if i > 0 {
                at.push_str("::");
            }
            match part.split_once('<') {
                None => at.push_str(part),
                Some((name, args)) => {
                    at.push_str(name);
                    let args: Vec<String> = types::split_top(args.strip_suffix('>')?, ",").into_iter().filter(|a| !a.trim().is_empty()).map(|a| self.argument(a, from)).collect();
                    let all = self.versions.get(&at)?;
                    // Clang does not write arguments that have their default value.
                    let hit = all.iter().find(|v| v.0 == args).or_else(|| {
                        // `Box<Color>` where the version says `Box<a::Color>`.
                        let same = |(full, short): (&String, &String)| full == short || full.strip_suffix(short.as_str()).is_some_and(|f| f.ends_with('_'));
                        let mut fit = all.iter().filter(|v| v.0.len() == args.len() && v.0.iter().zip(&args).all(same));
                        fit.next().filter(|_| fit.next().is_none())
                    }).or_else(|| {
                        // `Box<pair<Color>>` where the version says `Box<std::pair<a::Color>>`.
                        let within = |(full, short): (&String, &String)| {
                            let mut words = full.split('_');
                            full.rsplit('_').next() == short.rsplit('_').next() && short.split('_').all(|w| words.any(|f| f == w))
                        };
                        let mut fit = all.iter().filter(|v| v.0.len() == args.len() && v.0.iter().zip(&args).all(within));
                        fit.next().filter(|_| fit.next().is_none())
                    }).or_else(|| {
                        let usual = self.defaults.get(&at)?;
                        all.iter().find(|v| v.0.starts_with(&args) && v.0.iter().zip(usual).skip(args.len()).all(|(a, d)| d.as_ref() == Some(a)))
                    }).or_else(|| {
                        // The only version that begins so, unless it is known that another one is meant.
                        if self.defaults.get(&at).is_some_and(|d| d.len() > args.len() && d[args.len()..].iter().all(Option::is_some)) {
                            return None;
                        }
                        let mut fit = all.iter().filter(|v| v.0.starts_with(&args));
                        fit.next().filter(|_| fit.next().is_none())
                    })?;
                    at.clone_from(&hit.1);
                }
            }
        }
        self.types.get_key_value(&at).map(|(full, _)| full)
    }

    fn put_type(&mut self, full: String, path: String) {
        let last = types::split_top(&full, "::").last().map_or(String::new(), |l| (*l).to_owned());
        // Clang leaves out the struct without a name in which it stands.
        let parts = types::split_top(&full, "::");
        if parts.iter().any(|p| p.starts_with("Anon_")) && !last.starts_with("Anon_") {
            let said = parts.iter().filter(|p| !p.starts_with("Anon_")).copied().collect::<Vec<_>>().join("::");
            self.types.entry(said).or_insert_with(|| path.clone());
        }
        if self.types.insert(full.clone(), path).is_none() {
            self.ends.entry(last).or_default().push(full);
        }
    }
}

impl<'a> Reader<'a, '_> {
    /// Where the file of `n` stands. None when it is not drafted.
    fn base(&self, n: N<'a>, version: bool) -> Option<String> {
        let Some(home) = self.home else { return Some("crate".into()) };
        let module = home(n.loc.file)?;
        Some(format!("crate::cpp::{}", if version { version_module(&module, n.loc.file) } else { module }))
    }

    fn elsewhere(&self) -> &'static str {
        if self.home.is_some() { ELSEWHERE } else { "crate" }
    }

    fn first(&self, id: &'a str) -> &'a str {
        let mut at = id;
        for _ in 0..1000 {
            match self.before.get(at) { Some(b) => at = b, None => break }
        }
        at
    }

    /// `struct Code {…}; Push<Code>(code);` in a function: `Push<Code>` stands where nobody sees that `Code`.
    fn lift(&mut self, root: N<'a>) {
        let Some(home) = self.home else { return };
        let own = |file: &str| is_unit(file) && home(file).is_some();
        let mut found: HashMap<&str, Vec<N<'a>>> = HashMap::new();
        for d in crate::ast::walk(root).filter(|d| d.kind == "DeclStmt") {
            for r in d.inner().iter().filter(|r| r.kind == "CXXRecordDecl" && r.complete && !r.name().is_empty() && own(r.loc.file)) {
                found.entry(r.name()).or_default().push(*r);
            }
        }
        // Two with one name cannot be told apart where the template says it.
        found.retain(|_, all| all.len() == 1);
        if found.is_empty() {
            return;
        }
        let mut asked: HashSet<&str> = HashSet::new();
        for a in crate::ast::walk(root).filter(|a| a.kind == "TemplateArgument") {
            asked.extend(found.keys().filter(|name| **name == a.plain_type()));
        }
        for name in asked.into_iter().collect::<std::collections::BTreeSet<_>>() {
            if self.places.types.contains_key(name) {
                continue;
            }
            let r = found[name][0];
            self.record(r, &At { inside: vec![], prefix: LIFTED.into(), scope: String::new(), class: "", version: false }, None, &HashMap::new());
            self.places.lifted.push(r);
        }
    }

    fn scope(&mut self, node: N<'a>, at: &At<'a>, names: &HashMap<&'a str, String>) {
        for n in node.inner() {
            match n.kind {
                "NamespaceDecl" => {
                    if n.name() == "std" && self.home.is_none() {
                        continue; // a test's own small library
                    }
                    let mut below = at.clone();
                    if !n.name().is_empty() && !n.inline {
                        below.inside.push(n.name());
                        below.scope = format!("{}{}::", at.scope, n.name());
                    }
                    self.places.namespaces.insert(n.id, (below.inside.clone(), below.scope.clone()));
                    self.scope(n, &below, names);
                }
                "LinkageSpecDecl" => self.scope(n, at, names),
                "CXXRecordDecl" | "RecordDecl" => self.record(n, at, None, names),
                "ClassTemplateDecl" => {
                    let usual: Vec<Option<String>> = n.inner().iter().filter(|k| k.kind.contains("Template") && k.kind.ends_with("ParmDecl")).map(|p| {
                        let given = p.inner().iter().find(|a| a.kind == "TemplateArgument")?;
                        // Only a value has no type. In what a type is made from can be numbers too.
                        let said = match given.plain_type() {
                            "" => crate::ast::walk(given).find_map(|v| v.value.or((v.kind == "CXXBoolLiteralExpr").then_some("0"))).unwrap_or(""),
                            ty => ty,
                        };
                        (!said.is_empty()).then(|| normal(said))
                    }).collect();
                    if let Some(base) = self.base(n, true) {
                        self.places.makes.insert(format!("{}{}", at.scope, n.name()), joined(&base, &at.inside, &member(&at.prefix, n.name())));
                    }
                    let old = self.places.defaults.entry(format!("{}{}", at.scope, n.name())).or_default();
                    if usual.iter().flatten().count() > old.iter().flatten().count() {
                        *old = usual;
                    }
                    for v in n.inner().iter().filter(|k| k.kind == "ClassTemplateSpecializationDecl") {
                        self.version(v, at, names);
                    }
                }
                "ClassTemplateSpecializationDecl" => self.version(n, at, names),
                // Named here first, as a friend: Clang lists all versions of it at this place.
                "FriendDecl" => {
                    for t in n.inner().iter().filter(|k| k.kind == "ClassTemplateDecl") {
                        let Some((inside, scope)) = self.places.namespaces.get(t.parent).cloned() else { continue };
                        let there = At { inside, scope, prefix: String::new(), class: "", version: false };
                        for v in t.inner().iter().filter(|k| k.kind == "ClassTemplateSpecializationDecl") {
                            self.version(v, &there, names);
                        }
                    }
                }
                "EnumDecl" => self.enumeration(n, at),
                // `template <> void Box::Put(int)`: its class only lists that there is one.
                "CXXMethodDecl" if !n.parent.is_empty() && n.inner().iter().any(|a| a.kind == "TemplateArgument") => {
                    let id = self.first(n.id);
                    let Some((class, path)) = self.places.class(n.parent).map(|c| (c.node.id, c.path.clone())) else { continue };
                    let plain = format!("{}_{}", known::function_name(n.name()), templates::version_said(n));
                    if self.places.methods.contains_key(id) {
                        continue;
                    }
                    let (mut name, mut count) = (plain.clone(), 0);
                    while self.places.methods.values().any(|m| m.class == class && m.name == name) {
                        count += 1;
                        name = format!("{plain}_{count}");
                    }
                    self.places.values.insert(id, format!("{path}::{name}"));
                    self.places.methods.insert(id, Method { name, node: n, class });
                }
                "TypedefDecl" | "TypeAliasDecl" if !n.is_implicit => {
                    let full = format!("{}{}", at.scope, n.name());
                    self.places.meant.insert(full.clone(), n.plain_type());
                    if let Some(base) = self.base(n, at.version) && !self.places.types.contains_key(&full) {
                        let path = joined(&base, &at.inside, &member(&at.prefix, n.name()));
                        self.places.aliases.push((path.clone(), n, at.scope.clone()));
                        self.places.put_type(full, path);
                    }
                }
                "VarDecl" if self.places.patterns.contains(n.parent) => {} // each version of the template has its own
                "VarDecl" => self.variables.push((n, at.clone())),
                "FunctionDecl" => {
                    if n.mangled == n.name() {
                        self.places.plain.insert(n.id);
                    }
                    self.functions.push((n, at.clone()));
                }
                "FunctionTemplateDecl" if at.class.is_empty() => {
                    for v in n.inner().iter().filter(|k| k.kind == "FunctionDecl") {
                        // One without a body here is written by the file that has it. Where the template is said first is its place.
                        let name = names.get(v.id).cloned().or_else(|| templates::is_version(v).then(|| format!("{}_{}", known::function_name(n.name()), templates::version_said(v))));
                        // It can stand with the versions of that header, or as `template <> System& Global() {…}` in some file: `names.rs` knows.
                        let here = v.inner().iter().any(|b| b.kind == "CompoundStmt");
                        if let (Some(name), Some(base)) = (name, self.base(n, true)) {
                            let base = if here { base } else { ELSEWHERE.to_owned() };
                            self.places.values.entry(v.id).or_insert_with(|| joined(&base, &at.inside, &name));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Something that stands outside the class or the namespace to which it belongs.
    fn outside(&self, n: N<'a>, at: &At<'a>) -> At<'a> {
        if n.parent.is_empty() {
            return at.clone();
        }
        match self.places.class(n.parent) {
            Some(c) => At {
                prefix: format!("{}_", c.path.rsplit("::").next().unwrap_or_default()),
                scope: format!("{}::", c.full),
                class: c.node.id,
                version: at.version || templates::is_class_version(c.node),
                ..at.clone()
            },
            None => match self.places.namespaces.get(n.parent) {
                // `class Next* next;` in a class: the first word of a class that stands beside it, not in it.
                Some((inside, scope)) => At { inside: inside.clone(), scope: scope.clone(), prefix: String::new(), class: "", version: false },
                None => at.clone(),
            },
        }
    }

    fn version(&mut self, n: N<'a>, at: &At<'a>, names: &HashMap<&'a str, String>) {
        let args: Vec<String> = templates::arguments(n).iter().map(|a| normal(a)).collect();
        let base = format!("{}{}", at.scope, n.name());
        let full = format!("{base}<{}>", args.join(","));
        let all = self.places.versions.entry(base).or_default();
        if !all.iter().any(|v| v.0 == args) {
            all.push((args, full.clone()));
        }
        // Also those of a class: each file that uses it makes others.
        self.record(n, &At { version: true, ..at.clone() }, Some(full), names);
    }

    fn record(&mut self, n: N<'a>, at: &At<'a>, version: Option<String>, names: &HashMap<&'a str, String>) {
        if n.is_implicit {
            return;
        }
        let at = self.outside(n, at);
        if !n.complete {
            if !n.name().is_empty() {
                self.announced.push((n, at));
            }
            return;
        }
        let Some(base) = self.base(n, at.version) else { return };
        let (full, name) = if let Some(full) = version {
            (full, member(&at.prefix, &templates::spec_name(n)))
        } else if n.name().is_empty() {
            // Every version of a template has its own.
            let name = known::unnamed_record(n);
            (format!("{}{name}", at.scope), if at.version { member(&at.prefix, &name) } else { name })
        } else {
            (format!("{}{}", at.scope, n.name()), member(&at.prefix, n.name()))
        };
        let path = joined(&base, &at.inside, &name);
        self.places.put_type(full.clone(), path.clone());
        let mut old = n.previous;
        while !old.is_empty() {
            self.places.whole.insert(old, n.id);
            old = self.nodes.get(old).map_or("", |o| o.previous);
        }
        let mut seen: HashMap<String, usize> = HashMap::new();
        for k in n.inner() {
            let versions: Vec<N<'a>> = match k.kind {
                "CXXMethodDecl" | "CXXConversionDecl" => vec![*k],
                // First those whose body this file has. The others are written by another file.
                "FunctionTemplateDecl" => {
                    let (known, said): (Vec<N<'a>>, Vec<N<'a>>) = k.inner().iter().filter(|v| v.kind == "CXXMethodDecl" && templates::is_version(v)).copied().partition(|v| defines(*v));
                    let of: HashSet<String> = known.iter().map(|m| templates::version_said(*m)).collect();
                    let said: Vec<N<'a>> = said.into_iter().filter(|m| !of.contains(&templates::version_said(*m))).collect();
                    known.into_iter().chain(said).collect()
                }
                _ => continue,
            };
            for m in versions {
                let mut name = known::function_name(m.name());
                if k.kind == "FunctionTemplateDecl" {
                    name = format!("{name}_{}", templates::version_said(m));
                }
                let count = seen.entry(name.clone()).or_insert(0);
                if *count > 0 {
                    name = format!("{name}_{count}");
                }
                *count += 1;
                self.places.values.insert(m.id, format!("{path}::{name}"));
                self.places.methods.insert(m.id, Method { name, node: m, class: n.id });
            }
        }
        let below = At { prefix: format!("{}_", name.trim_start_matches("r#")), scope: format!("{full}::"), class: n.id, ..at };
        self.places.by_full.insert(full.clone(), n.id);
        self.places.classes.insert(n.id, Class { node: n, full, path });
        self.scope(n, &below, names);
    }

    fn enumeration(&mut self, n: N<'a>, at: &At<'a>) {
        let at = self.outside(n, at);
        let Some(base) = self.base(n, at.version) else { return };
        if !n.name().is_empty() {
            let path = joined(&base, &at.inside, &member(&at.prefix, n.name()));
            self.places.enum_numbers.insert(path.clone(), n.part("fixedUnderlyingType").first().map_or("int", |t| t.plain_type()));
            self.places.put_type(format!("{}{}", at.scope, n.name()), path);
        }
        for c in n.inner().iter().filter(|c| c.kind == "EnumConstantDecl") {
            let path = joined(&base, &at.inside, &constant(&at.prefix, n, c));
            // `Event` alone is no constant of an `enum class`, and there can be a class with that name.
            if !n.is_scoped_enum {
                self.places.constants.insert(format!("{}{}", at.scope, c.name()), path.clone());
            }
            self.places.constants.insert(format!("{}{}::{}", at.scope, n.name(), c.name()), path.clone());
            if let Some(v) = self.places.numbers_of.get(c.id) {
                if !n.is_scoped_enum {
                    self.places.said.insert(format!("{}{}", at.scope, c.name()), v.to_string());
                }
                self.places.said.insert(format!("{}{}::{}", at.scope, n.name(), c.name()), v.to_string());
            }
            self.places.values.insert(c.id, path);
        }
    }

    fn finish(&mut self, names: &HashMap<&'a str, String>) {
        for (n, at) in std::mem::take(&mut self.announced) {
            let full = format!("{}{}", at.scope, n.name());
            let foreign = format!("{}::{}", at.inside.last().unwrap_or(&""), n.name());
            if n.kind != "ClassTemplateSpecializationDecl" && !self.places.foreign.contains(&foreign) && !self.places.types.contains_key(&full) && self.base(n, false).is_some() {
                self.places.announced.insert(joined(self.elsewhere(), &at.inside, &member(&at.prefix, n.name())));
                self.places.put_type(full, joined(self.elsewhere(), &at.inside, &member(&at.prefix, n.name())));
            }
        }
        // All declarations of one function or variable, under the first of them.
        let mut groups: HashMap<&'a str, Vec<usize>> = HashMap::new();
        let functions = std::mem::take(&mut self.functions);
        for (i, (n, _)) in functions.iter().enumerate() {
            groups.entry(self.first(n.id)).or_default().push(i);
        }
        // Overloads are counted in the file that names them first, so every other file counts the same.
        let mut firsts: Vec<_> = groups.iter().map(|(id, all)| (*id, all[0])).collect();
        firsts.sort_by_key(|(_, i)| *i);
        let mut seen: HashMap<(String, String, &str), usize> = HashMap::new();
        for (id, i) in firsts {
            let (n, at) = &functions[i];
            let at = &self.outside(n, at);
            let mut name = names.get(n.id).cloned().unwrap_or_else(|| {
                let name = known::function_name(n.name());
                // `template <> int& get()` can differ from its like in the result alone.
                if n.inner().iter().any(|k| k.kind == "TemplateArgument") { format!("{name}_{}", templates::version_said(n)) } else { name }
            });
            // One that a file has for itself, next to those that a header names.
            if is_unit(n.loc.file) && seen.keys().any(|k| k.0 == at.scope && k.1 == name && !is_unit(k.2)) {
                name.push_str("_own");
            }
            let count = seen.entry((at.scope.clone(), name.clone(), n.loc.file)).or_insert(0);
            if *count > 0 {
                name = format!("{name}_{count}");
            }
            *count += 1;
            let all = &groups[id];
            let Some(own) = self.base(n, false) else { continue };
            let base = match all.iter().find(|i| defines(functions[**i].0)) {
                Some(d) => self.base(functions[*d].0, false).unwrap_or(own),
                None => self.elsewhere().to_owned(),
            };
            let path = joined(&base, &at.inside, &name);
            for i in all {
                self.places.values.insert(functions[*i].0.id, path.clone());
            }
            self.places.values.insert(id, path); // the first can be one that only Clang writes
        }
        let variables = std::mem::take(&mut self.variables);
        let defined: HashSet<&str> = variables.iter().filter(|(n, _)| !n.previous.is_empty()).map(|(n, _)| n.previous).collect();
        let mut later: HashMap<&str, String> = HashMap::new();
        let fixed = constants(&variables);
        for (n, at) in variables.iter().rev() {
            let at = self.outside(n, at);
            let Some(own) = self.base(n, at.version) else { continue };
            let path = match later.get(n.id) {
                Some(path) => path.clone(),
                None => {
                    let inside_class = !at.class.is_empty() && n.parent.is_empty();
                    let here = if inside_class { n.init || n.inline || n.constexpr } else { stands(n) };
                    let base = if here || defined.contains(n.id) { own } else { self.elsewhere().to_owned() };
                    let path = joined(&base, &at.inside, &member(&at.prefix, n.name()));
                    let mut first = n.id;
                    while let Some(before) = self.nodes.get(first).map(|f| f.previous).filter(|p| !p.is_empty()) {
                        first = before;
                    }
                    if fixed.contains(first) {
                        self.places.constants.insert(format!("{}{}", at.scope, n.name()), path.clone());
                        path
                    } else { format!("(*{path}.at())") }
                }
            };
            if !n.previous.is_empty() {
                later.insert(n.previous, path.clone());
            }
            self.places.values.insert(n.id, path);
        }
    }
}

impl<'a> Places<'a> {
    /// The class whose Rust type is `path`.
    pub fn path_class(&self, path: &str) -> Option<&Class<'a>> {
        self.classes.values().find(|c| c.path == path)
    }
}

/// How the names of such types begin.
pub const LIFTED: &str = "Local_";

/// Versions of a header's templates stand in a module of their own: each file that includes
/// the header makes others, and all of them are gathered there.
pub fn version_module(module: &str, file: &str) -> String {
    if is_unit(file) { module.to_owned() } else { format!("{module}_t") }
}

pub fn is_unit(file: &str) -> bool {
    [".cpp", ".cc", ".cxx"].iter().any(|e| file.to_lowercase().ends_with(e))
}

/// `Outer_` and `Inner` -> `Outer_Inner`
pub fn member(prefix: &str, name: &str) -> String {
    if prefix.is_empty() { ident(name) } else { format!("{prefix}{name}") }
}

/// The name of a constant: those of an `enum class` have the name of their type before them.
pub fn constant(prefix: &str, of: N<'_>, c: N<'_>) -> String {
    if of.is_scoped_enum { format!("{prefix}{}_{}", of.name(), c.name()) } else { member(prefix, c.name()) }
}
