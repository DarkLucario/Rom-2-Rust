//! The time of day here, and the clock that all processes of the pipeline share.
use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::System::SystemInformation::{GetSystemTimePreciseAsFileTime, GetTickCount64};
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime};

/// Seconds since Windows started: the same as Python's time.monotonic().
pub fn monotonic() -> f64 {
    unsafe { GetTickCount64() as f64 / 1000.0 }
}

pub struct Now {
    at: SYSTEMTIME,
    micros: u32,
    offset: i64,
}

pub fn now() -> Now {
    let ticks = |t: &FILETIME| (t.dwHighDateTime as i64) << 32 | t.dwLowDateTime as i64;
    unsafe {
        let (mut file, mut utc, mut at, mut whole, mut local) = (FILETIME::default(), SYSTEMTIME::default(), SYSTEMTIME::default(), FILETIME::default(), FILETIME::default());
        GetSystemTimePreciseAsFileTime(&mut file);
        FileTimeToSystemTime(&file, &mut utc);
        SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut at);
        SystemTimeToFileTime(&utc, &mut whole);
        SystemTimeToFileTime(&at, &mut local);
        Now { at, micros: (ticks(&file) % 10_000_000 / 10) as u32, offset: (ticks(&local) - ticks(&whole)) / 600_000_000 }
    }
}

impl Now {
    /// 2026-12-26 16:34
    pub fn minute(&self) -> String {
        let t = &self.at;
        format!("{:04}-{:02}-{:02} {:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute)
    }

    /// 2026-12-26T16:34:05-07:00
    pub fn iso(&self) -> String {
        self.exact("")
    }

    /// 2026-12-26T16:34:05.123456-07:00
    pub fn iso_micros(&self) -> String {
        self.exact(&if self.micros > 0 { format!(".{:06}", self.micros) } else { String::new() })
    }

    fn exact(&self, part: &str) -> String {
        let (sign, off) = (if self.offset < 0 { '-' } else { '+' }, self.offset.abs());
        format!("{}:{:02}{part}{sign}{:02}:{:02}", self.minute().replace(' ', "T"), self.at.wSecond, off / 60, off % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_as_in_python() {
        let code = "import datetime,time; print(datetime.datetime.now().astimezone().isoformat(timespec='seconds'), time.monotonic())";
        let (before, tick) = (now().iso(), monotonic());
        let done = crate::leash::Program::new("python").args(["-I", "-c", code]).out(crate::leash::Out::Kept).run().unwrap();
        let said = String::from_utf8(done.out).unwrap();
        let (iso, seconds) = said.trim().split_once(' ').unwrap();
        assert!(before.as_str() <= iso && iso <= now().iso().as_str(), "{before} {iso}");
        assert_eq!(before.len(), iso.len());
        let seconds: f64 = seconds.parse().unwrap();
        assert!(tick <= seconds && seconds <= monotonic(), "{tick} {seconds}");
        assert_eq!(now().iso_micros().len(), before.len() + 7);
    }
}
