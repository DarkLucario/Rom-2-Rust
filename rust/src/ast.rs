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
#[derive(Clone, Copy, Default)]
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
    pub init: bool,
    pub variadic: bool,
    pub inline: bool,
    pub bit_field: bool,
    pub complete: bool,
    pub arrow: bool,
    pub postfix: bool,
    pub has_init: bool,
    pub has_var: bool,
    pub loc: Place<'a>,
    pub begin: Place<'a>,
    pub end: Place<'a>,
    /// Everything below it, in the order in which clang printed it: `inner` is one part of it.
    pub(crate) kids: &'a [&'a Node<'a>],
    pub(crate) names: &'a [(&'a str, usize, usize)],
}

pub type N<'a> = &'a Node<'a>;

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
    let mut r = Reader { text, at: 0, arena, place: ("", 0), told: (None, 0) };
    match r.value()? {
        Value::Node(n) => Ok(n),
        _ => Err("Clang's listing is not a tree.".into()),
    }
}

struct Reader<'a> {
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
                    "declId" => n.decl_id = x,
                    "init" => n.init = true,
                    "qualType" => n.qual = x, // `argType` and the like: a part that is only a type
                    "desugaredQualType" => n.desugared = Some(x),
                    _ => {}
                },
                Value::Yes(x) => match key {
                    "variadic" => n.variadic = x,
                    "inline" => n.inline = x,
                    "isBitfield" => n.bit_field = x,
                    "completeDefinition" => n.complete = x,
                    "isArrow" => n.arrow = x,
                    "isPostfix" => n.postfix = x,
                    "hasInit" => n.has_init = x,
                    "hasVar" => n.has_var = x,
                    _ => {}
                },
                Value::Node(x) => { names.push((key, kids.len(), kids.len() + 1)); kids.push(x); }
                Value::List(x) => { names.push((key, kids.len(), kids.len() + x.len())); kids.extend(x); }
            }
        }
        (n.kids, n.names) = (kids.into_bump_slice(), names.into_bump_slice());
        Ok(Value::Node(self.arena.alloc(n)))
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
            (self.told.0, self.told.1) = (told.0.or(self.told.0), told.1.unwrap_or(self.told.1));
            (p.file, p.line) = match self.told.0 { Some(f) if !f.is_empty() => (f, self.told.1), _ => self.place };
            p.length = n as usize;
        }
        Ok(p)
    }
}
