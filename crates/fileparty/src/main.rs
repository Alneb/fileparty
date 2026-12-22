//! fileparty: wiring, signals and graceful shutdown around the fp-http router.

mod cli;
mod serve;

use std::net::SocketAddr;

/// mimalloc instead of the C library's allocator: fewer locks between the many worker threads
/// (HTTP, indexer, thumbnails), less fragmentation (memory goes back to the OS), and on the
/// static musl build a large speed-up — musl's own malloc is notoriously slow.
#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;
use std::path::PathBuf;
use std::process::ExitCode;

use fp_config::Config;
use fp_http::{AppState, Snapshot};

#[tokio::main]
async fn main() -> ExitCode {
    let log = fp_log::init();
    let args = match cli::parse(std::env::args_os().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("fileparty: {e}\n\n{}", cli::USAGE);
            return ExitCode::from(2);
        }
    };
    if args.help {
        print!("{}", cli::USAGE);
        return ExitCode::SUCCESS;
    }
    if args.version {
        println!("fileparty {}", fp_log::version());
        return ExitCode::SUCCESS;
    }
    let code = match run(args, &log).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e}");
            ExitCode::FAILURE
        }
    };
    log.flush();
    code
}

/// The config's log settings, applied: the file opens and gets the lines logged so far.
fn configure_log(log: &fp_log::Handle, g: &fp_config::Log) -> Result<(), String> {
    let opts = fp_log::Opts {
        file: g.file.clone(),
        quiet: g.quiet,
        color: match g.color {
            fp_config::LogColor::Auto => fp_log::Color::Auto,
            fp_config::LogColor::Always => fp_log::Color::Always,
            fp_config::LogColor::Never => fp_log::Color::Never,
        },
        utc: g.utc,
        keep: g.keep,
    };
    for note in log.configure(&opts)? {
        tracing::warn!("{note}");
    }
    let Some(f) = &g.file else { return Ok(()) };
    tracing::info!("log file: {f}");
    // logrotate moves the file away and sends SIGHUP: write to a fresh one from then on (only
    // with a file: otherwise SIGHUP keeps its usual meaning, stop)
    if let Ok(mut hup) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()) {
        let log = log.clone();
        tokio::spawn(async move {
            while hup.recv().await.is_some() {
                log.reopen();
                tracing::info!("SIGHUP: log file reopened");
            }
        });
    }
    Ok(())
}

/// The config files named, then the command line; then the no-volume policy (docs/INSTALL.md).
fn load_config(args: &cli::Cli) -> Result<Config, Box<dyn std::error::Error>> {
    for p in &args.configs {
        tracing::info!("config: {}", p.display());
    }
    let mut config = Config::load_with(&args.configs, cli::SOURCE, &args.text)?;
    // `file:` passwords and [tokens] secrets: read, or generated where writable (docs/CONFIGURATION.md)
    config.resolve_secrets()?;
    // a config file may carry upstream options we do not know (a warning); an argument typo
    // is just wrong
    let typos: Vec<String> = config
        .warnings
        .iter()
        .filter(|w| w.loc.file.as_deref() == Some(std::path::Path::new(cli::SOURCE)))
        .filter_map(|w| match &w.kind {
            fp_config::WarningKind::UnknownOption(k) => {
                Some(format!("unknown option --{}", k.replace('_', "-")))
            }
            _ => None,
        })
        .collect();
    if !typos.is_empty() {
        return Err(format!("{} (see --help)", typos.join("; ")).into());
    }
    if !config.volumes.is_empty() {
        return Ok(config);
    }
    if !args.configs.is_empty() {
        let paths: Vec<String> = args
            .configs
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        return Err(format!(
            "the config ({}) defines no volumes, so nothing would be shared (a lost or broken \
             config, or a folder without *.conf files?); add a volume to it, or give one with \
             -v (e.g. -v .::rw)",
            paths.join(", ")
        )
        .into());
    }
    if cli::in_container() {
        return Err(
            "no config and no volumes inside a container: nothing is shared by default \
                    here; mount a config and pass -c, or give volumes with -v"
                .into(),
        );
    }
    let cwd = std::env::current_dir()?;
    let text = format!("{}{}", args.text, cli::default_volume(&cwd));
    let config = Config::from_str(cli::SOURCE, &text)?;
    let g = &config.global;
    let local_only = g.listen.iter().all(|ip| ip.is_loopback());
    tracing::warn!(
        "no config (-c) and no volumes (-v): sharing {} read-write to anyone who can reach the \
         server{}; see --help to share something else",
        cwd.display(),
        if local_only {
            " (this machine only)"
        } else {
            ""
        }
    );
    Ok(config)
}

/// `true` once SIGINT (Ctrl-C) or SIGTERM (`docker stop`, `systemctl stop`) arrived: both mean
/// a graceful shutdown. The handlers are registered before this returns, so no signal between
/// now and the first `wait_for` is missed.
fn stop_signal_watch() -> std::io::Result<tokio::sync::watch::Receiver<bool>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut sigint = signal(SignalKind::interrupt())?;
    let mut sigterm = signal(SignalKind::terminate())?;
    let (tx, rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        let which = tokio::select! {
            _ = sigint.recv() => "SIGINT",
            _ = sigterm.recv() => "SIGTERM",
        };
        tracing::info!("{which}: stopping");
        let _ = tx.send(true);
    });
    Ok(rx)
}

/// The thumbnailer: tools and sandbox detected now; office pages rendered by Euro-Office when
/// `EO_CONVERTER` and `EO_JWT_SECRET` are set (the variables copyparty-docker's plugin read —
/// the secret stays out of the config file) and the converter can reach us at `wopi-api`
/// (or `EO_CALLBACK`).
fn thumbnailer(config: &Config) -> fp_thumb::Thumber {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
    let callback = env("EO_CALLBACK").or_else(|| config.global.wopi.api_url.clone());
    let office = match (env("EO_CONVERTER"), env("EO_JWT_SECRET"), callback) {
        (Some(converter), Some(secret), Some(callback_base)) => Some(fp_thumb::office::Render {
            converter,
            secret,
            callback_base,
            handouts: Default::default(),
        }),
        (Some(_), Some(_), None) => {
            tracing::warn!(
                "EO_CONVERTER is set but the converter has no way back to us: set `wopi-api` or EO_CALLBACK; office pages are not rendered"
            );
            None
        }
        _ => None,
    };
    fp_thumb::Thumber::new(
        fp_thumb::Settings::detect(config.global.thumbs.workers, office)
            .with_acode(config.global.acode.clone())
            .with_jxl(!config.global.thumbs.no_jxl),
    )
}

async fn run(args: cli::Cli, log: &fp_log::Handle) -> Result<(), Box<dyn std::error::Error>> {
    let config = load_config(&args)?;
    if !args.check_config && args.import_shares.is_none() {
        configure_log(log, &config.global.log)?;
    }
    for w in &config.warnings {
        tracing::warn!("{w}");
    }
    if args.check_config {
        print_summary(&config);
        return Ok(());
    }
    if let Some(src) = &args.import_shares {
        return import_shares(&config, src);
    }

    let addrs: Vec<SocketAddr> = config
        .global
        .listen
        .iter()
        .flat_map(|ip| {
            config
                .global
                .ports
                .iter()
                .map(move |p| SocketAddr::new(*ip, *p))
        })
        .collect();
    // Ctrl-C / SIGTERM are caught from here on: one arriving while we still start up (indexer, thumbnailer,
    // binding) is remembered and stops the server as soon as it serves, instead of being lost.
    let stop = stop_signal_watch()?;
    let auth_state = fp_auth::AuthState::new(&config);
    let snap = tokio::task::spawn_blocking(move || Snapshot::build(config, auth_state)).await??;
    // Indexing runs on its own low-priority threads from the start; listings and search use
    // whatever is indexed so far.
    let indexer = fp_db::Indexer::start_with(&snap.vfs, Some(fp_up2k::content_hash));
    let mut state = AppState::new(snap).with_indexer(indexer.clone());
    if let Some(path) = share_db_path(&state.snap.load().config) {
        let db = fp_db::shares::ShareDb::open(&path)?;
        state = state.with_share_db(db)?;
        tracing::info!(db = %path.display(), shares = state.shares.all().len(), "shares loaded");
    } else if state.snap.load().config.global.shares.is_some() {
        tracing::warn!(
            "shares are on but have no database (set `hist` or `shr-db`): new shares last until restart"
        );
    }
    let thumbs = thumbnailer(&state.snap.load().config);
    state = state.with_thumbs(thumbs);
    let wopi = state.snap.load().config.global.wopi.clone();
    if wopi.enabled {
        state = with_wopi(state, &wopi)?;
    }
    state = state.with_fetch().await?;
    state.start_housekeeping();
    let g = state.snap.load().config.global.clone();
    let limits = serve::Limits {
        header: g.header_timeout,
        idle: g.idle_timeout,
    };
    let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(g.max_connections));
    state.counters.set_slots(slots.clone(), g.max_connections); // `cpp_http_conns`
    let app = fp_http::router(state);

    let mut servers = tokio::task::JoinSet::new();
    for addr in addrs {
        let listener = tokio::net::TcpListener::bind(addr).await?;
        tracing::info!("listening on http://{addr}/");
        let (app, slots) = (app.clone(), slots.clone());
        let mut stop = stop.clone();
        servers.spawn(async move {
            serve::serve(listener, app, limits, slots, async move {
                let _ = stop.wait_for(|stopping| *stopping).await;
            })
            .await
        });
    }
    while let Some(r) = servers.join_next().await {
        r??;
    }
    indexer.stop();
    Ok(())
}

/// The WOPI host: sessions in `<hist>/fileparty-wopi.db` (in memory without `hist`), discovery
/// fetched with the `wopi-crt` rules.
fn with_wopi(state: AppState, w: &fp_config::Wopi) -> Result<AppState, Box<dyn std::error::Error>> {
    if w.client_url.is_none() && w.client_urls.is_empty() {
        tracing::warn!("wopi is on but wopi-url is not set: office files cannot be opened");
    }
    if w.crt == fp_config::WopiCrt::Insecure {
        tracing::warn!("wopi-crt: no — the office editor's TLS certificate is not checked");
    }
    let path = state
        .snap
        .load()
        .config
        .global
        .hist
        .as_ref()
        .map(|h| h.join(fp_wopi::WOPI_DB_NAME));
    if path.is_none() {
        tracing::warn!(
            "wopi has no database (set `hist`): open documents cannot be saved after a restart"
        );
    }
    let sessions = fp_wopi::SessionDb::open(path.as_deref(), w.salt.as_deref())?;
    let fetcher = fp_wopi::Fetcher::new(&w.crt)?;
    tracing::info!(
        db = %path.as_ref().map_or("memory".into(), |p| p.display().to_string()),
        live = sessions.live_count().unwrap_or(0),
        "wopi: office editing on"
    );
    Ok(state.with_wopi(sessions, fetcher))
}

/// `shr-db`, else `<hist>/fileparty-shares.db`; `None` when shares are off or there is nowhere to keep
/// them.
fn share_db_path(c: &Config) -> Option<PathBuf> {
    c.global.shares.as_ref()?;
    c.global.share_db.clone().or_else(|| {
        c.global
            .hist
            .as_ref()
            .map(|h| h.join(fp_db::shares::SHARES_DB_NAME))
    })
}

fn import_shares(c: &Config, src: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
    let dst = share_db_path(c)
        .ok_or("shares need `shr` and a place for their database (`hist` or `shr-db`)")?;
    let db = fp_db::shares::ShareDb::open(&dst)?;
    let hash = |pw: &str| fp_auth::password::hash_password(pw);
    let mode = match c.global.legacy_hash {
        fp_config::global::LegacyHashAlg::None => fp_db::shares::UpstreamPw::Plain(&hash),
        _ => fp_db::shares::UpstreamPw::Hashed,
    };
    let rep = fp_db::shares::import_upstream(src, &db, mode)?;
    println!("{} -> {}", src.display(), dst.display());
    println!(
        "imported {}: {}",
        rep.imported.len(),
        rep.imported.join(" ")
    );
    println!(
        "already there {}: {}",
        rep.existing.len(),
        rep.existing.join(" ")
    );
    for (k, why) in &rep.skipped {
        println!("skipped {k:?}: {why}");
    }
    Ok(())
}

fn print_summary(c: &Config) {
    println!(
        "{} volume(s), {} account(s), {} warning(s)",
        c.volumes.len(),
        c.accounts.len(),
        c.warnings.len()
    );
    for v in &c.volumes {
        let rules: Vec<String> = v
            .rules
            .iter()
            .map(|r| {
                // a subtraction prints with upstream's leading `-`, never as a grant
                let sign = match r.effect {
                    fp_config::Effect::Allow => "",
                    fp_config::Effect::Deny => "-",
                };
                format!("{}:{sign}{:?}", r.perms.letters(), r.principal)
            })
            .collect();
        println!(
            "  {:<12} {:<16} {}",
            v.vpath.to_string(),
            v.path.display(),
            rules.join(" ")
        );
    }
}
