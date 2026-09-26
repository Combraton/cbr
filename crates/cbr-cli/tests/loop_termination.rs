//! **A loop ends by code, never by the model's say-so**, and every bound it
//! has is reached by a fixture here ([m5 READINESS §4 and §8]).
//!
//! Each test launches a provider whose `model.fake` answers the loop's
//! turns, submits a loop request through `cbr`, lets it settle, and reads
//! what it left: how many turns were asked, why the loop ended, and whether
//! anything was committed. The assertions are on what went out and what was
//! sealed, never on a count someone typed: every bound is read from where
//! the provider declares it.
//!
//! The finish condition is `done` **and** at least one finding that offered
//! support. The loop ends, committing nothing, on the first of: the plan
//! read to its end, the turn limit, the investigation limit, a stall, the
//! job's ceiling, an answer that fails after repair, the deadline or a
//! cancellation.
//!
//! **No model is called.** The transport is the `model.fake` control.
//!
//! [m5 READINESS §4 and §8]: ../../../docs/work/m5/READINESS.md

use cbr_encoding::Value;

mod looping;
mod serving;

use looping::{
    FIRST, answer, answer_with, artifacts, bound, end_reason, everything_sealed, fixture,
    limit_for, loop_sections, loop_text, sealed_packet, settle, start, start_with, state, submit,
    the_loop, turn_bodies, turn_records, turns_taken,
};

/// Turns that each say something new and never say they are done, so
/// neither a stall nor the finish condition ends the loop.
fn never_done(turns: usize) -> Vec<String> {
    looping::script(
        &(1..=turns)
            .map(|k| {
                answer(
                    &[(&format!("entry {k} is kept in arrival order"), &["r1"])],
                    false,
                )
            })
            .collect::<Vec<_>>(),
    )
}

/// What every loop that ended without finishing leaves: no finding sealed,
/// nothing committed, and no section in the packet claiming one.
fn assert_nothing_committed(fixture: &serving::Fixture, request: &str) {
    assert!(
        artifacts(&fixture.data(), "lfd.").is_empty(),
        "a loop that did not finish sealed a finding"
    );
    assert!(
        !looping::committed(&the_loop(&fixture.data())),
        "a loop that did not finish says it committed"
    );
    let sealed = sealed_packet(fixture, request);
    assert!(
        loop_sections(&sealed).is_empty(),
        "a loop that did not finish put a finding in the packet: {sealed:?}"
    );
}

#[test]
fn a_model_that_never_says_it_is_done_is_stopped_at_the_turn_limit() {
    let limit = bound("LOOP_MAX_TURNS");
    let fixture = fixture(limit + 2);
    let _provider = start(&fixture, &never_done(limit + 2));
    submit(&fixture, "never-done", limit_for(limit + 5));
    let settled = settle(&fixture, "never-done");
    assert_eq!(state(&settled), "ready", "{settled:?}");

    assert_eq!(
        end_reason(&the_loop(&fixture.data())),
        "loop_turn_limit",
        "a loop with turns, units and chunks to spare did not stop at its turn limit"
    );
    assert_eq!(turns_taken(&fixture), limit, "turns sealed");
    assert_eq!(
        turn_bodies(&fixture.data()).len(),
        limit,
        "turns asked: one question each, and no more"
    );
    assert_nothing_committed(&fixture, "never-done");
}

#[test]
fn an_investigation_limit_of_the_compiles_questions_and_three_more_gives_exactly_three_turns() {
    // **A turn spends a unit of the request's own limit**, after the
    // compile's questions: here discovery's two. Three left is three turns,
    // and the loop ends at the limit with what it read and nothing it did
    // not derive.
    assert!(
        bound("LOOP_FLOOR_TURNS") <= 3 && bound("LOOP_MAX_TURNS") > 3,
        "the premise: three turns is above the floor and below the turn limit"
    );
    let fixture = fixture(6);
    let _provider = start(&fixture, &never_done(6));
    submit(&fixture, "three", limit_for(3));
    settle(&fixture, "three");

    assert_eq!(turns_taken(&fixture), 3, "turns sealed");
    assert_eq!(turn_bodies(&fixture.data()).len(), 3, "turns asked");
    assert_eq!(
        end_reason(&the_loop(&fixture.data())),
        "investigation_budget_exhausted"
    );
    assert_nothing_committed(&fixture, "three");
}

#[test]
fn a_limit_below_the_floor_starts_no_loop() {
    let floor = bound("LOOP_FLOOR_TURNS");
    assert!(floor >= 1, "the premise: a floor exists");
    let fixture = fixture(4);
    // A turn this would answer finishes the loop at once, so a loop that
    // started would be seen.
    let _provider = start(
        &fixture,
        &looping::script(&[answer(&[(FIRST, &["r1"])], true)]),
    );
    submit(&fixture, "below", limit_for(floor - 1));
    let settled = settle(&fixture, "below");
    assert_eq!(
        state(&settled),
        "ready",
        "the request is still answered: {settled:?}"
    );

    assert!(
        turn_bodies(&fixture.data()).is_empty(),
        "a turn was asked below the floor"
    );
    assert!(turn_records(&fixture).is_empty(), "a turn was sealed");
    assert!(
        artifacts(&fixture.data(), "ckp.").is_empty(),
        "a checkpoint was sealed for a loop that never started"
    );
    assert!(artifacts(&fixture.data(), "lfd.").is_empty());
    assert!(loop_sections(&sealed_packet(&fixture, "below")).is_empty());
}

#[test]
fn identical_answers_end_the_loop_as_a_stall() {
    // **The model's part of the working state is what a stall leaves
    // where it was**: the runtime's part moves on every turn by itself.
    // The first turn is progress from nothing; then `STALL_TURNS` turns
    // change nothing, and the loop ends.
    let stall = bound("STALL_TURNS");
    let limit = bound("LOOP_MAX_TURNS");
    assert!(
        stall + 1 < limit,
        "the premise: a stall ends the loop before its turn limit"
    );
    let fixture = fixture(limit + 2);
    let _provider = start(
        &fixture,
        &looping::script(&[answer_with(
            &[(FIRST, &["r1"])],
            &["the ledger is append-only"],
            &[],
            false,
        )]),
    );
    submit(&fixture, "stalled", limit_for(limit + 5));
    settle(&fixture, "stalled");

    assert_eq!(end_reason(&the_loop(&fixture.data())), "loop_no_progress");
    assert_eq!(turns_taken(&fixture), stall + 1, "turns sealed");
    assert_nothing_committed(&fixture, "stalled");
}

#[test]
fn a_model_charging_200_thousand_a_call_is_stopped_before_its_job_ceiling_refuses_a_turn() {
    // **Checked before each turn against one turn's worst case**, so the
    // ledger never refuses a turn: the loop stops first, and says why.
    // Discovery's two calls spend 400,000 of the job's 1,000,000.
    let limit = bound("LOOP_MAX_TURNS");
    let fixture = fixture(limit + 2);
    let _provider = start_with(&fixture, &never_done(limit + 2), &[], 200_000);
    submit(&fixture, "costly", limit_for(limit + 5));
    settle(&fixture, "costly");

    assert_eq!(end_reason(&the_loop(&fixture.data())), "job_over_ceiling");
    let turns = turns_taken(&fixture);
    assert!(
        (1..limit).contains(&turns),
        "{turns} turns under a ceiling that allows some and not {limit}"
    );
    let charges = looping::charges(&fixture.data());
    let spent: i64 = charges
        .iter()
        .filter(|(_, kind, _)| kind == "usage" || kind == "reservation")
        .map(|(_, _, tokens)| tokens)
        .sum();
    assert!(spent <= 1_000_000, "the job spent {spent}: {charges:?}");
    // The ledger writes a refusal of any ceiling as a `refusal` row.
    assert!(
        !charges
            .iter()
            .any(|(_, kind, _)| kind == "refusal" || kind == "job_over_ceiling"),
        "the ledger refused a turn the loop should not have asked: {charges:?}"
    );
    // **A turn asked is a turn recorded.** The check is made before a turn
    // is asked, never again while it is in flight: the turn's own charge
    // then counts against the job, and checking again would throw away an
    // answer the job has paid for. Here the last turn asked takes the job
    // to its ceiling.
    assert_eq!(
        turn_bodies(&fixture.data()).len(),
        turns,
        "a turn the job paid for was asked and not recorded"
    );
    assert_nothing_committed(&fixture, "costly");
}

#[test]
fn done_without_a_supported_finding_does_not_finish_the_loop() {
    // **`done` is one input to the finish condition, not the condition.**
    // A model that says it is done having found nothing is asked the next
    // chunk, and the loop ends when the plan does, committing nothing. Each
    // turn offers a new hypothesis, so no stall ends it first.
    let fixture = fixture(3);
    let _provider = start(
        &fixture,
        &looping::script(&[
            answer_with(&[], &["the ledger is append-only"], &[], true),
            answer_with(&[], &["the ledger is compacted"], &[], true),
            answer_with(&[], &["the ledger is never read"], &[], true),
        ]),
    );
    submit(&fixture, "empty-done", limit_for(10));
    settle(&fixture, "empty-done");

    assert_eq!(turns_taken(&fixture), 3, "done alone ended the loop");
    assert_eq!(end_reason(&the_loop(&fixture.data())), "loop_plan_complete");
    assert_nothing_committed(&fixture, "empty-done");
}

#[test]
fn done_beside_only_findings_without_support_does_not_finish_the_loop() {
    // A finding offered with no support is not a supported finding, so
    // `done` beside only such findings finishes nothing either. Each turn's
    // finding is new, so no stall ends the loop first.
    let fixture = fixture(3);
    let _provider = start(
        &fixture,
        &looping::script(
            &(1..=3)
                .map(|k| {
                    answer(
                        &[(&format!("UNSUPPORTED-{k} entries keep their order"), &[])],
                        true,
                    )
                })
                .collect::<Vec<_>>(),
        ),
    );
    submit(&fixture, "unsupported-done", limit_for(10));
    settle(&fixture, "unsupported-done");

    assert_eq!(
        turns_taken(&fixture),
        3,
        "done beside no support ended the loop"
    );
    assert_eq!(end_reason(&the_loop(&fixture.data())), "loop_plan_complete");
    assert_nothing_committed(&fixture, "unsupported-done");
}

#[test]
fn a_loop_allowed_exactly_its_floor_starts_and_takes_it() {
    let floor = bound("LOOP_FLOOR_TURNS");
    assert!(
        floor < bound("LOOP_MAX_TURNS"),
        "the premise: the floor is below the turn limit"
    );
    let fixture = fixture(floor + 2);
    let _provider = start(&fixture, &never_done(floor + 2));
    submit(&fixture, "at-the-floor", limit_for(floor));
    settle(&fixture, "at-the-floor");

    assert_eq!(
        turns_taken(&fixture),
        floor,
        "a loop at its floor did not start"
    );
    assert_eq!(
        end_reason(&the_loop(&fixture.data())),
        "investigation_budget_exhausted"
    );
}

#[test]
fn a_stall_is_turns_in_a_row_and_progress_starts_it_again() {
    // Two answers the same, a new one, the same again, then a finish: never
    // `STALL_TURNS` unchanged turns in a row, so the loop finishes. Counted
    // over the loop rather than in a row, the fourth turn would end it.
    let stall = bound("STALL_TURNS");
    assert_eq!(
        stall, 2,
        "the premise: this fixture is written for a stall of 2"
    );
    let limit = bound("LOOP_MAX_TURNS");
    assert!(limit >= 5, "the premise: five turns fit");
    let first = answer(&[("the ledger keeps arrival order", &["r1"])], false);
    let second = answer(&[("the ledger never reorders", &["r1"])], false);
    let fixture = fixture(limit + 1);
    let _provider = start(
        &fixture,
        &looping::script(&[
            first.clone(),
            first,
            second.clone(),
            second,
            answer(&[(FIRST, &["r1"])], true),
        ]),
    );
    submit(&fixture, "in-a-row", limit_for(limit + 2));
    settle(&fixture, "in-a-row");

    assert_eq!(end_reason(&the_loop(&fixture.data())), "loop_finished");
    assert_eq!(turns_taken(&fixture), 5);
}

#[test]
fn a_finding_naming_a_chunk_twice_cites_it_once() {
    let fixture = fixture(3);
    let _provider = start(
        &fixture,
        &looping::script(&[answer(&[(FIRST, &["r1", "r1"])], true)]),
    );
    submit(&fixture, "twice", limit_for(10));
    let settled = settle(&fixture, "twice");
    assert_eq!(state(&settled), "ready", "{settled:?}");

    let sections = loop_sections(&sealed_packet(&fixture, "twice"));
    assert_eq!(sections.len(), 1, "{sections:?}");
    assert_eq!(
        looping::citations(&sections[0]).len(),
        1,
        "a chunk named twice was cited twice: {sections:?}"
    );
}

#[test]
fn a_finding_without_support_beside_one_with_it_is_not_carried() {
    // **Prose enters a packet only citing what it rests on.** The loop
    // finishes on the supported finding; the other is in the finding
    // artifact and not in the packet.
    let fixture = fixture(3);
    let _provider = start(
        &fixture,
        &looping::script(&[answer(
            &[
                (FIRST, &["r1"]),
                ("RESTS-ON-NOTHING entries are reordered", &[]),
            ],
            true,
        )]),
    );
    submit(&fixture, "beside", limit_for(10));
    let settled = settle(&fixture, "beside");
    assert_eq!(state(&settled), "ready", "{settled:?}");
    assert_eq!(end_reason(&the_loop(&fixture.data())), "loop_finished");

    let sealed = sealed_packet(&fixture, "beside");
    assert_eq!(loop_sections(&sealed).len(), 1, "{sealed:?}");
    let carried = loop_text(&sealed);
    assert!(carried.contains(FIRST), "{carried}");
    assert!(
        !carried.contains("RESTS-ON-NOTHING"),
        "a finding without support was carried: {carried}"
    );
}

#[test]
fn a_loop_over_a_file_absent_at_the_basis_ends_saying_so() {
    let fixture = fixture(3);
    let _provider = start(&fixture, &looping::script(&[looping::first_turn()]));
    let mut arguments = looping::loop_arguments(&fixture, "absent", limit_for(10));
    for argument in arguments.iter_mut() {
        if *argument == format!("{}=source:{}", looping::ITEM, looping::PATH) {
            *argument = format!("{}=source:not-in-the-tree.txt", looping::ITEM);
        }
    }
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let submitted = fixture.cbr(&arguments);
    assert!(
        submitted.status.success(),
        "submit: {}",
        String::from_utf8_lossy(&submitted.stderr)
    );
    settle(&fixture, "absent");

    assert_eq!(
        end_reason(&the_loop(&fixture.data())),
        "source_absent_at_basis"
    );
    // Discovery may show the investigated file here, since the item names
    // another; what only a turn is shown is the chunks it has read.
    assert!(
        !looping::bodies(&fixture.data())
            .iter()
            .any(|body| body.contains("Chunks read, with this one")),
        "a turn was asked"
    );
    assert!(artifacts(&fixture.data(), "ckp.").is_empty());
}

#[test]
fn a_finding_committed_before_the_plan_ends_names_what_it_did_not_read() {
    // The loop finishes on its first turn of three: its finding's coverage
    // is partial, with chunk 1's lines read and chunks 2 and 3 a typed
    // omission.
    let fixture = fixture(3);
    let _provider = start(
        &fixture,
        &looping::script(&[answer(&[(FIRST, &["r1"])], true)]),
    );
    submit(&fixture, "early", limit_for(10));
    settle(&fixture, "early");
    assert!(
        looping::committed(&the_loop(&fixture.data())),
        "the premise"
    );

    let found = artifacts(&fixture.data(), "lfd.");
    assert_eq!(found.len(), 1, "{found:?}");
    let bytes = looping::fetched(&fixture, &found[0].0, &looping::digest_of(&found[0].1));
    let finding = cbr_encoding::parse(&bytes).expect("a finding is canonical JSON");
    let coverage = finding.get("coverage").expect("a coverage");
    let lines = |member: &str| -> Vec<(i64, i64)> {
        coverage
            .get(member)
            .and_then(Value::as_array)
            .unwrap_or_default()
            .iter()
            .map(|range| {
                let at = |name: &str| match range.get(name) {
                    Some(Value::Int(n)) => *n,
                    _ => -1,
                };
                (at("start_line"), at("end_line"))
            })
            .collect()
    };
    let per = looping::lines_per_chunk() as i64;
    assert_eq!(
        coverage.get("completeness").and_then(Value::as_str),
        Some("partial"),
        "{coverage:?}"
    );
    assert_eq!(lines("read"), vec![(1, per)]);
    assert_eq!(
        lines("not_read"),
        vec![(per + 1, 2 * per), (2 * per + 1, 3 * per)]
    );
}

#[test]
fn a_plan_read_to_its_end_without_done_ends_the_loop_and_commits_nothing() {
    let fixture = fixture(3);
    let _provider = start(&fixture, &never_done(3));
    submit(&fixture, "read-through", limit_for(10));
    settle(&fixture, "read-through");

    assert_eq!(end_reason(&the_loop(&fixture.data())), "loop_plan_complete");
    assert_eq!(turns_taken(&fixture), 3);
    for k in 1..=3 {
        assert_eq!(
            looping::bodies_showing(&fixture.data(), k).len(),
            1,
            "chunk {k} was not read exactly once"
        );
    }
    assert_nothing_committed(&fixture, "read-through");
}

/// Text of exactly `bytes` bytes that starts with `marker`.
fn exactly(marker: &str, bytes: usize) -> String {
    let text = format!("{marker}{}", "y".repeat(bytes - marker.len()));
    assert_eq!(text.len(), bytes);
    text
}

/// Run a loop whose every turn answers `turn`, and hand back its fixture.
fn answering_always(turn: String, request: &str) -> (serving::Fixture, serving::Running) {
    let fixture = fixture(3);
    let provider = start(&fixture, &looping::script(&[turn]));
    submit(&fixture, request, limit_for(10));
    settle(&fixture, request);
    (fixture, provider)
}

/// **A bound broken is a typed outcome and is never trimmed**: the first
/// turn's record names the reason, nothing the loop sealed holds any of the
/// text, and nothing was committed.
fn assert_refused_whole(fixture: &serving::Fixture, request: &str, marker: &str) {
    let turns = turn_records(fixture);
    let (turn, _, first) = turns.first().expect("the first turn was sealed");
    assert_eq!(*turn, 1);
    assert_eq!(
        first
            .get("answer")
            .and_then(|answer| answer.get("unmet"))
            .and_then(Value::as_str),
        Some("model_answer_over_bound"),
        "the first turn's record: {first:?}"
    );
    for (id, text) in everything_sealed(fixture) {
        assert!(
            !text.contains(marker),
            "{id} holds part of an answer over its bound"
        );
    }
    assert!(
        !loop_text(&sealed_packet(fixture, request)).contains(marker),
        "the packet carries part of it"
    );
    assert!(artifacts(&fixture.data(), "lfd.").is_empty());
}

#[test]
fn a_finding_at_its_bound_is_kept_whole_and_one_byte_over_is_a_typed_outcome() {
    let bytes = bound("FINDING_BYTES");
    let at = exactly("WHOLE-FINDING-", bytes);
    let (kept, _running) = answering_always(answer(&[(&at, &["r1"])], true), "at");
    assert!(
        loop_text(&sealed_packet(&kept, "at")).contains(&at),
        "a finding at its bound was not carried whole"
    );

    let over = exactly("OVER-FINDING-", bytes + 1);
    let (refused, _running) = answering_always(answer(&[(&over, &["r1"])], true), "over");
    assert_refused_whole(&refused, "over", "OVER-FINDING-");
}

#[test]
fn a_hypothesis_one_byte_over_its_bound_is_a_typed_outcome_and_never_trimmed() {
    let over = exactly("OVER-HYPOTHESIS-", bound("HYPOTHESIS_BYTES") + 1);
    let (refused, _running) = answering_always(
        answer_with(&[(FIRST, &["r1"])], &[&over], &[], true),
        "over",
    );
    assert_refused_whole(&refused, "over", "OVER-HYPOTHESIS-");
}

#[test]
fn an_unresolved_question_one_byte_over_its_bound_is_a_typed_outcome_and_never_trimmed() {
    let over = exactly("OVER-QUESTION-", bound("UNRESOLVED_BYTES") + 1);
    let (refused, _running) = answering_always(
        answer_with(&[(FIRST, &["r1"])], &[], &[&over], true),
        "over",
    );
    assert_refused_whole(&refused, "over", "OVER-QUESTION-");
}

#[test]
fn as_many_findings_as_the_bound_are_kept_and_one_more_is_a_typed_outcome() {
    let most = bound("MAX_FINDINGS");
    let statements: Vec<String> = (1..=most + 1)
        .map(|n| format!("COUNTED-FINDING-{n:03} entries keep their order"))
        .collect();
    let findings = |count: usize| -> Vec<(&str, &[&str])> {
        statements
            .iter()
            .take(count)
            .map(|statement| (statement.as_str(), &["r1"][..]))
            .collect()
    };

    let (kept, _running) = answering_always(answer(&findings(most), true), "most");
    let carried = loop_text(&sealed_packet(&kept, "most"));
    for statement in statements.iter().take(most) {
        assert!(carried.contains(statement), "{statement} was not carried");
    }

    let (refused, _running) = answering_always(answer(&findings(most + 1), true), "more");
    assert_refused_whole(&refused, "more", "COUNTED-FINDING-");
}

#[test]
fn a_launch_that_counts_before_every_call_asks_the_loops_turns_as_serving_does() {
    // **The loop never runs under `Counting::Always`.** Its guard before
    // each turn is `question_worst`, which bounds a question only under the
    // counting serving uses: under `Always` the count comes first and is
    // not capped by the body. The `model.fake` control can still say
    // `always`, so a turn is asked with serving's counting whatever the
    // launch says, and makes no count here where every other question does.
    let fixture = fixture(4);
    let _running = looping::start_counting_always(
        &fixture,
        &looping::script(&[looping::first_turn(), looping::finishing_turn()]),
    );
    submit(&fixture, "always", limit_for(12));
    let settled = settle(&fixture, "always");
    assert_eq!(state(&settled), "ready", "{settled:?}");

    let data = fixture.data();
    assert!(
        looping::charges(&data)
            .iter()
            .any(|(request, _, _)| request.ends_with(".count")),
        "the premise: this launch counts the questions before the loop"
    );
    for k in 1..=2 {
        assert_eq!(
            looping::bodies_showing(&data, k).len(),
            1,
            "turn {k} was sent more than once: a count went out before it"
        );
    }
    assert_eq!(end_reason(&the_loop(&data)), "loop_finished");
    assert!(
        looping::committed(&the_loop(&data)),
        "the loop did not commit"
    );
}
