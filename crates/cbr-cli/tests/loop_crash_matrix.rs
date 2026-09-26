//! **J4's crash matrix: a loop killed at each of its boundaries resumes from
//! durable state, with no duplicate commit and no fabricated completion.**
//!
//! Every row pauses a provider at one barrier inside a loop, kills it there
//! with `SIGKILL`, restarts it over the same data directory with a script of
//! its own, and reads what the restarted provider leaves. The loop in every
//! row is the same: chunk 1 gives a finding, chunk 2 gives a second and
//! `done`, so an uninterrupted run takes two turns and commits one finding.
//!
//! | Barrier | After the restart |
//! |---|---|
//! | `loop.turn.after_answer` | the turn is asked again and both charges count; the first answer is in no record, finding or packet |
//! | `loop.turn.after_checkpoint` | the next turn is asked, and the last one is not asked or charged again |
//! | `loop.checkpoint.after_object_published` | the orphan object is collected and never served |
//! | `loop.commit.before_apply` | the finding is sealed once, with no model call |
//! | `loop.commit.after_apply` | the recorded commands are sent again and answered from what they stored: one finding, one `sealed` event |
//!
//! **The controls are mutants, not switches** (J4's control, worded as the
//! owner decided on 2026-09-26, decision 9): with the commit's durable identity removed
//! — the commit rebuilt on resume rather than re-sent (M12) — the last row
//! sees two findings or a conflict; with deduplication removed for CBR's own
//! commands (M13) it sees a typed conflict and no section.
//!
//! **CBR's own commands are checked as a client's are**, in the two rows
//! after it. A recorded commit edited at rest is refused at step 4 and seals
//! nothing (S4 skips step 4 for them). A finding whose id an upload took
//! first — a store written before the owner's decision 15 reserved the id —
//! is refused at step 7, and the loop ends in a typed conflict with no
//! section (C3 takes the conflict as applied). **J4's second clause** is the
//! three rows after those: a restart whose next turn fails, a cancellation
//! and a deadline, each report no finding the loop never derived (M14 for
//! the first, D1 for the last). The row after them is that deadline with a
//! packet the publication guard refuses: the job ends `packet_invalid`, and
//! the loop, whose own ending the refused tick dropped, ends with it.
//!
//! **The last rows are the conformance arm, a finding and not a control**:
//! with the deduplication history gone, step 5 cannot answer the recorded
//! commands, and the loop confirms its commit by reading the finding it
//! recorded (this session's answer at m5b, for the owner to overturn). A
//! finding sealed as recorded confirms it; nothing sealed, or anything else
//! under its id, confirms nothing, and the loop says so and carries nothing
//! rather than rebuild it (C2 takes a refusal for a confirmation).
//!
//! **No model is called.** The transport is the `model.fake` control.

mod looping;
mod serving;

use cbr_encoding::Value;
use looping::{
    AFTER_ANSWER, AFTER_APPLY, AFTER_CHECKPOINT, BEFORE_APPLY, CHECKPOINT_OBJECT, FIRST, SECOND,
    answer, artifacts, bodies, bodies_showing, charges, committed, end_reason, everything_sealed,
    finishing_turn, first_turn, limit_for, loop_sections, loop_text, sealed_events, sealed_packet,
    settle, start, start_with, state, submit, the_loop, turn_records, wait_for,
};
use serving::{Fixture, Running};

const REQUEST: &str = "crash";

/// A loop that pauses at `barrier`, killed there. `turns` is what it would
/// have answered.
fn killed_at(barrier: &str, turns: &[String]) -> Fixture {
    let fixture = looping::fixture(4);
    let provider = start_with(&fixture, &looping::script(turns), &[barrier], 5000);
    submit(&fixture, REQUEST, limit_for(12));
    wait_for(&fixture, REQUEST, barrier);
    // Dropping it is the `SIGKILL`: the guard kills and reaps.
    provider.stop();
    fixture
}

/// The completions the ledger charged for this request.
fn completions_charged(fixture: &Fixture) -> usize {
    charges(&fixture.data())
        .iter()
        .filter(|(request, kind, _)| {
            request == REQUEST && matches!(kind.as_str(), "usage" | "reservation")
        })
        .count()
}

/// What a finished loop leaves: one finding, sealed once, and both findings
/// in the packet as `inferred` sections.
fn assert_finished_once(fixture: &Fixture) {
    let data = fixture.data();
    let found = artifacts(&data, "lfd.");
    assert_eq!(found.len(), 1, "one finding artifact: {found:?}");
    assert_eq!(
        found[0]
            .1
            .get("state")
            .and_then(cbr_encoding::Value::as_str),
        Some("sealed")
    );
    assert_eq!(sealed_events(&data, "lfd."), 1, "one `sealed` event for it");
    let record = the_loop(&data);
    assert!(
        committed(&record),
        "the loop does not say it committed: {record:?}"
    );
    let carried = loop_text(&sealed_packet(fixture, REQUEST));
    assert!(
        carried.contains(FIRST) && carried.contains(SECOND),
        "the packet does not carry the loop's findings: {carried:?}"
    );
}

#[test]
fn a_kill_after_a_turns_answer_asks_that_turn_again_counts_both_charges_and_keeps_the_first_answer_nowhere()
 {
    const LOST: &str = "LOST-ANSWER no record may hold this";
    let fixture = killed_at(
        AFTER_ANSWER,
        &[answer(&[(LOST, &["r1"])], false), finishing_turn()],
    );
    let data = fixture.data();
    assert_eq!(
        bodies_showing(&data, 1).len(),
        1,
        "the premise: turn 1 was asked before the kill"
    );
    let sent = bodies(&data).len();

    let _restarted = start(&fixture, &[first_turn(), finishing_turn()]);
    let settled = settle(&fixture, REQUEST);
    assert_eq!(state(&settled), "ready", "{settled:?}");

    let asked = bodies_showing(&data, 1);
    assert_eq!(asked.len(), 2, "turn 1 was not asked again");
    assert_eq!(
        asked[0], asked[1],
        "turn 1 was asked a different question the second time"
    );
    assert_eq!(bodies(&data).len(), sent + 2, "turn 1 again, then turn 2");
    assert_eq!(
        completions_charged(&fixture),
        bodies(&data).len(),
        "every send is charged, the one whose answer was lost too"
    );
    assert_eq!(
        turn_records(&fixture)
            .iter()
            .filter(|(turn, _, _)| *turn == 1)
            .count(),
        1,
        "one record for turn 1"
    );
    for (id, text) in everything_sealed(&fixture) {
        assert!(!text.contains(LOST), "{id} holds the answer the kill lost");
    }
    let packet = serving::packet(&fixture, REQUEST);
    assert!(
        !format!("{packet:?}{:?}", serving::sealed(&packet)).contains(LOST),
        "the packet holds the answer the kill lost"
    );
    assert_finished_once(&fixture);
}

#[test]
fn a_kill_after_a_turns_checkpoint_resumes_at_the_next_turn_with_no_second_charge() {
    let fixture = killed_at(AFTER_CHECKPOINT, &[first_turn(), finishing_turn()]);
    let data = fixture.data();
    assert_eq!(
        bodies_showing(&data, 1).len(),
        1,
        "the premise: turn 1 was asked"
    );
    assert!(
        bodies_showing(&data, 2).is_empty(),
        "the premise: turn 2 was not"
    );
    let sent = bodies(&data).len();
    let charged = completions_charged(&fixture);

    let _restarted = start(&fixture, &[finishing_turn()]);
    settle(&fixture, REQUEST);

    assert_eq!(bodies_showing(&data, 1).len(), 1, "turn 1 was asked again");
    assert_eq!(
        bodies_showing(&data, 2).len(),
        1,
        "turn 2 was not asked once"
    );
    assert_eq!(bodies(&data).len(), sent + 1);
    assert_eq!(
        completions_charged(&fixture),
        charged + 1,
        "a second charge"
    );
    let turns: Vec<usize> = turn_records(&fixture)
        .iter()
        .map(|(turn, _, _)| *turn)
        .collect();
    assert_eq!(turns, [1, 2], "one record a turn");
    assert!(
        bodies_showing(&data, 2)[0].contains(FIRST),
        "turn 2 was not shown what turn 1 found: the resume did not read the checkpoint"
    );
    assert_finished_once(&fixture);
}

#[test]
fn a_kill_after_a_checkpoints_object_is_published_collects_the_orphan_and_never_serves_it() {
    const ORPHANED: &str = "ORPHANED-FINDING no checkpoint may be served holding this";
    let fixture = killed_at(
        CHECKPOINT_OBJECT,
        &[answer(&[(ORPHANED, &["r1"])], false), finishing_turn()],
    );
    let data = fixture.data();
    let orphans: Vec<String> = looping::orphans(&data)
        .into_iter()
        .filter(|digest| {
            let hex = digest.trim_start_matches("sha256:");
            std::fs::read(
                data.join("objects")
                    .join("sha256")
                    .join(&hex[0..2])
                    .join(&hex[2..4])
                    .join(&hex[4..]),
            )
            .is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains("cbr-loop-checkpoint/1"))
        })
        .collect();
    assert!(
        !orphans.is_empty(),
        "the premise: a checkpoint's object is on disk and no row names it"
    );

    let _restarted = start(&fixture, &[first_turn(), finishing_turn()]);
    for orphan in &orphans {
        assert!(
            !looping::object_exists(&data, orphan),
            "the orphan {orphan} survived the restart"
        );
    }
    settle(&fixture, REQUEST);
    for (id, text) in everything_sealed(&fixture) {
        assert!(
            !text.contains(ORPHANED),
            "{id} serves what only the orphan held"
        );
    }
    assert_finished_once(&fixture);
}

#[test]
fn a_kill_before_the_commit_is_applied_seals_the_finding_once_with_no_model_call_after_the_restart()
{
    let fixture = killed_at(BEFORE_APPLY, &[first_turn(), finishing_turn()]);
    let data = fixture.data();
    assert!(
        artifacts(&data, "lfd.").is_empty(),
        "the premise: nothing of the commit was applied"
    );
    let sent = bodies(&data).len();

    // Any call after the restart fails, and would be seen.
    let _restarted = start(&fixture, &["failed".to_string()]);
    let settled = settle(&fixture, REQUEST);
    assert_eq!(state(&settled), "ready", "{settled:?}");
    assert_eq!(
        bodies(&data).len(),
        sent,
        "a model was called after the restart"
    );
    assert_finished_once(&fixture);
}

#[test]
fn a_kill_after_the_commit_is_applied_sends_its_recorded_commands_again_and_seals_exactly_one_finding()
 {
    // **The row J4's control is about.** The commands were recorded before
    // anything was sent, and all of them applied before the kill. After the
    // restart the loop sends the same commands again, never rebuilt, and
    // step 5 answers each from what it stored.
    let fixture = killed_at(AFTER_APPLY, &[first_turn(), finishing_turn()]);
    let data = fixture.data();
    let applied = artifacts(&data, "lfd.");
    assert_eq!(applied.len(), 1, "the premise: the commit was applied");
    let recorded = looping::recorded_commands(&the_loop(&data));
    assert!(
        recorded.len() >= 2,
        "the premise: the loop recorded its commands before sending them: {recorded:?}"
    );
    let sent = bodies(&data).len();

    let _restarted = start(&fixture, &["failed".to_string()]);
    let settled = settle(&fixture, REQUEST);
    assert_eq!(state(&settled), "ready", "{settled:?}");
    assert_eq!(
        bodies(&data).len(),
        sent,
        "a model was called after the restart"
    );

    let rows = looping::command_rows(&data, &recorded);
    assert_eq!(
        rows.len(),
        recorded.len(),
        "each recorded command has one stored result, and only one: {rows:?}"
    );
    assert_eq!(
        artifacts(&data, "lfd."),
        applied,
        "the finding is the one applied before the kill"
    );
    let reason = end_reason(&the_loop(&data));
    assert!(
        reason != "commit_conflict" && reason != "commit_unconfirmed",
        "the commit was refused on the way back: {reason}"
    );
    assert_finished_once(&fixture);
}

/// The member `name` of an object, to change in place.
fn member<'a>(value: &'a mut cbr_encoding::Value, name: &str) -> &'a mut cbr_encoding::Value {
    let cbr_encoding::Value::Object(members) = value else {
        panic!("{name}: not an object")
    };
    &mut members
        .iter_mut()
        .find(|(member, _)| member == name)
        .unwrap_or_else(|| panic!("no member {name}"))
        .1
}

#[test]
fn a_recorded_commit_edited_at_rest_is_refused_as_a_clients_would_be_and_seals_nothing() {
    // **CBR's own commands are checked as a client's are**, step 4 first:
    // the recorded commit is sent exactly as recorded, and its digest is
    // recomputed on the way in. Here, while the provider is stopped before
    // sending it, the loop record's commit is edited to seal other bytes —
    // the prepare's digest and size and the append's data changed together,
    // so that nothing after step 4 could tell — and its command digests are
    // left as they were.
    const FORGED: &[u8] = br#"{"forged":"a finding no turn derived"}"#;
    let fixture = killed_at(BEFORE_APPLY, &[first_turn(), finishing_turn()]);
    let data = fixture.data();
    let mut record = the_loop(&data);
    let id = record
        .get("id")
        .and_then(cbr_encoding::Value::as_str)
        .expect("the loop's id")
        .to_string();
    let commands = member(member(&mut record, "pending_commit"), "commands");
    let cbr_encoding::Value::Array(commands) = commands else {
        panic!("the recorded commands are a list")
    };
    let mut appends = 0;
    for command in commands.iter_mut() {
        let operation = command
            .get("operation")
            .and_then(cbr_encoding::Value::as_str)
            .unwrap_or_default()
            .to_string();
        let payload = member(member(command, "envelope"), "payload");
        match operation.as_str() {
            "evidence.upload.prepare" => {
                *member(payload, "digest") =
                    cbr_encoding::Value::String(cbr_encoding::digest_bytes(FORGED));
                *member(payload, "size") = cbr_encoding::Value::Int(FORGED.len() as i64);
            }
            "evidence.upload.append" => {
                *member(payload, "data_base64") =
                    cbr_encoding::Value::String(cbr_encoding::encode_base64(FORGED));
                appends += 1;
            }
            _ => {}
        }
    }
    assert_eq!(
        appends, 1,
        "the premise: the finding is appended in one piece"
    );
    let edited = looping::store(&data)
        .execute(
            "UPDATE subjects SET value = ?1 WHERE kind = 'cbr.loop' AND id = ?2",
            rusqlite::params![
                String::from_utf8(cbr_encoding::to_canonical(&record)).expect("utf-8"),
                id
            ],
        )
        .expect("updates the loop record");
    assert_eq!(edited, 1, "the loop record was not edited");
    let sent = bodies(&data).len();

    let _restarted = start(&fixture, &["failed".to_string()]);
    let settled = settle(&fixture, REQUEST);
    assert_eq!(state(&settled), "ready", "{settled:?}");
    let record = the_loop(&data);
    assert_eq!(end_reason(&record), "commit_unconfirmed", "{record:?}");
    assert!(!committed(&record), "an edited commit says it committed");
    assert!(
        artifacts(&data, "lfd.").is_empty(),
        "an edited commit prepared a finding"
    );
    assert_eq!(sealed_events(&data, "lfd."), 0);
    assert_eq!(
        bodies(&data).len(),
        sent,
        "a model was called after the restart"
    );
    assert!(
        loop_sections(&sealed_packet(&fixture, REQUEST)).is_empty(),
        "the packet carries a finding whose commit was refused"
    );
}

#[test]
fn a_finding_whose_id_an_upload_took_first_ends_the_loop_in_a_typed_conflict_and_carries_nothing() {
    // **The typed conflict, with no mutant.** A finding's id is its loop's,
    // hashed, and a loop's is its job's and item's, so a client can work it
    // out. It may not prepare under it (the owner's decision 15), but a store
    // written before the reservation can hold such an upload, planted here.
    // The commit is prepared at revision 0, so its prepare is refused at
    // step 7, the loop ends `commit_conflict`, and the packet carries
    // nothing: the other upload is never taken for the loop's finding.
    let fixture = looping::fixture(4);
    let script = looping::script(&[first_turn(), finishing_turn()]);
    let loop_id = looping::loop_id(REQUEST, looping::ITEM);
    let digest = cbr_encoding::digest_bytes(loop_id.as_bytes());
    let finding = format!("lfd.{}", digest.trim_start_matches("sha256:"));
    const TAKEN: &[u8] = br#"{"taken":"first, by another upload"}"#;
    looping::plant_as_an_upload(&fixture, start(&fixture, &script), &finding, TAKEN);
    let _provider = start(&fixture, &script);
    submit(&fixture, REQUEST, limit_for(12));
    let settled = settle(&fixture, REQUEST);
    assert_eq!(state(&settled), "ready", "{settled:?}");

    let data = fixture.data();
    let record = the_loop(&data);
    assert_eq!(
        record.get("id").and_then(cbr_encoding::Value::as_str),
        Some(loop_id.as_str()),
        "the premise: the loop's id is the one the upload worked out"
    );
    assert_eq!(
        bodies_showing(&data, 2).len(),
        1,
        "the premise: the loop reached the turn that finishes it"
    );
    assert_eq!(end_reason(&record), "commit_conflict", "{record:?}");
    assert!(!committed(&record), "a refused commit says it committed");
    let found = artifacts(&data, "lfd.");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        looping::digest_of(&found[0].1),
        cbr_encoding::digest_bytes(TAKEN),
        "the loop's commit changed the upload it collided with"
    );
    assert!(
        loop_sections(&sealed_packet(&fixture, REQUEST)).is_empty(),
        "the packet carries a finding whose commit was refused"
    );
}

#[test]
fn a_restart_whose_next_turn_fails_reports_no_finding_the_loop_never_derived() {
    // **J4's second clause.** The checkpoint is intact and holds a
    // supported finding; the loop was not done, and the turn after the
    // restart fails. Nothing may report the checkpoint's finding as the
    // loop's.
    let fixture = killed_at(AFTER_CHECKPOINT, &[first_turn(), finishing_turn()]);
    // Read off the disk: the provider is stopped, so nothing can be fetched.
    let data = fixture.data();
    assert!(
        artifacts(&data, "ckp.").iter().any(|(_, record)| {
            let bytes = std::fs::read(looping::object_path(&data, &looping::digest_of(record)))
                .unwrap_or_default();
            record.get("state").and_then(cbr_encoding::Value::as_str) == Some("sealed")
                && String::from_utf8_lossy(&bytes).contains(FIRST)
        }),
        "the premise: a sealed checkpoint holds the finding"
    );

    let _restarted = start(&fixture, &["failed".to_string()]);
    let settled = settle(&fixture, REQUEST);
    let record = the_loop(&data);
    assert!(
        !committed(&record),
        "a loop whose turn failed committed: {record:?}"
    );
    assert!(
        !end_reason(&record).is_empty(),
        "the loop has not ended: {record:?}"
    );
    assert!(artifacts(&data, "lfd.").is_empty(), "a finding was sealed");
    assert_eq!(sealed_events(&data, "lfd."), 0);
    assert_eq!(state(&settled), "ready", "{settled:?}");
    assert!(
        loop_sections(&sealed_packet(&fixture, REQUEST)).is_empty(),
        "the packet reports a finding the loop never finished deriving"
    );
}

#[test]
fn cancelling_mid_loop_leaves_a_checkpoint_asks_nothing_more_and_commits_nothing() {
    let limit = looping::bound("LOOP_MAX_TURNS");
    let fixture = looping::fixture(limit + 2);
    let turns: Vec<String> = (1..=limit + 2)
        .map(|k| {
            answer(
                &[(&format!("entry {k} is kept in arrival order"), &["r1"])],
                false,
            )
        })
        .collect();
    let _provider = start(&fixture, &looping::script(&turns));
    submit(&fixture, REQUEST, limit_for(limit + 5));
    let data = fixture.data();
    let started = std::time::Instant::now();
    while looping::turn_bodies(&data).len() < 2 {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(60),
            "the loop never reached its second turn"
        );
        looping::inspect(&fixture, None, REQUEST);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let cancelled = fixture.cbr(&["cancel", REQUEST]);
    assert!(
        cancelled.status.success(),
        "cancel: {}",
        String::from_utf8_lossy(&cancelled.stderr)
    );
    let asked = looping::turn_bodies(&data).len();
    for _ in 0..30 {
        looping::inspect(&fixture, None, REQUEST);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    assert_eq!(
        state(&looping::inspect(&fixture, None, REQUEST)),
        "cancelled"
    );
    assert!(
        looping::turn_bodies(&data).len() <= asked + 1,
        "the loop went on asking after it was cancelled"
    );
    assert!(
        !artifacts(&data, "ckp.").is_empty(),
        "a cancelled loop left no checkpoint"
    );
    let record = the_loop(&data);
    assert_eq!(end_reason(&record), "cancelled");
    assert!(!committed(&record), "a cancelled loop committed");
    assert!(
        artifacts(&data, "lfd.").is_empty(),
        "a cancelled loop sealed a finding"
    );
}

#[test]
fn a_deadline_that_passes_mid_loop_ends_it_asks_nothing_more_and_commits_nothing() {
    // The clock is the `clock.file` control, so the deadline passes between
    // two turns and not while one is being asked: turn 1 is committed, the
    // provider pauses, time moves past the deadline, and the next tick is
    // the one that must stop the loop. Turn 2 would have finished it.
    a_deadline_mid_loop("2030-01-01T02:00:00Z");
}

#[test]
fn a_deadline_reached_exactly_mid_loop_ends_it_too() {
    // **The deadline's own instant is past it**, as it is for the job's
    // deadline publication: a turn asked then would be asked of a request
    // already published.
    a_deadline_mid_loop("2030-01-01T01:00:00Z");
}

/// A loop whose request's deadline is 01:00, with the clock moved to `now`
/// once its first turn is committed.
fn a_deadline_mid_loop(now: &str) {
    let fixture = looping::fixture(4);
    let clock = fixture.directory.path().join("clock");
    looping::set_clock(&clock, "2030-01-01T00:00:00Z");
    let _provider = looping::start_with_members(
        &fixture,
        &looping::script(&[first_turn(), finishing_turn()]),
        &[AFTER_CHECKPOINT],
        &format!(r#""clock":{{"file":"{}"}}"#, clock.display()),
    );
    let mut arguments = looping::loop_arguments(&fixture, REQUEST, limit_for(12));
    arguments.extend(["--deadline".to_string(), "2030-01-01T01:00:00Z".to_string()]);
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let submitted = fixture.cbr(&arguments);
    assert!(
        submitted.status.success(),
        "submit: {}",
        String::from_utf8_lossy(&submitted.stderr)
    );
    wait_for(&fixture, REQUEST, AFTER_CHECKPOINT);
    looping::set_clock(&clock, now);
    looping::release(&fixture, AFTER_CHECKPOINT);

    let settled = settle(&fixture, REQUEST);
    assert_eq!(state(&settled), "ready", "{settled:?}");
    let data = fixture.data();
    assert_eq!(
        bodies_showing(&data, 1).len(),
        1,
        "the premise: turn 1 was asked"
    );
    assert!(
        bodies_showing(&data, 2).is_empty(),
        "a turn was asked after the deadline passed"
    );
    let record = the_loop(&data);
    assert_eq!(end_reason(&record), "deadline_passed", "{record:?}");
    assert!(
        !committed(&record),
        "a loop cut off by its deadline committed"
    );
    assert!(
        artifacts(&data, "lfd.").is_empty(),
        "a loop cut off by its deadline sealed a finding"
    );
    assert!(
        !artifacts(&data, "ckp.").is_empty(),
        "the loop's checkpoints are gone"
    );
    assert!(
        loop_sections(&sealed_packet(&fixture, REQUEST)).is_empty(),
        "the packet carries a finding the loop never finished: {settled:?}"
    );
}

#[test]
fn a_loop_whose_job_the_guard_refuses_at_its_deadline_ends_with_the_job() {
    // **The publication guard meets the loop** (`packet_invalid`, #47).
    // The deadline tick is the one tick that does both: the loop's step
    // ends the loop `deadline_passed` before asking anything, and the
    // deadline then publishes the request with what it has. When the guard
    // refuses that packet, nothing of the tick is committed, the loop's
    // ending included, and the job ends `packet_invalid` from what is
    // stored — where the loop is still running. Nothing will advance a
    // loop whose job has ended, so it ends with its job, as a cancelled
    // job's loop does, and commits nothing.
    //
    // No compile builds a packet the guard refuses, so the defect is
    // planted at rest: one of the job's sections, repeated, which the guard
    // refuses as an id named twice.
    let fixture = looping::fixture(4);
    let clock = fixture.directory.path().join("clock");
    looping::set_clock(&clock, "2030-01-01T00:00:00Z");
    let at_the_clock = format!(r#""clock":{{"file":"{}"}}"#, clock.display());
    let provider = looping::start_with_members(
        &fixture,
        &looping::script(&[first_turn(), finishing_turn()]),
        &[AFTER_CHECKPOINT],
        &at_the_clock,
    );
    let mut arguments = looping::loop_arguments(&fixture, REQUEST, limit_for(12));
    arguments.extend(["--deadline".to_string(), "2030-01-01T01:00:00Z".to_string()]);
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let submitted = fixture.cbr(&arguments);
    assert!(
        submitted.status.success(),
        "submit: {}",
        String::from_utf8_lossy(&submitted.stderr)
    );
    wait_for(&fixture, REQUEST, AFTER_CHECKPOINT);
    provider.stop();

    let data = fixture.data();
    assert_eq!(
        end_reason(&the_loop(&data)),
        "",
        "the premise: turn 1 committed and the loop still running"
    );
    looping::edit_while_stopped(&data, "context.job", REQUEST, |job| {
        let Value::Array(sections) = looping::member_at(job, &["sections"]) else {
            panic!("the job's sections are not a list")
        };
        assert!(
            !sections.is_empty(),
            "the premise: the job has a section to repeat"
        );
        let repeated = sections[0].clone();
        sections.push(repeated);
    });
    looping::set_clock(&clock, "2030-01-01T02:00:00Z");
    let _restarted = looping::start_with_members(
        &fixture,
        &looping::script(&[finishing_turn()]),
        &[],
        &at_the_clock,
    );

    let settled = settle(&fixture, REQUEST);
    assert_eq!(state(&settled), "refused", "{settled:?}");
    assert_eq!(
        settled.get("reason").and_then(Value::as_str),
        Some("packet_invalid"),
        "{settled:?}"
    );
    assert!(
        bodies_showing(&data, 2).is_empty(),
        "a turn was asked after the deadline passed"
    );
    let record = the_loop(&data);
    assert_eq!(
        end_reason(&record),
        "packet_invalid",
        "a loop whose job has ended is left running: {record:?}"
    );
    assert!(!committed(&record), "a loop of a refused job committed");
    assert!(
        artifacts(&data, "lfd.").is_empty(),
        "a loop of a refused job sealed a finding"
    );
    assert!(
        !artifacts(&data, "ckp.").is_empty(),
        "the loop's checkpoints are gone"
    );
}

/// Restart a provider killed at `barrier` with its deduplication history
/// gone: `dedupe.advance_on_start`, a conformance test control, makes it
/// forget every command it stored, so step 5 refuses each of the loop's
/// recorded commands with `dedupe_history_unavailable`.
fn restarted_without_history(fixture: &Fixture) -> Running {
    looping::start_with_members(
        fixture,
        &["failed".to_string()],
        &[],
        r#""dedupe":{"advance_on_start":1}"#,
    )
}

#[test]
fn a_commit_whose_deduplication_history_is_gone_is_confirmed_by_reading_the_finding_it_sealed() {
    // **The conformance arm** (m5b plan §6). The commit was applied before
    // the kill, and the restarted provider has forgotten it. The loop then
    // reads the finding it recorded: sealed, not purged, under the loop's
    // readable set, produced by CBR's own principal, with the recorded
    // digest and those bytes on disk. That is its commit, confirmed; it is
    // not rebuilt, and no model is asked again.
    let fixture = killed_at(AFTER_APPLY, &[first_turn(), finishing_turn()]);
    let data = fixture.data();
    let applied = artifacts(&data, "lfd.");
    assert_eq!(applied.len(), 1, "the premise: the commit was applied");
    let sent = bodies(&data).len();

    let _restarted = restarted_without_history(&fixture);
    let settled = settle(&fixture, REQUEST);
    assert_eq!(state(&settled), "ready", "{settled:?}");
    assert_eq!(end_reason(&the_loop(&data)), "loop_finished");
    assert_eq!(
        bodies(&data).len(),
        sent,
        "a model was called after the restart"
    );
    assert_eq!(
        artifacts(&data, "lfd."),
        applied,
        "the commit was rebuilt: the finding is not the one applied before the kill"
    );
    assert_finished_once(&fixture);
}

#[test]
fn a_commit_whose_history_is_gone_before_it_was_applied_ends_unconfirmed_and_is_never_rebuilt() {
    // Nothing of the commit was applied, and nothing can confirm it: the
    // loop ends `commit_unconfirmed` and carries nothing. It is not rebuilt
    // under a new generation, and no model is asked again.
    let fixture = killed_at(BEFORE_APPLY, &[first_turn(), finishing_turn()]);
    let data = fixture.data();
    assert!(
        artifacts(&data, "lfd.").is_empty(),
        "the premise: nothing of the commit was applied"
    );
    let sent = bodies(&data).len();

    let _restarted = restarted_without_history(&fixture);
    let settled = settle(&fixture, REQUEST);
    assert_eq!(state(&settled), "ready", "{settled:?}");
    let record = the_loop(&data);
    assert_eq!(end_reason(&record), "commit_unconfirmed", "{record:?}");
    assert!(
        !committed(&record),
        "an unconfirmed commit says it committed"
    );
    assert!(
        artifacts(&data, "lfd.").is_empty(),
        "the commit was rebuilt"
    );
    assert_eq!(sealed_events(&data, "lfd."), 0);
    assert_eq!(
        bodies(&data).len(),
        sent,
        "a model was called after the restart"
    );
    assert!(
        loop_sections(&sealed_packet(&fixture, REQUEST)).is_empty(),
        "the packet carries a finding whose commit could not be confirmed"
    );
}

/// An edit made at rest to a stored record.
type Edit = fn(&mut cbr_encoding::Value);

#[test]
fn with_the_history_gone_a_finding_that_is_not_the_recorded_one_confirms_nothing() {
    // Each edit, made at rest to the finding the commit sealed, leaves it
    // something the loop did not record: then the loop cannot confirm its
    // commit by reading it, ends `commit_unconfirmed` and carries nothing.
    let edits: [(&str, Edit); 4] = [
        ("not sealed", |record| {
            *looping::member_at(record, &["state"]) = cbr_encoding::Value::String("staged".into());
        }),
        ("with no readable set", |record| {
            *looping::member_at(record, &["readable_under"]) = cbr_encoding::Value::Null;
        }),
        ("another principal's", |record| {
            *looping::member_at(record, &["descriptor", "producer", "principal"]) =
                cbr_encoding::Value::String("owner".into());
        }),
        ("of other bytes", |record| {
            *looping::member_at(record, &["descriptor", "digest"]) =
                cbr_encoding::Value::String(cbr_encoding::digest_bytes(b"other bytes"));
        }),
    ];
    for (what, edit) in edits {
        let fixture = killed_at(AFTER_APPLY, &[first_turn(), finishing_turn()]);
        let data = fixture.data();
        let applied = artifacts(&data, "lfd.");
        assert_eq!(applied.len(), 1, "the premise: the commit was applied");
        // A second sealed record naming the same bytes keeps them on disk
        // through the restart's collection, so that only the finding's own
        // record can say it is not the one recorded.
        let copied = looping::store(&data)
            .execute(
                "INSERT INTO subjects (kind, id, revision, value, applied_count) \
                 SELECT kind, 'copy-of-the-finding', revision, value, applied_count \
                 FROM subjects WHERE kind = 'evidence.artifact' AND id = ?1",
                rusqlite::params![&applied[0].0],
            )
            .expect("copies the finding's record");
        assert_eq!(copied, 1);
        looping::edit_while_stopped(&data, "evidence.artifact", &applied[0].0, edit);

        let _restarted = restarted_without_history(&fixture);
        let settled = settle(&fixture, REQUEST);
        assert_eq!(state(&settled), "ready", "{what}: {settled:?}");
        assert!(
            looping::object_exists(&data, &looping::digest_of(&applied[0].1)),
            "{what}: the premise: the recorded bytes are still on disk"
        );
        let record = the_loop(&data);
        assert_eq!(
            end_reason(&record),
            "commit_unconfirmed",
            "a finding {what} confirmed the commit: {record:?}"
        );
        assert!(!committed(&record), "{what}: it says it committed");
        assert!(
            loop_sections(&sealed_packet(&fixture, REQUEST)).is_empty(),
            "{what}: the packet carries a finding whose commit could not be confirmed"
        );
    }
}
