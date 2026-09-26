//! **A loop rebuilt offline reproduces its finding** — m5b's gate
//! ([m5 READINESS §4 and §9]).
//!
//! A rebuild launches with the transport that panics if it is reached and
//! answers every turn from its sealed record. Each turn's question covers
//! what it was shown, the checkpoint before it among it, so a turn is
//! answered only from the record of the same question; each rebuilt
//! checkpoint must be the one the live run sealed; and the rebuild commits
//! nothing and spends nothing.
//!
//! The comparison is between two stores, as `derivation_replay`'s is: a
//! question's digest names no request, so a request rebuilt in the store
//! where a different request asked live is compared with the same request
//! asked live in a store of its own.
//!
//! A rebuild **stops at the first turn it cannot answer** — nothing
//! retained, or two records that disagree — because every later turn's
//! question includes that turn's answer; a record with no readable set, a
//! client's upload, answers no turn. And it **stops at the first state no
//! checkpoint it may stand on holds** — purged, or never sealed — and seals
//! none of its own.
//!
//! **No model is called.** The live runs are the `model.fake` control; the
//! rebuild's transport panics if reached.
//!
//! [m5 READINESS §4 and §9]: ../../../docs/work/m5/READINESS.md

use cbr_encoding::Value;

mod looping;
mod serving;

use looping::{
    FIRST, SECOND, answer, answer_with, artifacts, bodies, charges, end_reason, limit_for, loop_of,
    loop_sections, purge_while_stopped, sealed_packet, settle, start, submit, turn_of,
    turn_records_on_disk,
};
use serving::Fixture;

/// A loop of three turns that finishes on the third.
fn three_turns() -> Vec<String> {
    vec![
        answer(&[(FIRST, &["r1"])], false),
        answer_with(
            &[(FIRST, &["r1"])],
            &["the ledger is append-only"],
            &[],
            false,
        ),
        answer(&[(FIRST, &["r1"]), (SECOND, &["r3"])], true),
    ]
}

/// A store where `warm` ran the loop live.
fn warmed(turns: &[String]) -> Fixture {
    let fixture = looping::fixture(4);
    let live = start(&fixture, &looping::script(turns));
    submit(&fixture, "warm", limit_for(12));
    settle(&fixture, "warm");
    live.stop();
    fixture
}

/// Every checkpoint id a store holds.
fn checkpoints(fixture: &Fixture) -> Vec<String> {
    artifacts(&fixture.data(), "ckp.")
        .into_iter()
        .map(|(id, _)| id)
        .collect()
}

/// The loop's sections of `request`'s packet, each as canonical bytes.
fn sections(fixture: &Fixture, request: &str) -> Vec<String> {
    loop_sections(&sealed_packet(fixture, request))
        .iter()
        .map(|section| String::from_utf8(cbr_encoding::to_canonical(section)).expect("utf-8"))
        .collect()
}

#[test]
fn a_loop_rebuilt_offline_reproduces_its_finding() {
    let replayed = warmed(&three_turns());
    let data = replayed.data();
    let (sent, charged, sealed, found) = (
        bodies(&data).len(),
        charges(&data).len(),
        checkpoints(&replayed),
        artifacts(&data, "lfd.").len(),
    );
    assert!(
        sealed.len() >= 3,
        "the premise: a checkpoint a turn: {sealed:?}"
    );

    let rebuilding = replayed.start_replaying();
    submit(&replayed, "probe", limit_for(12));
    settle(&replayed, "probe");
    let rebuilt = sections(&replayed, "probe");
    assert_eq!(bodies(&data).len(), sent, "a rebuild reached a transport");
    assert_eq!(charges(&data).len(), charged, "a rebuild was charged");
    assert_eq!(
        checkpoints(&replayed),
        sealed,
        "a rebuilt checkpoint is not the one the live run sealed"
    );
    assert_eq!(
        artifacts(&data, "lfd.").len(),
        found,
        "a rebuild committed a finding"
    );
    rebuilding.stop();

    let direct = looping::fixture(4);
    let live = start(&direct, &looping::script(&three_turns()));
    submit(&direct, "probe", limit_for(12));
    settle(&direct, "probe");
    let asked = sections(&direct, "probe");
    live.stop();

    assert!(
        !asked.is_empty(),
        "the premise: the live loop published its finding"
    );
    assert_eq!(
        rebuilt, asked,
        "the rebuilt finding is not the one the loop derived"
    );
    assert_eq!(
        checkpoints(&direct),
        sealed,
        "the same loop sealed different checkpoints in another store"
    );
}

#[test]
fn a_rebuild_stops_at_the_first_turn_nothing_retained_and_commits_nothing() {
    let replayed = warmed(&three_turns());
    let data = replayed.data();
    let second = turn_records_on_disk(&data)
        .into_iter()
        .find(|(id, _)| turn_of(&data, id) == Some(2))
        .expect("turn 2's record");
    purge_while_stopped(&data, &second.0);
    let found = artifacts(&data, "lfd.").len();

    let _rebuilding = replayed.start_replaying();
    submit(&replayed, "probe", limit_for(12));
    settle(&replayed, "probe");
    assert_eq!(
        end_reason(&loop_of(&data, "probe")),
        "model_answer_not_retained",
        "a rebuild went past a turn nothing retained"
    );
    assert!(
        loop_sections(&sealed_packet(&replayed, "probe")).is_empty(),
        "a rebuild that stopped published a finding"
    );
    assert_eq!(artifacts(&data, "lfd.").len(), found, "a rebuild committed");
}

#[test]
fn a_rebuild_stops_at_a_turn_two_records_answer_differently() {
    // **The ambiguity rule, per turn.** A second live run answered turn 1
    // otherwise, so turn 1 has two records that disagree, and every later
    // turn's question depends on which one is taken.
    let replayed = warmed(&three_turns());
    let mut otherwise = three_turns();
    otherwise[0] = answer(&[("the ledger reorders nothing", &["r1"])], false);
    let again = start(&replayed, &looping::script(&otherwise));
    submit(&replayed, "warm-again", limit_for(12));
    settle(&replayed, "warm-again");
    again.stop();
    let data = replayed.data();
    let firsts = turn_records_on_disk(&data)
        .into_iter()
        .filter(|(id, _)| turn_of(&data, id) == Some(1))
        .count();
    assert_eq!(firsts, 2, "the premise: two records answer turn 1");
    let found = artifacts(&data, "lfd.").len();

    let _rebuilding = replayed.start_replaying();
    submit(&replayed, "probe", limit_for(12));
    settle(&replayed, "probe");
    assert_eq!(
        end_reason(&loop_of(&data, "probe")),
        "model_answer_ambiguous",
        "a rebuild chose between two records"
    );
    assert!(loop_sections(&sealed_packet(&replayed, "probe")).is_empty());
    assert_eq!(artifacts(&data, "lfd.").len(), found, "a rebuild committed");
}

// ---- what a rebuild may stand on ------------------------------------------------

/// The checkpoint a loop's record points at: its last.
fn last_checkpoint(record: &Value) -> String {
    record
        .get("checkpoint")
        .and_then(|checkpoint| checkpoint.get("id"))
        .and_then(Value::as_str)
        .expect("the loop stands on a checkpoint")
        .to_string()
}

#[test]
fn a_turn_record_uploaded_by_hand_answers_no_rebuilt_turn() {
    // **A turn is rebuilt only from a record sealed with its readable set.**
    // Every turn record a loop seals carries one, so a record without it is
    // a client's upload, or a defect's, and answers no turn. Here the owner
    // uploads turn 1's own record with another finding in it, and so with
    // turn 1's question: a record's question digest is what it states, not
    // what its members hash to. Taken as an answer, it would at least make
    // turn 1 ambiguous.
    const PLANTED: &str = "PLANTED-FINDING the ledger reorders every entry";
    let replayed = warmed(&three_turns());
    let data = replayed.data();
    let (first, _) = turn_records_on_disk(&data)
        .into_iter()
        .find(|(id, _)| turn_of(&data, id) == Some(1))
        .expect("turn 1's record");
    let (_, record) = artifacts(&data, &first)
        .into_iter()
        .next()
        .expect("its row");
    let mut forged = looping::sealed_on_disk(&data, &record);
    let Value::Array(findings) = looping::member_at(&mut forged, &["answer", "turn", "findings"])
    else {
        panic!("turn 1 answered findings")
    };
    *looping::member_at(&mut findings[0], &["statement"]) = Value::String(PLANTED.into());
    let forged = cbr_encoding::to_canonical(&forged);
    let found = artifacts(&data, "lfd.").len();

    let _rebuilding = replayed.start_replaying();
    looping::upload_as_owner(&replayed, "der.by-hand", &forged)
        .expect("the premise: the owner may upload it");
    submit(&replayed, "probe", limit_for(12));
    settle(&replayed, "probe");
    let record = loop_of(&data, "probe");
    assert_eq!(
        end_reason(&record),
        "loop_finished",
        "a record sealed with no readable set took part in the rebuild"
    );
    let carried = looping::loop_text(&sealed_packet(&replayed, "probe"));
    assert!(
        carried.contains(FIRST) && carried.contains(SECOND),
        "the rebuild did not reproduce the loop's finding: {carried:?}"
    );
    assert!(
        !carried.contains(PLANTED),
        "a rebuild published a finding a client uploaded"
    );
    assert_eq!(artifacts(&data, "lfd.").len(), found, "a rebuild committed");
}

#[test]
fn a_rebuild_whose_last_checkpoint_was_purged_ends_diverged_and_publishes_nothing() {
    // **A rebuilt checkpoint must be one the store still holds**, and a
    // purged one is not: a purge destroys evidence, and a rebuild that stood
    // on one would publish what somebody ordered destroyed. Every turn record
    // is retained, so the rebuild reaches the last turn and finds its state
    // purged there.
    let replayed = warmed(&three_turns());
    let data = replayed.data();
    purge_while_stopped(&data, &last_checkpoint(&loop_of(&data, "warm")));
    let (sealed, found) = (checkpoints(&replayed), artifacts(&data, "lfd.").len());

    let _rebuilding = replayed.start_replaying();
    submit(&replayed, "probe", limit_for(12));
    settle(&replayed, "probe");
    assert_eq!(
        end_reason(&loop_of(&data, "probe")),
        "loop_checkpoint_diverged",
        "a rebuild stood on a purged checkpoint"
    );
    assert!(
        loop_sections(&sealed_packet(&replayed, "probe")).is_empty(),
        "a rebuild published from a purged checkpoint"
    );
    assert_eq!(
        checkpoints(&replayed),
        sealed,
        "a rebuild sealed a checkpoint"
    );
    assert_eq!(artifacts(&data, "lfd.").len(), found, "a rebuild committed");
}

#[test]
fn a_rebuild_that_reaches_a_state_no_checkpoint_holds_ends_diverged_and_seals_nothing() {
    // **Each rebuilt checkpoint is compared with the one the live run
    // sealed**, and a rebuild seals none of its own: a state the live run
    // never sealed is a divergence, not a checkpoint to add. The store is
    // edited at rest so that nothing holds the live run's last state, which
    // is what a rebuild reaches when anything but the answers moved between
    // the run and the rebuild. Only this comparison can see it at the last
    // turn: a turn's question names the state before it, never the one
    // after.
    let replayed = warmed(&three_turns());
    let data = replayed.data();
    looping::delete_while_stopped(&data, &last_checkpoint(&loop_of(&data, "warm")));
    let (sealed, found) = (checkpoints(&replayed), artifacts(&data, "lfd.").len());

    let _rebuilding = replayed.start_replaying();
    submit(&replayed, "probe", limit_for(12));
    settle(&replayed, "probe");
    assert_eq!(
        end_reason(&loop_of(&data, "probe")),
        "loop_checkpoint_diverged",
        "a rebuild went past a state the live run never sealed"
    );
    assert!(loop_sections(&sealed_packet(&replayed, "probe")).is_empty());
    assert_eq!(
        checkpoints(&replayed),
        sealed,
        "a rebuild sealed a checkpoint"
    );
    assert_eq!(artifacts(&data, "lfd.").len(), found, "a rebuild committed");
}
