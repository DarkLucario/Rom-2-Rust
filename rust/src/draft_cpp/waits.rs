
// Time, locks and threads of C++.

/// A number that a span of time is counted in.
pub trait CppRep: Copy {
    const WHOLE: bool;
    fn whole(self) -> i128;
    fn real(self) -> f64;
    fn from_whole(v: i128) -> Self;
    fn from_real(v: f64) -> Self;
}
macro_rules! cpp_reps {
    ($($t:ty => $whole:literal),*) => { $(impl CppRep for $t {
        const WHOLE: bool = $whole;
        fn whole(self) -> i128 { self as i128 }
        fn real(self) -> f64 { self as f64 }
        fn from_whole(v: i128) -> Self { v as $t }
        fn from_real(v: f64) -> Self { v as $t }
    })* };
}
cpp_reps!(i32 => true, u32 => true, i64 => true, u64 => true, f32 => false, f64 => false);

/// `std::chrono::duration`: so many times `N / D` seconds.
#[derive(Clone, Copy, Debug, Default)]
pub struct CppTime<R, const N: i64, const D: i64>(pub R);

/// `std::chrono::time_point`: the time since its clock began.
#[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd)]
pub struct CppWhen<T>(pub T);

impl<R: CppRep, const N: i64, const D: i64> CppTime<R, N, D> {
    pub fn cast<R2: CppRep, const N2: i64, const D2: i64>(self) -> CppTime<R2, N2, D2> {
        CppTime(if R::WHOLE && R2::WHOLE {
            R2::from_whole(self.0.whole() * (N as i128 * D2 as i128) / (D as i128 * N2 as i128))
        } else {
            R2::from_real(self.0.real() * (N as f64 * D2 as f64) / (D as f64 * N2 as f64))
        })
    }
    fn real_time(self) -> std::time::Duration {
        let n: CppTime<i64, 1, 1_000_000_000> = self.cast();
        std::time::Duration::from_nanos(n.0.max(0) as u64)
    }
}
impl<R: CppRep, const N: i64, const D: i64, R2: CppRep, const N2: i64, const D2: i64> PartialEq<CppTime<R2, N2, D2>> for CppTime<R, N, D> {
    fn eq(&self, other: &CppTime<R2, N2, D2>) -> bool {
        self.partial_cmp(other) == Some(std::cmp::Ordering::Equal)
    }
}
impl<R: CppRep, const N: i64, const D: i64, R2: CppRep, const N2: i64, const D2: i64> PartialOrd<CppTime<R2, N2, D2>> for CppTime<R, N, D> {
    fn partial_cmp(&self, other: &CppTime<R2, N2, D2>) -> Option<std::cmp::Ordering> {
        if R::WHOLE && R2::WHOLE {
            (self.0.whole() * N as i128 * D2 as i128).partial_cmp(&(other.0.whole() * N2 as i128 * D as i128))
        } else {
            (self.0.real() * N as f64 * D2 as f64).partial_cmp(&(other.0.real() * N2 as f64 * D as f64))
        }
    }
}

/// How long it is until then. The steady clock began when the program did, the other one in 1970.
pub fn cpp_left<R: CppRep, const N: i64, const D: i64>(when: CppWhen<CppTime<R, N, D>>) -> CppTime<i64, 1, 1_000_000_000> {
    let then: CppTime<i64, 1, 1_000_000_000> = when.0.cast();
    let now = if then.0 > 1_000_000_000_000_000_000 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as i64)
    } else {
        cpp_steady::<i64, 1, 1_000_000_000>().0.0
    };
    CppTime(then.0.saturating_sub(now))
}

pub fn cpp_steady<R: CppRep, const N: i64, const D: i64>() -> CppWhen<CppTime<R, N, D>> {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    // Not from 0, for a program may take that as "never".
    let since = START.get_or_init(std::time::Instant::now).elapsed().as_nanos() as i64 + 1_000_000_000;
    CppWhen(CppTime::<i64, 1, 1_000_000_000>(since).cast())
}

pub fn cpp_wall<R: CppRep, const N: i64, const D: i64>() -> CppWhen<CppTime<R, N, D>> {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as i64);
    CppWhen(CppTime::<i64, 1, 1_000_000_000>(since).cast())
}

pub fn cpp_sleep<R: CppRep, const N: i64, const D: i64>(time: CppTime<R, N, D>) {
    std::thread::sleep(time.real_time());
}

/// A number for the thread that runs, never 0.
pub fn cpp_thread_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    thread_local!(static ID: u64 = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    ID.with(|id| *id)
}

#[derive(Default)]
struct CppOwner {
    thread: u64,
    times: u32,
    readers: u32,
}

/// All kinds of `std::mutex`: the same thread may take it again, and several can read.
#[derive(Default)]
pub struct CppMutex {
    owner: std::sync::Mutex<CppOwner>,
    free: std::sync::Condvar,
}

impl Clone for CppMutex {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl CppMutex {
    fn get(&self) -> std::sync::MutexGuard<'_, CppOwner> {
        self.owner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub fn lock(&self) {
        let (me, mut owner) = (cpp_thread_id(), self.get());
        while owner.times > 0 && owner.thread != me || owner.readers > 0 {
            owner = self.free.wait(owner).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        (owner.thread, owner.times) = (me, owner.times + 1);
    }
    pub fn try_lock(&self) -> bool {
        let (me, mut owner) = (cpp_thread_id(), self.get());
        let free = !(owner.times > 0 && owner.thread != me || owner.readers > 0);
        if free {
            (owner.thread, owner.times) = (me, owner.times + 1);
        }
        free
    }
    pub fn unlock(&self) {
        let mut owner = self.get();
        owner.times = owner.times.saturating_sub(1);
        if owner.times == 0 {
            self.free.notify_all();
        }
    }
    pub fn lock_shared(&self) {
        let mut owner = self.get();
        while owner.times > 0 {
            owner = self.free.wait(owner).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        owner.readers += 1;
    }
    pub fn unlock_shared(&self) {
        let mut owner = self.get();
        owner.readers = owner.readers.saturating_sub(1);
        if owner.readers == 0 {
            self.free.notify_all();
        }
    }
}

/// `lock_guard`, `scoped_lock`, `unique_lock` and `shared_lock`.
#[derive(Default)]
pub struct CppLock {
    on: Vec<*mut CppMutex>,
    shared: bool,
    held: bool,
}

impl CppLock {
    /// `how`: 0 takes it, 1 leaves it for later, 2 only tries, 3 has it already.
    pub fn new(on: Vec<*mut CppMutex>, shared: bool, how: u8) -> Self {
        let mut this = Self { on, shared, held: how == 3 };
        match how {
            0 => this.lock(),
            2 => _ = this.try_lock(),
            _ => {}
        }
        this
    }
    pub fn lock(&mut self) {
        if self.shared {
            self.on.iter().for_each(|m| unsafe { (**m).lock_shared() });
        } else if let [one] = self.on[..] {
            unsafe { (*one).lock() };
        } else {
            // Waits for one only while it has none, so that two threads cannot wait for each other.
            let mut from = 0;
            while !self.on.is_empty() {
                let n = self.on.len();
                unsafe { (*self.on[from]).lock() };
                let Some(missing) = (1..n).find(|i| unsafe { !(*self.on[(from + i) % n]).try_lock() }) else { break };
                (0..missing).for_each(|i| unsafe { (*self.on[(from + i) % n]).unlock() });
                from = (from + missing) % n;
                std::thread::yield_now();
            }
        }
        self.held = true;
    }
    pub fn try_lock(&mut self) -> bool {
        let got = self.on.iter().take_while(|m| unsafe { (***m).try_lock() }).count();
        self.held = got == self.on.len();
        if !self.held {
            self.on[..got].iter().for_each(|m| unsafe { (**m).unlock() });
        }
        self.held
    }
    pub fn unlock(&mut self) {
        if std::mem::take(&mut self.held) {
            for m in &self.on {
                unsafe { if self.shared { (**m).unlock_shared() } else { (**m).unlock() } };
            }
        }
    }
    pub fn owns(&self) -> bool {
        self.held
    }
}
impl Drop for CppLock {
    fn drop(&mut self) {
        self.unlock();
    }
}

/// Both kinds of `std::condition_variable`.
#[derive(Default)]
pub struct CppSignal {
    times: std::sync::Mutex<u64>,
    called: std::sync::Condvar,
}

impl Clone for CppSignal {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl CppSignal {
    /// Wakes all: C++ allows a thread to wake up without a reason.
    pub fn notify(&self) {
        *self.times.lock().unwrap_or_else(std::sync::PoisonError::into_inner) += 1;
        self.called.notify_all();
    }
    /// False when the time is over.
    fn once(&self, lock: &mut CppLock, until: Option<std::time::Instant>) -> bool {
        let mut times = self.times.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = *times;
        lock.unlock();
        let mut in_time = true;
        while *times == before && in_time {
            times = match until {
                None => self.called.wait(times).unwrap_or_else(std::sync::PoisonError::into_inner),
                Some(end) => {
                    let left = end.saturating_duration_since(std::time::Instant::now());
                    in_time = !left.is_zero();
                    self.called.wait_timeout(times, left).unwrap_or_else(std::sync::PoisonError::into_inner).0
                }
            };
        }
        drop(times);
        lock.lock();
        in_time
    }
    pub fn wait(&self, lock: *mut CppLock) {
        self.once(unsafe { &mut *lock }, None);
    }
    pub fn wait_until_true(&self, lock: *mut CppLock, mut test: impl FnMut() -> bool) {
        while !test() {
            self.wait(lock);
        }
    }
    /// `std::cv_status`: 1 when the time is over.
    pub fn wait_for<R: CppRep, const N: i64, const D: i64>(&self, lock: *mut CppLock, time: CppTime<R, N, D>) -> i32 {
        i32::from(!self.once(unsafe { &mut *lock }, Some(std::time::Instant::now() + time.real_time())))
    }
    pub fn wait_for_true<R: CppRep, const N: i64, const D: i64>(&self, lock: *mut CppLock, time: CppTime<R, N, D>, mut test: impl FnMut() -> bool) -> bool {
        let end = std::time::Instant::now() + time.real_time();
        while !test() {
            if !self.once(unsafe { &mut *lock }, Some(end)) {
                return test();
            }
        }
        true
    }
    /// Ends too when the thread is told to stop. It looks for that every few milliseconds.
    pub fn wait_or_stop(&self, lock: *mut CppLock, stop: &CppStop, time: Option<std::time::Duration>, mut test: impl FnMut() -> bool) -> bool {
        let end = time.map(|t| std::time::Instant::now() + t);
        while !test() {
            let now = std::time::Instant::now();
            if stop.asked() || end.is_some_and(|e| now >= e) {
                return test();
            }
            let next = now + std::time::Duration::from_millis(5);
            self.once(unsafe { &mut *lock }, Some(end.map_or(next, |e| e.min(next))));
        }
        true
    }
}

/// `std::stop_token` and `std::stop_source`.
#[derive(Clone, Default)]
pub struct CppStop(std::sync::Arc<CppStopping>);

#[derive(Default)]
struct CppStopping {
    asked: std::sync::atomic::AtomicBool,
    next: std::sync::atomic::AtomicU64,
    calls: std::sync::Mutex<Vec<(u64, std::sync::Arc<dyn Fn()>)>>,
}

impl CppStop {
    pub fn asked(&self) -> bool {
        self.0.asked.load(std::sync::atomic::Ordering::SeqCst)
    }
    /// True for the first that asks.
    pub fn ask(&self) -> bool {
        let calls = {
            let mut calls = self.0.calls.lock().unwrap_or_else(|e| e.into_inner());
            if self.0.asked.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return false;
            }
            std::mem::take(&mut *calls)
        };
        calls.iter().for_each(|c| (c.1)());
        true
    }
}

/// `std::stop_callback`: runs once when a stop is asked for, or at once when that was already so.
#[derive(Default)]
pub struct CppStopCall(CppStop, u64);

impl CppStopCall {
    pub fn new(stop: &CppStop, call: Option<std::sync::Arc<dyn Fn()>>) -> Self {
        let Some(call) = call else { return Self::default() };
        let mut calls = stop.0.calls.lock().unwrap_or_else(|e| e.into_inner());
        if stop.asked() {
            drop(calls);
            call();
            return Self::default();
        }
        let id = stop.0.next.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        calls.push((id, call));
        drop(calls);
        Self(stop.clone(), id)
    }
}

impl Drop for CppStopCall {
    fn drop(&mut self) {
        self.0.0.calls.lock().unwrap_or_else(|e| e.into_inner()).retain(|c| c.0 != self.1);
    }
}

/// `std::thread` and `std::jthread`.
#[derive(Default)]
pub struct CppThread {
    runs: Option<std::thread::JoinHandle<()>>,
    id: std::sync::Arc<std::sync::atomic::AtomicU64>,
    stop: CppStop,
    joins: bool,
}

impl Clone for CppThread {
    /// C++ only moves it, so nothing has to be made again.
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// As in C++, the program itself has to see to it that threads do not meet in an object.
struct CppSent<T>(T);
unsafe impl<T> Send for CppSent<T> {}

impl CppThread {
    pub fn start(joins: bool, run: impl FnOnce(CppStop)) -> Self {
        let (stop, id) = (CppStop::default(), std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)));
        let run: Box<dyn FnOnce(CppStop)> = Box::new(run);
        // What it holds are pointers and copies, which live as long as in C++.
        let sent = CppSent((unsafe { std::mem::transmute::<Box<dyn FnOnce(CppStop) + '_>, Box<dyn FnOnce(CppStop) + 'static>>(run) }, stop.clone(), id.clone()));
        let (ready, wait) = std::sync::mpsc::channel();
        let runs = std::thread::Builder::new().stack_size(16 << 20).spawn(move || {
            let sent = sent;
            let CppSent((run, stop, id)) = sent;
            id.store(cpp_thread_id(), std::sync::atomic::Ordering::SeqCst);
            _ = ready.send(());
            run(stop);
        });
        _ = wait.recv();
        Self { runs: runs.ok(), id, stop, joins }
    }
    pub fn joinable(&self) -> bool {
        self.runs.is_some()
    }
    pub fn join(&mut self) {
        if let Some(Err(why)) = self.runs.take().map(std::thread::JoinHandle::join) {
            std::panic::resume_unwind(why);
        }
    }
    pub fn detach(&mut self) {
        self.runs = None;
    }
    pub fn id(&self) -> u64 {
        if self.joinable() { self.id.load(std::sync::atomic::Ordering::SeqCst) } else { 0 }
    }
    pub fn stop(&self) -> &CppStop {
        &self.stop
    }
}
impl Drop for CppThread {
    fn drop(&mut self) {
        if self.joinable() {
            if !self.joins {
                std::process::abort(); // as C++ does with a thread that nobody waited for
            }
            self.stop.ask();
            self.join();
        }
    }
}
