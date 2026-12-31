//! Compare pure integer functions against the original translation unit.
//! Results are per function. Sampling cannot certify an entire source card.
use super::*;
use crate::{ast::N, common::which};

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
pub(super) struct Check {
    name: String,
    cases: usize,
    exhaustive: bool,
    attempts: usize,
    error: Option<String>,
    rust: String,
    /// The original that it was compared with. A match stays one while this and the Rust are the same.
    #[serde(default)]
    unit: String,
}

impl Check {
    pub(super) fn passed(&self) -> bool {
        self.error.is_none() && self.cases > 0
    }
}

fn candidate(n: N<'_>) -> bool {
    let params: Vec<_> = n
        .inner()
        .iter()
        .filter(|p| p.kind == "ParmVarDecl")
        .collect();
    if !(1..=2).contains(&params.len()) || n.variadic || n.name().starts_with("operator") {
        return false;
    }
    let Some(body) = n.inner().iter().find(|p| p.kind == "CompoundStmt") else {
        return false;
    };
    fn pure(n: N<'_>, params: &[&N<'_>]) -> bool {
        let ok = match n.kind {
            "DeclRefExpr" => n
                .refers()
                .is_some_and(|p| params.iter().any(|q| !q.id.is_empty() && q.id == p.id)),
            "BinaryOperator" => matches!(
                n.opcode,
                "+" | "-"
                    | "*"
                    | "&"
                    | "|"
                    | "^"
                    | "=="
                    | "!="
                    | "<"
                    | "<="
                    | ">"
                    | ">="
                    | "&&"
                    | "||"
                    | ">>"
                    | "<<"
            ),
            "UnaryOperator" => matches!(n.opcode, "!" | "~" | "-"),
            "IfStmt"
            | "CompoundStmt"
            | "ReturnStmt"
            | "IntegerLiteral"
            | "CXXBoolLiteralExpr"
            | "ImplicitCastExpr"
            | "CXXStaticCastExpr"
            | "CStyleCastExpr"
            | "ConditionalOperator"
            | "ParenExpr" => true,
            _ => false,
        };
        ok && n.inner().iter().all(|x| pure(x, params))
    }
    pure(body, &params)
}

fn collect<'a>(scope: N<'a>, want: &str, prefix: &str, out: &mut Vec<(String, N<'a>)>) {
    for n in scope.inner() {
        match n.kind {
            "NamespaceDecl" if !n.name().is_empty() => {
                collect(n, want, &format!("{prefix}{}::", n.name()), out)
            }
            "LinkageSpecDecl" => collect(n, want, prefix, out),
            "FunctionDecl"
                if !n.loc.file.is_empty() && draft_cpp::in_target(n, want) && candidate(n) =>
            {
                out.push((format!("{prefix}{}", n.name()), n))
            }
            _ => (),
        }
    }
}

fn run(cmd: &[OsString], dir: &Path) -> Res<String> {
    let result = leash::output(cmd, dir, 90)?;
    if result.code == 0 {
        Ok(result.text)
    } else {
        Err(format!(
            "exit {} {}",
            result.code,
            result.text.chars().take(800).collect::<String>()
        ))
    }
}

/// One function to compare: its name in C++, its Rust, its name there, the bits of what it takes, and what it gives.
#[derive(Clone, Copy)]
struct Pair<'t> {
    qualified: &'t str,
    rs: &'t str,
    name: &'t str,
    bits: &'t [u32],
    ret: &'t str,
}

impl Pair<'_> {
    fn cases(&self) -> usize {
        let total = self.bits.iter().sum::<u32>();
        if total <= 16 { 1usize << total } else { 4096 }
    }

    /// The Rust, and a function that runs it next to original number `i`.
    fn piece(&self, i: usize) -> String {
        let Pair { rs, name, bits, ret, .. } = self;
        let cases = self.cases();
        let make = if bits.iter().sum::<u32>() <= 16 {
            format!("let x=i & {}; let y=i >> {};", (1u64 << bits[0]) - 1, bits[0])
        } else {
            "let x=mix(i); let y=mix(i/64 + i%64*64);".into()
        };
        let params = if bits.len() == 2 { "x as _, y as _" } else { "x as _" };
        format!(
            r#"
{rs}
unsafe extern "C" {{ fn original{i}(x:u64,y:u64)->u64; }}
fn mix(i:u64)->u64{{
    const EDGES:[u64;16]=[0,1,2,7,15,31,63,127,128,255,256,32767,65535,2147483647,4294967295,u64::MAX];
    if i%64<16 {{return EDGES[(i%64) as usize]}}
    i.wrapping_mul(0x9E3779B97F4A7C15).rotate_left(19)
}}
pub fn run_all(){{
    for i in 0..{cases}u64 {{
        {make}
        let expected=unsafe{{original{i}(x,y)}};
        let actual:{ret}={name}({params});
        assert_eq!(expected,actual as u64,"input {{x}} {{y}}");
    }}
    println!("matched {cases}");
}}"#
        )
    }
}

fn check(dir: &Path, clang: &Path, flags: &[OsString], source: &Path, pairs: &[Pair<'_>], debug: bool) -> Res<()> {
    check_with("#pragma init_seg(\".unused\")\n", dir, clang, flags, source, pairs, debug)
}

/// Compares all in one program. It fails as a whole: who wants to know which one it was asks for each alone.
/// `start` stands before the original: what is to happen with its global objects.
fn check_with(start: &str, dir: &Path, clang: &Path, flags: &[OsString], source: &Path, pairs: &[Pair<'_>], debug: bool) -> Res<()> {
    let path = source.to_string_lossy().replace('\\', "/");
    // Global objects of the unit are not set up: that may call what is missing
    // here, and the compared functions only use their own arguments. Windows
    // starts what is in its own section, and nothing reads this one.
    let in_c = flags.windows(2).any(|f| f[0] == "-x" && f[1] == "c");
    let (names, of) = if in_c { ("", "") } else { ("extern \"C\" ", "::") };
    let mut cpp = format!("{start}#include \"{path}\"\n");
    for (i, p) in pairs.iter().enumerate() {
        let args = if p.bits.len() == 2 { "x,y" } else { "x" };
        cpp += &format!("{names}unsigned long long original{i}(unsigned long long x,unsigned long long y) {{return (unsigned long long){of}{}({args});}}\n", p.qualified);
    }
    write_text(&dir.join("original.cpp"), &cpp)?;
    let mut cmd = crate::cmd![clang];
    cmd.extend_from_slice(flags);
    if !in_c {
        cmd.extend(crate::cmd!["-std=c++20"]);
    }
    cmd.extend(crate::cmd![
        "-O2",
        "-ffunction-sections",
        "-fdata-sections",
        "-fno-autolink",
        "-fsanitize=undefined",
        "-fsanitize-trap=undefined",
        "-c",
        "original.cpp",
        "-o",
        "original.obj"
    ]);
    run(&cmd, dir)?;
    let mut code = "#![allow(warnings, dangerous_implicit_autorefs)]\n".to_owned();
    if let [one] = pairs {
        code += &format!("{}\nfn main(){{ run_all(); }}\n", one.piece(0));
    } else {
        for (i, p) in pairs.iter().enumerate() {
            code += &format!("mod m{i} {{ {} }}\n", p.piece(i));
        }
        code += &format!("fn main(){{ {} }}\n", (0..pairs.len()).map(|i| format!("m{i}::run_all(); ")).collect::<String>());
    }
    write_text(&dir.join("verify.rs"), &code)?;
    let rustc = which("rustc").ok_or("missing rustc")?;
    let opt = if debug { "0" } else { "2" };
    run(
        &crate::cmd![
            rustc,
            "--edition=2024",
            "verify.rs",
            "-C",
            format!("opt-level={opt}"),
            "-C",
            "overflow-checks=yes",
            "-C",
            "link-arg=original.obj",
            // Other functions of the unit may call what another file defines.
            // The compared ones call nothing, so those calls never run.
            "-C",
            "link-arg=/FORCE:UNRESOLVED",
            "-o",
            "verify.exe"
        ],
        dir,
    )?;
    let output = run(&crate::cmd![dir.join("verify.exe")], dir)?;
    let want: Vec<String> = pairs.iter().map(|p| format!("matched {}", p.cases())).collect();
    if output.lines().map(str::trim).filter(|l| !l.is_empty()).ne(want.iter().map(String::as_str)) {
        return Err("missing completion marker".into());
    }
    Ok(())
}

/// What earlier comparisons in this project showed, in the file that a run writes for each source file.
pub(super) fn earlier(evidence: &Path) -> Vec<Check> {
    fs::read(evidence).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| serde_json::from_value(v["checks"].clone()).ok()).unwrap_or_default()
}

/// What the original unit is: all that Clang read of it, and how it was read.
pub(super) fn unit_key(raw: &[u8], clang: &Path, flags: &[OsString]) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(include_bytes!("verify.rs")); // another way to compare asks again
    hash.update(raw);
    for part in std::iter::once(clang.as_os_str()).chain(flags.iter().map(OsString::as_os_str)) {
        hash.update(part.to_string_lossy().as_bytes());
        hash.update([0]);
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// `want` is the file whose functions are compared, as Clang spells it. `source`
/// is what gets compiled: the same file, or the `.cpp` that includes the header.
pub(super) fn verify(
    tree: N<'_>,
    source: &Path,
    want: &str,
    clang: &Path,
    flags: &[OsString],
    draft: &str,
    known: &draft_cpp::Ctx<'_>,
    unit: &str,
    before: &[Check],
) -> Vec<Check> {
    let mut nodes = Vec::new();
    collect(tree, want, "", &mut nodes);
    let mut checks = Vec::new();
    let mut todo: Vec<(String, String, String, Vec<u32>, String)> = Vec::new();
    for (qualified, n) in &nodes {
        if nodes.iter().filter(|(q, _)| q == qualified).count() != 1 {
            continue;
        }
        let mut ctx = known.fork();
        draft_cpp::draft_free_fn(n, None, &mut ctx);
        let rs = ctx.finish().rust_code;
        if rs.contains("crate::") {
            continue; // it needs more of the draft than is compiled here
        }
        let Some(sig) = rs.lines().find(|l| l.starts_with("pub fn ")) else {
            continue;
        };
        let Some(name) = sig["pub fn ".len()..].split('(').next() else { continue };
        let Some((args, ret)) = sig.split_once(") -> ") else {
            continue;
        };
        let ret = ret.trim_end_matches(" {");
        let integral = |ty: &str| {
            matches!(
                ty,
                "u8" | "u16" | "u32" | "u64" | "i8" | "i16" | "i32" | "i64"
            )
        };
        if !integral(ret) && ret != "bool" {
            continue;
        }
        let Some(bits) = args.split_once('(').and_then(|(_, a)| {
            a.split(", ")
                .map(|p| {
                    let ty = p.split_once(": ")?.1;
                    if !integral(ty) {
                        return None;
                    }
                    ty[1..].parse::<u32>().ok()
                })
                .collect::<Option<Vec<_>>>()
        }) else {
            continue;
        };
        let norm = |s: &str| s.lines().map(str::trim).collect::<Vec<_>>().join("\n");
        if !norm(draft).contains(norm(&rs).trim()) {
            continue;
        }
        if let Some(old) = before.iter().find(|c| c.passed() && c.unit == unit && c.name == *qualified && c.rust == rs) {
            checks.push(old.clone());
            continue;
        }
        let (name, ret) = (name.to_owned(), ret.to_owned());
        todo.push((qualified.clone(), rs, name, bits, ret));
    }
    let pairs: Vec<Pair<'_>> = todo.iter().map(|(qualified, rs, name, bits, ret)| Pair { qualified, rs, name, bits, ret }).collect();
    let compare = |pairs: &[Pair<'_>], debug: bool| tempfile::tempdir().map_err(|e| e.to_string())
        .and_then(|dir| check(dir.path(), clang, flags, source, pairs, debug));
    let together = pairs.len() > 1 && compare(&pairs, false).is_ok();
    for p in &pairs {
        let mut record = Check {
            name: p.qualified.to_owned(),
            cases: 0,
            exhaustive: p.bits.iter().sum::<u32>() <= 16,
            attempts: 0,
            error: None,
            rust: p.rs.to_owned(),
            unit: unit.to_owned(),
        };
        for debug in [false, true] {
            record.attempts += 1;
            match if together { Ok(()) } else { compare(&[*p], debug) } {
                Ok(()) => {
                    if record.error.is_none() {
                        record.cases = p.cases();
                    }
                    break;
                }
                Err(reason) => {
                    record.error.get_or_insert(reason);
                }
            }
        }
        checks.push(record);
    }
    checks
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Every function is drafted, then run next to the C++ on the same inputs.
    fn compare(code: &str, cases: &[(&str, &[u32], &str)]) {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("wrap.cpp");
        write_text(&src, code).unwrap();
        let clang = clang_pp().unwrap();
        let mut flags = listing::cpp_target_flags(&clang);
        flags.push("-std=c++20".into());
        if code.contains("#include") {
            flags.extend(crate::common::c_headers().into_iter().flat_map(|h| crate::cmd!["-isystem", h]));
        }
        let raw = listing::dump_cpp_ast(&clang, &flags, &src, tmp.path()).unwrap();
        let arena = bumpalo::Bump::new();
        let tree = ast::read_filtered(&raw, &arena, Some(tmp.path())).unwrap();
        let draft = draft_cpp::draft_unit(tree, Some(&src));
        let rs: String = draft.rust_code.lines().filter(|l| !l.starts_with("#![")).map(|l| format!("{l}\n")).collect();
        assert!(draft.deferred.is_empty(), "{:?}\n{rs}", draft.deferred);
        let wrong: Vec<_> = std::thread::scope(|s| {
            let running: Vec<_> = cases.iter().map(|(name, bits, ret)| {
                let (clang, flags, src, rs) = (&clang, &flags, &src, &rs);
                let dir = tmp.path().join(name);
                s.spawn(move || {
                    fs::create_dir_all(&dir).unwrap();
                    check_with("", &dir, clang, flags, src, &[Pair { qualified: name, rs, name, bits, ret }], false).err().map(|e| format!("{name}: {e}"))
                })
            }).collect();
            running.into_iter().filter_map(|r| r.join().unwrap()).collect()
        });
        assert!(wrong.is_empty(), "{}\n{rs}", wrong.join("\n"));
    }

    #[test]
    fn unsigned_arithmetic_wraps_like_the_original() {
        compare(r#"
unsigned times(unsigned a) { return a * 8; }
unsigned long long sum(unsigned long long a, unsigned long long b) { return a + b; }
unsigned less(unsigned a, unsigned b) { return a - b * 3u + 1; }
unsigned from(unsigned a) { return 5u - a; }
unsigned minus(unsigned a) { return -a; }
unsigned char added(unsigned char a, unsigned char b) { unsigned char x = a; x += b; x *= 3; x -= 7; return x; }
unsigned before(unsigned a) { unsigned x = a; unsigned y = x++; return y; }
unsigned after(unsigned a) { unsigned x = a; unsigned y = ++x; return y; }
unsigned down(unsigned a) { unsigned x = a; unsigned y = x--; y -= x; return y; }
unsigned char at(unsigned char a) { unsigned char v[2] = {a, 1}; int i = 0; v[i++] += 200; return v[0]; }
"#, &[
            ("times", &[32], "u32"), ("sum", &[64, 64], "u64"), ("less", &[32, 32], "u32"), ("from", &[32], "u32"), ("minus", &[32], "u32"),
            ("added", &[8, 8], "u8"), ("before", &[32], "u32"), ("after", &[32], "u32"), ("down", &[32], "u32"), ("at", &[8], "u8"),
        ]);
    }

    #[test]
    fn loops_and_switches_go_the_way_of_the_original() {
        compare(r#"
unsigned skips(unsigned char n) { unsigned s = 0; for (unsigned i = 0; i < n; i++) { if (i % 3 == 0) continue; s += i; } return s; }
unsigned until(unsigned char n) { unsigned s = 0, i = 0; do { if (i == 2) continue; s += i * 7; if (s > 90) break; } while (++i < n); return s; }
unsigned falls(unsigned char n) {
    unsigned s = 1;
    switch (n % 7) { case 0: s += 2; case 1: s *= 3; break; case 2: { s += 5; break; } case 3: s = 9; [[fallthrough]]; case 4: return s + 100; default: s = 50; }
    return s;
}
unsigned middle(unsigned char n) { switch (n) { case 1: return 10; default: return 20; case 2: return 30; case 3: case 4: return 40; } }
unsigned shared(unsigned char n) { unsigned s = 0; switch (n) { case 5: default: s = 1; case 6: s += 4; } return s; }
unsigned mixed(unsigned char n) {
    unsigned s = 0;
    for (unsigned i = 0; i < 20; ++i) {
        switch (i % 4) {
        case 0: if (i > n) break; s += 1; break;
        case 1: if (n & 1) continue; s += 10; break;
        case 2: for (unsigned k = 0; k < 5; k++) { if (k == n % 6) break; if (k == 1) continue; s += 100; } break;
        case 3: if (i == n) return s; break;
        }
        s += 1000;
    }
    return s;
}
unsigned chained(unsigned char n) { unsigned a, b, c = 0; a = b = n + 1u; while ((c = c + a) < 300) b += c; a += b -= 2; return a * 3 + b + (c++, c); }
unsigned made(unsigned char n) { unsigned left = n, s = 0; while (unsigned now = left / 2) { s += now; left = now; if (s > 100) break; } switch (unsigned k = s % 3; k) { case 0: s += k + 7; break; case 1: s ^= 5; } return s; }
"#, &["skips", "until", "falls", "middle", "shared", "mixed", "chained", "made"].map(|n| (n, &[8u32][..], "u32")));
    }

    #[test]
    fn pointers_move_and_read_like_the_original() {
        compare(r#"
struct Node { unsigned value; Node* next; };
unsigned table[4] = {3, 5, 7, 11};
static unsigned count = 2;
unsigned total(const unsigned* p, unsigned n) { unsigned s = 0; const unsigned* end = p + n; while (p != end) s = s * 3 + *p++; return s; }
unsigned summed(unsigned char n) { unsigned v[4] = {n, 2, 3, 4}; return total(v, 4) + total(v + 1, 2) + total(&v[2], 1); }
unsigned global(unsigned char n) { table[n % 4] += count; ++count; unsigned r = table[n % 4] + count; table[n % 4] -= --count; return r; }
unsigned linked(unsigned char n) { Node a{n, nullptr}; Node b{5, &a}; unsigned s = 0; for (Node* p = &b; p; p = p->next) { s = s * 10 + p->value; p->value = 1; } return s + a.value; }
unsigned between(unsigned char n) { unsigned v[300]; unsigned* p = v; p += n; unsigned* q = &v[3]; *p = 9; p[1] = 4; --p; return (unsigned)(p - q) + p[1] + *(p + 2) + 1[p]; }
unsigned text(unsigned char n) { const char* s = "h\xc3\xa9llo\n"; const char* t = s; while (*t) ++t; return (unsigned)(t - s) * 1000 + (unsigned char)s[n % 8] + (s[1] < 0); }
unsigned letters(unsigned char n) { char c = 'a'; c += n % 26; return c == 'c' ? 1 : c == '\xff' ? 2 : (unsigned)c; }
unsigned grid(unsigned char n) { unsigned g[3][2] = {{1, 2}, {3, 4}, {5, n}}; unsigned* row = g[2]; row[0] = 6; return g[2][0] * 100 + row[1] + g[n % 3][1]; }
unsigned real(unsigned char n) { float f = n; f = f * 2 + 0.5f; double d = f / 3; return (unsigned)(d * 100) + (f ? 1 : 0); }
"#, &["summed", "global", "linked", "between", "text", "letters", "grid", "real"].map(|n| (n, &[8u32][..], "u32")));
    }

    #[test]
    fn references_mean_the_same_place_as_in_the_original() {
        compare(r#"
struct Cell { unsigned v; Cell& add(unsigned n) { v += n; return *this; } unsigned& place() { return v; } const unsigned& look() const { return v; } };
struct Holder { Cell& cell; const unsigned& seen; Holder(Cell& c) : cell(c), seen(c.v) {} void set(unsigned n) { cell.v = n; } };
struct Pair { Cell& a; unsigned b; };
unsigned slots[4] = {1, 2, 3, 4};
unsigned& slot(unsigned i) { return slots[i % 4]; }
unsigned& larger(unsigned& a, unsigned& b) { if (a > b) return a; return b; }
void swapped(unsigned& a, unsigned& b) { unsigned t = a; a = b; b = t; }
unsigned& operator<<(unsigned& to, const Cell& c) { to = to * 2 + c.v; return to; }
unsigned chain(unsigned char n) { Cell c{n}; c.add(2).add(3).v *= 2; c.place() += 5; return c.look(); }
unsigned kept(unsigned char n) { Cell c{n}; Holder h(c); h.set(n * 3u); h.cell.add(1); return c.v * 10 + h.seen; }
unsigned listed(unsigned char n) { Cell c{n}; Pair p{c, 4}; p.a.v += p.b; return c.v; }
unsigned local(unsigned char n) { unsigned v[3] = {n, 20, 30}; unsigned& r = v[n % 3]; r = 7; const unsigned& k = v[0]; const unsigned& t = n + 1u; v[0]++; return v[0] * 100 + r + k + t + v[1]; }
unsigned given(unsigned char n) { unsigned was = slot(n); slot(n) = 40; unsigned r = slots[n % 4] + was; slot(n) = was; return r; }
unsigned most(unsigned char n) { unsigned a = n, b = 100; larger(a, b) = 1; swapped(a, b); a << Cell{3} << Cell{b}; return a * 1000 + b; }
"#, &["chain", "kept", "listed", "local", "given", "most"].map(|n| (n, &[8u32][..], "u32")));
    }

    #[test]
    fn packs_and_pointers_to_functions_match_the_original() {
        compare(r#"
unsigned sum() { return 0; }
template <class T, class... More> unsigned sum(T first, More... more) { return first + 2 * sum(more...); }
template <class... All> unsigned both(All&&... all) { return sum(all...); }
struct Dial {
    unsigned at;
    void up(unsigned n) { at += n; }
    unsigned read(unsigned k) const { return at * k; }
    unsigned run(void (Dial::*what)(unsigned), unsigned n) { (this->*what)(n); return at; }
};
unsigned twice(unsigned v) { return v * 2; }
unsigned thrice(unsigned v) { return v * 3; }
unsigned through(unsigned (*f)(unsigned), unsigned v) { return f ? f(v) : 77; }
template <class T, class U> struct Later;
struct Base { template <class T, class U> friend class Kit; unsigned b = 2; };
template <class T, class U = unsigned> class Kit { public: struct Part { U n; }; Part made{4}; union { T low; unsigned all; }; unsigned get() { all = 5; return made.n + low; } };
unsigned packed(unsigned char n) { unsigned a = n; return both(a, 3u, a, 5u); }
unsigned dialed(unsigned char n) { Dial d{n}; auto r = &Dial::read; unsigned (Dial::*s)(unsigned) const = r; return d.run(&Dial::up, 3) + (d.*s)(5); }
unsigned pointed(unsigned char n) { unsigned (*f)(unsigned) = n & 1 ? twice : &thrice; return through(f, n) + through(nullptr, n); }
unsigned friendly(unsigned char n) { Kit<unsigned char> k; Kit<unsigned short> m; return k.get() * n + m.get(); }
"#, &["packed", "dialed", "pointed", "friendly"].map(|n| (n, &[8u32][..], "u32")));
    }

    #[test]
    fn usual_containers_do_what_the_original_does() {
        compare(r#"
#include <array>
#include <atomic>
#include <functional>
#include <memory>
#include <span>
#include <optional>
#include <string>
#include <vector>
struct Thing { unsigned v = 3; unsigned up() { return ++v; } };
struct Two { unsigned a, b; Two(unsigned x) : a(x), b(1) {} Two(unsigned x, unsigned char y, unsigned z = 4) : a(x), b(y + z) {} };
struct Call { virtual ~Call() {} virtual unsigned go() = 0; }; struct Named : Call { std::string name; std::shared_ptr<Two> two; unsigned kind; Call* next; Named() : kind(0), next(nullptr) {} Named(const Named&) = default; Named(std::string n, std::shared_ptr<Two> t, unsigned long long k, Call* c) : name(n), two(std::move(t)), kind(k), next(c) {} unsigned go() override { return name.size() * 10 + two->a + kind + (next ? next->go() * 100 : 0); } };
unsigned handed(unsigned char n) { auto a = std::make_shared<Named>("four", std::make_unique<Two>(n, 1u), 3, nullptr); std::shared_ptr<Call> b = std::make_shared<Named>(a->name + "x", a->two, n, a.get()); return b->go(); }
unsigned built(unsigned char n) { auto p = std::make_unique<Two>(n, 7); auto q = std::make_shared<Two>(5u); auto r = q; r->b = n; return p->a * 100 + p->b + q->b; }
unsigned walked(unsigned char n) { std::vector<unsigned> v{1, 2, n}; unsigned s = 0; for (unsigned& x : v) { if (x == 2) continue; x += 1; s += x; } for (auto it = v.begin(); it != v.end(); ++it) s = s * 3 + *it; std::array<unsigned, 3> a{4, 5, 6}; for (const auto& x : a) { s += x; if (x == 5) break; } return s; }
unsigned moved(unsigned char n) { std::vector<unsigned> v{1, n}; std::vector<unsigned> w = std::move(v); std::vector<unsigned> c = w; c[0] = 9; return w[0] * 10 + c[0] + (unsigned)v.size(); }
unsigned listed(unsigned char n) { std::vector<unsigned> v; v.push_back(n); v.push_back(7); v.back() += 2; v.resize(4); v[3] = v.front(); unsigned s = (unsigned)v.size() * 1000; v.pop_back(); if (!v.empty()) s += v[1] + v.data()[0]; v.clear(); return s + (unsigned)v.size(); }
unsigned arrayed(unsigned char n) { std::array<unsigned, 5> a{1, 2, 3}; a[n % 5] = 9; a.back() = 4; unsigned s = a[0] * 10 + a[1] + (unsigned)a.size() + a[4]; a.fill(2); return s + a[3]; }
unsigned maybe(unsigned char n) { std::optional<unsigned> o; unsigned s = o.has_value() ? 1 : 2; if (n > 9) o = n; if (o) s += *o + o.value(); o.reset(); return s + (o ? 100 : 0); }
unsigned owned(unsigned char n) { std::unique_ptr<Thing> p = std::make_unique<Thing>(); p->v = n; unsigned s = p->up() + (*p).v + p.get()->v; p.reset(); return p ? 1 : s; }
unsigned total(std::span<const unsigned> s) { unsigned t = 0; for (unsigned v : s) t = t * 3 + v; return t + (unsigned)s.size(); }
void twice(std::span<unsigned> s) { for (unsigned i = 0; i < s.size(); i++) s[i] *= 2; }
unsigned spans(unsigned char n) { std::vector<unsigned> v{1, 2, n, 4}; twice(v); std::array<unsigned, 3> a{7, n, 9}; twice(a); unsigned c[2] = {n, 3}; return total(v) + total(a) + total({c, 2}) + total(std::span<const unsigned>(v).subspan(1)) + total(std::span<unsigned>(v).first(2)) + v.back(); }
unsigned atoms(unsigned char n) { std::atomic<unsigned> a{n}; a += 3; unsigned s = a++ + ++a; a.store(a.load() - 1); return s * 10 + a; }
std::vector<std::array<unsigned char, 3>> rows() { return {{1, 2, 3}, {4, 5, 6}}; }
unsigned nested(unsigned char n) { auto r = rows(); std::span<std::array<unsigned char, 3>> s = r; s[1][n % 3] = n; return s.data()[1][0] + s.back()[2] * 3u + (unsigned)s.size(); }
unsigned plus(unsigned v) { return v + 1; }
unsigned held(unsigned char n) { std::function<unsigned(unsigned)> f; unsigned s = f ? 1 : 2; f = [&](unsigned v) { s += v; return s * n; }; auto g = f; s += g(3) + f(4); f = plus; s += f(9); std::function<void()> e = nullptr; return e ? 0 : s; }
"#, &["held", "spans", "atoms", "nested", "listed", "arrayed", "maybe", "owned", "built", "handed", "walked", "moved"].map(|n| (n, &[8u32][..], "u32")));
    }

    #[test]
    fn lambdas_share_what_they_take_by_reference() {
        compare(r#"
struct S {
    unsigned a = 1, b = a + 4;
    S() {}
    S(unsigned x) : a(x), b(a * 2) { if (x > 9) { bump(); return; } a += 1; }
    void bump() { b += 7; }
    unsigned f(unsigned n) {
        unsigned k = 2; unsigned& r = k; const unsigned c = 5;
        auto g = [&, n](unsigned x) { k += x; a += 1; return a + k + n + r + c; };
        auto h = [this, k] { return a * k; };
        unsigned s = g(1) + g(2);
        auto deep = [&] { auto in = [&] { k += 3; b += k; }; in(); return k; };
        s += deep();
        return s + k * 100 + h();
    }
};
unsigned shared(unsigned char n) { S s; return s.f(n) + s.a + s.b * 3; }
unsigned built(unsigned char n) { S s(n); return s.a * 1000 + s.b; }
"#, &["shared", "built"].map(|n| (n, &[8u32][..], "u32")));
    }

    #[test]
    fn assignments_calculate_like_the_original() {
        compare(r#"
unsigned g = 3;
unsigned more() { g += 5; return g; }
unsigned order(unsigned char n) { g = n; g += more(); g -= more() * 3; return g; }
unsigned narrow(unsigned char n) { unsigned char b = n; b |= 0x180; b <<= 9; b ^= n; b >>= 1; signed char c = -5; c /= 2; c %= n ? n : 1; unsigned short s = 60000; s += b * 3; bool f = false; f |= n > 3; f &= n != 7; return b + (unsigned)c * 3 + s + f * 1000; }
unsigned mixed(unsigned char n) { int v = n; v *= 1.5; float x = 2.5f; x += n; x -= 1.25; double d = 3; d /= x; return v * 1000 + (unsigned)(x * 4) + (unsigned)(d * 100); }
"#, &["order", "narrow", "mixed"].map(|n| (n, &[8u32][..], "u32")));
    }

    #[test]
    fn variables_keep_what_the_original_keeps() {
        compare(r#"
struct Two { unsigned a = 4; unsigned b; Two(unsigned x) : b(x) {} };
unsigned start() { return 6; }
Two pair(start()); const unsigned table[3] = {1, 5, 9}; constexpr unsigned Rate = 3; const unsigned made = start() * Rate; unsigned count = made;
const unsigned& shown = table[1]; const unsigned* walk = table;
unsigned next(unsigned by) { static unsigned at = 10; static Two own(by); static const unsigned& r = pair.a; at += by; return at + own.b * 100 + r; }
unsigned kept(unsigned char n) { static unsigned times = 0; times = 0; unsigned a = next(0); return next(n) - a + times; }
unsigned globals(unsigned char n) { pair.b = n; pair.a += 1; pair.a -= 1; count = made + n; const unsigned& r = Rate; return pair.b + pair.a * 10 + table[n % 3] + made + count + shown + walk[2] + r; }
unsigned labels(unsigned char n) { switch (n) { case Rate: return 1; case Rate + 1: return 2; case 'a': return 3; case -1 + 8: return 4; default: return 5; } }
"#, &["kept", "globals", "labels"].map(|n| (n, &[8u32][..], "u32")));
    }

    #[test]
    fn plain_values_are_what_they_say() {
        compare(r#"
struct Flags { bool on = true; bool off = false; };
bool yes(unsigned char n) { bool a = true; Flags f; return n > 7 ? a : f.on == f.off; }
bool set(unsigned char n) { Flags f; f.off = true; if (n & 1) f.on = false; return f.on && f.off; }
template <bool up = true> struct Way { bool go() { return up; } };
bool way(unsigned char n) { Way<> a; Way<false> b; return n & 1 ? a.go() : b.go(); }
"#, &["yes", "set", "way"].map(|n| (n, &[8u32][..], "bool")));
    }

    #[test]
    fn pairs_and_limits_are_like_the_original() {
        compare(r#"
#include <utility>
#include <tuple>
#include <functional>
#include <memory>
#include <vector>
#include <limits>
#include <string>
#include <cctype>
#include <optional>
struct Row { std::pair<unsigned, unsigned> at{1, 2}; std::pair<unsigned short, const char*> names[2] = {{(unsigned short)3, "ab"}, {(unsigned short)4, "cd"}}; };
unsigned pairs(unsigned char n) {
    Row r; r.at.first += n; std::pair<unsigned, unsigned> c = r.at; c.second = 9; auto d = std::make_pair(n, 5u); std::pair<unsigned, unsigned> e(d);
    const auto& [x, y] = c; auto* p = &r.at; p->second++;
    return r.at.first * 1000 + r.at.second * 100 + c.second * 10 + d.second + e.first + x + y + r.names[1].first + (unsigned char)r.names[0].second[1];
}
struct Animal { unsigned legs = 4; ~Animal() {} unsigned Legs() { return legs; } }; struct Named { unsigned name = 3; };
unsigned gone = 0; struct Dog : Named, Animal { unsigned tail = 5; ~Dog() { gone += tail; } };
struct Self : std::enable_shared_from_this<Self> { unsigned v = 8; std::shared_ptr<Self> Me() { return shared_from_this(); } std::weak_ptr<Self> Weak() { return weak_from_this(); } };
unsigned pointers(unsigned char n) {
    gone = 0; unsigned r = 0; { std::shared_ptr<Animal> a = std::make_shared<Dog>(); a->legs = n; std::shared_ptr<Dog> d = std::static_pointer_cast<Dog>(a); d->tail += 1; std::shared_ptr<Animal> b; b = d; r += b->Legs() + d->tail + (a == b) + (a != nullptr) + (unsigned)a.use_count() * 10; a = nullptr; b.reset(); d.reset(); r += gone * 100; }
    std::unique_ptr<Named> u; std::unique_ptr<int> i(new int(n)); r += *i + (u == nullptr); std::shared_ptr<int> k = std::move(i); r += *k + !i; std::weak_ptr<int> w = k; r += !w.expired(); { auto l = w.lock(); if (l) *l += 1; } r += *k; k.reset(); r += w.expired() * 7;
    auto s = std::make_shared<Self>(); auto m = s->Me(); m->v = n; auto z = s->Weak().lock(); r += s->v + z->v; std::unique_ptr<unsigned[]> t = std::make_unique<unsigned[]>(4); t[2] = n; return r + t[2] + t[1] + t.get()[2];
}
enum class Mood : unsigned char { Calm, Loud };
struct Any { unsigned v; unsigned kind; Any() : v(9), kind(0) {} template <class T> Any(T x) : v(unsigned(x) + 1), kind(sizeof(T)) {} template <class T> Any(T a, T b) : v(a * b), kind(3) {} static unsigned Of(const Any& a); unsigned Kind() const noexcept; };
unsigned Any::Of(const Any& a) { return a.v * a.Kind(); }
unsigned Any::Kind() const noexcept { return kind; }
template <class T> struct Kept { T value{}; Kept(T v) : value{v} {} };
unsigned odds(unsigned char n) {
    Any a(n); Any b((unsigned short)300); Any c(2u, 5u); const Any none; unsigned x = 4, y = 6; (n > 100 ? x : y) += 10; const Any& pick = n > 50 ? a : b;
    Kept<Mood> m(Mood::Loud); Mood calm{}; std::string s = "ab"; bool same = s == "ab", other = s != std::string("ab"); std::string t = s + "cd"; unsigned r = (unsigned)-1;
    return Any::Of(a) + Any::Of(b) * 3 + c.v + none.v + x * 7 + y * 11 + pick.v + (m.value == Mood::Loud) + unsigned(calm) + same * 2 + other + (t == "abcd") * 50 + (r >> 30);
}
unsigned nearby(unsigned char n) {
    struct Near { unsigned a; unsigned Twice() const noexcept(true) { return a * 2; } }; using Many = std::vector<Near>; enum Way { Up = 3, Down };
    auto p = std::make_shared<Near>(); p->a = n; Many m; m.push_back(*p); m.push_back(Near{4}); Way w = n > 3 ? Up : Down; auto f = [p](unsigned v) { return p->Twice() + v; };
    unsigned r = f(1) + w; for (const Near& x : m) r = r * 3 + x.Twice(); return r;
}
template <class T> unsigned kindof(T v) { if constexpr (sizeof(T) == 1) { return v + 1; } else if constexpr (sizeof(T) == 2) return v * 2; else { unsigned r = v; return r * 3; } }
unsigned filled(unsigned char n) {
    std::vector<unsigned> a(3, n); const unsigned raw[4] = {5, 6, 7, n}; std::vector<unsigned> b(raw, raw + 4); std::vector<unsigned> c(a.begin(), a.end() - 1); const char* t = "hey"; std::string s(t); std::string_view w = t;
    unsigned r = kindof(n) + kindof((unsigned short)n) * 5 + kindof(9u); for (unsigned x : a) r += x; for (unsigned x : b) r = r * 2 + x; return r + c.size() + s.size() * 10 + w.size() + (s == "hey") * 100;
}
template <class... T> unsigned many(T... t) { return sizeof...(T) * 10 + sizeof...(t); } struct Many { template <class A, class... T> unsigned Of(A a, T... t) { return a + sizeof...(T); } };
unsigned packs(unsigned char n) { Many m; return many(n, 2, 3) + many() + m.Of(n) + m.Of(n, 1, 2) * 3; }
struct Pile { unsigned at = 1; template <class T> void Put(T v); template <class T> T Take(); template <class T> void Both(T a, T b) { Put(a); Put(b); } };
template <> inline void Pile::Put(unsigned v) { at += v; }
template <> inline void Pile::Put(unsigned char v) { at += v * 2; }
template <> inline void Pile::Put<unsigned short>(unsigned short v) { Put(unsigned(v)); at *= 3; }
template <> unsigned Pile::Take() { return at / 2; }
template <> bool Pile::Take() { return at % 2; }
unsigned piles(unsigned char n) { Pile p; p.Put(5u); p.Put(n); p.Put((unsigned short)n); p.Both(n, n); unsigned a = p.Take<unsigned>(); return a + p.at * 100 + p.Take<bool>(); }
struct Spot { unsigned a; unsigned b; };
unsigned parts(unsigned char n) {
    Spot s{n, 2}; auto& [x, y] = s; x += 1; y = 7; auto [u, v] = s; u = 100; unsigned t[2] = {n, 5}; auto [c, d] = t; c += 3; auto& [e, f] = t; f = 8;
    std::pair<unsigned, unsigned> list[2] = {{1, n}, {2, 6}}; unsigned sum = 0; for (auto& [k, w] : list) { w += k; sum += w; } for (const auto& [k, w] : list) sum += k * w;
    auto add = [&](unsigned by) { x += by; return x; }; add(2);
    return s.a + s.b * 10 + u + v + c + d + t[0] + t[1] + e + sum;
}
std::tuple<bool, unsigned, unsigned short> three(unsigned char n) { return std::make_tuple(n > 9, n * 3u, (unsigned short)(n + 1)); }
unsigned tuples(unsigned char n) {
    bool a; unsigned b; unsigned short c = 0; std::tie(a, b, std::ignore) = three(n); auto t = three(n + 1); const auto [x, y, z] = three(n + 2); std::tuple<unsigned, unsigned> s{b, y}; std::tie(b, c) = std::make_tuple(b + 1, 4);
    unsigned p = 1, q = n; std::tie(p, q) = std::make_tuple(q, p); std::get<0>(t) = false; auto [k, l] = s;
    return a + b + c * 7 + std::get<1>(t) + std::get<bool>(t) + x + y + z + k + l + p * 100 + (std::tie(p, q) < std::tie(q, b)) + 2 * (std::tie(p, a) == std::tie(q, a));
}
template <class F> struct AtEnd { F f; ~AtEnd() { f(); } };
template <class F> unsigned twice(F&& f, unsigned n) { return f(f(n)); }
template <class F> unsigned kept(F f, unsigned n) { AtEnd<F> a{f}; return n; }
unsigned lambdas(unsigned char n) {
    unsigned sum = n; auto add = [&sum](unsigned by) { sum += by; return sum; }; auto same = add; same(2);
    std::function<int(unsigned char)> f = add; std::function<void(unsigned)> g = [&](unsigned v) { return sum += v; }; g(3); auto done = [&] { sum *= 2; };
    unsigned r = twice(add, 1) + twice([n](unsigned x) { return x * 3 + n; }, 2) + f(4); r += kept(done, 5); { AtEnd<decltype(done)> end{done}; }
    unsigned (*p)(unsigned) = [](unsigned x) { return x + 1; }; return r + sum * 10 + p(1) + [&] { return sum; }();
}
unsigned& picked(unsigned& a, unsigned& b) { return a > b ? a : b; }
struct Pick { unsigned at = 3; unsigned& Of(unsigned by) { at += by; return at; } };
unsigned several(unsigned char n) {
    unsigned sum = 0; auto log = [&](const char* name, const auto& value) { if constexpr (sizeof(value) == 1) sum += value; else sum += value * 3 + name[0]; return sum; }; bool on = n > 5; unsigned r = log("a", on) + log("b", 4u) + log("c", (unsigned short)n) + log("d", n);
    std::function<void(unsigned, unsigned&)> into = [](unsigned v, unsigned& to) { to += v; }; into(n, sum); unsigned x = n, y = 9; unsigned& (*choose)(unsigned&, unsigned&) = picked; choose(x, y) += 100; Pick p; unsigned& (Pick::*of)(unsigned) = &Pick::Of; (p.*of)(2) *= 2;
    std::optional<unsigned> none, some(n), also = std::make_optional(5u); std::optional<unsigned> copy(some); std::optional<std::string> t(std::string("abc")); std::function<unsigned(unsigned)> fn = [](unsigned v) { return v; }; const std::function<unsigned(unsigned)>& f = fn;
    return r + sum + x * 7 + y * 11 + p.at + *some + copy.value() + also.value_or(1) + none.has_value() + t->size() + f(3);
}
unsigned long long limits(unsigned char n) { if (n == 1) return std::numeric_limits<unsigned long long>::max(); if (n == 2) return std::numeric_limits<unsigned>::max(); return std::numeric_limits<short>::max(); }
"#, &[("pairs", &[8][..], "u32"), ("parts", &[8][..], "u32"), ("tuples", &[8][..], "u32"), ("piles", &[8][..], "u32"), ("odds", &[8][..], "u32"), ("nearby", &[8][..], "u32"), ("filled", &[8][..], "u32"), ("packs", &[8][..], "u32"), ("several", &[8][..], "u32"), ("pointers", &[8][..], "u32"), ("lambdas", &[8][..], "u32"), ("limits", &[8][..], "u64")]);
    }

    #[test]
    fn texts_shared_numbers_and_method_pointers_are_like_the_original() {
        compare(r#"
#include <string>
#include <string_view>
#include <atomic>
unsigned texts(unsigned char n) {
    const char* p = "hello"; std::string s; s = p; s += 'x'; s += p; s += std::string("yz"); std::string part(p, 3); std::string many(n % 5, 'q'); char c = 'k';
    std::string t = s + c; t = "abc"; t += t; std::string_view w; w = p; std::string u = p + s; bool same = part == "hel", as = w == p;
    return s.size() + part.size() * 10 + many.size() * 100 + t.size() * 1000 + u.size() * 7 + same + as * 2 + (many == "qq") * 4;
}
struct Flags { std::atomic<bool> on{true}; std::atomic<unsigned> count{3}; unsigned plain = 2; };
struct Table { std::atomic<unsigned> cells[3]; unsigned own = 6; Table() { for (auto& c : cells) c = 0; } };
unsigned shared(unsigned char n) { Flags f; f.count = n; f.count += 2; f.on = n > 9; Table t; t.cells[1] = n; t.cells[1]++; return f.count + f.on * 1000 + f.plain + t.cells[1] * 3 + t.own; }
struct Base { unsigned v = 1; void Set(unsigned& to) { to += v; v = 5; } unsigned Get(unsigned by) { return v * by; } };
struct Child : Base { unsigned w = 2; unsigned Own(unsigned by) { return w + by; } };
struct Table2 { using Step = unsigned(unsigned, Base*); Step* step = nullptr; char name[6] = "ab"; const char* other = "cd"; };
template <unsigned long long N> unsigned counted(const char (&t)[N], unsigned at) { return t[at % N] + N; }
template <class T = unsigned> unsigned chosen(unsigned n) { if constexpr (sizeof(T) == 4) { switch (n & 1) { case 0: return 5; case 1: return n; } } else { if (n > 9) return n * 2; else return 3; } }
unsigned methods(unsigned char n) {
    Child c; c.v = n; unsigned (Child::*f[2])(unsigned) = {&Child::Get, &Child::Own}; void (Child::*g)(unsigned&) = &Base::Set; unsigned out = 3; Child* p = &c;
    using Step = unsigned(unsigned, Base*); Table2 many; many.step = [](unsigned v, Base* b) { return v + b->v; }; Step* one = many.step; out += one(3, &c) + many.step(4, &c);
    const char row[2][4] = {"ab", "c\n"}; static const unsigned char zed[] = "z\xff"; char own[] = "hey"; own[1] = n; out += row[1][1] + zed[1] + sizeof(zed) + own[1] + sizeof own + many.name[1] + many.name[5] + many.other[1];
    unsigned (*h[2])(unsigned char) = {texts, shared}; out += h[n & 1](3); out += counted("PCM8", n) + chosen(n) + chosen<unsigned char>(n);
    unsigned r = (c.*f[0])(3) + (p->*f[1])(4); (c.*g)(out); return r + out * 1000 + c.v;
}
"#, &["texts", "shared", "methods"].map(|n| (n, &[8u32][..], "u32")));
    }

    #[test]
    fn tables_have_the_size_that_a_constant_says() {
        compare(r#"
namespace A { constexpr unsigned N = 3; enum Kind { One, Two, Count }; struct Box { static constexpr unsigned M = 2; unsigned t[M + 1]; unsigned char k[Count][N * 2]; }; }
struct Shape { virtual unsigned at(int) { return 1; } virtual unsigned at(int, int) { return 2; } unsigned own = 5; };
unsigned sized(unsigned char n) { A::Box b{}; unsigned long long big[4ULL] = {1, 2, 3, n}; b.t[2] = n; b.k[1][5] = 7; unsigned short two[5]; return sizeof(A::Box) + sizeof(two) * 1000 + sizeof b.t[0] * 10 + alignof(A::Box) + b.t[2] + b.k[1][5] + (unsigned)big[3]; }
unsigned shaped(unsigned char n) { Shape s; return s.at(1) + s.at(1, 2) + s.own + n; }
"#, &["sized", "shaped"].map(|n| (n, &[8u32][..], "u32")));
    }

    #[test]
    fn the_real_class_decides_which_virtual_method_runs() {
        compare(r#"
struct Plain { unsigned p = 9; };
struct Animal { unsigned legs = 4; virtual ~Animal() {} virtual unsigned noise(unsigned n) = 0; virtual unsigned age() const { return 1; } unsigned ask(unsigned n) { return noise(n) + age(); } virtual Animal* self() { return this; } };
struct Swims { unsigned depth = 7; virtual ~Swims() { } virtual unsigned swim(unsigned n) { return n + depth; } virtual unsigned noise(unsigned n) { return n; } };
struct Dog : Animal { unsigned noise(unsigned n) override { return n * 2 + legs; } Dog* self() override { legs++; return this; } virtual unsigned fetch() { return 30; } };
struct Duck : Plain, Animal, Swims { unsigned own = 100; unsigned noise(unsigned n) override { return n + own + p; } unsigned swim(unsigned n) override { return Swims::swim(n) * 3 + own; } unsigned age() const override { return own; } };
struct Puppy final : Dog { unsigned fetch() override { return Dog::fetch() + 1; } unsigned age() const override { return 0; } unsigned both(unsigned n) { return this->Dog::noise(n) * 100 + noise(n); } unsigned noise(unsigned n) override { return n; } };
unsigned gone = 0;
struct Goes : Animal { unsigned mark; Goes(unsigned m) : mark(m) { gone += age(); } ~Goes() { gone += mark + age(); } unsigned noise(unsigned) override { return 0; } unsigned age() const override { return 5; } };
struct Later : Goes { Later() : Goes(1000) {} unsigned age() const override { return 70; } };
template <class T> struct Box : Animal { T v; Box(T t) : v(t) {} unsigned noise(unsigned n) override { return n + v + sizeof(T); } };
unsigned hear(Animal& a, unsigned n) { return a.ask(n); }
unsigned noises(unsigned char n) { Dog d; Duck k; Puppy p; Box<unsigned short> b(n); Animal* all[4] = {&d, &k, &p, &b}; unsigned r = 0; for (Animal* a : all) { r = r * 7 + hear(*a, n); } return r + p.both(n) + all[0]->self()->legs; }
unsigned swims(unsigned char n) { Duck k; Swims plain; Swims* s = n & 1 ? &k : &plain; return s->swim(n) * 1000 + s->noise(n); }
unsigned fetches(unsigned char n) { Puppy p; Dog d; Dog& g = n & 1 ? static_cast<Dog&>(p) : d; Dog copy = g; return g.fetch() * 100 + copy.fetch() + copy.age(); }
unsigned deleted(unsigned char n) { gone = n; Animal* a = new Later(); unsigned before = gone; delete a; return gone * 10 + before; }
unsigned pointed(unsigned char n) { Puppy p; Duck k; unsigned (Animal::*f)(unsigned) = &Animal::noise; unsigned (Animal::*g)() const = &Animal::age; Animal* a = n & 1 ? static_cast<Animal*>(&k) : &p; return (a->*f)(n) * 100 + (a->*g)(); }
unsigned casts(unsigned char n) { Duck k; Dog d; Animal* a = n & 1 ? static_cast<Animal*>(&k) : &d; unsigned r = n; if (Swims* s = dynamic_cast<Swims*>(a)) r += s->swim(1); if (auto* g = dynamic_cast<Dog*>(a)) r += g->fetch(); if (dynamic_cast<Puppy*>(a)) r = 0; return r; }
"#, &["noises", "swims", "fetches", "deleted", "casts", "pointed"].map(|n| (n, &[8u32][..], "u32")));
    }

    #[test]
    fn jumps_and_unnamed_members_are_like_the_original() {
        compare(r#"
unsigned out(unsigned n) { unsigned r = 1; if (n > 9) goto end; r += n; if (n & 1) goto odd; r *= 2; goto end; odd: r += 50; end: return r; }
unsigned back(unsigned n) { unsigned i = 0, r = 0; again: r += i * i; if (++i < n % 7) goto again; for (unsigned k = 0; k < 9; ++k) { if (k == n % 5) goto done; r += k; } done: return r; }
unsigned kept(unsigned n) { unsigned x; if (n & 1) goto low; x = n * 3; unsigned y; y = x; low: x = n; y = x + 1; goto last; last: { unsigned z = x * y; return z; } }
unsigned steps(unsigned char n) { static const unsigned char code[] = {0, 1, 1, 2, 0, 3}; void* table[] = {&&ADD, &&TWICE, &&SUB, &&END}; unsigned at = n % 3, r = n; goto NEXT; NEXT: goto *table[code[at++]]; ADD: { unsigned by = 7; r += by; goto NEXT; } TWICE: { r *= 2; } goto NEXT; SUB: r -= 3; goto NEXT; END: return r; }
struct Held { union { unsigned all; struct { unsigned char lo, hi; }; }; bool has; Held() : all(7), has(false) {} Held(unsigned v) : all(v), has(true) {} Held(const Held&) = default; Held& operator=(const Held&) = default; };
unsigned held(unsigned n) { Held a(n * 300); Held b; b = a; Held c; return b.lo + b.hi * 1000 + c.all + b.has; }
struct Parts { unsigned a[3]; }; unsigned split(unsigned n) { unsigned t[2] = {n, 5}; auto [x, y] = t; auto& [p, q] = t; p += 1; return x * 100 + y + t[0]; }
"#, &[("out", &[8u32][..], "u32"), ("back", &[8], "u32"), ("kept", &[8], "u32"), ("steps", &[8], "u32"), ("held", &[8], "u32"), ("split", &[8], "u32")]);
    }

    #[test]
    fn errors_are_thrown_and_caught_like_in_the_original() {
        compare(r#"
struct Bad { unsigned code; }; struct Worse : Bad { unsigned more; }; struct Other { unsigned x; };
unsigned odd(unsigned n) { if (n % 4 == 1) throw Bad{n}; if (n % 4 == 2) throw Worse{{n}, 5}; if (n % 4 == 3) throw Other{n}; return n; }
unsigned caught(unsigned char n) { unsigned r = 1; try { r = odd(n) + 1; } catch (const Bad& b) { r = b.code * 3; } catch (Other& o) { return o.x + 1000; } return r; }
unsigned any(unsigned char n) { try { return odd(n); } catch (...) { return 77; } }
unsigned again(unsigned char n) { unsigned r = n; try { try { r += odd(n); } catch (Bad&) { r += 100; throw; } r += 5; } catch (Worse& w) { r += w.more; } catch (...) { r += 1; } return r; }
struct Guard { unsigned& at; Guard(unsigned& a) : at(a) {} ~Guard() { at += 10; } };
unsigned unwound(unsigned char n) { unsigned r = 0; try { Guard g(r); odd(n); r += 1; } catch (...) { r *= 2; } return r; }
unsigned number(unsigned char n) { for (unsigned i = 0; i < 9; ++i) { try { if (i == n % 9) throw i; } catch (unsigned v) { return v * 11; } } return 5; }
"#, &["caught", "any", "again", "unwound", "number"].map(|n| (n, &[8u32][..], "u32")));
    }

    #[test]
    fn parts_of_classes_stay_at_their_places() {
        compare(r#"
struct A { unsigned a = 1; unsigned geta() { return a; } };
struct B { unsigned b = 2; unsigned getb() { return b; } };
struct C : A, B { unsigned c = 3; unsigned all() { return geta() * 100 + getb() * 10 + c; } };
unsigned fromb(B* b) { return b ? static_cast<C*>(b)->all() : 5; }
unsigned refb(const B& b) { return static_cast<const C&>(b).c + b.b; }
void twist(unsigned& x, unsigned& y) { x += 1; y *= 2; }
unsigned parts(unsigned char n) { C c; c.b = n; B* p = &c; p->b += 1; return fromb(p) + fromb(&c) + refb(c); }
unsigned empty(unsigned char n) { C* c = nullptr; B* b = c; return b == nullptr ? n : 9; }
unsigned alias(unsigned char n) { unsigned v = n; twist(v, v); return v; }
"#, &["parts", "empty", "alias"].map(|n| (n, &[8u32][..], "u32")));
    }

    #[test]
    fn default_values_are_those_of_the_original() {
        compare(r#"
unsigned scaled(unsigned a, unsigned b = 5);
unsigned scaled(unsigned a, unsigned b) { return a * b; }
struct Pair { unsigned x; unsigned y = 4; unsigned z{7}; unsigned w = 2 * 3; };
struct Count {
    unsigned n = 3; unsigned step = 11;
    Count(unsigned k = 9) : n(k) {}
    unsigned get(unsigned add = 21) const { return n + step + add; }
};
struct Two { unsigned a; Two() : a(1) {} Two(unsigned x, unsigned y = 6) : a(x + y) {} };
struct Under { unsigned u; Under(unsigned q) : u(q) {} };
struct Over : Under { unsigned o = 8; Over(unsigned q) : Under(q + 1) {} };
unsigned redeclared(unsigned q) { return scaled(q); }
unsigned member(unsigned q) { Count c; return c.get() + q; }
unsigned given(unsigned q) { Count c(q); return c.get(); }
unsigned listed(unsigned q) { Pair p{q}; return p.x + p.y * 10 + p.z * 100 + p.w * 1000; }
unsigned untouched(unsigned q) { Pair p{}; return q + p.y + p.z + p.w; }
unsigned second(unsigned q) { Two a; Two b(q); return a.a + b.a; }
unsigned based(unsigned q) { Over v(q); return v.u + v.o; }
unsigned inside(unsigned q) { auto f = [](unsigned k) { return scaled(k); }; return f(q); }
"#, &[
            ("redeclared", &[32], "u32"), ("member", &[32], "u32"), ("given", &[32], "u32"), ("listed", &[32], "u32"),
            ("untouched", &[32], "u32"), ("second", &[32], "u32"), ("based", &[32], "u32"), ("inside", &[32], "u32"),
        ]);
    }

    #[test]
    fn unnamed_members_offsets_and_constants_match_the_original() {
        compare(r#"
#define offsetof(t, m) __builtin_offsetof(t, m)
struct Bits {
    unsigned head;
    union { unsigned raw; struct { unsigned char lo; unsigned char hi; } parts; unsigned char bytes[4]; };
    struct { unsigned short a; unsigned short b; };
    unsigned tail;
};
union Word { unsigned all; unsigned char part[4]; };
template <unsigned N> struct Shift { unsigned v; unsigned get() const { return v >> N; } };
template <unsigned N> unsigned masked(unsigned v, unsigned extra = N) { return (v & N) + extra; }
constexpr unsigned long long operator""_KiB(unsigned long long n) { return n * 1024; }
unsigned parted(unsigned q) { Bits b; b.raw = q; b.b = 3; b.bytes[0] = 9; return b.parts.hi * 256u + b.parts.lo + b.b; }
unsigned kept(unsigned q) { Bits b; b.raw = q; Bits c = b; c.parts.lo = 1; return b.raw - c.raw; }
unsigned word(unsigned q) { Word w; w.all = q; return w.part[3]; }
unsigned long long place(unsigned q) { return offsetof(Bits, tail) + offsetof(Bits, parts.hi) * 100 + offsetof(Bits, b) * 10000 + q; }
unsigned shifted(unsigned q) { Shift<3> a{q}; Shift<5> b{q}; return a.get() - b.get(); }
unsigned constant(unsigned q) { return masked<12>(q); }
unsigned long long literal(unsigned q) { return 4_KiB + q; }
"#, &[
            ("parted", &[32], "u32"), ("kept", &[32], "u32"), ("word", &[32], "u32"), ("place", &[32], "u64"),
            ("shifted", &[32], "u32"), ("constant", &[32], "u32"), ("literal", &[32], "u64"),
        ]);
    }

    #[test]
    fn braces_around_tables_and_commented_values_match_the_original() {
        compare(r#"
struct Two { unsigned a; unsigned b; };
struct Noted {
    unsigned size = 7; ///< the size
    unsigned rest{5}; ///< the rest
};
unsigned table(unsigned q) {
    static const struct { unsigned code; unsigned kind; } set[4] = {{11, 1}, {22, 2}, {33, 3}, {44, 4}};
    return set[q & 3].code * 10 + set[q & 3].kind;
}
unsigned square(unsigned q) {
    static const struct { unsigned code; unsigned kind; } set[2] = {{11, 1}, {22, 2}};
    return set[q & 1].code * 10 + set[q & 1].kind;
}
unsigned part(unsigned q) { Two set[4] = {{q, 1}}; return set[q & 3].a + set[q & 3].b; }
unsigned wide(unsigned q) { unsigned set[100] = {q, 5}; Two far[70] = {{1, q}}; return set[q % 100] + far[q % 70].b + set[99]; }
unsigned empty(unsigned q) { unsigned set[100] = {}; return set[q % 100] + q; }
unsigned copied(unsigned q) { Two a{q, 3}; Two b{a}; b.a += 1; return a.a ^ b.a ^ b.b; }
unsigned noted(unsigned q) { Noted n; return n.size + n.rest + q; }
"#, &[
            ("table", &[32], "u32"), ("square", &[32], "u32"), ("part", &[32], "u32"), ("wide", &[32], "u32"), ("empty", &[32], "u32"), ("copied", &[32], "u32"), ("noted", &[32], "u32"),
        ]);
    }

    #[test]
    fn braces_around_a_reference_are_no_new_record() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("seen.cpp");
        let clang = clang_pp().unwrap();
        let flags = listing::cpp_target_flags(&clang);
        let [round, curly] = [("(", ")"), ("{", "}")].map(|(a, z)| {
            write_text(&src, &format!("struct One {{ unsigned v; }}; struct Two {{ unsigned a, b; }};\nstruct Seen {{ One& one; Two& two; Seen(One& o, Two& t) : one{a}o{z}, two{a}t{z} {{}} }};")).unwrap();
            let raw = listing::dump_cpp_ast(&clang, &flags, &src, tmp.path()).unwrap();
            let arena = bumpalo::Bump::new();
            let draft = draft_cpp::draft_unit(ast::read_filtered(&raw, &arena, Some(tmp.path())).unwrap(), Some(&src));
            assert!(draft.deferred.is_empty(), "{:?}", draft.deferred);
            draft.rust_code
        });
        assert_eq!(round, curly);
    }

    #[test]
    fn local_types_nested_tables_and_unnamed_enums_match_the_original() {
        compare(r#"
enum { Zero, One, Two, Ten = 10, Eleven };
/// a commented value
static const unsigned noted = 6;
static const struct { unsigned a; unsigned b; } outside[2] = {{5, 6}, {7, 8}};
unsigned constants(unsigned q) { return q + One + Two * 10 + Eleven * 100 + noted; }
unsigned global(unsigned q) { return outside[q & 1].a + outside[q & 1].b; }
unsigned local(unsigned q) {
    enum kind { plain, twice, thrice };
    static const struct { unsigned code; kind type; } set[4] = {{11, plain}, {22, twice}, {33, thrice}, {44, plain}};
    switch (set[q & 3].type) {
    case twice: return set[q & 3].code * 2;
    case thrice: return set[q & 3].code * 3;
    default: return set[q & 3].code;
    }
}
unsigned other(unsigned q) { struct Pair { unsigned a; unsigned b; }; Pair p{q, 2}; return p.a ^ p.b; }
unsigned another(unsigned q) { struct Lone { unsigned c; }; Lone p{q}; return p.c + 1; }
unsigned grid(unsigned q) { unsigned g[2][3] = {{1, 2, 3}, {4}}; g[1][2] = q; return g[q & 1][q % 3]; }
unsigned nested(unsigned q) {
    unsigned n[2][3][40] = {{{1, 2}, {3}}};
    return n[q & 1][q % 3][q & 1] + n[0][0][1] * 10 + n[0][1][0] * 100;
}
"#, &[
            ("constants", &[32], "u32"), ("global", &[32], "u32"), ("local", &[32], "u32"), ("other", &[32], "u32"),
            ("another", &[32], "u32"), ("grid", &[32], "u32"), ("nested", &[32], "u32"),
        ]);
    }

    #[test]
    fn library_arrays_keep_their_shape() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("shape.cpp");
        let clang = clang_pp().unwrap();
        write_text(&src, "namespace std { template <class T, unsigned N> struct array { T v[N]; }; }\nvoid f() { std::array<std::array<unsigned, 3>, 2> n{{{{1, 2, 3}}, {{4}}}}; std::array<unsigned, 90> none{}; }").unwrap();
        let raw = listing::dump_cpp_ast(&clang, &listing::cpp_target_flags(&clang), &src, tmp.path()).unwrap();
        let arena = bumpalo::Bump::new();
        let draft = draft_cpp::draft_unit(ast::read_filtered(&raw, &arena, Some(tmp.path())).unwrap(), Some(&src));
        assert!(draft.deferred.is_empty(), "{:?}", draft.deferred);
        for want in ["n: [[u32; 3]; 2] = [[((1) as u32), ((2) as u32), ((3) as u32)], [((4) as u32), 0, 0]];", "none: [u32; 90] = [0; 90];"] {
            assert!(draft.rust_code.contains(want), "{want}\n{}", draft.rust_code);
        }
    }

    #[test]
    fn names_types_and_strings_are_valid_rust() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("names.cpp");
        let clang = clang_pp().unwrap();
        write_text(&src, r#"
namespace a {
namespace { struct Hidden { int v; }; int hidden(Hidden h) { return h.v; } }
template <class T> struct Box { struct Part { T t; }; T v; Part part() const { return Part{v}; } T* operator->() { return &v; } };
struct Color {
    unsigned v;
    Color& operator|=(const Color& o) { v |= o.v; return *this; }
    Color operator~() const { return Color{~v}; }
    Color& operator++() { ++v; return *this; }
    bool operator!() const { return v == 0; }
    operator unsigned() const { return v; }
    explicit operator const unsigned*() const { return &v; }
};
Color& change(Color& c) { c |= ~c; ++c; return c; }
int through(Box<Color>& b) { return b->v + (int)static_cast<unsigned>(b.v); }
Box<int>::Part piece(const Box<int>& b) { return b.part(); }
void words(unsigned* __restrict values, void (*call)(int, const char*), int (&table)[4], int grid[2][3]) { call(+table[0], "a\\b\"\001\x7f\n"); values[0] = grid[1][2]; }
const char16_t* wide() { return u"h\u00e9"; }
unsigned either(bool a, unsigned x) { return (a ? x : 1u) + 1u; }
typedef void (*Handler)(Color*, unsigned);
}
"#).unwrap();
        let raw = listing::dump_cpp_ast(&clang, &listing::cpp_target_flags(&clang), &src, tmp.path()).unwrap();
        let arena = bumpalo::Bump::new();
        let draft = draft_cpp::draft_unit(ast::read_filtered(&raw, &arena, Some(tmp.path())).unwrap(), Some(&src));
        assert!(draft.deferred.is_empty(), "{:?}", draft.deferred);
        fs::create_dir_all(tmp.path().join("src/cpp")).unwrap();
        write_text(&tmp.path().join("src/lib.rs"), "pub mod cpp;").unwrap();
        write_text(&tmp.path().join("src/cpp/mod.rs"), "pub mod names;").unwrap();
        write_text(&tmp.path().join("src/cpp/names.rs"), &draft.rust_code).unwrap();
        let found = super::super::compile::compile(tmp.path(), None).unwrap();
        assert_eq!(found["files_not_rust"], 0, "{found:#}\n{}", draft.rust_code);
        assert!(draft.rust_code.contains("[104u16, 233u16, 0u16]"), "{}", draft.rust_code);
        assert!(draft.rust_code.contains(r#"b"a\\b\"\x01\x7f\n\0".as_ptr()"#), "{}", draft.rust_code);
    }

    #[test]
    fn links_although_another_function_calls_a_missing_one() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("part.cpp");
        write_text(&src, "int elsewhere(int); int calls(int a){return elsewhere(a);} static int at_start=elsewhere(1); template<class T> struct S {static int v;}; template<class T> int S<T>::v=elsewhere(2); int use(){return S<int>::v+at_start;}\nunsigned char low(unsigned char a){return a & 15;}").unwrap();
        let clang = clang_pp().unwrap();
        let flags = listing::cpp_target_flags(&clang);
        let try_it = |rs: &str| check(tmp.path(), &clang, &flags, &src, &[Pair { qualified: "low", rs, name: "low", bits: &[8], ret: "u8" }], false);
        try_it("fn low(a:u8)->u8{a & 15}").unwrap();
        assert!(try_it("fn low(a:u8)->u8{a}").unwrap_err().contains("input 16"));
    }

    #[test]
    fn exhausts_byte_pairs_and_rejects_mutated_translation() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("diff.cpp");
        write_text(
            &src,
            "unsigned char delta(unsigned char a,unsigned char b){if(a>b)return a-b;return b-a;} unsigned char same(unsigned char a){return a;}",
        )
        .unwrap();
        let clang = clang_pp().unwrap();
        let flags = listing::cpp_target_flags(&clang);
        let raw = listing::dump_cpp_ast(&clang, &flags, &src, tmp.path()).unwrap();
        let arena = bumpalo::Bump::new();
        let tree = ast::read_filtered(&raw, &arena, Some(tmp.path())).unwrap();
        let draft = draft_cpp::draft_unit(tree, Some(&src));
        let known = draft_cpp::index(tree, None);
        let again = |rust: &str, unit: &str, before: &[Check]| verify(tree, &src, &spelled(&src), &clang, &flags, rust, &known, unit, before);
        let checks = again(&draft.rust_code, "a", &[]);
        assert_eq!(checks.len(), 2, "{}", draft.rust_code);
        assert!(checks.iter().all(Check::passed), "{checks:?}");
        assert_eq!(checks[0].cases, 65536, "{checks:?}");
        // A match is kept as it is, unless the Rust or the original is another one.
        let mut marked = checks.clone();
        marked[0].attempts = 77;
        assert_eq!(again(&draft.rust_code, "a", &marked)[0].attempts, 77);
        assert_eq!(again(&draft.rust_code, "b", &marked)[0].attempts, 1);
        marked[0].rust.push(' ');
        assert_eq!(again(&draft.rust_code, "a", &marked)[0].attempts, 1);
        marked = checks.clone();
        marked[0].error = Some("differs".into());
        assert!(again(&draft.rust_code, "a", &marked)[0].passed());
        let twice = |rs| check(tmp.path(), &clang, &flags, &src, &[
            Pair { qualified: "same", rs: "fn same(a:u8)->u8{a}", name: "same", bits: &[8], ret: "u8" },
            Pair { qualified: "delta", rs, name: "delta", bits: &[8, 8], ret: "u8" },
        ], false);
        twice("fn delta(a:u8,b:u8)->u8{a.abs_diff(b)}").unwrap();
        let wrong = twice("fn delta(_:u8,_:u8)->u8{0}")
        .unwrap_err();
        assert!(wrong.contains("input 1 0"), "{wrong}");
    }
}
