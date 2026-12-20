//! Thumbnails made ahead of time (upstream `th-pregen`): at startup, every file of every volume
//! with `th_pregen` set gets those shapes, so a first visit to a big photo folder is instant.
//!
//! One thumbnail at a time, awaited before the next: the shared worker queue never holds more
//! than one pregen job, so pictures people are looking at right now go first (and uploads never
//! wait: the workers are niced, ARCHITECTURE invariant 2). The walk goes through the VFS
//! (containment as for any request), skipping the volume's `hist` folder and symlinked folders
//! (a loop, or a target counted twice). Progress is logged every `th-pre-rl` seconds.

use std::sync::Arc;
use std::time::Instant;

use fp_thumb::{Fit, Spec, Thumber};
use fp_vfs::Volume;

use crate::AppState;

/// What one pregen pass did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Tally {
    pub files: u64,
    pub made: u64,
}

impl AppState {
    /// Starts the pregen pass in the background (a no-op when no volume asks for it).
    pub fn start_pregen(&self) {
        let (Some(th), snap) = (self.thumbs.clone(), self.snap.load_full()) else {
            return;
        };
        let vols: Vec<Arc<Volume>> = snap
            .vfs
            .volumes()
            .filter(|v| v.flags.thumbs.enabled && !v.flags.thumbs.pregen.is_empty())
            .cloned()
            .collect();
        if vols.is_empty() {
            return;
        }
        let every = snap.config.global.thumbs.pregen_log;
        tokio::spawn(async move {
            for v in vols {
                let t0 = Instant::now();
                let t = pregen_volume(&th, &v, every).await;
                tracing::info!(
                    "thumbnails ahead of time, {}: {} made for {} files in {:.0?}",
                    format!("/{}", v.vpath.as_str()),
                    t.made,
                    t.files,
                    t0.elapsed()
                );
            }
        });
    }
}

/// Every shape of `vol`'s `th_pregen` for every file in it.
pub async fn pregen_volume(
    th: &Arc<Thumber>,
    vol: &Arc<Volume>,
    log_every: std::time::Duration,
) -> Tally {
    let flags = vol.flags.thumbs;
    let fit = if flags.crop { Fit::Crop } else { Fit::Contain };
    let specs: Vec<Spec> = flags
        .pregen
        .specs()
        .filter_map(|s| Spec::parse(&s, fit))
        .collect();
    let mut tally = Tally::default();
    let mut last_log = Instant::now();
    let mut dirs = vec![String::new()];
    while let Some(dir) = dirs.pop() {
        let Ok(here) = vol.locate(&dir) else { continue };
        let listing = match tokio::task::spawn_blocking(move || here.list()).await {
            Ok(Ok(l)) => l,
            Ok(Err(e)) => {
                tracing::debug!("pregen: cannot list {dir:?}: {e}");
                continue;
            }
            Err(_) => continue,
        };
        let mut entries = listing.entries;
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        for e in entries {
            let rel = fp_vfs::join_rel(&dir, &e.name);
            if vol.is_hist(&rel) {
                continue;
            }
            if e.is_dir {
                if !e.is_symlink {
                    dirs.push(rel);
                }
                continue;
            }
            let Ok(target) = vol.locate(&rel) else {
                continue;
            };
            tally.files += 1;
            for spec in &specs {
                // a file that is not a picture of any kind is passed over at once
                if let Ok(Some(job)) = crate::thumb::job_for(th, &target, *spec).await
                    && th.get(job).await.is_some()
                {
                    tally.made += 1;
                }
            }
            if last_log.elapsed() >= log_every {
                last_log = Instant::now();
                tracing::info!(
                    "thumbnails ahead of time, {}: {} files so far",
                    format!("/{}", vol.vpath.as_str()),
                    tally.files
                );
            }
        }
    }
    tally
}
