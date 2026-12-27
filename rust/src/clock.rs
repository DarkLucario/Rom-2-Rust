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

/// The seconds of a time as `iso` writes it, from the start of 1601, to compare two of them.
pub fn seconds(iso: &str) -> Option<f64> {
    let (date, time) = iso.split_once('T')?;
    let (time, offset) = match time.rfind(['+', '-']) {
        Some(at) => {
            let (h, m) = time[at + 1..].split_once(':')?;
            (&time[..at], (h.parse::<f64>().ok()? * 3600.0 + m.parse::<f64>().ok()? * 60.0) * if time[at..].starts_with('-') { -1.0 } else { 1.0 })
        }
        None => (time, 0.0),
    };
    let numbers = |x: &str, by: char| x.split(by).map(|n| n.parse::<f64>().ok()).collect::<Option<Vec<_>>>().filter(|n| n.len() == 3);
    let (d, t) = (numbers(date, '-')?, numbers(time, ':')?);
    let (at, mut file) = (SYSTEMTIME { wYear: d[0] as u16, wMonth: d[1] as u16, wDay: d[2] as u16, ..Default::default() }, FILETIME::default());
    if unsafe { SystemTimeToFileTime(&at, &mut file) } == 0 {
        return None;
    }
    Some((((file.dwHighDateTime as i64) << 32 | file.dwLowDateTime as i64) / 10_000_000) as f64 + t[0] * 3600.0 + t[1] * 60.0 + t[2] - offset)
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
        assert_eq!(super::seconds("2026-03-01T00:00:01+01:00").unwrap() - super::seconds("2026-02-28T22:59:59.500000-00:30").unwrap(), -1798.5);
        assert_eq!(super::seconds("soon"), None);
    }
}
