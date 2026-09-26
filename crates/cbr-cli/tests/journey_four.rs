//! **Journey 4: CBR is restarted during model-assisted work, and resumes
//! from durable state with no duplicate commit and no fabricated
//! completion** ([JOURNEYS](../../../docs/verification/JOURNEYS.md), J4).
//!
//! The journey a person can watch, through `cbr` against a provider whose
//! model is the labelled `model.fake` control:
//!
//! 1. a provider is launched with the loop's `loop.commit.after_apply`
//!    barrier enabled;
//! 2. `cbr context r --want f=source:subject.txt --investigation 12 --loop
//!    f=investigate` asks for a loop over one file, through the loop's
//!    required extension;
//! 3. `cbr request r` says it is preparing; the loop reads two chunks,
//!    finds, and commits its finding; at the barrier, after the commit and
//!    before the loop is told, the provider is killed with `SIGKILL` and
//!    started again;
//! 4. `cbr request r` says it is published;
//! 5. `cbr packet r` carries the finding as `inferred` sections;
//! 6. `cbr expand r <citation>` returns the bytes each section cites;
//! 7. `cbr fetch` serves the finding and every checkpoint to the owner, and
//!    refuses a reader whose grant covers another repository.
//!
//! Then a read-only prover checks the store: one finding artifact, one
//! `sealed` event for it, one charge a turn and no call after the restart,
//! and one stored result for each command the loop recorded.
//!
//! **J4's negative control is two mutants, worded as the owner decided on
//! 2026-09-26 (decision 9)**: with the commit's durable identity removed — the commit rebuilt
//! on resume instead of re-sent (M12) — this journey sees two findings or a
//! conflict; with deduplication removed for CBR's own commands (M13), a typed
//! conflict and no section. Both fail it. The crash matrix's other rows are
//! in `loop_crash_matrix.rs`.
//!
//! **No model is called.** The transport is the `model.fake` control.

mod looping;
mod serving;

use looping::{
    AFTER_APPLY, FIRST, SECOND, artifacts, bodies, charges, chunk_of, citations, committed,
    digest_of, expanded, fetched, finishing_turn, first_turn, grant_reading, inspect,
    loop_sections, recorded_commands, sealed_events, sealed_packet, settle, start, start_with,
    state, submit, the_loop, wait_for,
};

#[test]
fn j4_a_provider_killed_after_committing_a_finding_publishes_it_exactly_once_after_its_restart() {
    let investigated = looping::subject(4, &[]);
    let fixture = looping::fixture_with(&investigated);
    let data = fixture.data();

    // 1 and 2.
    let provider = start_with(
        &fixture,
        &looping::script(&[first_turn(), finishing_turn()]),
        &[AFTER_APPLY],
        5000,
    );
    submit(&fixture, "r", 12);

    // 3.
    assert_eq!(state(&inspect(&fixture, None, "r")), "preparing");
    wait_for(&fixture, "r", AFTER_APPLY);
    provider.stop();
    let sent = bodies(&data).len();
    assert_eq!(
        sent, 4,
        "the premise: discovery's two questions and two turns were asked"
    );
    let _restarted = start(&fixture, &["failed".to_string()]);

    // 4.
    let settled = settle(&fixture, "r");
    assert_eq!(state(&settled), "ready", "{settled:?}");

    // 5.
    let sealed = sealed_packet(&fixture, "r");
    let sections = loop_sections(&sealed);
    let carried: String = sections
        .iter()
        .filter_map(|section| section.get("content").and_then(cbr_encoding::Value::as_str))
        .collect();
    assert!(
        carried.contains(FIRST) && carried.contains(SECOND),
        "the packet does not carry the loop's findings: {sections:?}"
    );

    // 6.
    let chunks: Vec<String> = (1..=4).map(|k| chunk_of(&investigated, k)).collect();
    let mut followed = 0;
    for section in &sections {
        for citation in citations(section) {
            let bytes = String::from_utf8(expanded(&fixture, "r", &citation)).expect("utf-8");
            assert!(
                chunks[..2].contains(&bytes),
                "{citation} is not the bytes of a chunk the loop read: {bytes:?}"
            );
            followed += 1;
        }
    }
    assert!(followed >= 2, "the findings cite {followed} spans");

    // 7.
    let findings = artifacts(&data, "lfd.");
    let checkpoints = artifacts(&data, "ckp.");
    assert!(!checkpoints.is_empty(), "no checkpoint was sealed");
    for (id, record) in findings.iter().chain(checkpoints.iter()) {
        fetched(&fixture, id, &digest_of(record));
    }
    grant_reading(&fixture, "g-narrow", &["outside"], None);
    let (finding, record) = &findings[0];
    let out = fixture.directory.path().join("narrow-finding");
    let refused = fixture.cbr_as_reader(
        "g-narrow",
        &[
            "fetch",
            finding,
            "--digest",
            &digest_of(record),
            "--out",
            out.to_str().expect("utf-8"),
        ],
    );
    assert!(
        !refused.status.success(),
        "a narrow grant fetched the finding"
    );
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("permission_denied"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    // The prover.
    assert_eq!(findings.len(), 1, "one finding artifact: {findings:?}");
    assert_eq!(sealed_events(&data, "lfd."), 1, "one `sealed` event for it");
    assert_eq!(
        bodies(&data).len(),
        sent,
        "a model was called after the restart"
    );
    let turns_charged = charges(&data)
        .iter()
        .filter(|(request, kind, _)| request == "r" && kind == "usage")
        .count();
    assert_eq!(
        turns_charged, sent,
        "one charge a question, each turn's among them"
    );
    let record = the_loop(&data);
    assert!(committed(&record), "{record:?}");
    let recorded = recorded_commands(&record);
    assert!(
        recorded.len() >= 2,
        "the loop recorded its commands: {record:?}"
    );
    let rows = looping::command_rows(&data, &recorded);
    assert_eq!(
        rows.len(),
        recorded.len(),
        "one stored result a command: {rows:?}"
    );
}
