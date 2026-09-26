//! **The loop of m5b**: an investigation of one item's file, a turn at a
//! time, over M4's single step.
//!
//! A turn is one model question, admitted, charged, recorded and sealed as
//! M4 does it. The read is fixed: CBR partitions the file at the pinned tree
//! into chunks of whole lines, and turn `k` is shown the contract, what the
//! checkpoint before it says, chunk `k`, and the closed set of ids for the
//! chunks read so far. The model answers with findings that cite those ids,
//! competing hypotheses, unresolved questions, and whether it is done.
//! **Termination is code's**: `done` is one input to the finish condition,
//! never the condition ([m5 READINESS §4]).
//!
//! # This module is a stub, written tests first
//!
//! It names the constants, types and functions m5b's plan names ([m5
//! READINESS §9], the m5b row), so that the tests beside it compile and fail
//! for the reason they exist: every function answers a placeholder that the
//! tests reject. Nothing outside the tests calls it yet. The values of the
//! bounds are placeholders too; each is sized in the change that implements
//! it, with its arithmetic computed by `tests.rs` from real bodies. The
//! journeys in `cbr-cli` read the bounds from this file's text, so each is
//! written as a literal, or two joined by `*` or `<<`.
//!
//! [m5 READINESS §4]: ../../docs/work/m5/READINESS.md
//! [m5 READINESS §9]: ../../docs/work/m5/READINESS.md

// A stub: nothing calls it yet, and its tests use only part of it. The
// change that builds the loop removes this.
#![allow(dead_code)]

use cbr_encoding::Value;

use crate::wire::request::{Request, Want};
use crate::wire::response::Reply;

// ---- how a loop starts ------------------------------------------------------

/// The extension a request starts a loop with, listed in its `requires` so
/// that a provider which does not understand it refuses the request rather
/// than ignoring it. **Pending the owner's ruling (A)**; the fallback is an
/// `investigate` selector kind, which needs no wire change and which another
/// provider silently treats as a plain source item.
pub const EXTENSION: &str = "cbr/loop";

/// The one procedure m5b runs. m5d adds `distill_investigation` under the
/// same extension.
pub const INVESTIGATE: &str = "investigate";

// ---- what it seals ----------------------------------------------------------

pub const CHECKPOINT_FORMAT: &str = "cbr-loop-checkpoint/1";
pub const FINDING_FORMAT: &str = "cbr-loop-finding/1";
/// The source kind a loop's finding artifact is sealed under. It is an
/// artifact, not a claim: `distill_investigation` (m5d) is the first family
/// to produce claims.
pub const FINDING_SOURCE_KIND: &str = "cbr.loop.finding";

// ---- the bounds, each a placeholder until it is sized -----------------------

/// Turns a loop may take.
pub const LOOP_MAX_TURNS: u64 = 8;
/// The fewest turns worth starting: a limit that leaves fewer starts no loop.
pub const LOOP_FLOOR_TURNS: u64 = 2;
/// Bytes of the item's file one turn reads.
pub const LOOP_READ_BYTES: usize = 8192;
/// Bytes a sealed checkpoint may take, at every bound below.
pub const CHECKPOINT_BYTES: usize = 65536;
/// Bytes of one finding's statement, as the model wrote it.
pub const FINDING_BYTES: usize = 512;
pub const MAX_FINDINGS: usize = 8;
/// Ids one finding may cite as its support.
pub const SUPPORT_PER_FINDING: usize = 4;
pub const HYPOTHESIS_BYTES: usize = 256;
pub const MAX_HYPOTHESES: usize = 4;
pub const UNRESOLVED_BYTES: usize = 256;
pub const MAX_UNRESOLVED: usize = 4;
/// Turns in a row that may leave the model's part of the working state
/// unchanged before the loop ends as `loop_no_progress`.
pub const STALL_TURNS: u64 = 2;
/// Calls the loop may make, derived from its turns. **A placeholder with
/// the plan's formula**: `tests.rs` asks for the sends a question can
/// really make.
pub const LOOP_MAX_CALLS: u64 = LOOP_MAX_TURNS * (2 + crate::model::REPAIRS as u64);

// ---- how a loop ends ----------------------------------------------------------

pub const PLAN_COMPLETE: &str = "loop_plan_complete";
pub const TURN_LIMIT: &str = "loop_turn_limit";
pub const NO_PROGRESS: &str = "loop_no_progress";
pub const CHECKPOINT_DIVERGED: &str = "loop_checkpoint_diverged";
pub const COMMIT_CONFLICT: &str = "commit_conflict";
pub const COMMIT_UNCONFIRMED: &str = "commit_unconfirmed";

/// What every stub below answers. Not a reason any record may carry.
const NOT_BUILT: &str = "loop_not_built";

// ---- the fixed read -----------------------------------------------------------

/// One chunk of the plan: whole lines of the item's file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub start_byte: usize,
    pub end_byte: usize,
    /// One-based and inclusive, as a packet's locator writes them.
    pub start_line: usize,
    pub end_line: usize,
}

/// The fixed read: the file partitioned into chunks of whole lines, each
/// at most [`LOOP_READ_BYTES`]. **Stub**: no chunks.
pub fn plan(_bytes: &[u8]) -> Vec<Chunk> {
    Vec::new()
}

// ---- the checkpoint -------------------------------------------------------------

/// What was read at one turn: a path, its lines and the digest of their
/// bytes, and never the bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inspected {
    pub path: String,
    pub start_line: usize,
    pub end_line: usize,
    pub digest: String,
}

/// A finding and the ids of the chunks it rests on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub statement: String,
    pub support: Vec<String>,
}

/// The next chunk of the plan, and which plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    /// One-based: the chunk the next turn reads.
    pub next: usize,
    pub of: usize,
    pub plan: String,
}

/// **The part of a checkpoint a turn is shown, and the part its digest
/// covers.** The first seven members are the runtime's; the last three are
/// the model's, each bounded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Working {
    pub goal: String,
    pub basis: Value,
    pub constraints: Vec<String>,
    pub artifacts: Vec<String>,
    pub inspected: Vec<Inspected>,
    pub pending: Pending,
    pub turns_remaining: u64,
    pub findings: Vec<Finding>,
    pub hypotheses: Vec<String>,
    pub unresolved: Vec<String>,
}

/// **What the runtime counts, and never shows or digests.**
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accounting {
    pub calls: u64,
    pub tokens: u64,
    pub repairs: u64,
    pub turn_records: Vec<String>,
    pub made_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkpoint {
    pub working: Working,
    pub accounting: Accounting,
}

impl Working {
    /// The digest of the working part alone. **Stub**: empty.
    pub fn digest(&self) -> String {
        String::new()
    }

    /// The text a turn is shown for it. **Stub**: empty.
    pub fn shown(&self) -> String {
        String::new()
    }
}

impl Checkpoint {
    /// The bytes it is sealed as, format [`CHECKPOINT_FORMAT`]. **Stub**:
    /// empty.
    pub fn bytes(&self) -> Vec<u8> {
        Vec::new()
    }

    /// `ckp.<digest of the working part>`. **Stub**: empty.
    pub fn id(&self) -> String {
        String::new()
    }
}

/// The working state after a turn: the runtime records what was read at
/// `chunk` of `path` and moves the plan on, and the model's part is its
/// answer. **Stub**: the state before the turn.
pub fn advance(
    before: &Working,
    _path: &str,
    _chunk: &Chunk,
    _bytes: &[u8],
    _answer: &TurnAnswer,
) -> Working {
    before.clone()
}

/// Whether a turn changed the model's part of the working state. The
/// runtime's part moves on every turn, so it cannot say whether the model
/// did. **Stub**: always.
pub fn progressed(_before: &Working, _after: &Working) -> bool {
    true
}

// ---- a turn ---------------------------------------------------------------------

/// What one turn answered, every bound having held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnAnswer {
    pub findings: Vec<Finding>,
    pub hypotheses: Vec<String>,
    pub unresolved: Vec<String>,
    pub done: bool,
}

/// Turn `k`'s question: the contract, `working` as shown, `chunk`, and
/// `read`, the ids of the chunks read so far with this one last. **Stub**:
/// an empty question.
pub fn turn(
    model: &str,
    _task: &str,
    _working: &Working,
    _chunk: &str,
    _read: &[String],
) -> Request {
    Request {
        model: model.to_string(),
        system: None,
        messages: Vec::new(),
        generation: 0,
        want: Want::Text,
    }
}

/// A turn's reply, read against the closed set `read`. A bound broken is a
/// typed outcome and is never trimmed. **Stub**: nothing is read.
pub fn answered(_reply: &Reply, _read: &[String]) -> Result<TurnAnswer, &'static str> {
    Err(NOT_BUILT)
}

// ---- what is committed ------------------------------------------------------------

/// The finding artifact's bytes, format [`FINDING_FORMAT`], built from the
/// final working state, the reason the loop ended and its coverage, so they
/// hold no instant. **Stub**: empty.
pub fn finding_bytes(_working: &Working, _ended: &str, _coverage: &Value) -> Vec<u8> {
    Vec::new()
}

// ---- resume, the fifth door ---------------------------------------------------------

/// Whether a loop sealed under `under` may be resumed for a reader who can
/// read exactly `view`, `claims` and `evidence`. A record with no readable
/// set is refused. **Stub**: never.
pub fn may_resume(
    _under: Option<&Value>,
    _view: &[String],
    _claims: &[String],
    _evidence: &[String],
) -> bool {
    false
}

#[cfg(test)]
mod tests;
