use super::*;

#[test]
fn files_of_c_are_files() {
    let f = "*mut crate::cpp::library::sFILE";
    let cases: &[(&str, &[&str], &str)] = &[
        ("fopen", &["*const i8", "*const i8"], f), ("fwrite", &["*const ()", "u64", "u64", f], "u64"), ("fread", &["*mut ()", "u64", "u64", f], "u64"), ("fclose", &[f], "i32"), ("feof", &[f], "i32"),
        ("fseeko", &[f, "i64", "i32"], "i32"), ("ftello", &[f], "i64"), ("fileno", &[f], "i32"), ("dup", &["i32"], "i32"), ("close", &["i32"], "i32"), ("fdopen", &["i32", "*const i8"], f),
        ("pread", &["i32", "*mut ()", "u64", "i64"], "i64"), ("ftruncate", &["i32", "i64"], "i32"), ("fflush", &[f], "i32"),
        ("stat", &["*const i8", "*mut crate::cpp::cpp_own::CppStat"], "i32"), ("fstat", &["i32", "*mut crate::cpp::cpp_own::CppStat"], "i32"),
        ("opendir", &["*const i8"], "*mut crate::cpp::library::DIR"), ("readdir", &["*mut crate::cpp::library::DIR"], "*mut crate::cpp::cpp_own::CppEntry"), ("closedir", &["*mut crate::cpp::library::DIR"], "i32"),
        ("mkdir", &["*const i8", "u32"], "i32"), ("rmdir", &["*const i8"], "i32"), ("unlink", &["*const i8"], "i32"), ("rename", &["*const i8", "*const i8"], "i32"), ("chdir", &["*const i8"], "i32"),
        ("getcwd", &["*mut i8", "u64"], "*mut i8"), ("free", &["*mut ()"], "()"), ("__errno", &[], "*mut i32"), ("strerror", &["i32"], "*mut i8"), ("getpwuid", &["u32"], "*mut crate::cpp::cpp_own::CppUser"), ("getenv", &["*const i8"], "*mut i8"),
        ("__acrt_iob_func", &["u32"], f), ("fputs", &["*const i8", f], "i32"),
    ];
    let mut program = String::from("#![allow(unused)]\npub mod cpp { pub mod library { pub struct sFILE; pub struct DIR; }\npub mod cpp_own {\n") + include_str!("own.rs") + include_str!("flows.rs").split("impl CppSink {").next().unwrap() + include_str!("files.rs") + "\n}\npub mod calls { use super::cpp_own::*;\n";
    for (name, given, result) in cases {
        let given: Vec<String> = given.iter().map(|g| (*g).to_owned()).collect();
        let body = body(name, &given, result).unwrap_or_else(|| panic!("no body for {name}"));
        let list: Vec<String> = given.iter().enumerate().map(|(i, t)| format!("p{i}: {t}")).collect();
        program += &format!("pub fn c_{}({}) -> {result} {{ unsafe {{ {body} }} }}\n", name.trim_start_matches('_'), list.join(", "));
    }
    program += r#"} }
fn main() { unsafe {
    use cpp::{calls::*, cpp_own::{errno, CppStat}};
    let root = std::env::args().nth(1).unwrap(); let c = |t: &str| std::ffi::CString::new(format!("{root}/{t}")).unwrap(); let p = |t: &std::ffi::CString| t.as_ptr().cast::<i8>();
    let (dir, a, b) = (c("d\u{e9}"), c("d\u{e9}/a.bin"), c("d\u{e9}/b.bin")); let mut st = CppStat::default();
    assert_eq!((c_mkdir(p(&dir), 0o755), c_mkdir(p(&dir), 0o755), *errno()), (0, -1, 17));
    assert!(c_fopen(p(&a), c"rb".as_ptr().cast()).is_null()); assert_eq!(*errno(), 2); assert!(!std::ffi::CStr::from_ptr(c_strerror(2).cast()).to_bytes().is_empty());
    let f = c_fopen(p(&a), c"wb+".as_ptr().cast()); assert!(!f.is_null()); assert_eq!(c_fwrite(b"hello\nworld".as_ptr().cast(), 1, 11, f), 11); c_fflush(f);
    let other = c_fdopen(c_dup(c_fileno(f)), c"rb".as_ptr().cast()); let mut got = [0u8; 16];
    assert_eq!(c_pread(c_fileno(f), got.as_mut_ptr().cast(), 5, 6), 5); assert_eq!(&got[..5], b"world"); assert_eq!(c_ftello(f), 11);
    assert_eq!(c_fseeko(f, 4, 0), 0); assert_eq!(c_fread(got.as_mut_ptr().cast(), 2, 8, f), 3); assert_eq!(&got[..7], b"o\nworld"); assert_ne!(c_feof(f), 0);
    assert_eq!((c_fstat(c_fileno(f), &mut st), st.st_size, st.st_mode & 0o170000), (0, 11, 0o100000)); assert_eq!(c_ftruncate(c_fileno(f), 3), 0);
    assert_eq!((c_fclose(other), c_fclose(f)), (0, 0)); assert_eq!((c_stat(p(&a), &mut st), st.st_size), (0, 3)); assert_eq!((c_stat(p(&dir), &mut st), st.st_mode & 0o170000), (0, 0o040000));
    assert_eq!(c_rename(p(&a), p(&b)), 0); let d = c_opendir(p(&dir)); let mut names = vec![];
    loop { let e = c_readdir(d); if e.is_null() { break } names.push(std::ffi::CStr::from_ptr((*e).d_name.as_ptr().cast()).to_string_lossy().into_owned()); } c_closedir(d); assert_eq!(names, [".", "..", "b.bin"]);
    assert_eq!((c_rmdir(p(&dir)), c_unlink(p(&b)), c_rmdir(p(&dir)), c_chdir(p(&c("")))), (-1, 0, 0, 0));
    let at = c_getcwd(std::ptr::null_mut(), 0); assert!(std::ffi::CStr::from_ptr(at.cast()).to_bytes().len() > 2); c_free(at.cast()); assert!(!(*c_getpwuid(0)).pw_dir.is_null()); assert!(c_getenv(c"NO_SUCH_NAME".as_ptr().cast()).is_null());
    c_fputs(c"out\n".as_ptr().cast(), c_acrt_iob_func(1)); c_fflush(c_acrt_iob_func(1));
} }
"#;
    let tmp = tempfile::tempdir().unwrap();
    let (at, exe) = (tmp.path().join("f.rs"), tmp.path().join("f.exe"));
    std::fs::write(&at, &program).unwrap();
    let made = std::process::Command::new("rustc").args(["--edition=2024", "-o"]).arg(&exe).arg(&at).output().unwrap();
    assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
    let ran = std::process::Command::new(&exe).arg(tmp.path()).output().unwrap();
    assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr));
    assert_eq!(String::from_utf8_lossy(&ran.stdout).trim(), "out");
}
