//! The loop's bounds, its checkpoint and how it reads an answer.
//!
//! Three kinds of test, and every one is a property the loop's journeys
//! rest on:
//!
//! * **What the loop can cost**, computed from real request bodies at every
//!   bound rather than typed, against the per-request and per-job ceilings,
//!   and pinned so that a document cannot drift from it ([m5 READINESS §8]).
//!   A question's worst case is **every attempt it may make, each counted
//!   before it is sent**: `Runtime::call` counts whenever the local bound
//!   refuses on a figure a tighter one could admit, and it does so for a
//!   repair exactly as for a first attempt. So discovery's published flow is
//!   checked again here under the same rule.
//! * **The checkpoint**: what its digest covers, what a turn is shown, what
//!   the runtime fills and the model cannot, and that it holds no repository
//!   text.
//! * **An answer**: every bound it breaks is a typed outcome and is never
//!   trimmed, and its support is an id out of the closed set of chunks read.
//!
//! [m5 READINESS §8]: ../../../docs/work/m5/READINESS.md

use cbr_encoding::Value;

use super::*;
use crate::budget::{PER_JOB_TOKENS, PER_REQUEST_TOKENS, SAFETY_MARGIN_TOKENS, input_bound};
use crate::context::{at, object, string, text};
use crate::model::REPAIRS;
use crate::selection::{Candidate, KIND_SPAN};
use crate::wire::Dialect;
use crate::wire::request::{Message, Role};

// ---- bodies at their bounds ---------------------------------------------------------

/// A character canonical JSON writes as six bytes (`\u0001`). Text a model
/// or a repository controls is at its widest in a body when it is made of
/// these, so a bound on bytes is measured here as the body carries them,
/// which is the rule J2's parts are sized by.
const WIDEST: char = '\u{1}';

fn widest(bytes: usize) -> String {
    WIDEST.to_string().repeat(bytes)
}

/// A task larger than the protocol admits (256 characters, each at most six
/// bytes escaped), as discovery's and J2's arithmetic take it.
fn task() -> String {
    "x".repeat(4096)
}

/// A digest of the length every digest here has.
fn digest_like(fill: char) -> String {
    format!("sha256:{}", fill.to_string().repeat(64))
}

/// Ids of chunks read, at the widest a plan over the largest file a tree
/// index reads can number them.
fn read_at_the_bound() -> Vec<String> {
    (1..=LOOP_MAX_TURNS)
        .map(|n| format!("r{}", 1_000_000 + n))
        .collect()
}

/// A working state at every bound: the runtime's part as wide as a request
/// and a plan let it be, and the model's part at every prose bound.
///
/// **The runtime's constraints are empty here because nothing sets any
/// yet**; whatever the runtime comes to set belongs here at its widest.
fn at_the_bound() -> Working {
    // The protocol bounds a path by 1,024 characters and nothing else.
    let path = widest(1024);
    Working {
        goal: task(),
        basis: object(vec![(
            "repositories",
            Value::Array(vec![object(vec![
                ("id", string(&"a".repeat(128))),
                ("tree", string(&"f".repeat(40))),
            ])]),
        )]),
        constraints: Vec::new(),
        artifacts: vec!["a".repeat(128)],
        inspected: (0..LOOP_MAX_TURNS)
            .map(|_| Inspected {
                path: path.clone(),
                start_line: 999_999,
                end_line: 999_999,
                digest: digest_like('f'),
            })
            .collect(),
        pending: Pending {
            next: LOOP_MAX_TURNS as usize,
            of: 999_999,
            plan: digest_like('e'),
        },
        turns_remaining: LOOP_MAX_TURNS,
        findings: (0..MAX_FINDINGS)
            .map(|_| Finding {
                statement: widest(FINDING_BYTES),
                support: read_at_the_bound()
                    .into_iter()
                    .take(SUPPORT_PER_FINDING)
                    .collect(),
            })
            .collect(),
        hypotheses: vec![widest(HYPOTHESIS_BYTES); MAX_HYPOTHESES],
        unresolved: vec![widest(UNRESOLVED_BYTES); MAX_UNRESOLVED],
    }
}

/// A turn at every bound: the widest working state and a whole chunk of the
/// widest repository text.
fn turn_at_the_bound() -> Request {
    turn(
        "MiniMax-M3",
        &task(),
        &at_the_bound(),
        &widest(LOOP_READ_BYTES),
        &read_at_the_bound(),
    )
}

/// **The premise of every figure below**: the body at the bound carries the
/// chunk and the model's prose it is at the bound for. A figure computed
/// from a body that left them out would be a figure for a smaller question.
fn assert_carries_the_bound(body: &Request) {
    let serialized = body.serialize(Dialect::Responses).len();
    let escaped = 6
        * (LOOP_READ_BYTES
            + MAX_FINDINGS * FINDING_BYTES
            + MAX_HYPOTHESES * HYPOTHESIS_BYTES
            + MAX_UNRESOLVED * UNRESOLVED_BYTES);
    assert!(
        serialized >= escaped,
        "a turn at every bound is {serialized} bytes, and the chunk and the prose alone \
         are {escaped} as a body carries them"
    );
    assert!(
        body.generation > 0,
        "a turn at every bound asks for no generation"
    );
}

// ---- what one question can cost -------------------------------------------------------

/// What one send reserves at admission: its input at a byte a token, the
/// generation it binds, and the margin.
fn sent(body: &Request) -> u64 {
    input_bound(
        &body.serialize(Dialect::Responses),
        body.framed_messages(Dialect::Responses),
    )
    .saturating_add(body.generation)
    .saturating_add(SAFETY_MARGIN_TOKENS)
}

/// What a count before that send charges: its own input, and no
/// generation, because a count generates nothing.
fn counted(body: &Request) -> u64 {
    body.serialize_count(Dialect::Responses).map_or(0, |count| {
        input_bound(&count, body.framed_messages(Dialect::Responses))
    })
}

/// The more expensive of the two repairs `Runtime::ask` can make: CBR's
/// repair sentence appended, or, after a truncation, the generation
/// widened.
fn repaired(body: &Request) -> Request {
    let mut again = body.clone();
    again.messages.push(Message {
        role: Role::User,
        text: crate::wire::request::repair_instruction(&body.want).to_string(),
    });
    let mut wider = body.clone();
    wider.generation = crate::wire::request::widened(body.generation);
    if counted(&again) + sent(&again) >= counted(&wider) + sent(&wider) {
        again
    } else {
        wider
    }
}

/// **The worst one question can cost**: its first attempt and each of its
/// [`REPAIRS`] repairs, every one counted and then sent.
fn question_worst(body: &Request) -> u64 {
    let mut attempt = body.clone();
    let mut total = 0;
    for made in 0..=REPAIRS {
        total += counted(&attempt) + sent(&attempt);
        if made < REPAIRS {
            attempt = repaired(&attempt);
        }
    }
    total
}

/// The sends one question may make: a count and a completion per attempt.
fn sends_per_question() -> u64 {
    2 * (1 + u64::from(REPAIRS))
}

// Discovery's own bodies at their bounds, as `discovery::tests` builds them.

fn span_at_the_bound(n: usize) -> Candidate {
    Candidate {
        id: format!("d{n}"),
        kind: KIND_SPAN,
        path: "a/path/that/is/longer/than/most/paths/are.rs".to_string(),
        start_line: 1,
        end_line: 20,
        text: "x".repeat(cbr_memory::retrieval::Bounds::default().span_bytes),
    }
}

fn discovery_worst() -> u64 {
    let seen: Vec<Candidate> = (1..=crate::discovery::SEEN)
        .map(span_at_the_bound)
        .collect();
    let offered: Vec<Candidate> = (1..=crate::discovery::CANDIDATES)
        .map(span_at_the_bound)
        .collect();
    let terms = vec!["x".repeat(crate::discovery::MAX_TERM_BYTES); crate::discovery::MAX_TERMS];
    question_worst(&crate::discovery::propose("MiniMax-M3", &task(), &seen))
        + question_worst(&crate::discovery::choose(
            "MiniMax-M3",
            &task(),
            &terms,
            &offered,
        ))
}

/// **One item's selection question**, which a loop request asks before
/// discovery and before its loop: the eight ranked spans `select_source`
/// asks for, each as long as retrieval hands back, and a selector at the
/// protocol's 512 characters.
fn selection_worst() -> u64 {
    let candidates: Vec<Candidate> = (1..=8)
        .map(|n| Candidate {
            id: format!("c{n}"),
            ..span_at_the_bound(n)
        })
        .collect();
    question_worst(&crate::selection::ask(
        "MiniMax-M3",
        &task(),
        &"x".repeat(512),
        &candidates,
    ))
}

/// The figures READINESS §8 publishes, so that a document cannot drift
/// from the arithmetic it quotes: one turn at every bound, the loop's
/// [`LOOP_MAX_TURNS`] of them, and what discovery and one selection leave
/// of the per-job ceiling for it.
const PUBLISHED_TURN: u64 = 86_544;
const PUBLISHED_LOOP: u64 = 346_176;
const PUBLISHED_ROOM: u64 = 352_981;

#[test]
fn a_turn_at_every_bound_fits_under_the_per_request_ceiling_however_it_is_repaired() {
    let body = turn_at_the_bound();
    assert_carries_the_bound(&body);
    // **The per-request ceiling is on each send**, and a repair sends a
    // larger body than the first attempt did.
    let first = sent(&body);
    let again = sent(&repaired(&body));
    assert!(
        first.max(again) < PER_REQUEST_TOKENS,
        "a turn can be refused by its own request ceiling: {first}, then {again} repaired"
    );
}

#[test]
fn the_loops_worst_case_fits_beside_discovery_and_one_selection_under_the_job_ceiling() {
    // **All of it is charged to the request's own job**, so a request that
    // asks one item, runs discovery and then loops must not be refused by
    // its job's ceiling at its last turn. The job-ceiling check before each
    // turn is a guard, not the plan.
    let body = turn_at_the_bound();
    assert_carries_the_bound(&body);
    let whole = LOOP_MAX_TURNS * question_worst(&body);
    let beside = discovery_worst() + selection_worst();
    assert!(
        whole + beside <= PER_JOB_TOKENS,
        "{LOOP_MAX_TURNS} turns cost {whole}, beside discovery and one selection's {beside}: \
         {} over the job's {PER_JOB_TOKENS}",
        (whole + beside).saturating_sub(PER_JOB_TOKENS)
    );
}

#[test]
fn the_published_loop_figures_are_what_the_bodies_cost() {
    let body = turn_at_the_bound();
    assert_carries_the_bound(&body);
    let turn = question_worst(&body);
    let room = PER_JOB_TOKENS
        .saturating_sub(discovery_worst())
        .saturating_sub(selection_worst());
    assert_eq!(
        (turn, LOOP_MAX_TURNS * turn, room),
        (PUBLISHED_TURN, PUBLISHED_LOOP, PUBLISHED_ROOM),
        "READINESS §8's loop figures are not what these bodies cost"
    );
}

#[test]
fn the_call_limit_is_the_turn_limit_times_every_send_a_question_may_make() {
    // A question may make `1 + REPAIRS` attempts and count before each, so
    // a limit that counts a count once is a limit a loop can pass without
    // breaking any rule.
    assert_eq!(LOOP_MAX_CALLS, LOOP_MAX_TURNS * sends_per_question());
}

#[test]
fn discoverys_published_flow_covers_a_count_before_every_attempt_and_the_wider_repair() {
    // **Checked again here because the loop's room is what discovery
    // leaves.** Its figure was computed as three sends of the same body per
    // step; a step can make four, and its repair asks with more words or
    // with twice the generation.
    let worst = discovery_worst();
    assert!(
        worst <= crate::discovery::tests::PUBLISHED_FLOW,
        "discovery's published flow is {}, and its two steps can cost {worst}",
        crate::discovery::tests::PUBLISHED_FLOW
    );
}

// ---- the plan -------------------------------------------------------------------------

/// A file of lines of every length from 7 to 103 bytes.
fn uneven(lines: usize, trailing_newline: bool) -> String {
    let mut text: String = (1..=lines)
        .map(|n| format!("line {n:05} {}\n", "y".repeat(n % 97)))
        .collect();
    if !trailing_newline {
        text.pop();
    }
    text
}

fn assert_whole_lines_within_the_bound(bytes: &[u8]) {
    let chunks = plan(bytes);
    assert!(
        !chunks.is_empty(),
        "a file of {} bytes has no plan",
        bytes.len()
    );
    let mut at = 0;
    for (n, chunk) in chunks.iter().enumerate() {
        assert_eq!(chunk.start_byte, at, "chunk {n} leaves a gap or overlaps");
        assert!(chunk.end_byte > chunk.start_byte, "chunk {n} is empty");
        assert!(
            chunk.end_byte - chunk.start_byte <= LOOP_READ_BYTES,
            "chunk {n} is {} bytes",
            chunk.end_byte - chunk.start_byte
        );
        assert!(
            chunk.end_byte == bytes.len() || bytes[chunk.end_byte - 1] == b'\n',
            "chunk {n} ends inside a line"
        );
        let lines_before = bytes[..chunk.start_byte]
            .iter()
            .filter(|b| **b == b'\n')
            .count();
        let lines_in = bytes[chunk.start_byte..chunk.end_byte]
            .iter()
            .filter(|b| **b == b'\n')
            .count();
        let unterminated =
            usize::from(chunk.end_byte == bytes.len() && bytes.last() != Some(&b'\n'));
        assert_eq!(chunk.start_line, lines_before + 1, "chunk {n}'s first line");
        assert_eq!(
            chunk.end_line,
            lines_before + lines_in + unterminated,
            "chunk {n}'s last line"
        );
        // **Greedy**: the next whole line would not have fitted. So the
        // number of chunks is the fewest the bound allows, and a fixture
        // can work it out from its own line lengths.
        if let Some(next) = chunks.get(n + 1) {
            let next_line_end = bytes[next.start_byte..]
                .iter()
                .position(|b| *b == b'\n')
                .map_or(bytes.len(), |p| next.start_byte + p + 1);
            assert!(
                next_line_end - chunk.start_byte > LOOP_READ_BYTES,
                "chunk {n} stopped a line early"
            );
        }
        at = chunk.end_byte;
    }
    assert_eq!(
        at,
        bytes.len(),
        "the plan does not reach the end of the file"
    );
}

#[test]
fn the_plan_reads_the_whole_file_in_whole_lines_each_within_the_read_bound() {
    assert_whole_lines_within_the_bound(uneven(900, true).as_bytes());
    assert_whole_lines_within_the_bound(uneven(900, false).as_bytes());
    assert_whole_lines_within_the_bound(b"one line and no newline");
}

// ---- the checkpoint -------------------------------------------------------------------

fn small_working() -> Working {
    Working {
        goal: "what drains the queue".into(),
        basis: object(vec![(
            "repositories",
            Value::Array(vec![object(vec![
                ("id", string("app")),
                ("tree", string(&"a".repeat(40))),
            ])]),
        )]),
        constraints: vec!["read only the planned chunks".into()],
        artifacts: vec!["src.abc".into()],
        inspected: vec![Inspected {
            path: "subject.txt".into(),
            start_line: 1,
            end_line: 64,
            digest: digest_like('1'),
        }],
        pending: Pending {
            next: 2,
            of: 4,
            plan: digest_like('2'),
        },
        turns_remaining: 7,
        findings: vec![Finding {
            statement: "entries are kept in arrival order".into(),
            support: vec!["r1".into()],
        }],
        hypotheses: vec!["the ledger is append-only".into()],
        unresolved: vec!["what compacts it".into()],
    }
}

/// Every way a working state can differ, one member at a time.
fn each_member_changed(base: &Working) -> Vec<(&'static str, Working)> {
    let with = |change: &dyn Fn(&mut Working)| {
        let mut changed = base.clone();
        change(&mut changed);
        changed
    };
    vec![
        ("goal", with(&|w| w.goal.push('?'))),
        (
            "basis",
            with(&|w| w.basis = object(vec![("repositories", Value::Array(Vec::new()))])),
        ),
        (
            "constraints",
            with(&|w| w.constraints.push("another".into())),
        ),
        ("artifacts", with(&|w| w.artifacts.push("src.def".into()))),
        ("inspected", with(&|w| w.inspected[0].end_line += 1)),
        ("pending", with(&|w| w.pending.next += 1)),
        ("turns remaining", with(&|w| w.turns_remaining -= 1)),
        ("findings", with(&|w| w.findings[0].statement.push('!'))),
        (
            "support",
            with(&|w| w.findings[0].support.push("r2".into())),
        ),
        ("hypotheses", with(&|w| w.hypotheses.push("or not".into()))),
        ("unresolved", with(&|w| w.unresolved.clear())),
    ]
}

#[test]
fn the_working_digest_covers_everything_a_turn_is_shown() {
    let base = small_working();
    let digest = base.digest();
    assert!(digest.starts_with("sha256:"), "not a digest: {digest:?}");
    for (member, changed) in each_member_changed(&base) {
        assert_ne!(
            changed.digest(),
            digest,
            "the digest does not cover {member}"
        );
        assert_ne!(
            changed.shown(),
            base.shown(),
            "a turn is not shown {member}"
        );
    }
}

fn accounting(made_at: &str, tokens: u64) -> Accounting {
    Accounting {
        calls: 3,
        tokens,
        repairs: 1,
        turn_records: vec![format!("der.{}", "9".repeat(64))],
        made_at: made_at.into(),
    }
}

#[test]
fn accounting_is_neither_digested_nor_shown_and_is_sealed() {
    let working = small_working();
    let before = Checkpoint {
        working: working.clone(),
        accounting: accounting("2026-09-26T01:02:03Z", 918_273),
    };
    let later = Checkpoint {
        working,
        accounting: accounting("2031-12-30T23:58:57Z", 564_738),
    };
    let hex = before.working.digest();
    let hex = hex.rsplit(':').next().unwrap_or_default();
    assert!(!hex.is_empty(), "the working part has no digest");
    assert_eq!(
        before.id(),
        format!("ckp.{hex}"),
        "a checkpoint is named by its working part"
    );
    assert_eq!(
        before.id(),
        later.id(),
        "an instant or a count moved the id"
    );
    let shown = before.working.shown();
    assert!(
        shown.contains("entries are kept in arrival order"),
        "the premise: a turn is shown the findings\n{shown}"
    );
    for accounted in ["2026-09-26T01:02:03Z", "918273", "918,273", &"9".repeat(64)] {
        assert!(!shown.contains(accounted), "a turn is shown {accounted}");
    }
    assert_ne!(
        before.bytes(),
        later.bytes(),
        "the accounting is not sealed with the checkpoint"
    );
}

#[test]
fn a_checkpoint_at_every_bound_fits_its_byte_bound() {
    let checkpoint = Checkpoint {
        working: at_the_bound(),
        accounting: Accounting {
            calls: LOOP_MAX_CALLS,
            tokens: PER_JOB_TOKENS,
            repairs: LOOP_MAX_TURNS * u64::from(REPAIRS),
            turn_records: (0..LOOP_MAX_TURNS)
                .map(|_| format!("der.{}", "f".repeat(64)))
                .collect(),
            made_at: "2026-09-26T00:00:00Z".into(),
        },
    };
    let bytes = checkpoint.bytes();
    let sealed = cbr_encoding::parse(&bytes).expect("a checkpoint is canonical JSON");
    assert_eq!(text(&sealed, &["format"]), CHECKPOINT_FORMAT);
    assert!(
        !crate::context::is_null(at(&sealed, &["working"]))
            && !crate::context::is_null(at(&sealed, &["accounting"])),
        "a checkpoint seals both parts: {sealed:?}"
    );
    assert!(
        bytes.len() <= CHECKPOINT_BYTES,
        "a checkpoint at every bound is {} bytes, over {CHECKPOINT_BYTES}",
        bytes.len()
    );
}

fn chunk_of(bytes: &[u8], lines: (usize, usize)) -> Chunk {
    Chunk {
        start_byte: 0,
        end_byte: bytes.len(),
        start_line: lines.0,
        end_line: lines.1,
    }
}

fn answer(statement: &str) -> TurnAnswer {
    TurnAnswer {
        findings: vec![Finding {
            statement: statement.into(),
            support: vec!["r1".into()],
        }],
        hypotheses: vec!["a hypothesis".into()],
        unresolved: vec!["a question".into()],
        done: false,
    }
}

#[test]
fn the_runtime_and_not_the_model_records_what_was_read_and_what_is_next() {
    let before = small_working();
    let read = b"Line 00065: each entry is kept in arrival order by a ledger.\n";
    let given = answer("the ledger keeps arrival order");
    let after = advance(
        &before,
        "subject.txt",
        &chunk_of(read, (65, 65)),
        read,
        &given,
    );
    let mut inspected = before.inspected.clone();
    inspected.push(Inspected {
        path: "subject.txt".into(),
        start_line: 65,
        end_line: 65,
        digest: cbr_encoding::digest_bytes(read),
    });
    assert_eq!(
        after.inspected, inspected,
        "what was read is the runtime's record of it"
    );
    assert_eq!(after.pending.next, before.pending.next + 1);
    assert_eq!(after.pending.of, before.pending.of);
    assert_eq!(after.pending.plan, before.pending.plan);
    assert_eq!(after.turns_remaining, before.turns_remaining - 1);
    assert_eq!(
        (
            after.goal.as_str(),
            &after.basis,
            &after.constraints,
            &after.artifacts
        ),
        (
            before.goal.as_str(),
            &before.basis,
            &before.constraints,
            &before.artifacts
        ),
        "an answer moved what the runtime owns"
    );
    assert_eq!(after.findings, given.findings);
    assert_eq!(after.hypotheses, given.hypotheses);
    assert_eq!(after.unresolved, given.unresolved);
}

#[test]
fn a_checkpoint_holds_no_repository_text() {
    let read = b"Line 00065: THE-REPOSITORY-LINE-NO-CHECKPOINT-HOLDS.\n";
    let after = advance(
        &small_working(),
        "subject.txt",
        &chunk_of(read, (65, 65)),
        read,
        &answer("a finding that quotes nothing"),
    );
    let bytes = Checkpoint {
        working: after,
        accounting: accounting("2026-09-26T00:00:00Z", 1),
    }
    .bytes();
    let sealed = String::from_utf8(bytes).expect("utf-8");
    assert!(
        sealed.contains(&cbr_encoding::digest_bytes(read)),
        "the premise: the checkpoint names what was read by its digest\n{sealed}"
    );
    assert!(
        !sealed.contains("THE-REPOSITORY-LINE-NO-CHECKPOINT-HOLDS"),
        "a checkpoint copied repository text"
    );
}

#[test]
fn identical_answers_are_no_progress_though_the_runtime_moved_on() {
    // **What the stall rule compares.** The runtime's part moves on every
    // turn, so a digest over the whole working state never repeats; the
    // model's part is what a stalled model leaves where it was.
    let first_read = b"Line 00001: each entry is kept in arrival order by a ledger.\n";
    let second_read = b"Line 00002: each entry is kept in arrival order by a ledger.\n";
    let given = answer("the ledger keeps arrival order");
    let once = advance(
        &small_working(),
        "subject.txt",
        &chunk_of(first_read, (1, 1)),
        first_read,
        &given,
    );
    let twice = advance(
        &once,
        "subject.txt",
        &chunk_of(second_read, (2, 2)),
        second_read,
        &given,
    );
    assert_ne!(
        once.inspected, twice.inspected,
        "the premise: the runtime moved on"
    );
    assert!(
        !progressed(&once, &twice),
        "the same answer twice was counted as progress"
    );
    let otherwise = advance(
        &once,
        "subject.txt",
        &chunk_of(second_read, (2, 2)),
        second_read,
        &answer("the ledger keeps arrival order, and compaction keeps it"),
    );
    assert!(
        progressed(&once, &otherwise),
        "a changed finding was not progress"
    );
}

#[test]
fn a_finding_artifact_is_its_working_state_how_it_ended_and_its_coverage_and_nothing_else() {
    let working = small_working();
    let coverage = object(vec![("completeness", string("partial"))]);
    let bytes = finding_bytes(&working, PLAN_COMPLETE, &coverage);
    let sealed = cbr_encoding::parse(&bytes).expect("a finding artifact is canonical JSON");
    assert_eq!(text(&sealed, &["format"]), FINDING_FORMAT);
    let body = String::from_utf8(bytes.clone()).expect("utf-8");
    assert!(body.contains("entries are kept in arrival order"), "{body}");
    assert!(body.contains(PLAN_COMPLETE), "{body}");
    // Built from nothing that carries an instant, so the same state is the
    // same bytes whenever it is sealed.
    assert_eq!(bytes, finding_bytes(&working, PLAN_COMPLETE, &coverage));
}

// ---- an answer ----------------------------------------------------------------------------

fn reply(value: &Value) -> Reply {
    Reply::Structure(value.clone())
}

fn answer_value(
    findings: &[(String, Vec<String>)],
    hypotheses: &[String],
    unresolved: &[String],
    done: bool,
) -> Value {
    object(vec![
        (
            "findings",
            Value::Array(
                findings
                    .iter()
                    .map(|(statement, support)| {
                        object(vec![
                            ("statement", string(statement)),
                            (
                                "support",
                                Value::Array(support.iter().map(|id| string(id)).collect()),
                            ),
                        ])
                    })
                    .collect(),
            ),
        ),
        (
            "hypotheses",
            Value::Array(hypotheses.iter().map(|h| string(h)).collect()),
        ),
        (
            "unresolved",
            Value::Array(unresolved.iter().map(|u| string(u)).collect()),
        ),
        ("done", Value::Bool(done)),
    ])
}

fn read_ids(count: usize) -> Vec<String> {
    (1..=count).map(|n| format!("r{n}")).collect()
}

/// Text of exactly `bytes` bytes that is not all one byte wide: two-byte
/// letters, and a one-byte one when `bytes` is odd.
fn exactly(bytes: usize) -> String {
    let mut text = "é".repeat(bytes / 2);
    if bytes % 2 == 1 {
        text.push('e');
    }
    assert_eq!(text.len(), bytes);
    text
}

#[test]
fn an_answer_at_every_bound_is_read_whole() {
    let read = read_ids(SUPPORT_PER_FINDING);
    let findings: Vec<(String, Vec<String>)> = (0..MAX_FINDINGS)
        .map(|_| (exactly(FINDING_BYTES), read.clone()))
        .collect();
    let hypotheses = vec![exactly(HYPOTHESIS_BYTES); MAX_HYPOTHESES];
    let unresolved = vec![exactly(UNRESOLVED_BYTES); MAX_UNRESOLVED];
    let got = answered(
        &reply(&answer_value(&findings, &hypotheses, &unresolved, true)),
        &read,
    );
    assert_eq!(
        got,
        Ok(TurnAnswer {
            findings: findings
                .into_iter()
                .map(|(statement, support)| Finding { statement, support })
                .collect(),
            hypotheses,
            unresolved,
            done: true,
        })
    );
}

#[test]
fn one_byte_over_any_prose_bound_is_a_typed_outcome_and_never_trimmed() {
    let read = read_ids(1);
    let cited = vec!["r1".to_string()];
    for (field, value) in [
        (
            "finding",
            answer_value(
                &[(exactly(FINDING_BYTES + 1), cited.clone())],
                &[],
                &[],
                false,
            ),
        ),
        (
            "hypothesis",
            answer_value(&[], &[exactly(HYPOTHESIS_BYTES + 1)], &[], false),
        ),
        (
            "unresolved question",
            answer_value(&[], &[], &[exactly(UNRESOLVED_BYTES + 1)], false),
        ),
    ] {
        assert_eq!(
            answered(&reply(&value), &read),
            Err(crate::discovery::OVER_BOUND),
            "a {field} one byte over its bound"
        );
    }
}

#[test]
fn more_findings_hypotheses_or_questions_than_their_bounds_is_a_typed_outcome() {
    let read = read_ids(1);
    let one = || ("a finding".to_string(), vec!["r1".to_string()]);
    for (what, value) in [
        (
            "findings",
            answer_value(&vec![one(); MAX_FINDINGS + 1], &[], &[], false),
        ),
        (
            "hypotheses",
            answer_value(&[], &vec!["h".to_string(); MAX_HYPOTHESES + 1], &[], false),
        ),
        (
            "unresolved questions",
            answer_value(&[], &[], &vec!["u".to_string(); MAX_UNRESOLVED + 1], false),
        ),
    ] {
        assert_eq!(
            answered(&reply(&value), &read),
            Err(crate::discovery::OVER_BOUND),
            "one more {what} than the bound"
        );
    }
}

#[test]
fn support_the_turn_did_not_offer_is_not_a_citation() {
    // **A closed set, as every other answer CBR reads.** Chunk 9 has not
    // been read, and a path is not an id at all.
    for support in ["r9", "subject.txt", "../../etc/passwd", ""] {
        let value = answer_value(
            &[("a finding".to_string(), vec![support.to_string()])],
            &[],
            &[],
            true,
        );
        assert_eq!(
            answered(&reply(&value), &read_ids(2)),
            Err(crate::selection::NOT_OFFERED),
            "support {support:?} was taken"
        );
    }
}

#[test]
fn more_support_than_the_bound_is_a_typed_outcome() {
    let read = read_ids(SUPPORT_PER_FINDING + 1);
    let value = answer_value(&[("a finding".to_string(), read.clone())], &[], &[], true);
    assert_eq!(
        answered(&reply(&value), &read),
        Err(crate::discovery::OVER_BOUND)
    );
}

#[test]
fn an_answer_of_another_shape_is_not_an_answer() {
    let read = read_ids(1);
    let good = answer_value(
        &[("a finding".to_string(), vec!["r1".into()])],
        &[],
        &[],
        true,
    );
    assert!(
        answered(&reply(&good), &read).is_ok(),
        "the premise: this answer reads"
    );
    let mut no_done = good.clone();
    crate::context::remove(&mut no_done, "done");
    let mut done_as_text = good.clone();
    crate::context::set(&mut done_as_text, "done", string("yes"));
    for (what, shape) in [
        (
            "prose",
            Reply::Text("I found that entries keep arrival order.".into()),
        ),
        ("no done", reply(&no_done)),
        ("done as text", reply(&done_as_text)),
        ("a list", reply(&Value::Array(Vec::new()))),
    ] {
        assert_eq!(
            answered(&shape, &read),
            Err(crate::selection::NOT_STRUCTURED),
            "{what} was read as an answer"
        );
    }
}

// ---- what the gate fails closed for -------------------------------------------------

#[test]
fn a_turns_record_is_known_for_a_loops_by_the_loop_it_names_and_the_rest_by_their_ids() {
    // The readable-set gate fails closed for everything a loop seals. A
    // checkpoint, a finding and a chunk are known by their ids; a turn's
    // record is a derivation, whose id says nothing more, so it is known by
    // the loop its descriptor names. A derivation that names none may be one
    // sealed before m4d, and is read as it was.
    let made = cbr_encoding::parse(
        br#"{"job":"j","request":"r","model":"m","made_at":"2026-09-26T00:00:00Z","question":{"digest":"sha256:0"}}"#,
    )
    .expect("a record");
    let sealed = |loop_id: Option<&str>| {
        object(vec![
            (
                "descriptor",
                crate::derivation::descriptor(&made, "sha256:0", 1, loop_id),
            ),
            ("state", string("sealed")),
        ])
    };
    assert!(
        sealed_by_a_loop("der.a", &sealed(Some("loop.j.f"))),
        "a turn's record was not known for a loop's"
    );
    assert!(
        !sealed_by_a_loop("der.a", &sealed(None)),
        "a derivation that names no loop was taken for a loop's"
    );
    for id in ["ckp.a", "lfd.a", "lch.a"] {
        assert!(sealed_by_a_loop(id, &Value::Null), "{id}");
    }
}

// ---- resume, the fifth door ---------------------------------------------------------

#[test]
fn a_loop_is_resumed_only_for_a_reader_its_sealed_set_covers() {
    let app = || "app".to_string();
    let outside = || "outside".to_string();
    let claim = || "drains".to_string();
    let under = crate::derivation::readable_under(&[app()], &[claim()], &[]);
    assert!(
        may_resume(Some(&under), &[app(), outside()], &[claim()], &[]),
        "a reader the set covers was refused"
    );
    assert!(
        !may_resume(Some(&under), &[outside()], &[claim()], &[]),
        "a reader outside the view resumed it"
    );
    assert!(
        !may_resume(Some(&under), &[app(), outside()], &[], &[]),
        "a reader without the claim resumed it"
    );
    assert!(
        !may_resume(None, &[app(), outside()], &[claim()], &[]),
        "a loop sealed with no readable set was resumed"
    );
}

// ---- added with the loop itself ------------------------------------------------------

#[test]
fn a_line_longer_than_one_read_is_read_in_pieces_and_nothing_is_dropped() {
    // The one place a chunk ends inside a line: each piece is named by that
    // line, and the pieces and the chunks around them tile the file.
    let long = "z".repeat(LOOP_READ_BYTES * 2 + 5);
    let text = format!("first\n{long}\nlast\n");
    let chunks = plan(text.as_bytes());
    let mut at = 0;
    for chunk in &chunks {
        assert_eq!(chunk.start_byte, at, "a gap or an overlap: {chunks:?}");
        assert!(chunk.end_byte - chunk.start_byte <= LOOP_READ_BYTES);
        at = chunk.end_byte;
    }
    assert_eq!(at, text.len(), "the plan stops short: {chunks:?}");
    assert!(
        chunks
            .iter()
            .filter(|chunk| chunk.start_line == 2 && chunk.end_line == 2)
            .count()
            >= 2,
        "the long line is not read in pieces named by it: {chunks:?}"
    );
    assert!(plan(b"").is_empty(), "an empty file has a plan");
}

fn request_with(extension: &str, kind: &str) -> (Value, Value) {
    let params =
        cbr_encoding::parse(format!(r#"{{"extensions":{{"cbr/loop":{extension}}}}}"#).as_bytes())
            .expect("params");
    let payload = cbr_encoding::parse(
        format!(r#"{{"items":[{{"item_id":"f","check":{{"kind":"{kind}"}}}}]}}"#).as_bytes(),
    )
    .expect("payload");
    (params, payload)
}

#[test]
fn a_loop_is_asked_for_by_procedure_and_by_an_item_that_names_a_file() {
    // **Pending the owner's ruling (A).** Anything else is refused at step 2
    // rather than started as something the request did not ask for.
    let (params, payload) = request_with(
        r#"{"procedure":"investigate","item":"f"}"#,
        "source_included",
    );
    assert_eq!(
        requested(&params, &payload).expect("a loop"),
        Some(Requested {
            procedure: INVESTIGATE.into(),
            item: "f".into(),
        })
    );
    for (what, extension, kind) in [
        (
            "another procedure",
            r#"{"procedure":"distill_investigation","item":"f"}"#,
            "source_included",
        ),
        (
            "an item the request lacks",
            r#"{"procedure":"investigate","item":"g"}"#,
            "source_included",
        ),
        (
            "an item that names no file",
            r#"{"procedure":"investigate","item":"f"}"#,
            "claim_included",
        ),
        (
            "a member it does not define",
            r#"{"procedure":"investigate","item":"f","turns":99}"#,
            "source_included",
        ),
        ("not an object", r#""investigate""#, "source_included"),
    ] {
        let (params, payload) = request_with(extension, kind);
        assert_eq!(
            requested(&params, &payload).err().map(|error| error.code),
            Some("invalid_envelope"),
            "{what} was taken"
        );
    }
    let none = cbr_encoding::parse(b"{}").expect("params");
    assert_eq!(requested(&none, &payload).expect("no loop"), None);
}
