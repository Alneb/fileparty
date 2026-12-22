//! Sizes, durations and speeds as a person reads them: `4.2 MiB`, `1.3 s`, `2 min 05 s`.

use std::time::Duration;

/// `512 B`, `4.2 KiB`, `13 MiB`, `1.0 GiB` (three significant digits at most).
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if v < 10.0 {
        format!("{v:.1} {}", UNITS[u])
    } else {
        format!("{v:.0} {}", UNITS[u])
    }
}

/// `0.4 ms`, `12 ms`, `1.3 s`, `42 s`, `2 min 05 s`, `1 h 02 min`.
pub fn duration(d: Duration) -> String {
    let s = d.as_secs_f64();
    if s < 0.001 {
        format!("{:.1} ms", s * 1e3)
    } else if s < 1.0 {
        format!("{:.0} ms", s * 1e3)
    } else if s < 10.0 {
        format!("{s:.1} s")
    } else if s < 60.0 {
        format!("{s:.0} s")
    } else if s < 3600.0 {
        let t = s as u64;
        format!("{} min {:02} s", t / 60, t % 60)
    } else {
        let t = s as u64;
        format!("{} h {:02} min", t / 3600, t % 3600 / 60)
    }
}

/// `3.2 MiB/s`; `None` when the time is too short to mean anything.
pub fn speed(n: u64, d: Duration) -> Option<String> {
    let s = d.as_secs_f64();
    (s >= 0.05 && n >= 64 << 10).then(|| format!("{}/s", bytes((n as f64 / s) as u64)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_well() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1023), "1023 B");
        assert_eq!(bytes(1536), "1.5 KiB");
        assert_eq!(bytes(13 << 20), "13 MiB");
        assert_eq!(bytes(1 << 30), "1.0 GiB");
        assert_eq!(duration(Duration::from_micros(400)), "0.4 ms");
        assert_eq!(duration(Duration::from_millis(12)), "12 ms");
        assert_eq!(duration(Duration::from_millis(1340)), "1.3 s");
        assert_eq!(duration(Duration::from_secs(125)), "2 min 05 s");
        assert_eq!(duration(Duration::from_secs(3720)), "1 h 02 min");
        assert_eq!(
            speed(10 << 20, Duration::from_secs(2)).as_deref(),
            Some("5.0 MiB/s")
        );
        assert_eq!(speed(100, Duration::from_secs(2)), None);
    }
}
