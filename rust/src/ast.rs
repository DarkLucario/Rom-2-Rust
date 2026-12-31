//! Clang's own reading of a C file, as a tree. It comes as JSON, often a hundred megabytes of it, so it is read by a reader of its own.
use bumpalo::Bump;
use bumpalo::collections::Vec as List;

use crate::common::Res;

/// Where something stands. Clang names a file and a line only when they change, so these are worked out while the tree is read.
#[derive(Clone, Copy, Default, Debug)]
pub struct Place<'a> {
    pub file: &'a str,
    pub line: i64,
    pub col: Option<i64>,
    pub offset: usize,
    pub length: usize,
}

/// One declaration, statement, expression or note. A field that clang did not give is empty.
#[derive(Clone, Copy, Default, Debug)]
pub struct Node<'a> {
    pub kind: &'a str,
    pub id: &'a str,
    pub name: Option<&'a str>,
    /// Its type as it is written, and with all names of types worked out when that is something else.
    pub qual: &'a str,
    pub desugared: Option<&'a str>,
    pub value: Option<&'a str>,
    pub opcode: &'a str,
    pub cast: &'a str,
    pub storage: &'a str,
    pub category: &'a str,
    pub tag: &'a str,
    pub aliasee: &'a str,
    pub label: &'a str,
    pub decl_id: &'a str,
    /// The declaration of the same thing before this one.
    pub previous: &'a str,
    /// The class or namespace that it belongs to, when it stands somewhere else.
    pub parent: &'a str,
    pub init: bool,
    pub variadic: bool,
    pub inline: bool,
    pub bit_field: bool,
    pub complete: bool,
    pub arrow: bool,
    pub postfix: bool,
    pub has_init: bool,
    pub has_var: bool,
    // C++ metadata fields (empty/false for plain C nodes).
    pub mangled: &'a str,
    pub access: &'a str,
    pub is_implicit: bool,
    pub is_virtual: bool,
    pub is_override: bool,
    pub is_pure: bool,
    pub is_const: bool,
    pub is_static: bool,
    pub is_deleted: bool,
    pub is_defaulted: bool,
    pub constexpr: bool,
    pub is_scoped_enum: bool,
    pub loc: Place<'a>,
    pub begin: Place<'a>,
    pub end: Place<'a>,
    /// Everything below it, in the order in which clang printed it: `inner` is one part of it.
    pub(crate) kids: &'a [&'a Node<'a>],
    pub(crate) names: &'a [(&'a str, usize, usize)],
}

pub type N<'a> = &'a Node<'a>;

/// Stands for every parameter of a system function that has no default value.
static PARAMETER: Node<'static> = Node {
    kind: "ParmVarDecl", id: "", name: None, qual: "", desugared: None, value: None, opcode: "", cast: "", storage: "", category: "",
    tag: "", aliasee: "", label: "", decl_id: "", previous: "", parent: "", init: false, variadic: false, inline: false, bit_field: false, complete: false,
    arrow: false, postfix: false, has_init: false, has_var: false, mangled: "", access: "", is_implicit: false, is_virtual: false,
    is_override: false, is_pure: false, is_const: false, is_static: false, is_deleted: false, is_defaulted: false, constexpr: false,
    is_scoped_enum: false, loc: NOWHERE, begin: NOWHERE, end: NOWHERE, kids: &[], names: &[],
};
const NOWHERE: Place<'static> = Place { file: "", line: 0, col: None, offset: 0, length: 0 };

impl<'a> Node<'a> {
    pub fn part(&self, name: &str) -> &'a [N<'a>] {
        self.names.iter().find(|x| x.0 == name).map_or(&[], |x| &self.kids[x.1..x.2])
    }

    pub fn inner(&self) -> &'a [N<'a>] {
        self.part("inner")
    }

    /// The declaration that this expression names.
    pub fn refers(&self) -> Option<N<'a>> {
        self.part("referencedDecl").first().copied()
    }

    pub fn name(&self) -> &'a str {
        self.name.unwrap_or("")
    }

    /// The number of a literal or of a constant expression.
    pub fn number(&self) -> Option<i128> {
        self.value?.parse().ok()
    }

    /// The type with the names of types worked out.
    pub fn plain_type(&self) -> &'a str {
        self.desugared.unwrap_or(self.qual)
    }

    /// C++ base class specifier entries on a `CXXRecordDecl`.
    pub fn bases(&self) -> &'a [N<'a>] {
        self.part("bases")
    }

    /// C++ constructor member initializer entries on a `CXXConstructorDecl`.
    pub fn ctor_inits(&self) -> &'a [N<'a>] {
        self.part("ctorInits")
    }

    /// True for C++ class member functions, constructors, destructors, or conversion ops.
    pub fn is_cpp_method(&self) -> bool {
        matches!(self.kind, "CXXMethodDecl" | "CXXConstructorDecl" | "CXXDestructorDecl" | "CXXConversionDecl")
    }

    /// True when this node comes from a namespace or linkage block.
    pub fn is_scope_block(&self) -> bool {
        matches!(self.kind, "NamespaceDecl" | "LinkageSpecDecl")
    }

    /// The same node with other things below it.
    pub fn with(&self, arena: &'a Bump, parts: &[(&'a str, &[N<'a>])]) -> Node<'a> {
        let (mut kids, mut names) = (List::new_in(arena), List::new_in(arena));
        for (name, nodes) in parts {
            names.push((*name, kids.len(), kids.len() + nodes.len()));
            kids.extend_from_slice(nodes);
        }
        Node { kids: kids.into_bump_slice(), names: names.into_bump_slice(), ..*self }
    }
}

pub fn same(a: N, b: N) -> bool {
    std::ptr::eq(a, b)
}

/// Every node, in the order in which clang printed them.
pub struct Walk<'a>(Vec<N<'a>>);

pub fn walk<'a>(node: N<'a>) -> Walk<'a> {
    Walk(vec![node])
}

pub fn walk_all<'a>(nodes: &[N<'a>]) -> Walk<'a> {
    Walk(nodes.iter().rev().copied().collect())
}

impl<'a> Iterator for Walk<'a> {
    type Item = N<'a>;
    fn next(&mut self) -> Option<N<'a>> {
        loop {
            let node = self.0.pop()?;
            self.0.extend(node.kids.iter().rev());
            if !node.kind.is_empty() {
                return Some(node);
            }
        }
    }
}

pub fn read<'a>(text: &'a [u8], arena: &'a Bump) -> Res<N<'a>> {
    read_filtered(text, arena, None)
}

pub(crate) fn read_filtered<'a>(text: &'a [u8], arena: &'a Bump, root: Option<&std::path::Path>) -> Res<N<'a>> {
    let mut r = Reader { text, at: 0, arena, place: ("", 0), told: (None, 0),
        project: root.map(|p| format!("{}/", norm_slash(&p.to_string_lossy()).trim_end_matches('/'))),
        discard: false, signature: false };
    match r.value()? {
        Value::Node(n) => Ok(n),
        _ => Err("Clang's listing is not a tree.".into()),
    }
}

struct Reader<'a> {
    project: Option<String>,
    discard: bool,
    /// Inside the parameters of a system function, of which only the default values are kept.
    signature: bool,
    text: &'a [u8],
    at: usize,
    arena: &'a Bump,
    place: (&'a str, i64),
    /// The place that a `# line` note gives, for a file that was prepared first.
    told: (Option<&'a str>, i64),
}

enum Value<'a> {
    Text(&'a str),
    Yes(bool),
    Node(N<'a>),
    List(List<'a, N<'a>>),
}

impl<'a> Reader<'a> {
    fn wrong<T>(&self) -> Res<T> {
        Err(format!("Clang's listing cannot be read at byte {}.", self.at))
    }

    fn next(&mut self) -> u8 {
        while self.text.get(self.at).is_some_and(|c| c.is_ascii_whitespace()) {
            self.at += 1;
        }
        self.text.get(self.at).copied().unwrap_or(0)
    }

    fn string(&mut self) -> Res<&'a str> {
        self.at += 1;
        let start = self.at;
        let Some(n) = memchr::memchr2(b'"', b'\\', &self.text[start..]) else { return self.wrong() };
        self.at += n;
        if self.text[self.at] == b'"' {
            let raw = &self.text[start..self.at];
            self.at += 1;
            return std::str::from_utf8(raw).or_else(|_| Ok(self.arena.alloc_str(&String::from_utf8_lossy(raw))));
        }
        while self.text.get(self.at).is_some_and(|c| *c != b'"') {
            self.at += if self.text[self.at] == b'\\' { 2 } else { 1 };
        }
        self.at += 1;
        let Some(raw) = self.text.get(start - 1..self.at) else { return self.wrong() };
        let text: String = serde_json::from_slice(raw).or_else(|_| self.wrong())?;
        Ok(self.arena.alloc_str(&text))
    }

    fn value(&mut self) -> Res<Value<'a>> {
        match self.next() {
            b'"' => Ok(Value::Text(self.string()?)),
            b'{' => self.object(),
            b'[' => {
                self.at += 1;
                let mut all = List::new_in(self.arena);
                loop {
                    match self.next() {
                        b']' => { self.at += 1; return Ok(Value::List(all)); }
                        b',' => self.at += 1,
                        _ => if let Value::Node(n) = self.value()? { all.push(n) },
                    }
                }
            }
            0 => self.wrong(),
            _ => {
                let start = self.at;
                while self.text.get(self.at).is_some_and(|c| !matches!(c, b',' | b'}' | b']') && !c.is_ascii_whitespace()) {
                    self.at += 1;
                }
                match &self.text[start..self.at] {
                    b"true" => Ok(Value::Yes(true)),
                    b"false" | b"null" => Ok(Value::Yes(false)),
                    b"" => self.wrong(),
                    number => Ok(Value::Text(std::str::from_utf8(number).unwrap_or(""))),
                }
            }
        }
    }

    fn object(&mut self) -> Res<Value<'a>> {
        self.at += 1;
        let (mut n, mut kids, mut names) = (Node::default(), List::new_in(self.arena), List::new_in(self.arena));
        loop {
            match self.next() {
                b'}' => { self.at += 1; break; }
                b',' => { self.at += 1; continue; }
                b'"' => {}
                _ => return self.wrong(),
            }
            let key = self.string()?;
            if self.next() != b':' {
                return self.wrong();
            }
            self.at += 1;
            let first = self.next();
            match key {
                "loc" if first == b'{' => { n.loc = self.place()?; continue; }
                "range" if first == b'{' => { (n.begin, n.end) = self.range()?; continue; }
                "type" if first == b'{' => { (n.qual, n.desugared) = self.type_()?; continue; }
                // Keep external signatures and referenced declarations. No draft consumes
                // the implementation of a system function. Still read its locations since
                // Clang omits repeated filenames in the following nodes.
                "inner" if !self.discard && matches!(n.kind, "FunctionDecl" | "CXXMethodDecl" | "CXXConstructorDecl" | "CXXDestructorDecl")
                    && self.project.as_ref().is_some_and(|root| !is_user_file(n.loc.file, root)) => {
                    let first = kids.len();
                    self.signature(&mut kids)?;
                    names.push((key, first, kids.len()));
                    continue;
                }
                _ => {}
            }
            match self.value()? {
                Value::Text(x) => match key {
                    "kind" => n.kind = x,
                    "id" => n.id = x,
                    "name" => n.name = Some(x),
                    "value" => n.value = Some(x),
                    "opcode" => n.opcode = x,
                    "castKind" => n.cast = x,
                    "storageClass" => n.storage = x,
                    "valueCategory" => n.category = x,
                    "tagUsed" => n.tag = x,
                    "aliasee" => n.aliasee = x,
                    "targetLabelDeclId" => n.label = x,
                    "previousDecl" => n.previous = x,
                    "parentDeclContextId" => n.parent = x,
                    "explicitlyDefaulted" => n.is_defaulted = x == "default",
                    "declId" | "referencedMemberDecl" => n.decl_id = x,
                    "mangledName" => n.mangled = x,
                    "access" => n.access = x,
                    "scopedEnumTag" => n.is_scoped_enum = !x.is_empty(),
                    "init" => n.init = true,
                    "qualType" => n.qual = x, // `argType` and the like: a part that is only a type
                    "desugaredQualType" => n.desugared = Some(x),
                    _ => {}
                },
                Value::Yes(x) => match key {
                    "value" => n.value = Some(if x { "true" } else { "false" }),
                    "variadic" => n.variadic = x,
                    "inline" => n.inline = x,
                    "isBitfield" => n.bit_field = x,
                    "completeDefinition" => n.complete = x,
                    "isArrow" => n.arrow = x,
                    "isPostfix" => n.postfix = x,
                    "hasInit" => n.has_init = x,
                    "hasVar" => n.has_var = x,
                    "isImplicit" => n.is_implicit = x,
                    "isVirtual" | "virtual" => n.is_virtual = x,
                    "isOverride" => n.is_override = x,
                    "isPure" | "pure" => n.is_pure = x,
                    "isConst" => n.is_const = x,
                    "isStatic" => n.is_static = x,
                    "hasInClassInitializer" => n.init = x,
                    "isDeleted" | "explicitlyDeleted" => n.is_deleted = x,
                    "isDefaulted" => n.is_defaulted = x,
                    "constexpr" => n.constexpr = x,
                    "scopedEnumTag" => n.is_scoped_enum = x,
                    _ => {}
                },
                _ if self.discard => {}
                Value::Node(x) => { names.push((key, kids.len(), kids.len() + 1)); kids.push(x); }
                Value::List(x) => { names.push((key, kids.len(), kids.len() + x.len())); kids.extend(x); }
            }
        }
        if self.discard { return Ok(Value::Yes(false)); }
        if self.signature && n.kind == "ParmVarDecl" && !n.init {
            return Ok(Value::Node(&PARAMETER));
        }
        (n.kids, n.names) = (kids.into_bump_slice(), names.into_bump_slice());
        Ok(Value::Node(self.arena.alloc(n)))
    }

    /// What is in a system function: its parameters, so that they can be counted, and their default values.
    fn signature(&mut self, kids: &mut List<'a, N<'a>>) -> Res<()> {
        if self.next() != b'[' {
            return self.wrong();
        }
        self.at += 1;
        loop {
            match self.next() {
                b']' => { self.at += 1; return Ok(()); }
                b',' => self.at += 1,
                0 => return self.wrong(),
                _ => {
                    let head = &self.text[self.at..self.text.len().min(self.at + 160)];
                    let kind = memchr::memmem::find(head, b"\"kind\"").map(|i| &head[i + 6..]);
                    let parameter = kind.is_some_and(|k| {
                        let k: Vec<u8> = k.iter().copied().filter(|c| !c.is_ascii_whitespace()).collect();
                        k.starts_with(b":\"ParmVarDecl\"")
                    });
                    (self.signature, self.discard) = (parameter, !parameter);
                    let value = self.value()?;
                    (self.signature, self.discard) = (false, false);
                    if let Value::Node(n) = value { kids.push(n) }
                }
            }
        }
    }

    /// The parts of an object, one after the other. `f` reads the value of each.
    fn each(&mut self, mut f: impl FnMut(&mut Self, &'a str) -> Res<()>) -> Res<()> {
        self.at += 1;
        loop {
            match self.next() {
                b'}' => { self.at += 1; return Ok(()); }
                b',' => self.at += 1,
                b'"' => {
                    let key = self.string()?;
                    if self.next() != b':' {
                        return self.wrong();
                    }
                    self.at += 1;
                    self.next();
                    f(self, key)?;
                }
                _ => return self.wrong(),
            }
        }
    }

    fn type_(&mut self) -> Res<(&'a str, Option<&'a str>)> {
        let mut out = ("", None);
        self.each(|r, key| {
            if let Value::Text(x) = r.value()? {
                match key { "qualType" => out.0 = x, "desugaredQualType" => out.1 = Some(x), _ => {} }
            }
            Ok(())
        })?;
        Ok(out)
    }

    fn range(&mut self) -> Res<(Place<'a>, Place<'a>)> {
        let mut out = (Place::default(), Place::default());
        self.each(|r, key| {
            match key { "begin" => out.0 = r.place()?, "end" => out.1 = r.place()?, _ => { r.value()?; } }
            Ok(())
        })?;
        Ok(out)
    }

    /// One place. For something that a macro wrote, that is where the macro is used.
    fn place(&mut self) -> Res<Place<'a>> {
        let (mut p, mut used) = (Place::default(), None);
        let (mut file, mut line, mut told, mut length) = (None, None, (None, None), None);
        self.each(|r, key| {
            match key {
                "expansionLoc" => { used = Some(r.place()?); return Ok(()); }
                "spellingLoc" => { r.place()?; return Ok(()); }
                // This is metadata, not an AST node. Allocating a Node for every
                // includedFrom would retain millions of unused objects in the arena.
                "includedFrom" if r.next() == b'{' => return r.each(|r, _| r.value().map(|_| ())),
                _ => {}
            }
            let Value::Text(x) = r.value()? else { return Ok(()) };
            let number = x.parse::<i64>().ok();
            match key {
                "file" => file = Some(x),
                "line" => line = number,
                "presumedFile" => told.0 = Some(x),
                "presumedLine" => told.1 = number,
                "offset" => p.offset = number.unwrap_or(0) as usize,
                "tokLen" => length = number,
                "col" => p.col = number,
                _ => {}
            }
            Ok(())
        })?;
        if let Some(used) = used {
            return Ok(used);
        }
        if let Some(n) = length {
            (self.place.0, self.place.1) = (file.unwrap_or(self.place.0), line.unwrap_or(self.place.1));
            if file.is_some() && told.0.is_none() {
                self.told = (None, 0);
            } else {
                (self.told.0, self.told.1) = (told.0.or(self.told.0), told.1.unwrap_or(self.told.1));
            }
            (p.file, p.line) = match self.told.0 { Some(f) if !f.is_empty() => (f, self.told.1), _ => self.place };
            p.length = n as usize;
        }
        Ok(p)
    }
}

/// A tree in few bytes: all texts once, and then the nodes, each with only what it has.
pub(crate) fn pack(root: N<'_>) -> Vec<u8> {
    #[derive(Default)]
    struct Packer<'a> {
        known: std::collections::HashMap<&'a str, u64>,
        texts: Vec<&'a str>,
        out: Vec<u8>,
    }
    impl<'a> Packer<'a> {
        fn number(&mut self, mut v: u64) {
            while v >= 128 {
                self.out.push(v as u8 | 128);
                v >>= 7;
            }
            self.out.push(v as u8);
        }
        fn text(&mut self, t: &'a str) {
            let next = self.texts.len() as u64;
            let at = *self.known.entry(t).or_insert(next);
            if at == next {
                self.texts.push(t);
            }
            self.number(at);
        }
        fn place(&mut self, p: &Place<'a>) {
            self.text(p.file);
            for v in [p.line as u64, p.col.map_or(0, |c| c as u64 + 1), p.offset as u64, p.length as u64] {
                self.number(v);
            }
        }
        fn node(&mut self, n: N<'a>) {
            let texts = texts_of(n);
            self.number(texts.iter().enumerate().fold(0, |m, (i, t)| m | (u64::from(t.is_some()) << i)));
            for t in texts.into_iter().flatten() {
                self.text(t);
            }
            let mut copy = *n;
            self.number(marks_of(&mut copy).iter().enumerate().fold(0, |m, (i, b)| m | (u64::from(**b) << i)));
            for p in [&n.loc, &n.begin, &n.end] {
                self.place(p);
            }
            self.number(n.names.len() as u64);
            for (name, from, to) in n.names {
                self.text(name);
                self.number(*from as u64);
                self.number(*to as u64);
            }
            self.number(n.kids.len() as u64);
            for k in n.kids {
                self.node(k);
            }
        }
    }
    let mut p = Packer::default();
    p.node(root);
    let nodes = std::mem::take(&mut p.out);
    p.number(p.texts.len() as u64);
    for t in std::mem::take(&mut p.texts) {
        p.number(t.len() as u64);
        p.out.extend_from_slice(t.as_bytes());
    }
    p.out.extend(nodes);
    p.out
}

fn texts_of<'a>(n: N<'a>) -> [Option<&'a str>; 18] {
    let some = |t: &'a str| (!t.is_empty()).then_some(t);
    [some(n.kind), some(n.id), n.name, some(n.qual), n.desugared, n.value, some(n.opcode), some(n.cast), some(n.storage), some(n.category),
        some(n.tag), some(n.aliasee), some(n.label), some(n.decl_id), some(n.previous), some(n.parent), some(n.mangled), some(n.access)]
}

fn marks_of<'n>(n: &'n mut Node<'_>) -> [&'n mut bool; 19] {
    [&mut n.init, &mut n.variadic, &mut n.inline, &mut n.bit_field, &mut n.complete, &mut n.arrow, &mut n.postfix, &mut n.has_init, &mut n.has_var,
        &mut n.is_implicit, &mut n.is_virtual, &mut n.is_override, &mut n.is_pure, &mut n.is_const, &mut n.is_static, &mut n.is_deleted,
        &mut n.is_defaulted, &mut n.constexpr, &mut n.is_scoped_enum]
}

/// `long` as `long long`, for a system where both have 64 bits. On Windows `long` has 32.
fn long_is_long_long(ty: &str) -> Option<String> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let (mut out, mut last, mut changed) = (String::new(), 0, false);
    let mut before = "";
    let mut words = ty.match_indices("long").filter(|(i, _)| !ty[..*i].ends_with(word) && !ty[i + 4..].starts_with(word)).peekable();
    while let Some((i, _)) = words.next() {
        let rest = ty[i + 4..].trim_start();
        let two = before == "long" && ty[last..i].trim().is_empty();
        out.push_str(&ty[last..i + 4]);
        last = i + 4;
        let next = words.peek().is_some_and(|(n, _)| ty[last..*n].trim().is_empty());
        if !two && !next && !rest.strip_prefix("double").is_some_and(|r| !r.starts_with(word)) {
            out.push_str(" long");
            changed = true;
        }
        before = "long";
    }
    out.push_str(&ty[last..]);
    changed.then_some(out)
}

/// The opposite of `pack`. None when the bytes are not a whole tree. `long64`: from a system where `long` has 64 bits.
pub(crate) fn unpack<'a>(bytes: &'a [u8], arena: &'a Bump, long64: bool) -> Option<N<'a>> {
    struct Unpacker<'a> {
        bytes: &'a [u8],
        at: usize,
        texts: Vec<&'a str>,
        /// Types to be written another way.
        other: std::collections::HashMap<&'a str, &'a str>,
        arena: &'a Bump,
    }
    impl<'a> Unpacker<'a> {
        fn number(&mut self) -> Option<u64> {
            let (mut v, mut shift) = (0u64, 0);
            loop {
                let b = *self.bytes.get(self.at)?;
                self.at += 1;
                v |= u64::from(b & 127) << shift;
                if b < 128 {
                    return Some(v);
                }
                shift += 7;
                if shift > 63 {
                    return None;
                }
            }
        }
        fn text(&mut self) -> Option<&'a str> {
            let at = self.number()?;
            self.texts.get(at as usize).copied()
        }
        fn ty(&self, t: &'a str) -> &'a str {
            self.other.get(t).copied().unwrap_or(t)
        }
        fn place(&mut self) -> Option<Place<'a>> {
            Some(Place {
                file: self.text()?,
                line: self.number()? as i64,
                col: self.number()?.checked_sub(1).map(|c| c as i64),
                offset: self.number()? as usize,
                length: self.number()? as usize,
            })
        }
        fn node(&mut self) -> Option<N<'a>> {
            let has = self.number()?;
            let mut t = [None; 18];
            for (i, t) in t.iter_mut().enumerate() {
                if has >> i & 1 == 1 {
                    *t = Some(self.text()?);
                }
            }
            let or = |i: usize| t[i].unwrap_or("");
            let mut n = Node {
                kind: or(0), id: or(1), name: t[2], qual: self.ty(or(3)), desugared: t[4].map(|t| self.ty(t)), value: t[5], opcode: or(6), cast: or(7), storage: or(8),
                category: or(9), tag: or(10), aliasee: or(11), label: or(12), decl_id: or(13), previous: or(14), parent: or(15),
                mangled: or(16), access: or(17), ..Node::default()
            };
            let marks = self.number()?;
            for (i, m) in marks_of(&mut n).into_iter().enumerate() {
                *m = marks >> i & 1 == 1;
            }
            (n.loc, n.begin, n.end) = (self.place()?, self.place()?, self.place()?);
            let mut names = List::new_in(self.arena);
            for _ in 0..self.number()? {
                names.push((self.text()?, self.number()? as usize, self.number()? as usize));
            }
            let count = self.number()? as usize;
            if names.iter().any(|x| x.1 > x.2 || x.2 > count) {
                return None;
            }
            let mut kids = List::new_in(self.arena);
            for _ in 0..count {
                kids.push(self.node()?);
            }
            (n.kids, n.names) = (kids.into_bump_slice(), names.into_bump_slice());
            Some(self.arena.alloc(n))
        }
    }
    let mut u = Unpacker { bytes, at: 0, texts: Vec::new(), other: Default::default(), arena };
    for _ in 0..u.number()? {
        let len = u.number()? as usize;
        let text = std::str::from_utf8(bytes.get(u.at..u.at.checked_add(len)?)?).ok()?;
        u.at += len;
        u.texts.push(text);
        if long64 && let Some(other) = long_is_long_long(text) {
            u.other.insert(text, arena.alloc_str(&other));
        }
    }
    let root = u.node()?;
    (u.at == bytes.len()).then_some(root)
}

/// Counts reported by `prune_system_headers`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PruneStats {
    pub total_top: usize,
    pub kept_top: usize,
    pub dropped_top: usize,
}

fn norm_slash(s: &str) -> String {
    s.replace('\\', "/").to_lowercase()
}

/// True when `file` appears to belong to `source_root` (or the main unnamed TU) rather than a system/external header.
fn is_user_file(file: &str, root_lower: &str) -> bool {
    if file.is_empty() || file == "<stdin>" || file == "<command line>" {
        return true;
    }
    let norm = norm_slash(file);
    if norm.contains("/microsoft visual studio/")
        || norm.contains("/windows kits/")
        || norm.contains("/externals/")
        || norm.contains("/third_party/")
        || norm.contains("/toolchains/llvm/")
    {
        return false;
    }
    if root_lower.is_empty() {
        return true;
    }
    norm.starts_with(root_lower)
}

/// Collects declaration IDs referenced anywhere inside a node subtree.
fn collect_refs<'a>(node: N<'a>, out: &mut std::collections::HashSet<&'a str>) {
    for x in walk(node) {
        if !x.decl_id.is_empty() {
            out.insert(x.decl_id);
        }
        if let Some(r) = x.refers()
            && !r.id.is_empty()
        {
            out.insert(r.id);
        }
    }
}

/// Indexes declaration IDs inside a top-level subtree so transitive references keep their defining decl.
fn index_decl_ids<'a>(node: N<'a>, idx: usize, map: &mut std::collections::HashMap<&'a str, Vec<usize>>) {
    for x in walk(node) {
        if !x.id.is_empty() && x.kind.ends_with("Decl") {
            map.entry(x.id).or_default().push(idx);
        }
    }
}

/// Drops top-level system/external declarations that are not transitively referenced by any user declaration.
/// Preserves the structure of `TranslationUnitDecl` and recursively compacts `NamespaceDecl` / `LinkageSpecDecl` blocks.
pub fn prune_system_headers<'a>(root: N<'a>, source_root: &std::path::Path, arena: &'a Bump) -> (N<'a>, PruneStats) {
    use std::collections::{HashMap, HashSet, VecDeque};
    let mut root_lower = norm_slash(&source_root.to_string_lossy());
    if !root_lower.is_empty() && !root_lower.ends_with('/') {
        root_lower.push('/');
    }
    let items = root.inner();
    let total_top = items.len();
    let mut by_id: HashMap<&'a str, Vec<usize>> = HashMap::new();
    let mut keep = vec![false; total_top];
    let mut queue = VecDeque::new();

    for (i, item) in items.iter().enumerate() {
        index_decl_ids(item, i, &mut by_id);
        if is_user_file(item.loc.file, &root_lower) {
            keep[i] = true;
            queue.push_back(i);
        }
    }
    // Propagate keep flags through transitively referenced declaration IDs (e.g. std:: types/helpers used by user code).
    let mut seen_ids: HashSet<&'a str> = HashSet::new();
    while let Some(i) = queue.pop_front() {
        let mut refs = HashSet::new();
        collect_refs(items[i], &mut refs);
        for id in refs {
            if !seen_ids.insert(id) {
                continue;
            }
            if let Some(owners) = by_id.get(id) {
                for &owner in owners {
                    if !keep[owner] {
                        keep[owner] = true;
                        queue.push_back(owner);
                    }
                }
            }
        }
    }
    let mut kept: List<'a, N<'a>> = List::new_in(arena);
    let mut dropped_top = 0usize;
    for (i, item) in items.iter().enumerate() {
        if keep[i] {
            kept.push(*item);
        } else {
            dropped_top += 1;
        }
    }
    let kept_top = kept.len();
    let new_root = arena.alloc(root.with(arena, &[("inner", kept.into_bump_slice())]));
    (new_root, PruneStats { total_top, kept_top, dropped_top })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_has_64_bits_where_the_system_says_so() {
        let to = |t: &str| super::long_is_long_long(t).unwrap_or_default();
        assert_eq!(to("const unsigned long &"), "const unsigned long long &");
        assert_eq!(to("std::map<long, long long, unsigned long>"), "std::map<long long, long long, unsigned long long>");
        assert_eq!((to("long long").as_str(), to("long double").as_str(), to("A::longer").as_str()), ("", "", ""));
    }

    #[test]
    fn prunes_unreferenced_system_decls_and_keeps_referenced_ones() {
        let json = br#"{
          "kind": "TranslationUnitDecl",
          "id": "0x1",
          "inner": [
            {"id": "0x10", "kind": "CXXRecordDecl", "name": "UnusedStd", "loc": {"file": "C:/Program Files/Microsoft Visual Studio/18/Community/VC/Tools/MSVC/include/vector", "line": 1, "tokLen": 1}},
            {"id": "0x20", "kind": "FunctionDecl", "name": "used_helper", "loc": {"file": "C:/Program Files/Microsoft Visual Studio/18/Community/VC/Tools/MSVC/include/utility", "line": 2, "tokLen": 1}},
            {"id": "0x30", "kind": "CXXMethodDecl", "name": "run", "isVirtual": true, "isConst": true, "access": "public", "mangledName": "?run@Foo@@UEBAHXZ", "loc": {"file": "C:/src/core/foo.cpp", "line": 5, "tokLen": 3},
              "inner": [{"id": "0x31", "kind": "DeclRefExpr", "referencedDecl": {"id": "0x20", "kind": "FunctionDecl", "name": "used_helper"}}]}
          ]
        }"#;
        let arena = Bump::new();
        let tree = read(json, &arena).unwrap();
        let (pruned, stats) = prune_system_headers(tree, std::path::Path::new("C:/src"), &arena);
        assert_eq!(stats, PruneStats { total_top: 3, kept_top: 2, dropped_top: 1 });
        let packed = pack(pruned);
        let again = unpack(&packed, &arena, false).unwrap();
        assert_eq!(format!("{pruned:?}"), format!("{again:?}"));
        assert!(unpack(&packed[..packed.len() - 1], &arena, false).is_none());
        let names: Vec<&str> = pruned.inner().iter().map(|n| n.name()).collect();
        assert_eq!(names, vec!["used_helper", "run"]);
        let m = pruned.inner()[1];
        assert!(m.is_cpp_method());
        assert!(m.is_virtual && m.is_const);
        assert_eq!(m.access, "public");
        assert_eq!(m.mangled, "?run@Foo@@UEBAHXZ");
    }
}
