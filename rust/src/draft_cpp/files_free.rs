//! The functions of C for files, folders and the system, which `files.rs` has in Rust.

fn at(ty: &str) -> Option<&str> {
    ty.strip_prefix("*const ").or_else(|| ty.strip_prefix("*mut "))
}

/// A `FILE`, which every C library calls something else.
fn file(ty: &str) -> bool {
    at(ty).and_then(|t| t.rsplit("::").next()).is_some_and(|n| matches!(n, "FILE" | "_IO_FILE" | "sFILE" | "__sFILE" | "iobuf" | "_iobuf"))
}

fn whole(ty: &str) -> bool {
    matches!(ty, "i32" | "u32" | "i64" | "u64")
}

pub fn body(name: &str, given: &[String], result: &str) -> Option<String> {
    let ty = |i: usize| given.get(i).map_or("", String::as_str);
    let text = |i: usize| at(ty(i)) == Some("i8");
    let place = |i: usize| at(ty(i)).is_some();
    let own = |i: usize| at(ty(i)).and_then(super::keys::own_name);
    let folder = |i: usize| at(ty(i)).is_some_and(|t| t.ends_with("::DIR") || t.ends_with("::__dirstream"));
    // `_fseeki64` of Windows and `fseeko` do the same.
    let short = match name.trim_start_matches('_') { "fseeki64" | "fseeko64" => "fseeko", "ftelli64" | "ftello64" => "ftello", n => n };
    Some(match (short, given.len()) {
        ("fopen", 2) if text(0) && text(1) && file(result) => "cpp_fopen(p0, p1).cast()".into(),
        ("fdopen", 2) if ty(0) == "i32" && text(1) && file(result) => "fdopen(p0, p1).cast()".into(),
        ("fclose" | "fflush" | "feof" | "ferror" | "fgetc" | "getc" | "fileno", 1) if file(ty(0)) && result == "i32" => format!("{}(p0.cast())", if short == "getc" { "fgetc" } else { short }),
        ("clearerr", 1) if file(ty(0)) => "clearerr(p0.cast());".into(),
        ("rewind", 1) if file(ty(0)) => "fseeko(p0.cast(), 0, 0); clearerr(p0.cast());".into(),
        ("fread", 4) if place(0) && file(ty(3)) => format!("fread(p0.cast(), p1 as usize, p2 as usize, p3.cast()) as {result}"),
        ("fwrite", 4) if place(0) && file(ty(3)) => format!("fwrite(p0.cast(), p1 as usize, p2 as usize, p3.cast()) as {result}"),
        ("fseeko" | "fseek", 3) if file(ty(0)) && whole(ty(1)) => "fseeko(p0.cast(), p1 as i64, p2)".into(),
        ("ftello" | "ftell", 1) if file(ty(0)) => format!("ftello(p0.cast()) as {result}"),
        ("fputs", 2) if text(0) && file(ty(1)) => "fputs(p0, p1.cast())".into(),
        ("fgets", 3) if text(0) && file(ty(2)) => "fgets(p0, p1, p2.cast())".into(),
        ("fputc" | "putc", 2) if file(ty(1)) => "fputc(p0, p1.cast())".into(),
        ("acrt_iob_func", 1) if file(result) => "cpp_console(p0 as i32).cast()".into(),
        ("dup" | "close", 1) if ty(0) == "i32" && result == "i32" => format!("{short}(p0)"),
        ("pread" | "pread64", 4) if ty(0) == "i32" && place(1) => format!("cpp_pread(p0, p1.cast(), p2 as u64, p3 as i64) as {result}"),
        ("ftruncate" | "ftruncate64", 2) if ty(0) == "i32" => "cpp_resize(p0, p1 as i64)".into(),
        ("stat", 2) if text(0) && own(1) == Some("CppStat") => "cpp_stat(p0, p1)".into(),
        ("fstat", 2) if ty(0) == "i32" && own(1) == Some("CppStat") => "cpp_fstat(p0, p1)".into(),
        ("opendir", 1) if text(0) => "cpp_opendir(p0).cast()".into(),
        ("readdir", 1) if folder(0) && result.ends_with("::CppEntry") => "cpp_readdir(p0.cast())".into(),
        ("closedir", 1) if folder(0) => "cpp_closedir(p0.cast())".into(),
        ("mkdir", 1 | 2) if text(0) && result == "i32" => "cpp_told(std::fs::create_dir(cpp_path(p0)))".into(),
        ("rmdir", 1) if text(0) => "cpp_told(std::fs::remove_dir(cpp_path(p0)))".into(),
        ("unlink", 1) if text(0) => "cpp_told(std::fs::remove_file(cpp_path(p0)))".into(),
        ("remove", 1) if text(0) && result == "i32" => "let at = cpp_path(p0); cpp_told(if at.is_dir() { std::fs::remove_dir(at) } else { std::fs::remove_file(at) })".into(),
        ("rename", 2) if text(0) && text(1) => "cpp_told(std::fs::rename(cpp_path(p0), cpp_path(p1)))".into(),
        ("chdir", 1) if text(0) => "cpp_told(std::env::set_current_dir(cpp_path(p0)))".into(),
        ("getcwd", 2) if text(0) => "cpp_getcwd(p0, p1 as u64)".into(),
        ("getenv", 1) if text(0) => "getenv(p0)".into(),
        ("getuid" | "geteuid", 0) => "1000".into(),
        ("getpwuid", 1) if result.ends_with("::CppUser") => "cpp_user()".into(),
        ("errno" | "errno_location", 0) if result == "*mut i32" => "errno()".into(),
        ("strerror", 1) if ty(0) == "i32" => "strerror(p0)".into(),
        ("GetLastError", 0) | ("WSAGetLastError", 0) => format!("std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as {result}"),
        ("malloc", 1) if whole(ty(0)) && result == "*mut ()" => "unsafe extern \"C\" { fn malloc(n: usize) -> *mut (); } malloc(p0 as usize)".into(),
        ("calloc", 2) if whole(ty(0)) && result == "*mut ()" => "unsafe extern \"C\" { fn calloc(n: usize, size: usize) -> *mut (); } calloc(p0 as usize, p1 as usize)".into(),
        ("realloc", 2) if place(0) && result == "*mut ()" => "unsafe extern \"C\" { fn realloc(old: *mut (), n: usize) -> *mut (); } realloc(p0, p1 as usize)".into(),
        ("free", 1) if ty(0) == "*mut ()" => "unsafe extern \"C\" { fn free(old: *mut ()); } free(p0);".into(),
        _ => return None,
    })
}

#[cfg(test)]
#[path = "files_free_tests.rs"]
mod tests;
