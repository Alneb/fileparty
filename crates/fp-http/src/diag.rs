//! `?stack`: the admin's "what is the server doing right now" report.
//!
//! Upstream prints Python thread stacks. A Rust binary has no interpreter stacks to print, but the
//! kernel knows what matters for "why is it slow": per thread its name, state (running, sleeping,
//! waiting on disk), CPU share over a short sample, scheduling policy and what kernel call it waits
//! in; for the process its memory and swap; for the machine the load and pressure (PSI) on CPU,
//! disk and memory; and the indexer's own view (hash progress, slowed/paused). Everything comes
//! from `/proc/self` (no privileges, no unsafe); a field that cannot be read shows as `?`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::time::Duration;

use fp_log::human;

use crate::AppState;

/// CPU shares are measured over this long.
const SAMPLE: Duration = Duration::from_millis(500);

/// One thread as `/proc/self/task/<tid>/stat` describes it.
#[derive(Debug, Clone)]
struct Thread {
    tid: u32,
    name: String,
    state: char,
    /// utime + stime, in clock ticks.
    ticks: u64,
    nice: i64,
    policy: u32,
    wchan: String,
}

fn threads() -> BTreeMap<u32, Thread> {
    let Ok(dir) = std::fs::read_dir("/proc/self/task") else {
        return BTreeMap::new();
    };
    dir.filter_map(|e| {
        let tid: u32 = e.ok()?.file_name().to_str()?.parse().ok()?;
        let stat = std::fs::read_to_string(format!("/proc/self/task/{tid}/stat")).ok()?;
        // "tid (comm) S ..." — comm may contain spaces and ')', so split at the LAST ')'
        let (head, rest) = stat.rsplit_once(')')?;
        let name = head.split_once('(')?.1.to_owned();
        let f: Vec<&str> = rest.split_whitespace().collect();
        // rest[0] is field 3 (state); field N is f[N - 3]
        let num = |n: usize| {
            f.get(n - 3)
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(0)
        };
        let wchan = std::fs::read_to_string(format!("/proc/self/task/{tid}/wchan"))
            .ok()
            .filter(|w| !w.is_empty() && w != "0")
            .unwrap_or_else(|| "-".into());
        Some((
            tid,
            Thread {
                tid,
                name,
                state: f.first().and_then(|s| s.chars().next()).unwrap_or('?'),
                ticks: (num(14) + num(15)).max(0) as u64,
                nice: num(19),
                policy: num(41).max(0) as u32,
                wchan,
            },
        ))
    })
    .collect()
}

fn state_word(s: char) -> &'static str {
    match s {
        'R' => "running",
        'S' => "sleeping",
        'D' => "disk wait",
        'Z' => "zombie",
        'T' | 't' => "stopped",
        'I' => "idle",
        _ => "?",
    }
}

fn policy_word(p: u32) -> &'static str {
    match p {
        0 => "normal",
        1 => "fifo",
        2 => "rr",
        3 => "batch",
        5 => "idle",
        6 => "deadline",
        _ => "?",
    }
}

/// `Key:   value` lines of a /proc file, as a map.
fn kv(path: &str) -> BTreeMap<String, String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect()
}

/// "59512 kB" (how /proc counts) as "58.1 MiB"; anything else unchanged.
fn kb(v: String) -> String {
    v.strip_suffix(" kB")
        .and_then(|n| n.trim().parse::<u64>().ok())
        .map_or(v, |n| human::bytes(n * 1024))
}

/// `/proc/pressure/<what>`'s "some" line, shortened: "avg10 4.1 %, avg60 3.0 %".
fn pressure(what: &str) -> String {
    let Ok(s) = std::fs::read_to_string(format!("/proc/pressure/{what}")) else {
        return "? (no PSI on this kernel)".into();
    };
    let Some(some) = s.lines().find(|l| l.starts_with("some")) else {
        return "?".into();
    };
    let pick = |k: &str| {
        some.split_whitespace()
            .find_map(|w| w.strip_prefix(k))
            .unwrap_or("?")
            .to_owned()
    };
    format!(
        "{} % (10 s), {} % (1 min), {} % (5 min)",
        pick("avg10="),
        pick("avg60="),
        pick("avg300=")
    )
}

/// The report. Sleeps [`SAMPLE`] in the middle to measure CPU shares.
pub(crate) async fn report(st: &AppState) -> String {
    let before = tokio::task::spawn_blocking(threads)
        .await
        .unwrap_or_default();
    tokio::time::sleep(SAMPLE).await;
    let after = tokio::task::spawn_blocking(threads)
        .await
        .unwrap_or_default();
    let hz = rustix::param::clock_ticks_per_second().max(1);
    let mut o = String::new();
    let _ = writeln!(
        o,
        "fileparty {} — what the server is doing now\n\
         (upstream prints Python thread stacks; a Rust binary has none, so this is what the kernel \
         knows about each thread, plus memory, machine pressure and the indexer)\n",
        fp_log::version()
    );

    let me = kv("/proc/self/status");
    let g = |k: &str| kb(me.get(k).cloned().unwrap_or_else(|| "?".into()));
    let fds = std::fs::read_dir("/proc/self/fd").map_or(0, |d| d.count());
    let _ = writeln!(o, "== process");
    let _ = writeln!(
        o,
        "pid {}   uptime {}",
        std::process::id(),
        human::duration(st.counters.uptime())
    );
    let _ = writeln!(
        o,
        "memory: resident {} (peak {}), swapped out {}, heap+stacks {}",
        g("VmRSS"),
        g("VmHWM"),
        g("VmSwap"),
        g("RssAnon")
    );
    let _ = writeln!(o, "threads {}   open files/sockets {fds}\n", g("Threads"));

    let mem = kv("/proc/meminfo");
    let m = |k: &str| kb(mem.get(k).cloned().unwrap_or_else(|| "?".into()));
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let cores = std::thread::available_parallelism().map_or(0, |n| n.get());
    let _ = writeln!(o, "== machine");
    let _ = writeln!(
        o,
        "cores {cores}   load {} (1/5/15 min; above {cores} = work waiting for a core)",
        load.split_whitespace()
            .take(3)
            .collect::<Vec<_>>()
            .join(" ")
    );
    let _ = writeln!(
        o,
        "memory available {} of {}, swap free {} of {}",
        m("MemAvailable"),
        m("MemTotal"),
        m("SwapFree"),
        m("SwapTotal")
    );
    let _ = writeln!(o, "time something waited for — CPU:    {}", pressure("cpu"));
    let _ = writeln!(o, "                          — disk:   {}", pressure("io"));
    let _ = writeln!(
        o,
        "                          — memory: {}\n",
        pressure("memory")
    );

    let _ = writeln!(o, "== indexer");
    match &st.indexer {
        None => {
            let _ = writeln!(o, "off (no volume has e2ds)\n");
        }
        Some(ix) => {
            let _ = writeln!(o, "now: {}", ix.held().unwrap_or("running freely"));
            for (label, s) in ix.status() {
                let _ = write!(
                    o,
                    "{label}: {:?}, {} files in {} folders, {} to hash, {} to tag; {} ({} reader{})",
                    s.state,
                    s.files,
                    s.dirs,
                    s.unhashed,
                    s.untagged,
                    s.disk,
                    s.hash_threads,
                    if s.hash_threads == 1 { "" } else { "s" }
                );
                if let Some(h) = &s.hashing {
                    let _ = write!(
                        o,
                        "\n    hashing {} of {} files, {} of {} at {}/s{}",
                        h.files_done,
                        h.files_total,
                        human::bytes(h.bytes_done),
                        human::bytes(h.bytes_total),
                        human::bytes(h.rate),
                        h.eta_secs
                            .map(|e| format!(", ~{} left", human::duration(Duration::from_secs(e))))
                            .unwrap_or_default()
                    );
                }
                if let Some(e) = &s.last_error {
                    let _ = write!(o, "\n    last error: {e}");
                }
                o.push('\n');
            }
            o.push('\n');
        }
    }

    let _ = writeln!(
        o,
        "== threads (CPU over the last {} ms; 100 % = one core)",
        SAMPLE.as_millis()
    );
    let _ = writeln!(
        o,
        "{:>8}  {:<18} {:<10} {:>6}  {:<7} {:>4}  {:>10}  waiting in",
        "tid", "name", "state", "cpu", "policy", "nice", "cpu total"
    );
    let mut rows: Vec<(f64, &Thread)> = after
        .values()
        .map(|t| {
            let d = t
                .ticks
                .saturating_sub(before.get(&t.tid).map_or(t.ticks, |b| b.ticks));
            (d as f64 / hz as f64 / SAMPLE.as_secs_f64() * 100.0, t)
        })
        .collect();
    // busiest first, then by name so identical idle workers sit together
    rows.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
    for (cpu, t) in rows {
        let _ = writeln!(
            o,
            "{:>8}  {:<18} {:<10} {:>5.0}%  {:<7} {:>4}  {:>10}  {}",
            t.tid,
            t.name,
            state_word(t.state),
            cpu,
            policy_word(t.policy),
            t.nice,
            human::duration(Duration::from_secs(t.ticks / hz)),
            t.wchan
        );
    }
    o
}
