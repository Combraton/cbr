//! **A loop is its own job's, by its id and by its record.**
//!
//! A loop's record is found by an id worked out from its job and its item.
//! Two rules keep one job's loop from standing in for another's:
//!
//! * **the id is injective**: no two `(job, item)` pairs name one loop.
//!   Joining them with a dot did not hold — request `a` with item `b.c`
//!   and request `a.b` with item `c` both spelled `loop.a.b.c` — and a
//!   request id is the caller's choice, another principal's included;
//! * **a record that is not the job's own is never adopted**: a loop step
//!   that finds, under its id, a record naming another job, request or
//!   item leaves it as it is, runs nothing, carries nothing, and says why
//!   on its own job. So does a job ending with a loop it does not own.
//!
//! And a loop's finding sections have ids no item's section can spell: an
//! item named `<item>.f1` beside a loop over `<item>` is two sections.
//!
//! **No model is called.** The transport is the `model.fake` control.

mod looping;
mod serving;

use cbr_encoding::Value;

use looping::{
    AFTER_CHECKPOINT, FIRST, PATH, SECOND, TASK, answer, artifacts, bodies_showing, end_reason,
    finishing_turn, first_turn, limit_for, loop_of, loop_records, script, sealed_packet, settle,
    settle_as, start, start_with, state, turn_bodies, wait_for,
};
use serving::Fixture;

/// A finding only the second request's loop is answered with.
const OTHER: &str = "the queue is drained by the flusher";

/// `cbr context` for a loop over the investigated file under item `item`.
fn arguments(fixture: &Fixture, request: &str, item: &str, task: &str) -> Vec<String> {
    let mut arguments = looping::loop_arguments(fixture, request, limit_for(5));
    for argument in arguments.iter_mut() {
        if *argument == format!("{}=source:{PATH}", looping::ITEM) {
            *argument = format!("{item}=source:{PATH}");
        } else if *argument == format!("{}=investigate", looping::ITEM) {
            *argument = format!("{item}=investigate");
        } else if argument == TASK {
            *argument = task.to_string();
        }
    }
    arguments
}

fn submit_item(fixture: &Fixture, grant: Option<&str>, request: &str, item: &str, task: &str) {
    submit_arguments(fixture, grant, &arguments(fixture, request, item, task));
}

fn submit_arguments(fixture: &Fixture, grant: Option<&str>, arguments: &[String]) {
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let submitted = match grant {
        Some(grant) => fixture.cbr_as_reader(grant, &arguments),
        None => fixture.cbr(&arguments),
    };
    assert!(
        submitted.status.success(),
        "submit: {}",
        String::from_utf8_lossy(&submitted.stderr)
    );
}

/// The `inferred` sections of `request`'s packet, whatever item they are of.
fn inferred(fixture: &Fixture, request: &str) -> Vec<Value> {
    sealed_packet(fixture, request)
        .get("sections")
        .and_then(Value::as_array)
        .unwrap_or_default()
        .iter()
        .filter(|section| section.get("label").and_then(Value::as_str) == Some("inferred"))
        .cloned()
        .collect()
}

fn contents(sections: &[Value]) -> String {
    sections
        .iter()
        .filter_map(|section| section.get("content").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

fn member<'a>(record: &'a Value, name: &str) -> &'a str {
    record.get(name).and_then(Value::as_str).unwrap_or_default()
}

/// A job's record, read off the store.
fn job_record(fixture: &Fixture, id: &str) -> Value {
    let value: String = looping::store(&fixture.data())
        .query_row(
            "SELECT value FROM subjects WHERE kind = 'context.job' AND id = ?1",
            [id],
            |row| row.get(0),
        )
        .unwrap_or_else(|_| panic!("no job {id}"));
    cbr_encoding::parse(value.as_bytes()).expect("a canonical record")
}

// ---- the id ----------------------------------------------------------------------------

#[test]
fn two_requests_whose_job_and_item_once_spelled_one_id_each_get_their_own_loop() {
    // Request `a` with item `b.c`, then request `a.b` with item `c`: the
    // same owner, two loops.
    let fixture = looping::fixture(3);
    let mut answers = script(&[first_turn(), finishing_turn()]);
    answers.extend(script(&[answer(&[(OTHER, &["r1"])], true)]));
    let _provider = start(&fixture, &answers);

    submit_item(&fixture, None, "a", "b.c", TASK);
    assert_eq!(state(&settle(&fixture, "a")), "ready");
    let asked_for_a = turn_bodies(&fixture.data()).len();
    assert_eq!(
        asked_for_a, 2,
        "the premise: `a`'s loop asked its two turns"
    );

    submit_item(&fixture, None, "a.b", "c", "what else drains the queue");
    let second = settle(&fixture, "a.b");
    assert_eq!(state(&second), "ready", "{second:?}");

    let data = fixture.data();
    assert_eq!(loop_records(&data).len(), 2, "one loop record per request");
    let first_loop = loop_of(&data, "a");
    let second_loop = loop_of(&data, "a.b");
    assert_eq!(
        (member(&first_loop, "request"), member(&first_loop, "item")),
        ("a", "b.c")
    );
    assert_eq!(
        (
            member(&second_loop, "request"),
            member(&second_loop, "item")
        ),
        ("a.b", "c")
    );
    assert_eq!(
        turn_bodies(&data).len(),
        asked_for_a + 1,
        "`a.b`'s loop asked no turn of its own"
    );
    assert_eq!(end_reason(&second_loop), "loop_finished", "{second_loop:?}");
    let carried = contents(&inferred(&fixture, "a.b"));
    assert!(
        carried.contains(OTHER),
        "`a.b` did not carry its own loop's finding: {carried}"
    );
    assert!(
        !carried.contains(FIRST) && !carried.contains(SECOND),
        "`a.b` carried `a`'s findings: {carried}"
    );
}

#[test]
fn another_principals_loop_never_stands_in_for_the_owners() {
    // The second principal submits `a` with item `b.c` first, with a
    // question and a finding of their own. The owner's `a.b` with item `c`
    // then gets a loop of its own, and none of theirs.
    //
    // The reader's discovery asks one question here and the owner's two,
    // so the fake's answers are the reader's term, their turn, and then
    // the owner's discovery and turn.
    let fixture = looping::fixture(3);
    let mut answers = vec![
        "terms:tombstone".to_string(),
        answer(&[("ATTACKER-CHOSEN FINDING", &["r1"])], true),
    ];
    answers.extend(script(&[answer(&[(OTHER, &["r1"])], true)]));
    let _provider = start(&fixture, &answers);
    looping::grant_reading(&fixture, "g-other", &["app"], None);
    submit_item(
        &fixture,
        Some("g-other"),
        "a",
        "b.c",
        "an attacker's own question",
    );
    let theirs = settle_as(&fixture, Some("g-other"), "a");
    assert_eq!(state(&theirs), "ready", "{theirs:?}");
    assert_eq!(
        end_reason(&loop_of(&fixture.data(), "a")),
        "loop_finished",
        "the premise: their loop finished with their finding"
    );

    submit_item(&fixture, None, "a.b", "c", TASK);
    let owners = settle(&fixture, "a.b");
    assert_eq!(state(&owners), "ready", "{owners:?}");
    let data = fixture.data();
    let owners_loop = loop_of(&data, "a.b");
    assert_eq!(member(&owners_loop, "request"), "a.b");
    assert_eq!(end_reason(&owners_loop), "loop_finished", "{owners_loop:?}");
    let carried = contents(&inferred(&fixture, "a.b"));
    assert!(
        !carried.contains("ATTACKER-CHOSEN FINDING"),
        "the owner's packet carries another principal's finding: {carried}"
    );
    assert!(
        carried.contains(OTHER),
        "the owner's own loop did not run: {carried}"
    );
}

#[test]
fn another_principals_loop_that_ended_early_does_not_skip_the_owners() {
    // **The silent variant**: their loop ends below its floor, asking
    // nothing and finding nothing. The owner's loop, under what was the
    // same id, is not taken for it and silently skipped.
    let fixture = looping::fixture(3);
    let mut answers = vec!["terms:tombstone".to_string()];
    answers.extend(script(&[answer(&[(OTHER, &["r1"])], true)]));
    let _provider = start(&fixture, &answers);
    looping::grant_reading(&fixture, "g-other", &["app"], None);
    let mut below = arguments(&fixture, "a", "b.c", "an attacker's own question");
    let at = below
        .iter()
        .position(|argument| argument == "--investigation")
        .expect("an investigation limit")
        + 1;
    // Their discovery asks one question, so a limit of the floor leaves
    // their loop one unit below it.
    below[at] = looping::bound("LOOP_FLOOR_TURNS").to_string();
    submit_arguments(&fixture, Some("g-other"), &below);
    assert_eq!(state(&settle_as(&fixture, Some("g-other"), "a")), "ready");
    assert_eq!(
        end_reason(&loop_of(&fixture.data(), "a")),
        "investigation_budget_exhausted",
        "the premise: their loop never started"
    );
    assert!(turn_bodies(&fixture.data()).is_empty());

    submit_item(&fixture, None, "a.b", "c", TASK);
    assert_eq!(state(&settle(&fixture, "a.b")), "ready");
    let data = fixture.data();
    assert_eq!(
        turn_bodies(&data).len(),
        1,
        "the owner's loop was skipped: it asked no turn"
    );
    assert_eq!(end_reason(&loop_of(&data, "a.b")), "loop_finished");
    assert!(contents(&inferred(&fixture, "a.b")).contains(OTHER));
}

// ---- a checkpoint is its loop's own ------------------------------------------------

/// The sealed checkpoint `id`: its artifact record, and its bytes as parsed.
fn checkpoint(fixture: &Fixture, id: &str) -> (Value, Value) {
    let data = fixture.data();
    let (_, record) = artifacts(&data, id)
        .into_iter()
        .find(|(found, _)| found == id)
        .unwrap_or_else(|| panic!("no checkpoint {id}"));
    let sealed = looping::sealed_on_disk(&data, &record);
    (record, sealed)
}

fn at<'a>(value: &'a Value, path: &[&str]) -> &'a Value {
    path.iter()
        .try_fold(value, |value, name| value.get(name))
        .unwrap_or(&Value::Null)
}

#[test]
fn two_loops_that_reach_one_working_state_each_stand_on_their_own_checkpoints() {
    // **A checkpoint is its loop's.** Two requests, the same question over
    // the same file at the same basis, answered alike: the two loops reach
    // the same working state at every turn. Named by that state alone,
    // the second loop's checkpoints were the first's — it stood on the
    // first loop's bytes, whose accounting (its calls, its tokens, its
    // turn records) is not the second's, and whose readable set was sealed
    // for the first job.
    let fixture = looping::fixture(3);
    let mut answers = script(&[first_turn(), finishing_turn()]);
    answers.extend(script(&[first_turn(), finishing_turn()]));
    let _provider = start(&fixture, &answers);
    looping::submit(&fixture, "one", limit_for(12));
    assert_eq!(state(&settle(&fixture, "one")), "ready");
    looping::submit(&fixture, "two", limit_for(12));
    assert_eq!(state(&settle(&fixture, "two")), "ready");

    let data = fixture.data();
    let loops = [loop_of(&data, "one"), loop_of(&data, "two")];
    let pointed: Vec<String> = loops
        .iter()
        .map(|record| {
            assert_eq!(end_reason(record), "loop_finished", "{record:?}");
            at(record, &["checkpoint", "id"])
                .as_str()
                .expect("the loop stands on a checkpoint")
                .to_string()
        })
        .collect();
    let sealed: Vec<(Value, Value)> = pointed.iter().map(|id| checkpoint(&fixture, id)).collect();
    assert_eq!(
        at(&sealed[0].1, &["working"]),
        at(&sealed[1].1, &["working"]),
        "the premise: the two loops reached one working state"
    );
    assert_ne!(pointed[0], pointed[1], "two loops stand on one checkpoint");
    for (record, (artifact, bytes)) in loops.iter().zip(&sealed) {
        assert_eq!(
            at(artifact, &["descriptor", "source", "id"]),
            at(record, &["id"]),
            "a loop stands on a checkpoint another loop sealed"
        );
        assert_eq!(
            at(artifact, &["descriptor", "scope"]),
            at(record, &["job"]),
            "a loop stands on a checkpoint sealed in another job's scope"
        );
        let turns = at(bytes, &["accounting", "turn_records"])
            .as_array()
            .map_or(0, <[Value]>::len);
        assert_eq!(
            turns, 2,
            "a loop's checkpoint counts turns it did not take: {bytes:?}"
        );
    }
    let records = |bytes: &Value| at(bytes, &["accounting", "turn_records"]).clone();
    assert_ne!(
        records(&sealed[0].1),
        records(&sealed[1].1),
        "the two loops' checkpoints hold one accounting"
    );
    for (_, bytes) in &sealed {
        assert!(
            at(bytes, &["accounting", "turn_records"])
                .as_array()
                .is_some_and(|ids| !ids.is_empty()),
            "{bytes:?}"
        );
    }
    let ids: Vec<String> = artifacts(&data, "ckp.")
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(
        ids.len(),
        6,
        "each loop seals its plan's checkpoint and one a turn: {ids:?}"
    );
}

#[test]
fn a_live_loop_whose_pointer_names_another_loops_checkpoint_does_not_stand_on_it() {
    // Only a rebuild stands on another loop's checkpoint. A live loop's
    // pointer rewritten at rest to name another loop's — its id, its bytes'
    // digest and its loop, all of which agree — is a divergence, and the
    // other loop's findings are not carried.
    let fixture = looping::fixture(4);
    let first = start(&fixture, &script(&[first_turn(), finishing_turn()]));
    looping::submit(&fixture, "one", limit_for(12));
    assert_eq!(state(&settle(&fixture, "one")), "ready");
    first.stop();
    let provider = start_with(
        &fixture,
        &script(&[answer(&[(OTHER, &["r1"])], false), finishing_turn()]),
        &[AFTER_CHECKPOINT],
        5000,
    );
    looping::submit(&fixture, "two", limit_for(12));
    wait_for(&fixture, "two", AFTER_CHECKPOINT);
    provider.stop();

    let data = fixture.data();
    let theirs = at(&loop_of(&data, "one"), &["checkpoint"]).clone();
    let mine = loop_of(&data, "two");
    assert_eq!(
        at(&theirs, &["loop"]),
        at(&loop_of(&data, "one"), &["id"]),
        "the premise: a live loop's pointer names its own loop"
    );
    let id = member(&mine, "id").to_string();
    looping::edit_while_stopped(&data, "cbr.loop", &id, |record| {
        *looping::member_at(record, &["checkpoint"]) = theirs.clone();
    });
    let asked = bodies_showing(&data, 2).len();

    let _restarted = start(&fixture, &[finishing_turn()]);
    settle(&fixture, "two");
    let data = fixture.data();
    let record = loop_of(&data, "two");
    assert_eq!(
        end_reason(&record),
        "loop_checkpoint_diverged",
        "{record:?}"
    );
    assert_eq!(
        bodies_showing(&data, 2).len(),
        asked,
        "a turn was asked from another loop's checkpoint"
    );
    let carried = contents(&inferred(&fixture, "two"));
    assert!(
        !carried.contains(SECOND),
        "`two` carried `one`'s findings: {carried}"
    );
}

// ---- a record that is not the job's own ------------------------------------------

const REQUEST: &str = "mine";

/// What of a loop record is rewritten at rest to make it not the job's own.
#[derive(Clone, Copy)]
enum Rewrite {
    /// Its job, request and subscribers: another job's.
    Job,
    /// Its item alone: the same job's record, of another item.
    Item,
}

/// The owner's loop, killed once its first turn is committed, and its
/// record rewritten at rest to be another job's, or another item's: what a
/// store holds when the id the job works out names a record the job did
/// not write. Returns the fixture, the loop's id and the record as
/// rewritten.
fn with_a_record_not_its_own(rewrite: Rewrite) -> (Fixture, String, Value) {
    let fixture = looping::fixture(4);
    let provider = start_with(
        &fixture,
        &script(&[first_turn(), finishing_turn()]),
        &[AFTER_CHECKPOINT],
        5000,
    );
    looping::submit(&fixture, REQUEST, limit_for(12));
    wait_for(&fixture, REQUEST, AFTER_CHECKPOINT);
    provider.stop();

    let data = fixture.data();
    let records = loop_records(&data);
    assert_eq!(records.len(), 1, "the premise: one loop: {records:?}");
    let (id, record) = records[0].clone();
    assert_eq!(end_reason(&record), "", "the premise: the loop is running");
    looping::edit_while_stopped(&data, "cbr.loop", &id, |record| match rewrite {
        Rewrite::Job => {
            for name in ["job", "request"] {
                *looping::member_at(record, &[name]) = Value::String("another".into());
            }
            *looping::member_at(record, &["subscribers"]) =
                Value::Array(vec![Value::String("another".into())]);
            *looping::member_at(record, &["started_by", "request"]) =
                Value::String("another".into());
        }
        Rewrite::Item => {
            assert_eq!(member(record, "job"), REQUEST, "the premise: the job's own");
            *looping::member_at(record, &["item"]) = Value::String("another".into());
            *looping::member_at(record, &["started_by", "item"]) = Value::String("another".into());
        }
    });
    let rewritten = loop_records(&data)
        .into_iter()
        .find(|(found, _)| *found == id)
        .map(|(_, record)| record)
        .expect("the record");
    (fixture, id, rewritten)
}

#[test]
fn a_loop_record_that_is_not_the_jobs_own_is_refused_and_left_as_it_is() {
    refused_and_left_as_it_is(Rewrite::Job);
}

#[test]
fn a_loop_record_of_the_same_job_and_another_item_is_refused_and_left_as_it_is() {
    // The record names this job, and another item: the job and the item
    // are both what makes it the job's own, and neither alone does.
    refused_and_left_as_it_is(Rewrite::Item);
}

fn refused_and_left_as_it_is(rewrite: Rewrite) {
    let (fixture, id, rewritten) = with_a_record_not_its_own(rewrite);
    let _restarted = looping::start(&fixture, &[finishing_turn()]);
    let settled = settle(&fixture, REQUEST);
    assert_eq!(state(&settled), "ready", "{settled:?}");

    let data = fixture.data();
    assert!(
        bodies_showing(&data, 2).is_empty(),
        "a turn was asked for a loop the job does not own"
    );
    let after = loop_records(&data)
        .into_iter()
        .find(|(found, _)| *found == id)
        .map(|(_, record)| record)
        .expect("the record");
    assert_eq!(after, rewritten, "a record not the job's own was written");
    assert!(
        artifacts(&data, "lfd.").is_empty(),
        "a finding was sealed for a loop the job does not own"
    );
    assert!(
        inferred(&fixture, REQUEST).is_empty(),
        "the packet carries what a loop the job does not own found"
    );
    let job = job_record(&fixture, REQUEST);
    assert_eq!(
        job.get("loop")
            .and_then(|looped| looped.get("refused"))
            .and_then(Value::as_str),
        Some("loop_record_not_its_own"),
        "the job does not say why its loop did not run: {job:?}"
    );
}

#[test]
fn a_job_the_guard_refuses_leaves_a_loop_record_not_its_own_as_it_is() {
    // **A job ending with its loop ends only its own**: here the job ends
    // `packet_invalid` (#47), which ends the loop its record names, and
    // the record there is another job's. No compile builds a packet the
    // guard refuses, so the defect is planted at rest: one of the job's
    // sections, repeated.
    ended_leaves_it_as_it_is(Rewrite::Job);
}

#[test]
fn a_job_the_guard_refuses_leaves_its_own_jobs_record_of_another_item_as_it_is() {
    // The same, for a record that names this job and another item.
    ended_leaves_it_as_it_is(Rewrite::Item);
}

fn ended_leaves_it_as_it_is(rewrite: Rewrite) {
    let (fixture, id, rewritten) = with_a_record_not_its_own(rewrite);
    looping::edit_while_stopped(&fixture.data(), "context.job", REQUEST, |job| {
        let Value::Array(sections) = looping::member_at(job, &["sections"]) else {
            panic!("the job's sections are not a list")
        };
        assert!(!sections.is_empty(), "the premise: a section to repeat");
        let repeated = sections[0].clone();
        sections.push(repeated);
    });
    let _restarted = looping::start(&fixture, &[finishing_turn()]);
    let settled = settle(&fixture, REQUEST);
    assert_eq!(state(&settled), "refused", "{settled:?}");
    assert_eq!(
        settled.get("reason").and_then(Value::as_str),
        Some("packet_invalid"),
        "{settled:?}"
    );
    let after = loop_records(&fixture.data())
        .into_iter()
        .find(|(found, _)| *found == id)
        .map(|(_, record)| record)
        .expect("the record");
    assert_eq!(
        after, rewritten,
        "a job's ending ended a loop record not its own"
    );
}

// ---- the sections' ids -----------------------------------------------------------------

#[test]
fn a_loops_finding_section_never_shares_an_id_with_another_items_section() {
    // A loop over item `x`, and a plain item named `x.f1`: the loop's first
    // finding section was `s-x.f1`, which is the plain item's section id
    // too, and the guard refused the packet as an id named twice.
    let fixture = looping::fixture(3);
    let _provider = start(&fixture, &script(&[answer(&[(FIRST, &["r1"])], true)]));
    let mut request = arguments(&fixture, "dup", "x", TASK);
    request.extend(["--want".to_string(), format!("x.f1=source:{PATH}")]);
    submit_arguments(&fixture, None, &request);
    let settled = settle(&fixture, "dup");
    assert_eq!(
        state(&settled),
        "ready",
        "a valid request was refused: {settled:?}"
    );

    let data = fixture.data();
    assert_eq!(end_reason(&loop_of(&data, "dup")), "loop_finished");
    let sealed = sealed_packet(&fixture, "dup");
    let sections = sealed
        .get("sections")
        .and_then(Value::as_array)
        .unwrap_or_default();
    let ids: Vec<&str> = sections
        .iter()
        .filter_map(|section| section.get("section_id").and_then(Value::as_str))
        .collect();
    let mut distinct = ids.clone();
    distinct.sort_unstable();
    distinct.dedup();
    assert_eq!(
        distinct.len(),
        ids.len(),
        "a section id named twice: {ids:?}"
    );
    let loops = inferred(&fixture, "dup");
    assert_eq!(loops.len(), 1, "the loop's finding: {sealed:?}");
    assert!(
        sections.iter().any(|section| {
            section.get("item_id").and_then(Value::as_str) == Some("x.f1")
                && section.get("label").and_then(Value::as_str) != Some("inferred")
        }),
        "the plain item's own section is missing: {sealed:?}"
    );
}
