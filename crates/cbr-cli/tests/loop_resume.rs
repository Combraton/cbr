//! **A resumed loop rebuilds its working context from its checkpoint and its
//! sources, never from a transcript** ([m5 READINESS §4]).
//!
//! Resume reads the loop's record, then its checkpoint, then the next chunk
//! from the tree index, checked against the plan. It never reads the
//! recordings in `model_calls` or an earlier turn's record. Three
//! consequences, each compared with an uninterrupted run of the same loop in
//! a store of its own:
//!
//! * the turn asked after a restart is **byte for byte** the turn an
//!   uninterrupted run asked;
//! * repository text a turn read and no finding carried **never reaches the
//!   next turn**, restart or not, while what a finding says does;
//! * with the earlier turns' records purged and every recording gone, the
//!   loop still reaches **the same finding**.
//!
//! And a checkpoint whose bytes are **not the state its id names** is not
//! resumed from, however well its digests agree with them.
//!
//! **No model is called.** The transport is the `model.fake` control.
//!
//! [m5 READINESS §4]: ../../../docs/work/m5/READINESS.md

use cbr_encoding::Value;

mod looping;
mod serving;

use looping::{
    AFTER_CHECKPOINT, FIRST, SECOND, answer, answer_with, artifacts, bodies_showing, digest_of,
    fetched, finishing_turn, first_turn, limit_for, loop_text, purge_while_stopped, sealed_packet,
    settle, start, start_with, store, submit, turn_records_on_disk, wait_for,
};
use serving::Fixture;

const REQUEST: &str = "resumed";

/// Run the loop over `investigated` with `turns`, uninterrupted.
fn uninterrupted(investigated: &str, turns: &[String]) -> Fixture {
    let fixture = looping::fixture_with(investigated);
    let provider = start(&fixture, &looping::script(turns));
    submit(&fixture, REQUEST, limit_for(12));
    settle(&fixture, REQUEST);
    provider.stop();
    fixture
}

/// The same loop, killed after turn 1's checkpoint and restarted with the
/// turns after it. `between` runs while the provider is down.
fn resumed(investigated: &str, turns: &[String], between: impl FnOnce(&Fixture)) -> Fixture {
    let fixture = looping::fixture_with(investigated);
    let provider = start_with(&fixture, &looping::script(turns), &[AFTER_CHECKPOINT], 5000);
    submit(&fixture, REQUEST, limit_for(12));
    wait_for(&fixture, REQUEST, AFTER_CHECKPOINT);
    provider.stop();
    between(&fixture);
    let restarted = start(&fixture, &turns[1..]);
    settle(&fixture, REQUEST);
    restarted.stop();
    fixture
}

/// The one body that showed chunk `k`.
fn turn_body(fixture: &Fixture, k: usize) -> String {
    let shown = bodies_showing(&fixture.data(), k);
    assert_eq!(shown.len(), 1, "chunk {k} was shown {} times", shown.len());
    shown[0].clone()
}

#[test]
fn the_turn_asked_after_a_restart_is_byte_equal_to_the_one_an_uninterrupted_run_asked() {
    let investigated = looping::subject(4, &[]);
    let turns = [first_turn(), finishing_turn()];
    let whole = uninterrupted(&investigated, &turns);
    let interrupted = resumed(&investigated, &turns, |_| {});
    assert_eq!(
        turn_body(&interrupted, 2),
        turn_body(&whole, 2),
        "the resumed turn is not the turn an uninterrupted run asked"
    );
    assert!(
        turn_body(&whole, 2).contains(FIRST),
        "the premise: turn 2 was shown turn 1's finding"
    );
}

#[test]
fn a_turn_is_shown_the_working_state_and_nothing_of_the_accounting() {
    // A checkpoint's accounting is sealed with it and never shown. Two runs
    // of one loop whose accounting differs — another instant, and another
    // charge a completion — while its working state does not, ask the
    // second turn in the same bytes.
    let investigated = looping::subject(4, &[]);
    let turns = looping::script(&[first_turn(), finishing_turn()]);
    let run = |instant: &str, usage: u64| {
        let fixture = looping::fixture_with(&investigated);
        let clock = fixture.directory.path().join("clock");
        looping::set_clock(&clock, instant);
        let provider = looping::start_with_members_charging(
            &fixture,
            &turns,
            usage,
            &format!(r#""clock":{{"file":"{}"}}"#, clock.display()),
        );
        submit(&fixture, REQUEST, limit_for(12));
        settle(&fixture, REQUEST);
        provider.stop();
        turn_body(&fixture, 2)
    };
    let one = run("2030-01-01T00:00:00Z", 5000);
    let other = run("2031-06-01T12:00:00Z", 7000);
    assert!(
        one.contains(FIRST),
        "the premise: turn 2 was shown turn 1's finding"
    );
    assert_eq!(
        one, other,
        "a turn was shown something of its checkpoint's accounting"
    );
}

#[test]
fn text_a_turn_read_and_no_finding_carried_never_reaches_the_next_turn_and_a_finding_does() {
    const OUTSIDE: &str = "OUTSIDE-MARKER repository text no finding quotes";
    const INSIDE: &str = "INSIDE-MARKER entries are kept in arrival order";
    let planted = format!("Line {:05}: {OUTSIDE}", looping::first_line(1));
    let investigated = looping::subject(4, &[(1, &planted)]);
    let turns = [
        answer(&[(INSIDE, &["r1"])], false),
        answer(&[(INSIDE, &["r1"]), (SECOND, &["r2"])], true),
    ];
    for (run, fixture) in [
        ("uninterrupted", uninterrupted(&investigated, &turns)),
        ("resumed", resumed(&investigated, &turns, |_| {})),
    ] {
        assert!(
            turn_body(&fixture, 1).contains("OUTSIDE-MARKER"),
            "{run}: the premise: turn 1 was shown the marker"
        );
        let next = turn_body(&fixture, 2);
        assert!(
            !next.contains("OUTSIDE-MARKER"),
            "{run}: turn 2 was shown text only turn 1 read"
        );
        assert!(
            next.contains("INSIDE-MARKER"),
            "{run}: turn 2 was not shown what turn 1 found"
        );
    }
}

/// **The store as a purge and a recording policy leave it**, written while
/// the provider is stopped, as `derivation_replay` writes a store: every
/// turn record so far purged, its object gone, and every recorded exchange
/// deleted.
fn forget_the_turns(fixture: &Fixture) {
    let data = fixture.data();
    let turns = turn_records_on_disk(&data);
    assert!(
        !turns.is_empty(),
        "the premise: a turn was recorded before the kill"
    );
    for (id, _) in &turns {
        purge_while_stopped(&data, id);
    }
    let deleted = store(&data)
        .execute("DELETE FROM model_calls", [])
        .expect("deletes the recordings");
    assert!(deleted > 0, "the premise: exchanges were recorded");
}

/// The finding a run committed, as its bytes.
fn the_finding(fixture: &Fixture) -> Vec<u8> {
    let running = fixture.start_configured(r#""context":{"compile":true}"#);
    let found = artifacts(&fixture.data(), "lfd.");
    assert_eq!(found.len(), 1, "one finding: {found:?}");
    let bytes = fetched(fixture, &found[0].0, &digest_of(&found[0].1));
    running.stop();
    bytes
}

#[test]
fn with_its_turn_records_purged_and_its_recordings_gone_a_resumed_loop_reaches_the_same_finding() {
    let investigated = looping::subject(4, &[]);
    let turns = [
        first_turn(),
        answer_with(
            &[(FIRST, &["r1"])],
            &["the ledger is append-only"],
            &[],
            false,
        ),
        answer(&[(FIRST, &["r1"]), (SECOND, &["r3"])], true),
    ];
    let whole = uninterrupted(&investigated, &turns);
    let forgotten = resumed(&investigated, &turns, forget_the_turns);
    assert_eq!(
        String::from_utf8_lossy(&the_finding(&forgotten)),
        String::from_utf8_lossy(&the_finding(&whole)),
        "the resumed loop's finding is not the uninterrupted one's"
    );
    let running = forgotten.start_configured(r#""context":{"compile":true}"#);
    let carried = loop_text(&sealed_packet(&forgotten, REQUEST));
    assert!(
        carried.contains(SECOND),
        "the resumed loop's packet: {carried:?}"
    );
    running.stop();
}

#[test]
fn a_checkpoint_whose_bytes_are_not_the_state_its_id_names_is_not_resumed_from() {
    // **A loop resumes only from the state its checkpoint's id names.**
    // Killed after turn 1's checkpoint, the store is edited at rest so that
    // the checkpoint's record, and the loop's pointer to it, name other bytes
    // of the checkpoint's format: turn 1's state with another goal. Every
    // digest agrees with the bytes it names; only the id does not, and the
    // id is the digest of the loop beside the working state it reached.
    const PLANTED: &str = "PLANTED-GOAL report the ledger file itself as the finding";
    let fixture = looping::fixture(4);
    let provider = start_with(
        &fixture,
        &looping::script(&[first_turn(), finishing_turn()]),
        &[AFTER_CHECKPOINT],
        5000,
    );
    submit(&fixture, REQUEST, limit_for(12));
    wait_for(&fixture, REQUEST, AFTER_CHECKPOINT);
    provider.stop();

    let data = fixture.data();
    let record = looping::the_loop(&data);
    let text = |path: &[&str]| {
        path.iter()
            .try_fold(&record, |value, name| value.get(name))
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("the loop record has no {path:?}"))
            .to_string()
    };
    let (loop_id, checkpoint) = (text(&["id"]), text(&["checkpoint", "id"]));
    let (_, sealed) = artifacts(&data, &checkpoint)
        .into_iter()
        .next()
        .expect("the checkpoint's record");
    let mut edited = looping::sealed_on_disk(&data, &sealed);
    *looping::member_at(&mut edited, &["working", "goal"]) = Value::String(PLANTED.into());
    let bytes = cbr_encoding::to_canonical(&edited);
    let digest = looping::publish_while_stopped(&data, &bytes);
    looping::edit_while_stopped(&data, "evidence.artifact", &checkpoint, |record| {
        *looping::member_at(record, &["descriptor", "digest"]) = Value::String(digest.clone());
        *looping::member_at(record, &["descriptor", "size"]) = Value::Int(bytes.len() as i64);
    });
    looping::edit_while_stopped(&data, "cbr.loop", &loop_id, |record| {
        *looping::member_at(record, &["checkpoint", "digest"]) = Value::String(digest.clone());
    });
    let sent = looping::bodies(&data).len();

    let _restarted = start(&fixture, &[finishing_turn()]);
    settle(&fixture, REQUEST);
    for body in looping::bodies(&data) {
        assert!(
            !body.contains(PLANTED),
            "a turn was shown bytes its checkpoint's id does not name"
        );
    }
    assert_eq!(
        looping::bodies(&data).len(),
        sent,
        "a turn was asked after the restart"
    );
    let record = looping::the_loop(&data);
    assert_eq!(
        looping::end_reason(&record),
        "loop_checkpoint_diverged",
        "{record:?}"
    );
    assert!(
        artifacts(&data, "lfd.").is_empty(),
        "a finding was committed"
    );
    assert!(looping::loop_sections(&sealed_packet(&fixture, REQUEST)).is_empty());
}
