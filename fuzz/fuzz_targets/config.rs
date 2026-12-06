//! The config parser answers every text without panicking, and what it accepts has unique
//! volume vpaths. Inputs with an include line (`% path`) are skipped: they would read files.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else { return };
    if text.lines().any(|l| l.replace('\t', " ").trim_start().starts_with('%')) {
        return;
    }
    if let Ok(c) = fp_config::Config::from_str("fuzz.conf", text) {
        let mut seen = std::collections::BTreeSet::new();
        for v in &c.volumes {
            assert!(seen.insert(v.vpath.as_str().to_owned()), "duplicate {:?}", v.vpath);
        }
    }
});
