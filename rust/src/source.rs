//! What clang knows about one C file: its functions, variables and types, and what each function reaches.
use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use bumpalo::Bump;
use indexmap::{IndexMap, IndexSet};

use crate::ast::{N, Node, Place, same, walk, walk_all};
use crate::common::file_name;

/// Random inputs cannot test it, or Rust cannot share it. The text says why.
pub type Fit<T> = Result<T, String>;

/// Memory that a console has at a fixed address: its name here, where it is, how long, and what C calls it.
pub type Fixed = (&'static str, usize, usize, &'static str);
/// The marker file in the source tells which console it is. DEBUG_PORT is what the emulator mGBA adds for messages.
pub const CONSOLES: [(&str, &[Fixed]); 1] = [("include/gba/io_reg.h", &[("IO_REGS", 0x4000000, 0x400, "REG_..."), ("PALETTE_RAM", 0x5000000, 0x400, "PLTT"), ("VIDEO_RAM", 0x6000000, 0x18000, "VRAM"),
    ("SPRITE_RAM", 0x7000000, 0x400, "OAM"), ("SAVE_RAM", 0xE000000, 0x10000, "the save chip"), ("CART_PORT", 0x80000C0, 0x10, "GPIO_PORT"), ("DEBUG_PORT", 0x4FFF600, 0x200, "REG_DEBUG_...")])];

macro_rules! re {
    ($name:ident, $text:expr) => { static $name: ::std::sync::LazyLock<::regex::Regex> = ::std::sync::LazyLock::new(|| ::regex::Regex::new($text).unwrap()); };
}
pub(crate) use re;

/// The globals and functions that a function reaches.
#[derive(Clone, Default)]
pub struct Found<'a> {
    pub seen: IndexSet<&'a str>,
    /// With whether this file defines it.
    pub globals: IndexMap<&'a str, (N<'a>, bool)>,
    pub calls: IndexMap<&'a str, N<'a>>,
    pub named: IndexSet<&'a str>,
    pub elsewhere: IndexSet<&'a str>,
    pub told: IndexSet<&'a str>,
    pub own: IndexSet<&'a str>,
}

pub struct Source<'a> {
    pub arena: &'a Bump,
    /// Variables that only this file can see.
    pub private: HashSet<&'a str>,
    pub fixed: &'static [Fixed],
    root: String,
    main: String,
    /// The lines of this card.
    pub lines: (i64, i64),
    /// The prepared text that clang read.
    pub text: &'a [u8],
    /// Argument types of calls to functions that take any number of them.
    pub shapes: IndexMap<&'a str, IndexSet<Vec<String>>>,
    numbered: OnceCell<HashSet<&'a str>>,
    /// Static variables inside functions: the function, the name there, and the type.
    pub kept: IndexMap<&'a str, (&'a str, &'a str, &'a str)>,
    /// Those in code that is switched off (`if (0)`): the C compiler leaves them out. The expression with their values.
    pub unmade: HashMap<&'a str, N<'a>>,
    /// Constant tables that the code uses, and those whose address it passes on.
    pub tables: HashSet<&'a str>,
    pub passed: HashSet<&'a str>,
    pub records: IndexMap<&'a str, N<'a>>,
    pub enums: IndexMap<&'a str, N<'a>>,
    /// What it stands for, and the struct or enum that is written in it.
    pub typedefs: IndexMap<&'a str, (&'a str, Option<&'a str>)>,
    pub bodies: IndexMap<&'a str, N<'a>>,
    pub globals: IndexMap<&'a str, N<'a>>,
    pub protos: IndexMap<&'a str, N<'a>>,
    pub tags: IndexMap<&'a str, N<'a>>,
    /// All declarations of a global, by name.
    pub named: IndexMap<&'a str, Vec<N<'a>>>,
    /// Structs and enums without a name, by where they are written.
    unnamed: IndexMap<(&'a str, i64, Option<i64>), N<'a>>,
    /// What only one function knows: `typedef u16 (*Special)(void); extern const Special gSpecials[];`
    pub near: IndexMap<&'a str, &'a str>,
    pub hidden: IndexMap<&'a str, &'a str>,
}

fn slashes(p: &str) -> String {
    p.to_lowercase().replace('\\', "/")
}

/// The first of the greatest, as Python's max() gives it.
pub fn first_max<T: Copy, K: PartialOrd>(all: &[T], key: impl Fn(T) -> K) -> T {
    let mut best = all[0];
    for x in &all[1..] {
        if key(*x) > key(best) {
            best = *x;
        }
    }
    best
}

/// Without brackets and changes of the type around it.
pub fn bare<'a>(mut x: N<'a>) -> N<'a> {
    while matches!(x.kind, "ImplicitCastExpr" | "ParenExpr") && !x.inner().is_empty() {
        x = x.inner()[0];
    }
    x
}

impl<'a> Source<'a> {
    pub fn new(arena: &'a Bump, ast: N<'a>, main: &Path, root: &Path) -> Self {
        let mut s = Source {
            arena, fixed: CONSOLES.iter().find(|x| root.join(x.0).is_file()).map_or(&[], |x| x.1), root: slashes(&root.to_string_lossy()), main: slashes(&main.to_string_lossy()), lines: (1, 1 << 30), text: b"",
            private: Default::default(), shapes: Default::default(), numbered: OnceCell::new(), kept: Default::default(), unmade: Default::default(), tables: Default::default(), passed: Default::default(),
            records: Default::default(), enums: Default::default(), typedefs: Default::default(), bodies: Default::default(), globals: Default::default(), protos: Default::default(), tags: Default::default(),
            named: Default::default(), unnamed: Default::default(), near: Default::default(), hidden: Default::default(),
        };
        let nameless = |n: N| n.name().is_empty();
        let some: Vec<N> = walk(ast).filter(|n| match n.kind {
            "RecordDecl" | "EnumDecl" => nameless(n),
            "TypedefDecl" => true,
            "VarDecl" => n.storage == "extern",
            "FunctionDecl" => n.name.is_some(),
            _ => false,
        }).collect();
        for n in some.iter().filter(|n| matches!(n.kind, "RecordDecl" | "EnumDecl")) {
            s.unnamed.insert((n.loc.file, n.loc.line, n.loc.col), n);
        }
        ast.inner().iter().for_each(|n| s.top(n));
        let mut inner: IndexMap<&str, Vec<N>> = IndexMap::new();
        for n in &some {
            match n.kind {
                "TypedefDecl" if !s.typedefs.contains_key(n.name()) => inner.entry(n.name()).or_default().push(n),
                "FunctionDecl" => { s.protos.entry(n.name()).or_insert(n); }
                "VarDecl" if !s.globals.contains_key(n.id) => {
                    if !s.named.contains_key(n.name()) {
                        s.hidden.insert(n.name(), n.qual);
                    }
                    s.top(n);
                }
                _ => {}
            }
        }
        s.near = inner.iter().filter(|(_, v)| v.iter().all(|n| n.qual == v[0].qual) && owned(v[0]).is_none()).map(|(k, v)| (*k, v[0].qual)).collect();
        for (k, v) in &s.near {
            s.typedefs.insert(k, (v, None));
        }
        s.second_names();
        s
    }

    /// A second name for a function: it does nothing but call that one.
    fn second_names(&mut self) {
        let all: Vec<(&str, N)> = self.protos.iter().filter(|x| !self.bodies.contains_key(*x.0)).map(|x| (*x.0, *x.1)).collect();
        for (name, n) in all {
            let Some(other) = n.inner().iter().find(|c| c.kind == "AliasAttr").and_then(|c| self.bodies.get(c.aliasee).copied()) else { continue };
            let new = |n: Node<'a>| -> N<'a> { self.arena.alloc(n) };
            let text = |t: String| -> &'a str { self.arena.alloc_str(&t) };
            let back = other.qual.split('(').next().unwrap_or("").trim();
            let takes: Vec<N> = other.inner().iter().filter(|c| c.kind == "ParmVarDecl").copied().collect();
            let typed = |kind, id, c: N<'a>| Node { kind, id, qual: c.qual, desugared: c.desugared, ..Default::default() };
            let to = new(Node { kind: "FunctionDecl", name: other.name, qual: other.qual, desugared: other.desugared, ..Default::default() });
            let mut parts = vec![new(typed("DeclRefExpr", text(format!("{name} callee")), other).with(self.arena, &[("referencedDecl", &[to])]))];
            for c in &takes {
                let to = new(Node { name: c.name, ..typed(c.kind, c.id, c) });
                let given = new(Node { category: "lvalue", ..typed("DeclRefExpr", text(format!("{name} {}", c.name.unwrap_or("None"))), c) }.with(self.arena, &[("referencedDecl", &[to])]));
                parts.push(new(Node { cast: "LValueToRValue", ..typed("ImplicitCastExpr", "", c) }.with(self.arena, &[("inner", &[given])])));
            }
            let mut call = new(Node { kind: "CallExpr", id: text(format!("{name} call")), qual: back, ..Default::default() }.with(self.arena, &[("inner", &parts)]));
            if back != "void" {
                call = new(Node { kind: "ReturnStmt", id: text(format!("{name} return")), ..Default::default() }.with(self.arena, &[("inner", &[call])]));
            }
            let body = new(Node { kind: "CompoundStmt", ..Default::default() }.with(self.arena, &[("inner", &[call])]));
            let made = new(Node { name: Some(name), ..*other }.with(self.arena, &[("inner", &[&takes[..], &[body]].concat())]));
            self.bodies.insert(name, made);
            self.protos.insert(name, made);
        }
    }

    pub fn top(&mut self, n: N<'a>) {
        let name = n.name();
        match n.kind {
            "RecordDecl" => {
                self.tags.insert(n.id, n);
                if !name.is_empty() && n.complete {
                    let key = self.arena.alloc_str(&format!("{} {name}", if n.tag != "union" { "struct" } else { "union" }));
                    self.records.insert(key, n);
                }
            }
            "EnumDecl" => {
                self.tags.insert(n.id, n);
                if !name.is_empty() {
                    self.enums.insert(self.arena.alloc_str(&format!("enum {name}")), n);
                }
            }
            "TypedefDecl" => { self.typedefs.insert(name, (n.qual, owned(n))); }
            "VarDecl" => {
                self.globals.insert(n.id, n);
                self.named.entry(name).or_default().push(n);
            }
            "FunctionDecl" => {
                self.protos.insert(name, n);
                if n.inner().iter().any(|c| c.kind == "CompoundStmt") {
                    self.bodies.insert(name, n);
                }
            }
            _ => {}
        }
    }

    /// The struct or enum that clang calls `struct (unnamed struct at FILE:LINE:COLUMN)`.
    pub fn nameless(&self, text: &str) -> Option<N<'a>> {
        re!(AT, r"\((?:unnamed|anonymous) \w+ at (.*):(\d+):(\d+)\)");
        let m = AT.captures(text)?;
        let name = |p: &str| file_name(Path::new(p)).to_lowercase();
        let (file, line, col) = (name(&m[1]), m[2].parse::<i64>().ok()?, m[3].parse().ok());
        self.unnamed.iter().find(|(k, _)| k.1 == line && k.2 == col && name(k.0) == file).map(|x| *x.1)
    }

    pub fn inside(&self, node: N) -> bool {
        slashes(node.loc.file).starts_with(&self.root)
    }

    /// Whether this function belongs to the card.
    pub fn here(&self, name: &str) -> bool {
        self.bodies.get(name).is_some_and(|b| slashes(b.loc.file) == self.main && self.lines.0 <= b.loc.line && b.loc.line <= self.lines.1)
    }

    /// The C between two places.
    pub fn written(&self, begin: Place, end: Place) -> String {
        String::from_utf8_lossy(self.text.get(begin.offset..end.offset + end.length).unwrap_or_default()).into_owned()
    }

    /// Everything of the program that this one function mentions. A port that lacks one of them left something out.
    /// A private helper of the same file may be written into its caller, so what the helper uses counts and not its name.
    pub fn names(&self, name: &str) -> IndexSet<&'a str> {
        self.names_(self.bodies[name], &mut HashSet::from([self.bodies[name].name()]))
    }

    fn names_(&self, body: N<'a>, seen: &mut HashSet<&'a str>) -> IndexSet<&'a str> {
        let mut out = IndexSet::new();
        seen.insert(body.name());
        for x in walk_all(body.inner()).filter(|x| x.kind == "DeclRefExpr") {
            let Some(to) = x.refers() else { continue };
            let counts = match to.kind {
                "VarDecl" => self.globals.get(to.id).is_some_and(|g| self.inside(g)),
                "FunctionDecl" => !to.name().starts_with("__builtin_") && self.inside(self.protos.get(to.name()).copied().unwrap_or(to)),
                _ => false,
            };
            match self.bodies.get(to.name()) {
                _ if !counts => {}
                Some(b) if b.storage == "static" => if !seen.contains(to.name()) { out.extend(self.names_(b, seen)) },
                _ => { out.insert(to.name()); }
            }
        }
        out
    }

    /// The globals and other-file functions this function reaches. An error when random inputs cannot test it.
    /// With `listed` it never is one: then it only lists what a hand-tested port needs.
    pub fn uses(&mut self, name: &'a str, listed: bool) -> Fit<Found<'a>> {
        let mut found = Found::default();
        self.reach(name, &mut found, listed)?;
        Ok(found)
    }

    fn reach(&mut self, name: &'a str, found: &mut Found<'a>, listed: bool) -> Fit<()> {
        re!(LIST, r"\[\d*\]\z");
        re!(HOLDS, r"\[|\*|\b(struct|union) ");
        if !found.seen.insert(name) {
            return Ok(());
        }
        let mine = self.here(name);
        let nodes: Vec<N> = walk_all(self.bodies[name].inner()).collect();
        let parent: HashMap<*const Node, N> = nodes.iter().flat_map(|x| x.inner().iter().map(|k| (*k as *const Node, *x))).collect();
        let (mut called_at, mut shown, mut off): (HashSet<&str>, HashSet<&str>, HashSet<&str>) = Default::default();
        for x in &nodes {
            match x.kind {
                "CallExpr" => {
                    let y = bare(x.inner()[0]);
                    called_at.insert(y.id);
                    let f = y.refers().and_then(|r| self.protos.get(r.name?).copied());
                    if let Some(f) = f.filter(|f| mine && f.variadic && self.inside(f)) {
                        let kinds = x.inner()[1..].iter().map(|a| LIST.replace(a.qual, " *").into_owned()).collect();
                        self.shapes.entry(f.name()).or_default().insert(kinds);
                    }
                }
                // `Show(&small)`: somebody gets its address, so it must be a real variable, as a table is.
                "UnaryOperator" if x.opcode == "&" => shown.extend(x.inner().iter().filter(|y| y.kind == "DeclRefExpr").filter_map(|y| Some(y.refers()?.id))),
                "IfStmt" => if let Some(part) = switched_off(x) { off.extend(walk(part).filter(|y| y.kind == "VarDecl").map(|y| y.id)) },
                _ => {}
            }
        }
        for x in nodes.iter().copied() {
            let machine = matches!(x.kind, "GCCAsmStmt" | "MSAsmStmt");
            if listed && machine {
                continue;
            }
            if x.kind == "VarDecl" && x.storage == "static" && (!self.constant(x) || mine && (x.qual.contains('[') || shown.contains(x.id))) { // compared like a global, under a name of its own
                let fixed = self.constant(x);
                let several = nodes.iter().filter(|o| o.kind == "VarDecl" && o.storage == "static" && o.name == x.name).count() > 1;
                if several || x.qual.contains("unnamed") {
                    if listed || fixed {
                        continue;
                    }
                    return Err(if several { format!("{name} has more than one static variable {}", x.name()) } else { format!("the static variable {} has a type without a name", x.name()) });
                }
                let alias: &'a str = self.arena.alloc_str(&format!("{name}__{}", x.name()));
                self.kept.insert(alias, (name, x.name(), x.qual));
                if fixed {
                    self.tables.insert(alias);
                }
                if off.contains(x.id) && x.init && let Some(y) = x.inner().iter().rev().find(|y| y.kind.ends_with("Expr") || y.kind.ends_with("Literal")) {
                    self.unmade.insert(alias, y);
                }
                found.globals.insert(alias, (self.arena.alloc(Node { name: Some(alias), ..*x }), true));
                if mine {
                    found.own.insert(alias);
                }
                continue;
            }
            if machine {
                return Err(format!("{name} contains assembly"));
            }
            if x.kind == "IntegerLiteral" && let Some(n) = x.number().filter(|n| *n >= 0x1000000) {
                for (place, at, size, _) in self.fixed {
                    if (*at as i128..(at + size) as i128).contains(&n) {
                        let node = self.arena.alloc(Node { name: Some(place), qual: self.arena.alloc_str(&format!("unsigned short [{}]", size / 2)), ..Default::default() });
                        found.globals.insert(place, (node, true));
                        if mine {
                            found.own.insert(place);
                        }
                    }
                }
            }
            let Some(to) = x.refers().filter(|_| x.kind == "DeclRefExpr") else { continue };
            if to.kind == "VarDecl" && let Some(g) = self.globals.get(to.id).copied() {
                let all = self.named[g.name()].clone();
                let defined = is_defined(&all);
                if all.iter().any(|o| o.storage == "static") {
                    self.private.insert(g.name());
                }
                if self.constant(g) && defined {
                    self.steps(&all, found, listed);
                }
                if !self.constant(g) || !defined {
                    found.globals.insert(g.name(), (best(&all), defined));
                    if mine {
                        found.own.insert(g.name());
                    }
                    continue;
                }
                let passed = address(x, &parent);
                if passed || mine && HOLDS.is_match(g.plain_type()) {
                    // A table that is passed on must be the same one on both sides. One that is only read may hold addresses, or be too long to copy.
                    self.tables.insert(g.name());
                    if passed {
                        self.passed.insert(g.name());
                    }
                    if !g.qual.contains('[') { // `struct Weather *const gWeatherPtr = &gWeather;`: the variable behind it counts too
                        for w in walk_all(&values(&all)).filter(|w| w.kind == "DeclRefExpr") {
                            let Some(to) = w.refers().and_then(|r| self.globals.get(r.id).copied()).filter(|to| !self.constant(to)) else { continue };
                            let all = self.named[to.name()].clone();
                            if all.iter().any(|o| o.storage == "static") {
                                self.private.insert(to.name());
                            }
                            found.globals.insert(to.name(), (best(&all), is_defined(&all)));
                            if mine {
                                found.own.insert(to.name());
                            }
                        }
                    }
                    found.globals.insert(g.name(), (first_max(&all, |o| o.init), defined));
                    if mine {
                        found.own.insert(g.name());
                    }
                }
            } else if to.kind == "FunctionDecl" && !to.name().starts_with("__builtin_") && !to.name().starts_with("__va_start") {
                let called = to.name();
                let body = self.bodies.contains_key(called);
                let ours = [&self.bodies, &self.protos].iter().any(|all| all.get(called).is_some_and(|f| self.inside(f)));
                if ours && !called_at.contains(x.id) {
                    found.told.insert(called);
                    if body {
                        found.named.insert(called);
                    }
                }
                if ours && body && !self.here(called) && mine {
                    found.elsewhere.insert(called);
                }
                if body {
                    self.reach(called, found, listed)?;
                } else if ours {
                    found.calls.insert(called, self.protos[called]);
                    if mine {
                        found.own.insert(called);
                    }
                }
            }
        }
        Ok(())
    }

    /// The functions in a short table of functions, `sSteps[task->state](task)`: what they need must be there too, or no input gets past them.
    fn steps(&mut self, all: &[N<'a>], found: &mut Found<'a>, listed: bool) {
        let kids = values(all);
        if kids.first().is_none_or(|k| k.kind != "InitListExpr") {
            return;
        }
        let steps: IndexSet<&str> = walk_all(&kids).filter(|x| x.kind == "DeclRefExpr").filter_map(|x| x.refers()).filter(|r| r.kind == "FunctionDecl").map(|r| r.name()).collect();
        if steps.len() > 40 {
            return;
        }
        for f in steps {
            if self.bodies.contains_key(f) && !found.seen.contains(f) {
                let mut more = found.clone();
                if self.reach(f, &mut more, listed).is_ok() { // otherwise inputs that lead there do not count, as before
                    *found = Found { own: std::mem::take(&mut found.own), elsewhere: std::mem::take(&mut found.elsewhere), ..more };
                }
            }
        }
    }

    /// The tables that are read somewhere with a plain number, `sChecks[2]()`: the C compiler calls that function without looking, so the table must hold the real ones.
    fn by_number(&self) -> &HashSet<&'a str> {
        let plain = |mut x: N<'a>| { while matches!(x.kind, "ImplicitCastExpr" | "ParenExpr") { x = x.inner()[0]; } x };
        self.numbered.get_or_init(|| self.bodies.values().flat_map(|f| walk_all(f.inner())).filter(|x| x.kind == "ArraySubscriptExpr").filter_map(|x| {
            let (table, at) = (plain(x.inner()[0]), plain(x.inner()[1]));
            let number = matches!(at.kind, "IntegerLiteral" | "ConstantExpr") || at.refers().is_some_and(|r| r.kind == "EnumConstantDecl");
            table.refers().filter(|_| table.kind == "DeclRefExpr" && number).map(|r| r.name())
        }).collect())
    }

    pub fn constant(&self, v: N) -> bool {
        re!(ONE, r"\(\*const\s*\[1\]\)\(");
        re!(SOME, r"\(\*const\s*\[\d+\]\)\(");
        re!(SIZE, r"\[[^\]]*\]");
        re!(CONST, r"\bconst\b");
        // A list with one function: the C compiler calls that one without looking.
        if ONE.is_match(v.qual) || SOME.is_match(v.qual) && self.by_number().contains(v.name()) {
            return true;
        }
        let t = SIZE.replace_all(v.qual, "");
        if t.contains('*') { t.trim().ends_with("const") } else { CONST.is_match(&t) }
    }
}

/// The values that these declarations of one variable give it.
fn values<'a>(all: &[N<'a>]) -> Vec<N<'a>> {
    all.iter().filter(|o| o.init).filter_map(|o| o.inner().last().copied()).collect()
}

fn is_defined(all: &[N]) -> bool {
    all.iter().any(|o| o.init || o.storage != "extern")
}

/// The declaration that says most: with a length, and with values.
fn best<'a>(all: &[N<'a>]) -> N<'a> {
    re!(LENGTH, r"\[\d+\]");
    first_max(all, |o| (LENGTH.is_match(o.qual), o.init))
}

/// The struct or enum that is written inside this declaration.
fn owned<'a>(n: N<'a>) -> Option<&'a str> {
    walk_all(n.inner()).find_map(|x| ["ownedTagDecl", "decl"].iter().filter_map(|key| x.part(key).first()).find(|d| matches!(d.kind, "RecordDecl" | "EnumDecl")).map(|d| d.id))
}

/// Whether the code uses the place of this table, and does not only read values from it.
fn address<'a>(mut x: N<'a>, parent: &HashMap<*const Node<'a>, N<'a>>) -> bool {
    while let Some(up) = parent.get(&(x as *const Node)) {
        if up.kind == "ImplicitCastExpr" && up.cast == "LValueToRValue" || up.kind == "UnaryExprOrTypeTraitExpr" {
            return false;
        }
        if !matches!(up.kind, "ImplicitCastExpr" | "ParenExpr" | "MemberExpr") && !(up.kind == "ArraySubscriptExpr" && same(up.inner()[0], x)) {
            return true;
        }
        x = up;
    }
    true
}

/// The part of this `if` that never runs, because its condition is a plain number.
pub fn switched_off<'a>(x: N<'a>) -> Option<N<'a>> {
    let parts: Vec<N> = x.inner().iter().filter(|y| !y.kind.is_empty()).copied().collect();
    if parts.is_empty() || x.has_init || x.has_var {
        return None;
    }
    let mut y = parts[0];
    while matches!(y.kind, "ImplicitCastExpr" | "ParenExpr" | "ConstantExpr") && !y.inner().is_empty() {
        y = y.inner()[y.inner().len() - 1];
    }
    if y.kind != "IntegerLiteral" {
        return None;
    }
    parts.get(if y.number()? != 0 { 2 } else { 1 }).copied()
}
