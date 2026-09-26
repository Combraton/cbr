//! Test barriers and signals for deterministic interleavings (decision 007).
//!
//! Inert unless the conformance launch configuration names `test_barriers`,
//! which a production configuration refuses. A **barrier** pauses the thread
//! that reaches it, once, until the runner creates `<name>.release` in the
//! barrier directory; a **signal** marks a point by creating `<name>.signal`
//! and never pauses. A watchdog continues after 30 seconds, so a runner that
//! vanished cannot leave the provider paused forever.
//!
//! A barrier is declared in the participant descriptor only once the point it
//! names exists in this code, because a declared barrier nobody reaches would
//! turn a fixture's `await_barrier` into a timeout rather than an
//! `unsupported`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Between a subscription's re-authorization and reading the events to
/// deliver, while the processing lock is held.
pub const RECHECK_AFTER_AUTHORIZATION: &str = "subscription.recheck.after_authorization";
/// A context tick published a packet's object and has not yet committed the
/// batch that names it (CONTEXT section 5, STORAGE section 2).
pub const PACKET_AFTER_OBJECT_PUBLISHED: &str = "context.packet.after_object_published";
/// A context tick's packet was refused by the publication guard, and the
/// batch that ends its job has been built and not yet committed. Declared in
/// no descriptor: no fixture reaches the guard, and CBR's own tests wait on
/// it.
pub const PACKET_REFUSED_BEFORE_COMMIT: &str = "context.packet.refused_before_commit";
/// A request found the processing lock held by someone else.
pub const LOCK_CONTENDED: &str = "processing.lock.contended";
/// An idle session reserved FIFO progress while processing was busy. This is
/// distinct from command contention and never substitutes for it.
pub const IDLE_PROCESSING_QUEUED: &str = "processing.idle.queued";
/// An idle session's socket reader consumed the wake for its front ticket.
pub const IDLE_PROCESSING_WOKEN: &str = "processing.idle.woken";
/// A core-test put owns the processing lock but has not begun admission.
pub const PUT_AFTER_PROCESSING_LOCK: &str = "core-test.put.after-processing-lock";
/// A loop turn's answer taken and its record built, the batch that records
/// it — the turn record, the checkpoint and the loop's pointer — not yet
/// committed (m5b).
pub const LOOP_TURN_AFTER_ANSWER: &str = "loop.turn.after_answer";
/// A loop turn's batch committed.
pub const LOOP_TURN_AFTER_CHECKPOINT: &str = "loop.turn.after_checkpoint";
/// A checkpoint's object published and verified from disk, the batch that
/// names it not committed.
pub const LOOP_CHECKPOINT_AFTER_OBJECT: &str = "loop.checkpoint.after_object_published";
/// A loop's finding commit recorded, none of its commands sent.
pub const LOOP_COMMIT_BEFORE_APPLY: &str = "loop.commit.before_apply";
/// Every command of a loop's finding commit applied, the loop not yet told.
pub const LOOP_COMMIT_AFTER_APPLY: &str = "loop.commit.after_apply";

const WATCHDOG: Duration = Duration::from_secs(30);

struct Barriers {
    directory: PathBuf,
    enabled: BTreeSet<String>,
    used: Mutex<BTreeSet<String>>,
}

static BARRIERS: OnceLock<Barriers> = OnceLock::new();

/// Enable barriers for this process. Called once at start.
pub fn init(directory: &Path, enabled: &[String]) {
    let _ = BARRIERS.set(Barriers {
        directory: directory.to_path_buf(),
        enabled: enabled.iter().cloned().collect(),
        used: Mutex::new(BTreeSet::new()),
    });
}

/// Create a file atomically, so the runner never sees a half-written marker.
fn touch(path: &Path) {
    let temporary = path.with_extension("tmp");
    if std::fs::write(&temporary, b"").is_ok() {
        let _ = std::fs::rename(&temporary, path);
    }
}

/// Mark a point without pausing.
pub fn signal(name: &str) {
    if let Some(barriers) = BARRIERS.get() {
        touch(&barriers.directory.join(format!("{name}.signal")));
    }
}

/// Pause at an enabled barrier the first time it is reached.
pub fn pause(name: &str) {
    let Some(barriers) = BARRIERS.get() else {
        return;
    };
    if !barriers.enabled.contains(name) {
        return;
    }
    {
        let mut used = barriers
            .used
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !used.insert(name.to_string()) {
            return;
        }
    }
    touch(&barriers.directory.join(format!("{name}.reached")));
    let release = barriers.directory.join(format!("{name}.release"));
    let started = Instant::now();
    while !release.exists() {
        if started.elapsed() > WATCHDOG {
            eprintln!(
                "cbr-provider: barrier {name}: no release within {} s; continuing",
                WATCHDOG.as_secs()
            );
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}
