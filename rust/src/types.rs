//! Turns C types into the comparison engine's descriptions and into Rust types with exactly the same layout.
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use indexmap::IndexMap;

use crate::ast::{N, walk_all};
use crate::source::{Fit, Source, re};

const RUST_WORDS: &str = " as async await box break const continue crate dyn else enum extern false final fn for if impl in let loop match mod move mut priv pub ref return static struct trait true type unsafe use virtual where while yield try macro abstract become do override typeof unsized union gen ";

/// A name of C as Rust allows it. It never allows the four at the end, even with r#.
pub fn ident(name: &str) -> String {
    if RUST_WORDS.contains(&format!(" {name} ")) { format!("r#{name}") } else if matches!(name, "self" | "Self" | "super" | "crate") { format!("{name}_") } else { name.into() }
}

/// Each letter that no name can have becomes "_".
pub fn plain_name(text: &str) -> String {
    text.chars().map(|c| if c.is_alphanumeric() || c == '_' { c } else { '_' }).collect()
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum T<'a> {
    /// How many bytes, and whether it can be negative.
    Int(i64, bool),
    Float(i64),
    Bool,
    Void,
    /// To what, and whether that is constant.
    Ptr(Rc<T<'a>>, bool),
    Arr(Rc<T<'a>>, i64),
    Rec(&'a str),
    Enum(&'a str),
    /// A struct that this file does not know from inside.
    Opaque(&'a str),
    /// A pointer to a function.
    Fn(&'a str),
}

/// How a type is made up.
#[derive(Clone)]
pub enum Shape<'a> {
    Enum,
    /// Name, type, and the width of a bit field.
    Fields(Vec<(&'a str, T<'a>, Option<i64>)>),
    Bytes(Vec<Spot<'a>>),
}

/// A field of a struct that is kept as raw bytes.
#[derive(Clone)]
pub struct Spot<'a> {
    /// How C reaches it.
    pub name: String,
    pub text: &'a str,
    /// 0 when it is no bit field.
    pub bits: i64,
    pub signed: bool,
}

/// What the compiler says about each type, in the order of `Types::order`: its size, its alignment, and where its fields are, in bytes and in bits.
#[derive(Default, Clone)]
pub struct Layout {
    pub size: Vec<i64>,
    pub align: Vec<i64>,
    pub offset: Vec<Vec<i64>>,
    pub bit: Vec<Vec<i64>>,
}

const BITS: &str = "/// `n` bits that start at bit `at`.
pub fn bits_get(bytes: &[u8], at: usize, n: usize) -> u64 {
    let mut v = 0u128;
    for i in at / 8..=(at + n - 1) / 8 { v |= (bytes[i] as u128) << ((i - at / 8) * 8); }
    (v >> (at % 8)) as u64 & (!0u64 >> (64 - n))
}
pub fn bits_set(bytes: &mut [u8], at: usize, n: usize, v: u64) {
    for i in 0..n { let (byte, bit) = ((at + i) / 8, (at + i) % 8); bytes[byte] = bytes[byte] & !(1 << bit) | (((v >> i & 1) as u8) << bit); }
}
/// A bit field of a struct that is kept as raw bytes: its first bit, its width, and whether it can be negative.
#[derive(Clone, Copy)]
pub struct BitField(pub usize, pub usize, pub bool);
impl BitField {
    unsafe fn bytes<'a, T>(self, p: *const T) -> &'a mut [u8] { std::slice::from_raw_parts_mut((p as *mut u8).add(self.0 / 8), (self.0 % 8 + self.1 + 7) / 8) }
    pub unsafe fn get<T>(self, p: *const T) -> i32 { let v = bits_get(self.bytes(p), self.0 % 8, self.1); if self.2 { ((v << (64 - self.1)) as i64 >> (64 - self.1)) as i32 } else { v as i32 } }
    pub unsafe fn set<T>(self, p: *mut T, v: i32) { bits_set(self.bytes(p), self.0 % 8, self.1, v as u64); }
}";

#[derive(Default)]
pub struct Types<'a> {
    /// C names for types that have none.
    pub given: Vec<String>,
    /// Descriptions of types without a name.
    pub plain: IndexMap<String, String>,
    /// Function pointer types, for which the engine has stand-ins.
    pub fns: IndexMap<&'a str, usize>,
    pub c: HashMap<&'a str, Shape<'a>>,
    /// Records and enums, in the order made.
    pub order: Vec<&'a str>,
    busy: HashSet<&'a str>,
    aligned: HashSet<&'a str>,
}

/// The type of one item, and how many there are.
pub fn flat<'t, 'a>(mut t: &'t T<'a>) -> (&'t T<'a>, i64) {
    let mut n = 1;
    while let T::Arr(inner, m) = t {
        (n, t) = (n * m, inner);
    }
    (t, n)
}

fn table<'a>(mut inner: T<'a>, sizes: &str) -> T<'a> {
    re!(NUMBER, r"\d+");
    for n in NUMBER.find_iter(sizes).collect::<Vec<_>>().iter().rev() {
        inner = T::Arr(Rc::new(inner), n.as_str().parse().unwrap_or(0));
    }
    inner
}

/// Without `[]` and `[0]`, which say nothing.
fn no_length(sizes: &str) -> String {
    sizes.replace("[]", "").replace("[0]", "")
}

fn width(f: N) -> i64 {
    walk_all(f.inner()).find(|x| matches!(x.kind, "ConstantExpr" | "IntegerLiteral")).and_then(|x| x.number()).unwrap_or(0) as i64
}

impl<'a> Types<'a> {
    /// The type text, with a name in place of a struct that has none. `place` is C code for a value of the whole type.
    pub fn named(&mut self, src: &mut Source<'a>, text: &'a str, place: &str, key: &str) -> &'a str {
        re!(NAMELESS, r"\b(struct|union|enum) \((?:unnamed|anonymous) .*?:\d+:\d+\)");
        let Some(node) = src.nameless(text) else { return text };
        let mut place = place.to_owned();
        for _ in text.matches('*') {
            place = format!("(*{place})");
        }
        for _ in text.matches('[') {
            place = format!("({place})[0]");
        }
        let key: &'a str = src.arena.alloc_str(key);
        if !src.records.contains_key(key) && !src.enums.contains_key(key) {
            if node.kind == "EnumDecl" { &mut src.enums } else { &mut src.records }.insert(key, node);
            self.given.push(format!("typedef __typeof__((0, {place})) {key};"));
        }
        src.arena.alloc_str(&NAMELESS.replace_all(text, regex::NoExpand(key)))
    }

    pub fn resolve(&mut self, src: &mut Source<'a>, text: &str) -> Fit<T<'a>> {
        re!(NOISE, r"\b(volatile|restrict|__restrict|__unaligned)\b");
        re!(SPACES, r"\s+");
        re!(FUNCTION, r"\A[^()]*\(\*\s*(?:const)?\s*(?:\[(\d+)\])?\)\(.*\)\z");
        re!(STAR, r"\(\*[^)]*\)");
        re!(TO_POINTER, r"\A([^()]*)\((\*[* const]*?) ?\*(?: ?const)?\)(\(.*\))\z");
        re!(TABLE_OF, r"\A([^()]*)\((\*[* const]*?) ?((?:\[\d+\])+)\)(\(.*\))\z");
        re!(TABLE_TO, r"\A([^()]*)\((\*[* const]*?) ?((?:\[\d+\])+)\)((?:\[\d*\])+)\z");
        re!(TO_TO_TABLE, r"\A([^()]*)\((\*[* const]*?) ?\*(?: ?const)?\)((?:\[\d*\])+)\z");
        re!(TO_TABLE, r"\A([^()]*)\(\*(?: ?const)?\)((?:\[\d*\])+)\z");
        re!(TABLE, r"\A(.*?)((?:\[\d+\])+)\z");
        re!(LAST_CONST, r"\*\s*const\z");
        re!(FIRST_CONST, r"\Aconst\b");
        re!(CONST, r"\bconst\b");
        let ptr = |t, c| Ok(T::Ptr(Rc::new(t), c));
        let t = NOISE.replace_all(text, " ");
        let t = SPACES.replace_all(&t, " ").trim().to_owned();
        if let Some(m) = FUNCTION.captures(&t) {
            let f = T::Fn(src.arena.alloc_str(&STAR.replace(&t, "(*)")));
            return Ok(match m.get(1) { Some(n) => T::Arr(Rc::new(f), n.as_str().parse().unwrap_or(0)), None => f });
        }
        if let Some(m) = TO_POINTER.captures(&t) { // a pointer to a function pointer, or to a pointer to one
            return ptr(self.resolve(src, &format!("{}({}){}", &m[1], &m[2], &m[3]))?, m[2].ends_with("const"));
        }
        if let Some(m) = TABLE_OF.captures(&t).or_else(|| TABLE_TO.captures(&t)) { // a table of those, or of pointers to tables
            return Ok(table(self.resolve(src, &format!("{}({}){}", &m[1], &m[2], &m[4]))?, &m[3]));
        }
        if let Some(m) = TO_TO_TABLE.captures(&t) { // a pointer to a pointer to a table
            return ptr(self.resolve(src, &format!("{}({}){}", &m[1], &m[2], &m[3]))?, m[2].ends_with("const"));
        }
        if let Some(m) = TO_TABLE.captures(&t) { // a pointer to a table
            return ptr(self.resolve(src, &format!("{}{}", m[1].trim(), no_length(&m[2])))?, m[1].contains("const"));
        }
        if t.contains('(') && !t.contains("(unnamed") && !t.contains("(anonymous") {
            return Err(format!("the type {text}"));
        }
        if let Some(m) = TABLE.captures(&t) {
            return Ok(table(self.resolve(src, &m[1])?, &m[2]));
        }
        let t = LAST_CONST.replace(&t, "*").trim().to_owned();
        if let Some(inner) = t.strip_suffix('*') {
            let inner = inner.trim();
            let constant = FIRST_CONST.is_match(inner) && !inner.contains('*') || inner.ends_with("const");
            return ptr(self.resolve(src, inner)?, constant);
        }
        let t = CONST.replace_all(&t, "");
        let t: &str = &SPACES.replace_all(t.trim(), " ");
        match t {
            "void" => return Ok(T::Void),
            "_Bool" | "bool" => return Ok(T::Bool),
            "char" | "signed char" => return Ok(T::Int(1, true)),
            "unsigned char" => return Ok(T::Int(1, false)),
            "short" => return Ok(T::Int(2, true)),
            "unsigned short" | "wchar_t" => return Ok(T::Int(2, false)),
            "int" | "long" => return Ok(T::Int(4, true)),
            "unsigned int" | "unsigned long" => return Ok(T::Int(4, false)),
            "long long" | "__int64" => return Ok(T::Int(8, true)),
            "unsigned long long" | "unsigned __int64" => return Ok(T::Int(8, false)),
            "float" => return Ok(T::Float(4)),
            "double" => return Ok(T::Float(8)),
            _ => {}
        }
        if let Some((key, (under, owned))) = src.typedefs.get_key_value(t).map(|x| (*x.0, *x.1)) {
            let node = owned.and_then(|o| src.tags.get(o).copied());
            if let Some(node) = node.filter(|n| (n.complete || n.kind == "EnumDecl") && n.name().is_empty() && !under.contains(['*', '['])) {
                return self.tagged(src, key, node);
            }
            return self.resolve(src, under);
        }
        if let Some((key, node)) = src.records.get_key_value(t).or_else(|| src.enums.get_key_value(t)).map(|x| (*x.0, *x.1)) {
            return self.tagged(src, key, node);
        }
        if (t.starts_with("struct ") || t.starts_with("union ")) && !t.contains('(') {
            return Ok(T::Opaque(src.arena.alloc_str(t)));
        }
        if t.starts_with("enum (") && let Some(node) = src.nameless(t) { // written inside a function: only a number there
            let low = node.inner().iter().flat_map(|c| walk_all(c.inner())).filter(|x| x.kind == "ConstantExpr").filter_map(|x| x.number()).any(|v| v < 0);
            return Ok(T::Int(4, low));
        }
        Err(format!("the type {text}"))
    }

    fn tagged(&mut self, src: &mut Source<'a>, key: &'a str, node: N<'a>) -> Fit<T<'a>> {
        if node.kind == "EnumDecl" {
            if !self.c.contains_key(key) {
                self.c.insert(key, Shape::Enum);
                self.order.push(key);
            }
            return Ok(T::Enum(key));
        }
        if self.c.contains_key(key) || !self.busy.insert(key) {
            return Ok(T::Rec(key));
        }
        let mark = self.order.len();
        let made = if node.tag == "union" { Err("a union".into()) } else { self.fields_of(src, key, node) };
        let shape = match made {
            Ok(fields) => Shape::Fields(fields),
            Err(_) => { // keep it as raw bytes with named positions
                self.forget(mark);
                Shape::Bytes(self.places(src, node, ""))
            }
        };
        self.c.insert(key, shape);
        self.busy.remove(key);
        self.order.push(key);
        Ok(T::Rec(key))
    }

    /// Without the types that were made after this moment.
    pub fn forget(&mut self, mark: usize) {
        for k in self.order.drain(mark..) {
            self.c.remove(k);
        }
    }

    /// The fields of a record that is kept as raw bytes, also those in records without a name.
    fn places(&mut self, src: &mut Source<'a>, node: N<'a>, start: &str) -> Vec<Spot<'a>> {
        let (mut out, mut inside): (Vec<Spot>, Option<N>) = (vec![], None);
        for f in node.inner() {
            let record = inside.filter(|x| x.kind == "RecordDecl");
            match f.kind {
                "RecordDecl" | "EnumDecl" => {
                    inside = Some(f);
                    if !f.name().is_empty() {
                        src.top(f);
                    }
                }
                "FieldDecl" if f.name().is_empty() => if let Some(r) = record { out.extend(self.places(src, r, start)) },
                "FieldDecl" => {
                    let nameless = f.qual.contains("unnamed") || f.qual.contains("anonymous");
                    let mut signed = false;
                    if !nameless {
                        let mark = self.order.len(); // the port gets the types of the fields too
                        match self.resolve(src, f.qual) {
                            Ok(t) => {
                                signed = matches!(t, T::Int(_, true));
                                if self.desc(flat(&t).0).is_err() {
                                    self.forget(mark);
                                }
                            }
                            Err(_) => self.forget(mark),
                        }
                    }
                    out.push(Spot { name: format!("{start}{}", f.name()), text: if nameless { "" } else { f.qual }, bits: if f.bit_field { width(f) } else { 0 }, signed });
                    if nameless && !f.qual.contains("(*") && let Some(r) = record {
                        out.extend(self.places(src, r, &format!("{start}{}{}.", f.name(), "[0]".repeat(f.qual.matches('[').count()))));
                    }
                }
                _ => {}
            }
        }
        out
    }

    pub fn fields_of(&mut self, src: &mut Source<'a>, key: &'a str, node: N<'a>) -> Fit<Vec<(&'a str, T<'a>, Option<i64>)>> {
        let mut fields = vec![];
        for f in node.inner() {
            match f.kind {
                "EnumDecl" => { src.top(f); continue; }
                "RecordDecl" if !f.name().is_empty() => { src.top(f); continue; }
                "AlignedAttr" => { self.aligned.insert(key); continue; } // it only says where the struct may stand, its fields are as always
                "FieldDecl" => {}
                x if x.ends_with("Comment") => continue,
                _ => return Err("a special struct".into()),
            }
            if f.name().is_empty() || f.inner().iter().any(|a| matches!(a.kind, "PackedAttr" | "AlignedAttr")) {
                return Err("a special field".into());
            }
            let short = format!("{}_{}", plain_name(key.rsplit(' ').next().unwrap_or(key)), f.name());
            let text = self.named(src, f.qual, &format!("(({key} *)0)->{}", f.name()), &short);
            let t = self.resolve(src, text)?;
            if matches!(flat(&t).0, T::Void | T::Opaque(_)) {
                return Err("an unfinished type".into());
            }
            if f.bit_field && !matches!(t, T::Int(..) | T::Enum(_) | T::Bool) {
                return Err("a special bit field".into());
            }
            fields.push((f.name(), t, f.bit_field.then(|| width(f))));
        }
        if fields.is_empty() { Err("an empty struct".into()) } else { Ok(fields) }
    }

    // ---- C side ----

    pub fn tag(key: &str) -> String {
        format!("T_{}", plain_name(key))
    }

    /// The engine tells kinds of buffers apart by the address of their description. So each one exists once, and never on the stack.
    fn once(&mut self, text: String) -> String {
        let next = self.plain.len();
        format!("&{}", self.plain.entry(text).or_insert_with(|| format!("TP_{next}")))
    }

    pub fn desc(&mut self, t: &T<'a>) -> Fit<String> {
        let text = match t {
            T::Int(size, sign) => format!("{{K_INT,{size},{}}}", *sign as u8),
            T::Float(size) => format!("{{K_FLOAT,{size},1}}"),
            T::Bool => "{K_BOOL,1,0}".into(),
            T::Fn(text) => {
                let next = self.fns.len();
                format!("{{K_FN,8,0,0,0,0,0,KL_{}}}", self.fns.entry(text).or_insert(next))
            }
            T::Ptr(to, constant) => {
                let inner = if matches!(**to, T::Void | T::Opaque(_)) { "0".into() } else { self.desc(flat(to).0)? };
                format!("{{K_PTR,8,{},{inner}}}", *constant as u8)
            }
            T::Rec(key) | T::Enum(key) => return Ok(format!("&{}", Self::tag(key))),
            T::Void => return Err("a void".into()),
            T::Opaque(_) => return Err("a opaque".into()),
            T::Arr(..) => return Err("a arr".into()),
        };
        Ok(self.once(text))
    }

    /// The description of these fields, and functions that set the bit fields among them.
    pub fn fields(&mut self, fields: &[(&'a str, T<'a>, Option<i64>)], ctype: &str) -> Fit<(String, String)> {
        let (mut rows, mut setters) = (vec![], vec![]);
        for (name, t, bits) in fields {
            let (one, n) = flat(t);
            let one = self.desc(one)?;
            if let Some(bits) = bits.filter(|b| *b != 0) {
                let f = format!("set_{}_{name}", plain_name(ctype));
                setters.push(format!("static void {f}(void *p, unsigned long long v) {{ (({ctype} *)p)->{name} = v; }}"));
                rows.push(format!("{{\"{name}\",0,{one},1,{bits},{f}}}"));
            } else {
                rows.push(format!("{{\"{name}\",offsetof({ctype},{name}),{one},{n}}}"));
            }
        }
        Ok((rows.join(", "), setters.join("\n")))
    }

    /// Fill fields with restricted representations after the raw bytes. In
    /// particular, both C _Bool and Rust bool need a byte equal to 0 or 1.
    fn typed_fields(&mut self, src: &mut Source<'a>, k: &str, spots: &[Spot<'a>]) -> Fit<Vec<String>> {
        let mut rows = vec![];
        for s in spots {
            if s.bits != 0 || s.text.is_empty() || s.name.contains('.') {
                continue;
            }
            let Ok(t) = self.resolve(src, &s.text.replacen("[]", "[0]", 1)) else { continue };
            let (one, count) = flat(&t);
            let mut one = one.clone();
            match &one {
                T::Ptr(to, constant) => if let T::Rec(key) | T::Enum(key) = flat(to).0 && !self.c.contains_key(key) { // not a type that this card works with: any memory does
                    one = T::Ptr(Rc::new(T::Int(1, false)), *constant);
                },
                T::Fn(_) | T::Bool => {}
                T::Rec(key) if self.c.contains_key(key) => {}
                _ => continue,
            }
            rows.push(format!("{{\"{0}\",offsetof({k},{0}),{1},{count}}}", s.name, self.desc(&one)?));
        }
        Ok(rows)
    }

    pub fn c_tables(&mut self, src: &mut Source<'a>) -> Fit<String> {
        re!(ODD, r"\W+");
        let (byte, mut out) = (self.desc(&T::Int(1, false))?, vec![]);
        let mut i = 0;
        while let Some(k) = self.order.get(i).copied() { // describing one type can bring up more
            i += 1;
            let tag = Self::tag(k);
            let spots = match &self.c[k] {
                Shape::Enum => {
                    out.push(format!("static const Ty {tag} = {{K_INT, sizeof({k}), 1, 0, 0, 0, \"{k}\"}};"));
                    continue;
                }
                Shape::Fields(fields) => {
                    let fields = fields.clone();
                    let (rows, setters) = self.fields(&fields, k)?;
                    out.extend([setters, format!("static const Fld F{tag}[] = {{{rows}}};"), format!("static const Ty {tag} = {{K_REC, sizeof({k}), 0, 0, F{tag}, {}, \"{k}\"}};", fields.len())]);
                    continue;
                }
                Shape::Bytes(spots) => spots.clone(),
            };
            let put = |n: &str| format!("put_{tag}_{}", ODD.replace_all(n, "_"));
            out.extend(spots.iter().filter(|s| s.bits != 0).map(|s| format!("static void {}(void *p, unsigned long long v) {{ (({k} *)p)->{} = v; }}", put(&s.name), s.name)));
            let inside = self.typed_fields(src, k, &spots)?;
            let mut rows: Vec<String> = spots.iter().map(|s| if s.bits != 0 { format!("{{\"{}\",0,{byte},0,{},{}}}", s.name, s.bits, put(&s.name)) } else { format!("{{\"{0}\",offsetof({k},{0}),{byte},0}}", s.name) }).collect();
            if spots.is_empty() {
                rows.push("{0}".into());
            }
            rows.push(format!("{{\"bytes\",0,(const Ty[]){{{{K_INT,1,0}}}},sizeof({k})}}"));
            let count = rows.len() + inside.len();
            rows.extend(inside);
            out.push(format!("static const Fld F{tag}[] = {{{}}};", rows.join(", ")));
            out.push(format!("static const Ty {tag} = {{K_REC, sizeof({k}), 0, 0, F{tag}, {count}, \"{k}\"}};"));
        }
        let mut all = self.given.clone();
        all.extend(self.order.iter().map(|k| format!("static const Ty {};", Self::tag(k))));
        all.extend(self.plain.iter().map(|(text, name)| format!("static const Ty {name} = {text};")));
        all.extend(out);
        let list = |f: &dyn Fn(&str) -> String| if self.order.is_empty() { "0".into() } else { self.order.iter().map(|k| f(k)).collect::<Vec<_>>().join(", ") };
        all.push(format!("const Ty *const rom2rust_types[] = {{{}}};", list(&|k| format!("&{}", Self::tag(k)))));
        all.push(format!("const int rom2rust_aligns[] = {{{}}};", list(&|k| format!("_Alignof({k})"))));
        all.push(format!("const int rom2rust_ntypes = {};", self.order.len()));
        all.retain(|x| !x.is_empty());
        Ok(all.join("\n"))
    }

    // ---- Rust side ----

    pub fn name(key: &str) -> String {
        ident(key.rsplit(' ').next().unwrap_or(key))
    }

    /// The Rust type. `path` stands before the names of the original's own types.
    pub fn rust(t: &T, path: &str) -> String {
        match t {
            T::Int(size, sign) => format!("{}{}", if *sign { "i" } else { "u" }, size * 8),
            T::Float(size) => format!("f{}", size * 8),
            T::Bool => "bool".into(),
            T::Fn(_) => "usize".into(),
            T::Void | T::Opaque(_) => "core::ffi::c_void".into(),
            T::Ptr(to, constant) => format!("{}{}", if *constant { "*const " } else { "*mut " }, Self::rust(to, path)),
            T::Arr(of, n) => format!("[{}; {n}]", Self::rust(of, path)),
            T::Rec(key) | T::Enum(key) => format!("{path}{}", Self::name(key)),
        }
    }

    pub fn size(t: &T<'a>, sizes: &HashMap<&'a str, i64>) -> i64 {
        match t {
            T::Int(size, _) | T::Float(size) => *size,
            T::Bool => 1,
            T::Ptr(..) | T::Fn(_) => 8,
            T::Arr(of, n) => n * Self::size(of, sizes),
            T::Rec(key) | T::Enum(key) => sizes[key],
            T::Void | T::Opaque(_) => 0,
        }
    }

    /// Each type as Rust writes it, by name.
    pub fn rust_items(&self, src: &Source<'a>, layout: &Layout) -> IndexMap<String, String> {
        re!(ODD, r"\W+");
        let sizes: HashMap<&str, i64> = self.order.iter().copied().zip(layout.size.iter().copied()).collect();
        let mut out = IndexMap::new();
        for (i, k) in self.order.iter().enumerate() {
            let (name, size, align) = (Self::name(k), layout.size[i], layout.align[i]);
            let fields = match &self.c[k] {
                Shape::Enum => {
                    let values = enum_values(src, k); // an enum without negative values is unsigned, as GCC does it
                    let kind = if values.iter().any(|v| v.1 < 0) { "i" } else { "u" };
                    let list: String = values.iter().map(|(n, v)| format!("\npub const {}: {name} = {v};", ident(n))).collect();
                    out.insert(name.clone(), format!("pub type {name} = {kind}{};{list}", size * 8));
                    continue;
                }
                Shape::Bytes(spots) => {
                    let (mut rows, bitty): (IndexMap<String, String>, _) = (IndexMap::new(), spots.iter().any(|s| s.bits != 0));
                    for (s, (at, bit)) in spots.iter().zip(layout.offset[i].iter().zip(&layout.bit[i])) {
                        let about = if !s.text.is_empty() && s.bits == 0 { format!("    /// {}\n", s.text) } else { String::new() };
                        let what = if s.bits != 0 { format!("BitField = BitField({bit}, {}, {});", s.bits, s.signed) } else { format!("usize = {at};") };
                        rows.entry(ODD.replace_all(&s.name, "_").into_owned()).or_insert(format!("{about}    pub const NAME: {what}"));
                    }
                    let places: Vec<String> = rows.iter().map(|(n, row)| row.replacen("NAME", &ident(n), 1)).collect();
                    let mut more = String::new();
                    if bitty {
                        out.insert("bits".into(), BITS.into());
                        more = format!("/// Reach a bit field with {name}::FIELD.get(p) and {name}::FIELD.set(p, value), where p points to the {name}.\n");
                    }
                    out.insert(name.clone(), format!("/// Raw bytes: it holds a union or special layout. Reach a field with its position: (p as *mut u8).add({name}::FIELD) as *mut TYPE\n{more}#[repr(C, align({align}))]\n#[derive(Clone, Copy)]\npub struct {name}(pub [u8; {size}]);\n#[allow(non_upper_case_globals)]\nimpl {name} {{\n{}\n}}", places.join("\n")));
                    continue;
                }
                Shape::Fields(fields) => fields,
            };
            let (mut body, mut access) = (vec![], vec![]);
            let (mut end, mut run) = (0, None); // the first byte after the last plain field, and the bytes that a row of bit fields shares
            for (j, (fname, t, bits)) in fields.iter().enumerate() {
                let Some(bits) = bits.filter(|b| *b != 0) else {
                    body.push(format!("    pub {}: {},", ident(fname), Self::rust(t, "")));
                    (end, run) = (layout.offset[i][j] + Self::size(t, &sizes), None);
                    continue;
                };
                let run: &String = run.get_or_insert_with(|| {
                    let stop = (j..fields.len()).find(|n| fields[*n].2.is_none_or(|b| b == 0)).map_or(size, |n| layout.offset[i][n]);
                    let run = format!("bits_{}", body.len());
                    body.push(format!("    /// Holds the bit fields below. Use their functions.\n    pub {run}: [u8; {}],", stop - end));
                    run
                });
                let at = layout.bit[i][j] - end * 8;
                let sign = match t { T::Int(_, s) => *s, T::Enum(key) => enum_values(src, key).iter().any(|v| v.1 < 0), _ => false };
                // C turns a bit field narrower than int into a signed int before any maths
                let ret = if *t == T::Bool { "bool".into() } else if bits < 32 { "i32".into() } else { Self::rust(t, "") };
                let mut raw = format!("bits_get(&self.{run}, {at}, {bits})");
                if sign {
                    raw = format!("((({raw} << {0}) as i64) >> {0})", 64 - bits);
                }
                let get = if ret == "bool" { format!("{raw} != 0") } else { format!("{raw} as {ret}") };
                access.push(format!("    pub fn {}(&self) -> {ret} {{ {get} }}\n    pub fn set_{fname}(&mut self, v: {ret}) {{ bits_set(&mut self.{run}, {at}, {bits}, v as u64); }}", ident(fname)));
            }
            let mut more = String::new();
            if !access.is_empty() {
                out.insert("bits".into(), BITS.into());
                more = format!("\nimpl {name} {{\n{}\n}}", access.join("\n"));
            }
            let aligned = if !access.is_empty() || self.aligned.contains(k) { format!(", align({align})") } else { String::new() };
            out.insert(name.clone(), format!("#[repr(C{aligned})]\n#[derive(Clone, Copy)]\npub struct {name} {{\n{}\n}}{more}", body.join("\n")));
        }
        out
    }
}

/// The names of an enum with their values.
pub fn enum_values<'a>(src: &Source<'a>, key: &str) -> Vec<(&'a str, i128)> {
    let node = src.enums.get(key).copied().or_else(|| src.tags.get(src.typedefs.get(key)?.1?).copied());
    let mut value = -1;
    node.into_iter().flat_map(|n| n.inner()).filter(|c| c.kind == "EnumConstantDecl").map(|c| {
        value = walk_all(c.inner()).filter(|x| x.kind == "ConstantExpr").find_map(|x| x.number()).unwrap_or(value + 1);
        (c.name(), value)
    }).collect()
}
