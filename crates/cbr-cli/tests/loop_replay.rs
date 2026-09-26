//! **A loop rebuilt offline reproduces its finding** — m5b's gate
//! ([m5 READINESS §4 and §9]).
//!
//! A rebuild launches with the transport that panics if it is reached and
//! answers every turn from its sealed record. Each turn's question covers
//! what it was shown, the checkpoint before it among it, so a turn is
//! answered only from the record of the same question; each rebuilt
//! checkpoint must be the one the live run sealed, under the live loop's
//! id, since each loop names its own checkpoints; and the rebuild commits
//! nothing and spends nothing.
//!
//! The comparison is between two stores, as `derivation_replay`'s is: a
//! question's digest names no request, so a request rebuilt in the store
//! where a different request asked live is compared with the same request
//! asked live in a store of its own.
//!
//! A rebuild **stops at the first turn it cannot answer** — nothing
//! retained, two records that disagree, or a record it cannot read —
//! because every later turn's question includes that turn's answer; a record with no readable set, a
//! client's upload, answers no turn. And it **stops at the first state no
//! checkpoint it may stand on holds** — purged, or never sealed — and seals
//! none of its own.
//!
//! **A turn's question is what it was shown**, the working part of the
//! checkpoint before it, and not what the runtime only counted: the same
//! loop asks the same questions in two stores whose clocks differ.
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

/// The working state of every checkpoint a store holds, sorted: what a loop
/// reached, whatever loop's ids its checkpoints are sealed under.
fn states(fixture: &Fixture) -> Vec<String> {
    let data = fixture.data();
    let mut states: Vec<String> = artifacts(&data, "ckp.")
        .into_iter()
        .map(|(_, record)| {
            let sealed = looping::sealed_on_disk(&data, &record);
            let working = sealed.get("working").expect("a working part");
            String::from_utf8(cbr_encoding::to_canonical(working)).expect("utf-8")
        })
        .collect();
    states.sort();
    states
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
    let reached = states(&replayed);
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
    let owner = |request: &str| {
        let record = loop_of(&data, request);
        let member = |path: &[&str]| {
            path.iter()
                .try_fold(&record, |value, name| value.get(name))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        (member(&["id"]), member(&["checkpoint", "loop"]))
    };
    let (warm, probe) = (owner("warm"), owner("probe"));
    assert_eq!(warm.0, warm.1, "a live loop stands on another's checkpoint");
    assert_eq!(
        probe.1, warm.0,
        "the rebuild does not stand on the live loop's checkpoint"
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
    // Each loop names its own checkpoints, so `probe`'s here are not
    // `warm`'s by id; they hold the same states.
    assert_eq!(
        states(&direct),
        reached,
        "the same question reached different states in another store"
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

#[test]
fn a_rebuild_stops_at_the_first_turn_whose_record_it_cannot_read() {
    // **A record this build cannot read is a failure with a name**, not an
    // answer read as far as it goes. Turn 2's record is edited at rest to
    // answer with a finding one byte over `FINDING_BYTES`, every digest made
    // to agree: it still states turn 2's question, and answers it with more
    // than a turn may. The rebuild stops there, as it stops where nothing is
    // retained.
    let replayed = warmed(&three_turns());
    let data = replayed.data();
    let (second, _) = turn_records_on_disk(&data)
        .into_iter()
        .find(|(id, _)| turn_of(&data, id) == Some(2))
        .expect("turn 2's record");
    let (_, record) = artifacts(&data, &second)
        .into_iter()
        .next()
        .expect("its row");
    let mut over = looping::sealed_on_disk(&data, &record);
    let Value::Array(findings) = looping::member_at(&mut over, &["answer", "turn", "findings"])
    else {
        panic!("turn 2 answered findings")
    };
    *looping::member_at(&mut findings[0], &["statement"]) =
        Value::String("x".repeat(looping::bound("FINDING_BYTES") + 1));
    let bytes = cbr_encoding::to_canonical(&over);
    let digest = looping::publish_while_stopped(&data, &bytes);
    looping::edit_while_stopped(&data, "evidence.artifact", &second, |record| {
        *looping::member_at(record, &["descriptor", "digest"]) = Value::String(digest.clone());
        *looping::member_at(record, &["descriptor", "size"]) = Value::Int(bytes.len() as i64);
    });
    let (sealed, found) = (checkpoints(&replayed), artifacts(&data, "lfd.").len());

    let _rebuilding = replayed.start_replaying();
    submit(&replayed, "probe", limit_for(12));
    settle(&replayed, "probe");
    assert_eq!(
        end_reason(&loop_of(&data, "probe")),
        "model_record_unreadable",
        "a rebuild read past a turn record it cannot read"
    );
    assert!(loop_sections(&sealed_packet(&replayed, "probe")).is_empty());
    assert_eq!(
        checkpoints(&replayed),
        sealed,
        "a rebuild sealed a checkpoint"
    );
    assert_eq!(artifacts(&data, "lfd.").len(), found, "a rebuild committed");
}

/// The loop run live in a store of its own whose clock reads `instant`, and
/// every turn's question digest, by turn.
fn questions_asked_at(instant: &str) -> (Fixture, Vec<(usize, String)>) {
    let fixture = looping::fixture(4);
    let clock = fixture.directory.path().join("clock");
    looping::set_clock(&clock, instant);
    let running = looping::start_with_members(
        &fixture,
        &looping::script(&three_turns()),
        &[],
        &format!(r#""clock":{{"file":"{}"}}"#, clock.display()),
    );
    let mut arguments = looping::loop_arguments(&fixture, "probe", limit_for(12));
    let deadline = format!("{}T23:00:00Z", &instant[..10]);
    arguments.extend(["--deadline".to_string(), deadline]);
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let submitted = fixture.cbr(&arguments);
    assert!(
        submitted.status.success(),
        "submit: {}",
        String::from_utf8_lossy(&submitted.stderr)
    );
    settle(&fixture, "probe");
    running.stop();
    let data = fixture.data();
    let mut asked: Vec<(usize, String)> = turn_records_on_disk(&data)
        .into_iter()
        .map(|(id, _)| {
            let (_, record) = artifacts(&data, &id).into_iter().next().expect("its row");
            let sealed = looping::sealed_on_disk(&data, &record);
            let digest = sealed
                .get("question")
                .and_then(|question| question.get("digest"))
                .and_then(Value::as_str)
                .expect("a question digest")
                .to_string();
            (turn_of(&data, &id).expect("its turn"), digest)
        })
        .collect();
    asked.sort();
    (fixture, asked)
}

#[test]
fn a_turns_question_is_what_it_was_shown_and_not_when_its_checkpoint_was_sealed() {
    // **A turn's question covers the working state it was shown, and nothing
    // the runtime only counted.** The same loop, run in two stores whose
    // clocks differ by a day, seals checkpoints whose accounting differs —
    // the instant, above all — and asks every turn the same question in
    // both. A harness that compares records across stores, as m5h's must,
    // depends on it.
    let (first, day_one) = questions_asked_at("2030-01-01T00:00:00Z");
    let (second, day_two) = questions_asked_at("2030-01-02T00:00:00Z");
    let made_at = |fixture: &Fixture| {
        let (_, checkpoint) = looping::first_checkpoint(&fixture.data());
        checkpoint
            .get("accounting")
            .and_then(|accounting| accounting.get("made_at"))
            .and_then(Value::as_str)
            .expect("an instant")
            .to_string()
    };
    assert_ne!(
        made_at(&first),
        made_at(&second),
        "the premise: the two stores' checkpoints were sealed at different instants"
    );
    assert_eq!(
        day_one.iter().map(|(turn, _)| *turn).collect::<Vec<_>>(),
        [1, 2, 3],
        "the premise: three turns asked"
    );
    assert_eq!(
        day_one, day_two,
        "the same turn shown the same state was a different question in another store"
    );
}
