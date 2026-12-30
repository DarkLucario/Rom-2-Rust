//! Compare pure integer functions against the original translation unit.
//! Results are per function. Sampling cannot certify an entire source card.
use super::*;
use crate::{ast::N, common::which};

#[derive(serde::Serialize, serde::Deserialize, Debug)]
pub(super) struct Check {
    name: String,
    cases: usize,
    exhaustive: bool,
    attempts: usize,
    error: Option<String>,
    rust: String,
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

fn check(
    dir: &Path,
    clang: &Path,
    flags: &[OsString],
    source: &Path,
    qualified: &str,
    rs: &str,
    name: &str,
    bits: &[u32],
    ret: &str,
    debug: bool,
) -> Res<usize> {
    let args = if bits.len() == 2 { "x,y" } else { "x" };
    let path = source.to_string_lossy().replace('\\', "/");
    // Global objects of the unit are not set up: that may call what is missing
    // here, and the compared functions only use their own arguments. Windows
    // starts what is in its own section, and nothing reads this one.
    let cpp = format!(
        "#pragma init_seg(\".unused\")\n#include \"{path}\"\nextern \"C\" unsigned long long original(unsigned long long x,unsigned long long y) {{return (unsigned long long)::{qualified}({args});}}\n"
    );
    write_text(&dir.join("original.cpp"), &cpp)?;
    let mut cmd = crate::cmd![clang];
    cmd.extend_from_slice(flags);
    cmd.extend(crate::cmd![
        "-std=c++20",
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
    let total = bits.iter().sum::<u32>();
    let cases = if total <= 16 { 1usize << total } else { 4096 };
    let make = if total <= 16 {
        format!(
            "let x=i & {}; let y=i >> {};",
            (1u64 << bits[0]) - 1,
            bits[0]
        )
    } else {
        "let x=mix(i); let y=mix(i/64 + i%64*64);".into()
    };
    let params = if bits.len() == 2 {
        "x as _, y as _"
    } else {
        "x as _"
    };
    let code = format!(
        r#"
#![allow(warnings)]
{rs}
unsafe extern "C" {{ fn original(x:u64,y:u64)->u64; }}
fn mix(i:u64)->u64{{
    const EDGES:[u64;16]=[0,1,2,7,15,31,63,127,128,255,256,32767,65535,2147483647,4294967295,u64::MAX];
    if i%64<16 {{return EDGES[(i%64) as usize]}}
    i.wrapping_mul(0x9E3779B97F4A7C15).rotate_left(19)
}}
fn main(){{
    for i in 0..{cases}u64 {{
        {make}
        let expected=unsafe{{original(x,y)}};
        let actual:{ret}={name}({params});
        assert_eq!(expected,actual as u64,"input {{x}} {{y}}");
    }}
    println!("matched {cases}");
}}"#
    );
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
    if output.trim() != format!("matched {cases}") {
        return Err("missing completion marker".into());
    }
    Ok(cases)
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
) -> Vec<Check> {
    let mut nodes = Vec::new();
    collect(tree, want, "", &mut nodes);
    let mut checks = Vec::new();
    for (qualified, n) in &nodes {
        if nodes.iter().filter(|(q, _)| q == qualified).count() != 1 {
            continue;
        }
        let mut ctx = draft_cpp::Ctx::new();
        draft_cpp::draft_free_fn(n, None, &mut ctx);
        let rs = ctx.finish().rust_code;
        let Some(sig) = rs.lines().find(|l| l.starts_with("pub fn ")) else {
            continue;
        };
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
        let mut record = Check {
            name: qualified.clone(),
            cases: 0,
            exhaustive: bits.iter().sum::<u32>() <= 16,
            attempts: 0,
            error: None,
            rust: rs.clone(),
        };
        for debug in [false, true] {
            record.attempts += 1;
            let result = tempfile::tempdir()
                .map_err(|e| e.to_string())
                .and_then(|dir| {
                    check(
                        dir.path(),
                        clang,
                        flags,
                        source,
                        qualified,
                        &rs,
                        &crate::types::ident(n.name()),
                        &bits,
                        ret,
                        debug,
                    )
                });
            match result {
                Ok(count) => {
                    if record.error.is_none() {
                        record.cases = count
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
                    check(&dir, clang, flags, src, name, rs, name, bits, ret, false).err().map(|e| format!("{name}: {e}"))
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
    fn links_although_another_function_calls_a_missing_one() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("part.cpp");
        write_text(&src, "int elsewhere(int); int calls(int a){return elsewhere(a);} static int at_start=elsewhere(1); template<class T> struct S {static int v;}; template<class T> int S<T>::v=elsewhere(2); int use(){return S<int>::v+at_start;}\nunsigned char low(unsigned char a){return a & 15;}").unwrap();
        let clang = clang_pp().unwrap();
        let flags = listing::cpp_target_flags(&clang);
        let try_it = |rs: &str| check(tmp.path(), &clang, &flags, &src, "low", rs, "low", &[8], "u8", false);
        assert_eq!(try_it("fn low(a:u8)->u8{a & 15}").unwrap(), 256);
        assert!(try_it("fn low(a:u8)->u8{a}").unwrap_err().contains("input 16"));
    }

    #[test]
    fn exhausts_byte_pairs_and_rejects_mutated_translation() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("diff.cpp");
        write_text(
            &src,
            "unsigned char delta(unsigned char a,unsigned char b){if(a>b)return a-b;return b-a;}",
        )
        .unwrap();
        let clang = clang_pp().unwrap();
        let flags = listing::cpp_target_flags(&clang);
        let raw = listing::dump_cpp_ast(&clang, &flags, &src, tmp.path()).unwrap();
        let arena = bumpalo::Bump::new();
        let tree = ast::read_filtered(&raw, &arena, Some(tmp.path())).unwrap();
        let draft = draft_cpp::draft_unit(tree, Some(&src));
        let checks = verify(tree, &src, &spelled(&src), &clang, &flags, &draft.rust_code);
        assert_eq!(checks.len(), 1, "{}", draft.rust_code);
        assert_eq!(checks[0].cases, 65536, "{checks:?}");
        let wrong = check(
            tmp.path(),
            &clang,
            &flags,
            &src,
            "delta",
            "fn delta(_:u8,_:u8)->u8{0}",
            "delta",
            &[8, 8],
            "u8",
            false,
        )
        .unwrap_err();
        assert!(wrong.contains("input 1 0"), "{wrong}");
    }
}
