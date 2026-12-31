
// Files and folders as C has them. The files themselves are those of the C library, for numbers of open files go to other parts of it.

unsafe extern "C" {
    #[cfg(windows)]
    fn _wfopen(name: *const u16, how: *const u16) -> *mut ();
    #[cfg(not(windows))]
    pub fn fopen(name: *const i8, how: *const i8) -> *mut ();
    pub fn fclose(file: *mut ()) -> i32;
    pub fn fread(to: *mut (), size: usize, n: usize, file: *mut ()) -> usize;
    pub fn fwrite(from: *const (), size: usize, n: usize, file: *mut ()) -> usize;
    pub fn fflush(file: *mut ()) -> i32;
    pub fn feof(file: *mut ()) -> i32;
    pub fn ferror(file: *mut ()) -> i32;
    pub fn clearerr(file: *mut ());
    pub fn fputs(text: *const i8, file: *mut ()) -> i32;
    pub fn fgets(to: *mut i8, room: i32, file: *mut ()) -> *mut i8;
    pub fn fputc(letter: i32, file: *mut ()) -> i32;
    pub fn fgetc(file: *mut ()) -> i32;
    #[cfg_attr(windows, link_name = "_fseeki64")]
    pub fn fseeko(file: *mut (), to: i64, from: i32) -> i32;
    #[cfg_attr(windows, link_name = "_ftelli64")]
    pub fn ftello(file: *mut ()) -> i64;
    #[cfg_attr(windows, link_name = "_fileno")]
    pub fn fileno(file: *mut ()) -> i32;
    #[cfg_attr(windows, link_name = "_fdopen")]
    pub fn fdopen(file: i32, how: *const i8) -> *mut ();
    #[cfg_attr(windows, link_name = "_dup")]
    pub fn dup(file: i32) -> i32;
    #[cfg_attr(windows, link_name = "_errno")]
    #[cfg_attr(target_os = "android", link_name = "__errno")]
    #[cfg_attr(all(not(windows), not(target_os = "android")), link_name = "__errno_location")]
    pub fn errno() -> *mut i32;
    pub fn strerror(n: i32) -> *mut i8;
    pub fn getenv(name: *const i8) -> *mut i8;
    #[cfg(windows)]
    fn _lseeki64(file: i32, to: i64, from: i32) -> i64;
    #[cfg(windows)]
    fn _chsize_s(file: i32, size: i64) -> i32;
    #[cfg(windows)]
    fn __acrt_iob_func(n: u32) -> *mut ();
    #[cfg(windows)]
    fn _get_osfhandle(file: i32) -> isize;
    #[cfg(not(windows))]
    pub fn pread(file: i32, to: *mut (), n: usize, at: i64) -> isize;
    #[cfg(not(windows))]
    pub fn ftruncate(file: i32, size: i64) -> i32;
}

pub unsafe fn cpp_path(name: *const i8) -> std::path::PathBuf {
    String::from_utf8_lossy(unsafe { std::ffi::CStr::from_ptr(name.cast()) }.to_bytes()).into_owned().into()
}

/// 0, or -1 with the reason in `errno`.
pub fn cpp_told<T>(of: std::io::Result<T>) -> i32 {
    use std::io::ErrorKind as E;
    let Err(e) = of else { return 0 };
    let n = match e.kind() {
        E::NotFound => 2,
        E::PermissionDenied => 13,
        E::AlreadyExists => 17,
        E::NotADirectory => 20,
        E::IsADirectory => 21,
        E::InvalidInput | E::InvalidFilename => 22,
        E::StorageFull => 28,
        E::DirectoryNotEmpty => if cfg!(windows) { 41 } else { 39 },
        E::CrossesDevices => 18,
        _ => 5,
    };
    unsafe { *errno() = n };
    -1
}

pub unsafe fn cpp_fopen(name: *const i8, how: *const i8) -> *mut () {
    #[cfg(windows)]
    unsafe {
        let wide = |t: &str| t.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let how = std::ffi::CStr::from_ptr(how.cast()).to_string_lossy().replace('e', "");
        _wfopen(wide(&cpp_path(name).to_string_lossy()).as_ptr(), wide(&how).as_ptr())
    }
    #[cfg(not(windows))]
    unsafe { fopen(name, how) }
}

/// `stdin`, `stdout` and `stderr`.
pub fn cpp_console(n: i32) -> *mut () {
    #[cfg(windows)]
    unsafe { __acrt_iob_func(n as u32) }
    #[cfg(not(windows))]
    unsafe {
        static ALL: [std::sync::atomic::AtomicPtr<()>; 3] = [const { std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()) }; 3];
        let at = &ALL[n as usize];
        if at.load(std::sync::atomic::Ordering::SeqCst).is_null() {
            at.store(fdopen(n, if n == 0 { c"r" } else { c"w" }.as_ptr().cast()), std::sync::atomic::Ordering::SeqCst);
        }
        at.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Reads at a place without moving where the file stands.
pub unsafe fn cpp_pread(file: i32, to: *mut (), n: u64, at: i64) -> i64 {
    #[cfg(windows)]
    unsafe {
        let was = _lseeki64(file, 0, 1);
        if was < 0 || _lseeki64(file, at, 0) < 0 {
            return -1;
        }
        let mut done = 0u64;
        while done < n {
            let got = read(file, to.cast::<u8>().add(done as usize), (n - done).min(1 << 30) as u32);
            if got <= 0 {
                if got < 0 && done == 0 {
                    _lseeki64(file, was, 0);
                    return -1;
                }
                break;
            }
            done += got as u64;
        }
        _lseeki64(file, was, 0);
        done as i64
    }
    #[cfg(not(windows))]
    unsafe { pread(file, to, n as usize, at) as i64 }
}

pub unsafe fn cpp_resize(file: i32, size: i64) -> i32 {
    #[cfg(windows)]
    unsafe { if _chsize_s(file, size) == 0 { 0 } else { -1 } }
    #[cfg(not(windows))]
    unsafe { ftruncate(file, size) }
}

/// `struct stat`
#[derive(Clone, Copy, Debug, Default)]
pub struct CppStat {
    pub st_dev: u64,
    pub st_ino: u64,
    pub st_mode: u32,
    pub st_nlink: u32,
    pub st_uid: u32,
    pub st_gid: u32,
    pub st_size: i64,
    pub st_atime: i64,
    pub st_mtime: i64,
    pub st_ctime: i64,
}

fn cpp_stat_of(of: std::io::Result<std::fs::Metadata>, to: *mut CppStat) -> i32 {
    let Ok(m) = &of else { return cpp_told(of) };
    let time = |t: std::io::Result<std::time::SystemTime>| t.ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64);
    let rights = if m.permissions().readonly() { 0o444 } else { 0o644 };
    let kind = if m.is_dir() { 0o040_111 } else if m.is_file() { 0o100_000 } else { 0o020_000 };
    unsafe { *to = CppStat { st_mode: kind | rights, st_nlink: 1, st_size: m.len() as i64, st_atime: time(m.accessed()), st_mtime: time(m.modified()), st_ctime: time(m.created()), ..CppStat::default() } };
    0
}

pub unsafe fn cpp_stat(name: *const i8, to: *mut CppStat) -> i32 {
    cpp_stat_of(std::fs::metadata(unsafe { cpp_path(name) }), to)
}

pub unsafe fn cpp_fstat(file: i32, to: *mut CppStat) -> i32 {
    #[cfg(windows)]
    let open = unsafe {
        let handle = _get_osfhandle(file);
        if handle == -1 {
            return -1;
        }
        <std::fs::File as std::os::windows::io::FromRawHandle>::from_raw_handle(handle as *mut _)
    };
    #[cfg(not(windows))]
    let open = unsafe {
        if file < 0 {
            *errno() = 9;
            return -1;
        }
        <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(file)
    };
    // Only looked at: whoever opened it also closes it.
    cpp_stat_of(std::mem::ManuallyDrop::new(open).metadata(), to)
}

/// `struct dirent`
#[derive(Clone, Copy)]
pub struct CppEntry {
    pub d_ino: u64,
    pub d_type: u8,
    pub d_name: [i8; 256],
}
impl Default for CppEntry {
    fn default() -> Self {
        Self { d_ino: 0, d_type: 0, d_name: [0; 256] }
    }
}

/// `DIR`: `.` and `..` come first, as in most systems.
struct CppDir(std::vec::IntoIter<(String, u8)>, CppEntry);

pub unsafe fn cpp_opendir(name: *const i8) -> *mut () {
    let all = match std::fs::read_dir(unsafe { cpp_path(name) }) {
        Ok(all) => all,
        Err(e) => { cpp_told::<()>(Err(e)); return std::ptr::null_mut() }
    };
    let mut names = vec![(".".to_owned(), 4), ("..".to_owned(), 4)];
    names.extend(all.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), match e.file_type() { Ok(t) if t.is_dir() => 4, Ok(t) if t.is_symlink() => 10, Ok(_) => 8, Err(_) => 0 })));
    Box::into_raw(Box::new(CppDir(names.into_iter(), CppEntry::default()))).cast()
}

pub unsafe fn cpp_readdir(dir: *mut ()) -> *mut CppEntry {
    let dir = unsafe { &mut *dir.cast::<CppDir>() };
    let Some((name, kind)) = dir.0.next() else { return std::ptr::null_mut() };
    dir.1 = CppEntry { d_ino: 1, d_type: kind, ..CppEntry::default() };
    for (to, from) in dir.1.d_name[..255].iter_mut().zip(name.bytes()) {
        *to = from as i8;
    }
    &raw mut dir.1
}

pub unsafe fn cpp_closedir(dir: *mut ()) -> i32 {
    drop(unsafe { Box::from_raw(dir.cast::<CppDir>()) });
    0
}

/// `getcwd`, whose text the program gives back with `free` when it brought no room.
pub unsafe fn cpp_getcwd(to: *mut i8, room: u64) -> *mut i8 {
    unsafe extern "C" {
        fn malloc(n: usize) -> *mut ();
    }
    let Ok(at) = std::env::current_dir() else { return std::ptr::null_mut() };
    let at = at.to_string_lossy().into_owned();
    unsafe {
        let to = if to.is_null() { malloc((at.len() + 1).max(room as usize)).cast() } else { to };
        if to.is_null() || room != 0 && at.len() as u64 >= room {
            *errno() = 34;
            return std::ptr::null_mut();
        }
        std::ptr::copy_nonoverlapping(at.as_ptr(), to.cast::<u8>(), at.len());
        *to.add(at.len()) = 0;
        to
    }
}

/// `struct passwd`, of which only the folder of the user is known.
#[derive(Clone, Copy)]
pub struct CppUser {
    pub pw_name: *mut i8,
    pub pw_dir: *mut i8,
}
impl Default for CppUser {
    fn default() -> Self {
        Self { pw_name: std::ptr::null_mut(), pw_dir: std::ptr::null_mut() }
    }
}

pub fn cpp_user() -> *mut CppUser {
    static ONE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *ONE.get_or_init(|| {
        let text = |names: [&str; 2]| std::ffi::CString::new(names.iter().find_map(|n| std::env::var(n).ok()).unwrap_or_default()).unwrap_or_default().into_raw().cast();
        Box::into_raw(Box::new(CppUser { pw_name: text(["USER", "USERNAME"]), pw_dir: text(["HOME", "USERPROFILE"]) })) as usize
    }) as *mut CppUser
}
