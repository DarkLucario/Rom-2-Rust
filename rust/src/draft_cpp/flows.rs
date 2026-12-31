
// Streams, what another thread will give, random numbers, checksums, and a list that keeps only its last things.

/// Where a stream writes to when it is no text.
pub struct CppSink(i32, Option<std::sync::Mutex<std::fs::File>>);

unsafe extern "C" {
    #[cfg_attr(windows, link_name = "_read")]
    fn read(file: i32, to: *mut u8, n: u32) -> i32;
    #[cfg_attr(windows, link_name = "_write")]
    fn write(file: i32, from: *const u8, n: u32) -> i32;
    #[cfg_attr(windows, link_name = "_close")]
    pub fn close(file: i32) -> i32;
}

impl CppSink {
    fn put(&self, bytes: &[u8]) -> bool {
        match &self.1 {
            Some(file) => std::io::Write::write_all(&mut *file.lock().unwrap_or_else(std::sync::PoisonError::into_inner), bytes).is_ok(),
            None => bytes.chunks(1 << 20).all(|part| unsafe { write(self.0, part.as_ptr(), part.len() as u32) } == part.len() as i32),
        }
    }
}
impl Drop for CppSink {
    fn drop(&mut self) {
        if self.1.is_none() {
            unsafe { close(self.0) };
        }
    }
}

/// `boost::iostreams::file_descriptor_source` and `…_sink`: a file that is open already, and if it writes.
#[derive(Clone, Copy, Default)]
pub struct CppFd(pub i32, pub bool);

/// What a stream is told, as `std::setw`.
#[derive(Clone)]
pub enum CppTell {
    Wide(i64),
    Fill(u8),
    Precise(i64),
    Base(i32),
    Text(Vec<u8>),
}

/// `std::istreambuf_iterator<char>`: where a stream stands. One without a stream is the end.
#[derive(Clone, Copy)]
pub struct CppReads(pub *mut CppStream);

impl Default for CppReads {
    fn default() -> Self {
        Self(std::ptr::null_mut())
    }
}
impl CppReads {
    pub fn new(of: *mut CppStream) -> Self {
        Self(of)
    }
    pub unsafe fn rest(self) -> Vec<u8> {
        let mut all = Vec::new();
        while !self.0.is_null() && let Ok(b) = u8::try_from(unsafe { (*self.0).get(false) }) {
            all.push(b);
        }
        all
    }
}

/// Every stream of C++. One of a file holds all of it from the start when it reads, and passes on what it writes.
#[derive(Clone)]
pub struct CppStream {
    text: Vec<u8>,
    at: usize,
    put: usize,
    got: u64,
    pub end: bool,
    pub bad: bool,
    pub base: i32,
    pub upper: bool,
    pub prefix: bool,
    pub words: bool,
    pub left: bool,
    pub float: char,
    pub skip: bool,
    fill: u8,
    wide: i64,
    pub precise: i64,
    open: bool,
    to: Option<std::sync::Arc<CppSink>>,
}

impl Default for CppStream {
    fn default() -> Self {
        Self { text: Vec::new(), at: 0, put: 0, got: 0, end: false, bad: false, base: 10, upper: false, prefix: false, words: false, left: false, float: 'g', skip: true, fill: b' ', wide: 0, precise: 6, open: false, to: None }
    }
}

impl CppStream {
    pub fn new(text: &[u8]) -> Self {
        Self { text: text.to_vec(), ..Self::default() }
    }
    /// The numbers of the ways to open a file are those of the library that the drafts were made with.
    pub fn of_file(path: &[u8], reads: bool, adds: bool) -> Self {
        let mut it = Self::default();
        it.open_file(path, reads, adds);
        it
    }
    pub fn open_file(&mut self, path: &[u8], reads: bool, adds: bool) {
        let path = String::from_utf8_lossy(path).into_owned();
        (self.text, self.at, self.put, self.end) = (Vec::new(), 0, 0, false);
        if reads {
            let all = std::fs::read(&path);
            self.open = all.is_ok();
            self.text = all.unwrap_or_default();
        } else {
            let file = std::fs::OpenOptions::new().create(true).write(true).truncate(!adds).append(adds).open(&path);
            self.open = file.is_ok();
            self.to = file.ok().map(|f| std::sync::Arc::new(CppSink(-1, Some(std::sync::Mutex::new(f)))));
        }
        self.bad = !self.open;
    }
    pub fn open_fd(&mut self, of: CppFd) {
        (self.text, self.at, self.put, self.end, self.bad, self.open) = (Vec::new(), 0, 0, false, false, true);
        let to = CppSink(of.0, None);
        if of.1 {
            self.to = Some(std::sync::Arc::new(to));
            return;
        }
        let mut part = vec![0u8; 1 << 16];
        loop {
            let n = unsafe { read(of.0, part.as_mut_ptr(), part.len() as u32) };
            if n <= 0 { break }
            self.text.extend(&part[..n as usize]);
        }
    }
    pub fn is_open(&self) -> bool {
        self.open
    }
    pub fn close(&mut self) {
        (self.open, self.to) = (false, None);
    }
    pub fn good(&self) -> bool {
        !self.bad && !self.end
    }
    pub fn clear(&mut self) {
        (self.bad, self.end) = (false, false);
    }
    pub fn text(&self) -> String {
        unsafe { String::from_utf8_unchecked(self.text.clone()) }
    }
    pub fn set(&mut self, text: &[u8]) {
        (self.text, self.at, self.put) = (text.to_vec(), 0, 0);
    }
    pub fn got(&self) -> u64 {
        self.got
    }
    pub fn place(&self, writes: bool) -> i64 {
        if self.bad { -1 } else if writes { self.put as i64 } else { self.at as i64 }
    }
    /// `from`: 0 the start, 1 here, 2 the end.
    pub fn go(&mut self, writes: bool, by: i64, from: i32) {
        self.end = false;
        let of = match from { 0 => 0, 1 => self.place(writes), _ => self.text.len() as i64 } + by;
        if of < 0 || of > self.text.len() as i64 {
            self.bad = true;
        } else if writes {
            self.put = of as usize;
        } else {
            self.at = of as usize;
        }
    }
    pub fn write(&mut self, bytes: &[u8]) {
        if self.bad {
            return;
        }
        if let Some(to) = &self.to {
            self.bad = !to.put(bytes);
            self.put += bytes.len();
            return;
        }
        let over = (self.text.len() - self.put).min(bytes.len());
        self.text[self.put..self.put + over].copy_from_slice(&bytes[..over]);
        self.text.extend(&bytes[over..]);
        self.put += bytes.len();
    }
    /// A text as wide as was asked for the next thing.
    pub fn say(&mut self, bytes: &[u8]) {
        let more = vec![self.fill; (std::mem::take(&mut self.wide).max(0) as usize).saturating_sub(bytes.len())];
        self.write(&if self.left { [bytes, &more].concat() } else { [&more, bytes].concat() });
    }
    /// A whole number: how it is written, and its bits.
    pub fn say_number(&mut self, plain: String, bits: u64) {
        let text = match self.base {
            16 => format!("{}{bits:x}", if self.prefix && bits != 0 { "0x" } else { "" }),
            8 => format!("{}{bits:o}", if self.prefix && bits != 0 { "0" } else { "" }),
            _ => plain,
        };
        self.say(if self.upper { text.to_uppercase() } else { text }.as_bytes());
    }
    pub fn say_real(&mut self, value: f64) {
        let kind = if self.upper { self.float.to_ascii_uppercase() } else { self.float };
        let text = cpp_format(&format!("{{:.{}{kind}}}", self.precise.max(i64::from(self.float == 'g'))), &CppArgs(vec![CppArg::Real(value)]));
        self.say(text.as_bytes());
    }
    pub fn say_bool(&mut self, value: bool) {
        self.say(if self.words { if value { "true" } else { "false" } } else if value { "1" } else { "0" }.as_bytes());
    }
    pub fn tell(&mut self, what: &CppTell) {
        match what {
            CppTell::Wide(n) => self.wide = *n,
            CppTell::Fill(b) => self.fill = *b,
            CppTell::Precise(n) => self.precise = *n,
            CppTell::Base(n) => self.base = *n,
            CppTell::Text(t) => self.write(t),
        }
    }
    /// All that is left in another stream.
    pub fn say_all(&mut self, of: *mut CppStream) {
        let from = unsafe { &mut *of };
        let rest = from.text[from.at..].to_vec();
        from.at = from.text.len();
        self.bad |= rest.is_empty();
        self.write(&rest);
    }

    /// If there is something to read; without a stop at blanks when those count.
    fn ready(&mut self, skip: bool) -> bool {
        if !self.good() {
            self.bad = true;
            return false;
        }
        if skip && self.skip {
            self.at += self.text[self.at..].iter().take_while(|b| matches!(b, b' ' | 9..=13)).count();
        }
        if self.at >= self.text.len() && skip {
            (self.end, self.bad) = (true, true);
        }
        !self.bad
    }
    /// `std::getline`
    pub fn line(&mut self, to: &mut String, stop: u8) {
        if !self.ready(false) {
            return;
        }
        let rest = &self.text[self.at..];
        let n = rest.iter().position(|b| *b == stop);
        *to = unsafe { String::from_utf8_unchecked(rest[..n.unwrap_or(rest.len())].to_vec()) };
        self.at += n.map_or(rest.len(), |n| n + 1);
        if n.is_none() {
            (self.end, self.bad) = (true, self.bad || to.is_empty());
        }
    }
    pub fn word(&mut self, to: &mut String) {
        if self.ready(true) {
            let n = self.text[self.at..].iter().take_while(|b| !matches!(b, b' ' | 9..=13)).count();
            *to = unsafe { String::from_utf8_unchecked(self.text[self.at..self.at + n].to_vec()) };
            self.at += n;
            self.end = self.at == self.text.len();
        }
    }
    pub fn letter(&mut self) -> Option<u8> {
        if !self.ready(true) {
            return None;
        }
        self.at += 1;
        Some(self.text[self.at - 1])
    }
    pub fn number(&mut self) -> i128 {
        if !self.ready(true) {
            return 0;
        }
        let (value, n) = cpp_number(&self.text[self.at..], self.base);
        self.at += n;
        (self.bad, self.end) = (n == 0, self.at == self.text.len());
        value
    }
    pub fn real(&mut self) -> f64 {
        if !self.ready(true) {
            return 0.0;
        }
        let (value, n) = cpp_real_in(&self.text[self.at..]);
        self.at += n;
        (self.bad, self.end) = (n == 0, self.at == self.text.len());
        value
    }
    pub unsafe fn read(&mut self, to: *mut i8, n: i64) {
        self.got = 0;
        if self.ready(false) {
            let there = (self.text.len() - self.at).min(n.max(0) as usize);
            unsafe { std::ptr::copy_nonoverlapping(self.text[self.at..].as_ptr(), to.cast(), there) };
            self.at += there;
            self.got = there as u64;
            if (there as i64) < n {
                (self.end, self.bad) = (true, true);
            }
        }
    }
    pub fn ignore(&mut self, n: i64, stop: i32) {
        self.got = 0;
        while self.good() && (self.got as i64) < n {
            let Some(b) = self.text.get(self.at) else {
                self.end = true;
                break;
            };
            self.at += 1;
            self.got += 1;
            if i32::from(*b) == stop { break }
        }
    }
    pub fn get(&mut self, stays: bool) -> i32 {
        if !self.ready(false) {
            return -1;
        }
        let Some(b) = self.text.get(self.at).copied() else {
            (self.end, self.bad) = (true, !stays);
            return -1;
        };
        self.at += usize::from(!stays);
        i32::from(b)
    }
}

/// What a thread gives when it is done, or what stopped it.
struct CppLater<T> {
    value: std::sync::Mutex<Option<std::thread::Result<T>>>,
    done: std::sync::atomic::AtomicBool,
    there: std::sync::Condvar,
}

impl<T> CppLater<T> {
    fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self { value: std::sync::Mutex::new(None), done: std::sync::atomic::AtomicBool::new(false), there: std::sync::Condvar::new() })
    }
    fn get(&self) -> std::sync::MutexGuard<'_, Option<std::thread::Result<T>>> {
        self.value.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn set(&self, value: std::thread::Result<T>) {
        let mut held = self.get();
        *held = Some(value);
        self.done.store(true, std::sync::atomic::Ordering::SeqCst);
        self.there.notify_all();
    }
    fn is(&self) -> bool {
        self.done.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Waits for its thread when nobody needs it any more.
struct CppJoin(CppThread);
impl Drop for CppJoin {
    fn drop(&mut self) {
        self.0.join();
    }
}

/// `std::future`
pub struct CppFuture<T> {
    of: Option<std::sync::Arc<CppLater<T>>>,
    runs: Option<std::sync::Arc<CppJoin>>,
}

impl<T> Clone for CppFuture<T> {
    fn clone(&self) -> Self {
        Self { of: self.of.clone(), runs: self.runs.clone() }
    }
}
impl<T> Default for CppFuture<T> {
    fn default() -> Self {
        Self { of: None, runs: None }
    }
}

impl<T> CppFuture<T> {
    fn state(&self) -> &CppLater<T> {
        self.of.as_ref().expect("std::future_error")
    }
    pub fn valid(&self) -> bool {
        self.of.is_some()
    }
    pub fn wait(&self) {
        let of = self.state();
        drop(of.there.wait_while(of.get(), |_| !of.is()));
    }
    /// If it came within that time.
    pub fn wait_for(&self, time: std::time::Duration) -> bool {
        let of = self.state();
        drop(of.there.wait_timeout_while(of.get(), time, |_| !of.is()));
        of.is()
    }
    pub fn get(&mut self) -> T {
        self.wait();
        let value = self.state().get().take().expect("std::future_error");
        *self = Self::default();
        value.unwrap_or_else(|why| std::panic::resume_unwind(why))
    }
}

/// `std::async`
pub fn cpp_async<T>(run: impl FnOnce() -> T) -> CppFuture<T> {
    let of = CppLater::new();
    let to = of.clone();
    let thread = CppThread::start(false, move |_| to.set(std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))));
    CppFuture { of: Some(of), runs: Some(std::sync::Arc::new(CppJoin(thread))) }
}

/// `std::promise`
pub struct CppPromise<T>(std::sync::Arc<CppLater<T>>);

impl<T> Clone for CppPromise<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<T> Default for CppPromise<T> {
    fn default() -> Self {
        Self(CppLater::new())
    }
}
impl<T> CppPromise<T> {
    pub fn future(&self) -> CppFuture<T> {
        CppFuture { of: Some(self.0.clone()), runs: None }
    }
    pub fn set(&self, value: T) {
        assert!(!self.0.is(), "std::future_error");
        self.0.set(Ok(value));
    }
}

/// `std::packaged_task` without arguments.
pub struct CppTask<T> {
    run: Option<std::sync::Arc<dyn Fn() -> T>>,
    of: CppPromise<T>,
}

impl<T> Clone for CppTask<T> {
    fn clone(&self) -> Self {
        Self { run: self.run.clone(), of: self.of.clone() }
    }
}
impl<T> Default for CppTask<T> {
    fn default() -> Self {
        Self::new(None)
    }
}
impl<T> CppTask<T> {
    pub fn new(run: Option<std::sync::Arc<dyn Fn() -> T>>) -> Self {
        Self { run, of: CppPromise::default() }
    }
    pub fn valid(&self) -> bool {
        self.run.is_some()
    }
    pub fn future(&self) -> CppFuture<T> {
        self.of.future()
    }
    pub fn run(&self) {
        let run = self.run.clone().expect("std::future_error");
        self.of.0.set(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run())));
    }
}

/// `std::mt19937`
#[derive(Clone)]
pub struct CppTwist(Vec<u32>, usize);

impl Default for CppTwist {
    fn default() -> Self {
        Self::new(5489)
    }
}
impl CppTwist {
    pub fn new(seed: u32) -> Self {
        let mut all = vec![seed; 624];
        for i in 1..624 {
            all[i] = (all[i - 1] ^ all[i - 1] >> 30).wrapping_mul(1_812_433_253).wrapping_add(i as u32);
        }
        Self(all, 624)
    }
    pub fn next(&mut self) -> u32 {
        if self.1 == 624 {
            for i in 0..624 {
                let y = self.0[i] & 0x8000_0000 | self.0[(i + 1) % 624] & 0x7fff_ffff;
                self.0[i] = self.0[(i + 397) % 624] ^ y >> 1 ^ if y & 1 == 1 { 0x9908_b0df } else { 0 };
            }
            self.1 = 0;
        }
        let mut y = self.0[self.1];
        self.1 += 1;
        y ^= y >> 11;
        y ^= y << 7 & 0x9d2c_5680;
        y ^= y << 15 & 0xefc6_0000;
        y ^ y >> 18
    }
}

/// `std::random_device`
#[derive(Clone, Default)]
pub struct CppChance;

impl CppChance {
    pub fn next(&self) -> u32 {
        // Rust asks the system for new keys here.
        std::hash::BuildHasher::hash_one(&std::collections::hash_map::RandomState::new(), std::time::Instant::now()) as u32
    }
}

/// `std::uniform_int_distribution`: each number from the first to the last is as likely. Which one comes is free in C++.
#[derive(Clone, Copy)]
pub struct CppEven(pub i128, pub i128);

impl CppEven {
    pub fn pick(&self, mut next: impl FnMut() -> u32) -> i128 {
        let span = (self.1 - self.0 + 1).max(1) as u128;
        let most = (1u128 << 64) / span * span;
        loop {
            let v = u128::from(next()) << 32 | u128::from(next());
            if v < most { return self.0 + (v % span) as i128 }
        }
    }
}

/// `boost::crc_optimal`
#[derive(Clone)]
pub struct CppCrc<const BITS: u32, const POLY: u64, const INIT: u64, const XOR: u64, const IN: bool, const OUT: bool>(u64);

impl<const BITS: u32, const POLY: u64, const INIT: u64, const XOR: u64, const IN: bool, const OUT: bool> Default for CppCrc<BITS, POLY, INIT, XOR, IN, OUT> {
    fn default() -> Self {
        Self(INIT)
    }
}
impl<const BITS: u32, const POLY: u64, const INIT: u64, const XOR: u64, const IN: bool, const OUT: bool> CppCrc<BITS, POLY, INIT, XOR, IN, OUT> {
    const MASK: u64 = u64::MAX >> (64 - BITS);
    const TABLE: [u64; 256] = {
        let (mut all, mut i) = ([0; 256], 0);
        while i < 256 {
            let (mut v, mut k) = ((if IN { (i as u8).reverse_bits() } else { i as u8 } as u64) << (BITS - 8), 0);
            while k < 8 {
                v = (v << 1 ^ if v >> (BITS - 1) & 1 == 1 { POLY } else { 0 }) & Self::MASK;
                k += 1;
            }
            // The place in the table is the byte as it comes, before it is turned around.
            all[i] = v;
            i += 1;
        }
        all
    };
    pub fn add(&mut self, bytes: &[u8]) {
        for b in bytes {
            let top = (self.0 >> (BITS - 8)) as u8;
            let at = if IN { b ^ top.reverse_bits() } else { b ^ top };
            self.0 = (self.0 << 8 ^ Self::TABLE[at as usize]) & Self::MASK;
        }
    }
    pub fn sum(&self) -> u64 {
        (if OUT { self.0.reverse_bits() >> (64 - BITS) } else { self.0 }) ^ XOR
    }
}

/// `boost::circular_buffer`: when it is full, the oldest makes room.
#[derive(Clone, Default, Debug)]
pub struct CppRing<T> {
    pub all: std::collections::VecDeque<T>,
    pub most: usize,
}

impl<T> CppRing<T> {
    pub fn new(most: usize) -> Self {
        Self { all: std::collections::VecDeque::with_capacity(most), most }
    }
    pub fn push(&mut self, value: T) {
        if self.all.len() == self.most {
            self.all.pop_front();
        }
        if self.most > 0 {
            self.all.push_back(value);
        }
    }
    pub fn push_first(&mut self, value: T) {
        if self.all.len() == self.most {
            self.all.pop_back();
        }
        if self.most > 0 {
            self.all.push_front(value);
        }
    }
}

/// How a file is opened: if that is only for writing, or else if it goes on at the end. The numbers are Visual C++'s
/// (in 1, out 2, at the end 4, more 8) or those of Clang's library (more 1, at the end 2, binary 4, in 8, out 16).
pub fn cpp_open_mode(how: i32, writes: bool) -> bool {
    let (reads, more) = if CPP_MODES_OF_CLANG { (8, 1) } else { (1, 8) };
    if writes { how & reads == 0 } else { how & more != 0 }
}
const CPP_MODES_OF_CLANG: bool = !cfg!(windows);
