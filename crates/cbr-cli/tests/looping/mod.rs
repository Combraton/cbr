//! What every test of m5b's loop shares: a checkout holding one file to
//! investigate beside the files the serving fixture writes, a provider whose
//! `model.fake` answers a loop's turns, and readers of what a loop leaves
//! behind — its record, its checkpoints, its turn records, its finding and
//! the packet's `inferred` sections.
//!
//! # Names these tests pin before the provider has them
//!
//! The tests were written first, against a provider that refuses the loop's
//! extension outright. So each name below is the tests' reading of the m5b
//! plan, and each is in **one place** here, so that the change which builds
//! the loop adapts a line rather than every test:
//!
//! * how a loop starts: `cbr context … --loop f=investigate`, which sends the
//!   loop's extension and lists it in `requires`, as the owner decided
//!   (decision 8);
//! * the barriers, [`AFTER_ANSWER`] to [`AFTER_APPLY`];
//! * a turn's selector, `loop/1:<item>:turn:<k>`, and the chunk ids a turn
//!   offers, `r1`, `r2`, … for the chunks read so far;
//! * an answer's members, `findings` (`statement`, `support`), `hypotheses`,
//!   `unresolved` and `done`, each turn's answer standing for the model's
//!   whole part of the working state;
//! * the loop record, a store-internal subject of kind `cbr.loop`, with its
//!   `ended` reason, `committed`, and `pending_commit`'s recorded commands;
//! * the artifacts, `ckp.` for a checkpoint and `lfd.` for the finding;
//! * a finding in a packet: a section labelled `inferred` whose `item_id` is
//!   the loop's item.
//!
//! **No model is called.** The transport is the `model.fake` control.

#![allow(dead_code)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Output;
use std::time::{Duration, Instant};

use cbr_encoding::Value;

use crate::serving::{self, CREDENTIAL, Fixture, READER, Running};

/// The item every loop request names, and the file it investigates.
pub const ITEM: &str = "f";
pub const PATH: &str = "subject.txt";
/// The task, which is also what discovery searches for: the serving
/// fixture's files answer it, and the investigated file shares no word with
/// it.
pub const TASK: &str = "what drains the queue";
/// The model the fake answers as.
pub const MODEL: &str = "MiniMax-M2.7-highspeed";

// ---- the barriers ------------------------------------------------------------

/// A turn's answer taken, its batch not yet committed.
pub const AFTER_ANSWER: &str = "loop.turn.after_answer";
/// A turn's batch — its record, its checkpoint and the loop's pointer —
/// committed.
pub const AFTER_CHECKPOINT: &str = "loop.turn.after_checkpoint";
/// A checkpoint's object published and verified, its batch not committed.
pub const CHECKPOINT_OBJECT: &str = "loop.checkpoint.after_object_published";
/// The finding's commit recorded, nothing of it applied.
pub const BEFORE_APPLY: &str = "loop.commit.before_apply";
/// The finding's commit applied, the loop not yet told.
pub const AFTER_APPLY: &str = "loop.commit.after_apply";

// ---- what the compile asks before the loop -----------------------------------

/// **Discovery's two answers, which every loop request's compile takes
/// before its first turn.** The item asks no selection question, because
/// the investigated file shares no word with its selector, so nothing else
/// comes first.
pub const DISCOVERY: [&str; 2] = ["terms:tombstone", "ids:d1"];

/// The units of the investigation limit those two questions spend.
pub const BEFORE_THE_LOOP: usize = 2;

/// The investigation limit that leaves `turns` units for the loop.
pub fn limit_for(turns: usize) -> usize {
    BEFORE_THE_LOOP + turns
}

// ---- the provider's own bounds -------------------------------------------------

/// The provider's loop module, read as text.
///
/// **A bound is read from where it is declared.** The provider is a binary
/// with no library target, so a test cannot import its constants, and a
/// copy typed here would drift from the one the loop enforces.
const INVESTIGATION: &str = include_str!("../../../cbr-provider/src/investigation.rs");

/// The value of `pub const <name>` in the provider's loop module: a literal,
/// or two literals joined by `*` or `<<`.
pub fn bound(name: &str) -> usize {
    let declared = format!("pub const {name}: ");
    let at = INVESTIGATION
        .find(&declared)
        .unwrap_or_else(|| panic!("the provider declares no {name}"));
    let rest = &INVESTIGATION[at + declared.len()..];
    let (_, value) = rest
        .split_once('=')
        .unwrap_or_else(|| panic!("{name} has no value"));
    let (value, _) = value
        .split_once(';')
        .unwrap_or_else(|| panic!("{name} does not end"));
    let literal = |text: &str| -> usize {
        text.trim()
            .replace('_', "")
            .parse()
            .unwrap_or_else(|_| panic!("{name} is not written as literals: {value:?}"))
    };
    if let Some((a, b)) = value.split_once("<<") {
        literal(a) << literal(b)
    } else if let Some((a, b)) = value.split_once('*') {
        literal(a) * literal(b)
    } else {
        literal(value)
    }
}

// ---- the investigated file --------------------------------------------------------

/// Every line of the investigated file is this long, newline included, so
/// how many lines a chunk holds is the read bound divided by it.
pub const LINE_BYTES: usize = 128;

/// Lines in one chunk of the plan: as many whole lines as fit the read
/// bound, which is how the plan partitions (`investigation::tests`).
pub fn lines_per_chunk() -> usize {
    let per = bound("LOOP_READ_BYTES") / LINE_BYTES;
    assert!(
        per >= 1,
        "a line of {LINE_BYTES} bytes does not fit one read"
    );
    per
}

/// `text` padded to a whole line.
fn padded(text: &str) -> String {
    assert!(text.len() < LINE_BYTES, "{text:?} is longer than a line");
    format!("{text}{}\n", ".".repeat(LINE_BYTES - 1 - text.len()))
}

/// Line `n`, one-based. **It shares no word with the task or any discovery
/// term**, so discovery never reaches the file and the item's own selector
/// ranks nothing in it.
pub fn line(n: usize) -> String {
    padded(&format!(
        "Line {n:05}: each entry is kept in arrival order by a ledger"
    ))
}

/// The first line of chunk `k`, one-based.
pub fn first_line(k: usize) -> usize {
    (k - 1) * lines_per_chunk() + 1
}

/// The words a body carries when it shows chunk `k`, and no other chunk.
pub fn shows_chunk(k: usize) -> String {
    format!("Line {:05}:", first_line(k))
}

/// A file of exactly `chunks` chunks, with `planted` lines put in place of
/// the first line of the chunks they name.
pub fn subject(chunks: usize, planted: &[(usize, &str)]) -> String {
    let per = lines_per_chunk();
    let mut text = String::new();
    for n in 1..=chunks * per {
        match planted.iter().find(|(chunk, _)| n == (chunk - 1) * per + 1) {
            Some((_, words)) => text.push_str(&padded(words)),
            None => text.push_str(&line(n)),
        }
    }
    text
}

/// The bytes of chunk `k` of `text`.
pub fn chunk_of(text: &str, k: usize) -> String {
    let per = lines_per_chunk();
    text.lines()
        .skip((k - 1) * per)
        .take(per)
        .map(|line| format!("{line}\n"))
        .collect()
}

// ---- a turn's answer -----------------------------------------------------------------

fn strings(items: &[&str]) -> Value {
    Value::Array(items.iter().map(|s| Value::String((*s).into())).collect())
}

/// A turn's answer, as the fake returns it: `findings` each with the ids of
/// the chunks it rests on.
pub fn answer(findings: &[(&str, &[&str])], done: bool) -> String {
    answer_with(findings, &[], &[], done)
}

/// The same, with hypotheses and unresolved questions.
pub fn answer_with(
    findings: &[(&str, &[&str])],
    hypotheses: &[&str],
    unresolved: &[&str],
    done: bool,
) -> String {
    let value = Value::Object(vec![
        (
            "findings".into(),
            Value::Array(
                findings
                    .iter()
                    .map(|(statement, support)| {
                        Value::Object(vec![
                            ("statement".into(), Value::String((*statement).into())),
                            ("support".into(), strings(support)),
                        ])
                    })
                    .collect(),
            ),
        ),
        ("hypotheses".into(), strings(hypotheses)),
        ("unresolved".into(), strings(unresolved)),
        ("done".into(), Value::Bool(done)),
    ]);
    let text = String::from_utf8(cbr_encoding::to_canonical(&value)).expect("utf-8");
    format!("text:{text}")
}

/// A script: discovery's answers, then `turns`.
pub fn script(turns: &[String]) -> Vec<String> {
    DISCOVERY
        .iter()
        .map(|answer| answer.to_string())
        .chain(turns.iter().cloned())
        .collect()
}

/// The two findings most tests end on: one from chunk 1, then one from
/// chunk 2 and `done`.
pub const FIRST: &str = "entries are kept in arrival order";
pub const SECOND: &str = "the ledger never reorders an entry";

pub fn first_turn() -> String {
    answer(&[(FIRST, &["r1"])], false)
}

pub fn finishing_turn() -> String {
    answer(&[(FIRST, &["r1"]), (SECOND, &["r2"])], true)
}

// ---- a fixture ------------------------------------------------------------------------

/// A fixture whose checkout holds an investigated file of `chunks` chunks,
/// beside everything the serving fixture's full shape writes, so that
/// discovery asks both its steps.
pub fn fixture(chunks: usize) -> Fixture {
    fixture_with(&subject(chunks, &[]))
}

/// The same, over an investigated file whose text the test gives.
pub fn fixture_with(investigated: &str) -> Fixture {
    let directory = tempfile::tempdir().expect("temp dir");
    let sockets = directory.path().join("s");
    std::fs::create_dir(&sockets).expect("socket dir");
    std::fs::set_permissions(&sockets, std::fs::Permissions::from_mode(0o700)).expect("0700");
    let barriers = directory.path().join("barriers");
    std::fs::create_dir(&barriers).expect("barrier dir");

    let checkout = directory.path().join("app");
    std::fs::create_dir_all(&checkout).expect("checkout");
    for name in ["queue.md", "cache.md", "index.md", "wal.md", "flush.md"] {
        std::fs::write(checkout.join(name), serving::many_candidates()).expect("writes");
    }
    std::fs::write(checkout.join("unasked.md"), serving::UNASKED).expect("writes");
    std::fs::write(checkout.join("merger.md"), serving::ONLY_BY_TERM).expect("writes");
    std::fs::write(checkout.join("planted.md"), serving::PLANTED).expect("writes");
    for sheet in 1..=8 {
        std::fs::write(
            checkout.join(format!("bloom-{sheet}.md")),
            serving::bloom_sheets(3),
        )
        .expect("writes");
    }
    std::fs::write(checkout.join(PATH), investigated).expect("writes");
    serving::git(&checkout, &["init", "-q", "-b", "main"]);
    serving::git(&checkout, &["add", "-A"]);
    serving::git(&checkout, &["commit", "-q", "-m", "the tree"]);

    let outside = directory.path().join("outside");
    std::fs::create_dir_all(&outside).expect("checkout");
    std::fs::write(outside.join("elsewhere.md"), serving::OUTSIDE).expect("writes");
    serving::git(&outside, &["init", "-q", "-b", "main"]);
    serving::git(&outside, &["add", "-A"]);
    serving::git(&outside, &["commit", "-q", "-m", "the other tree"]);

    std::fs::write(directory.path().join("credential"), CREDENTIAL).expect("credential");
    std::fs::write(directory.path().join("credential.reader"), READER).expect("credential");
    Fixture {
        socket: sockets.join("cbr.sock"),
        checkout,
        outside,
        barriers,
        directory,
    }
}

/// The configuration members a loop launch adds: compiling, the barriers
/// enabled, and the fake's script.
fn members(fixture: &Fixture, answers: &[String], barriers: &[&str], usage: u64) -> String {
    let quoted = |items: &[String]| {
        items
            .iter()
            .map(|item| {
                String::from_utf8(cbr_encoding::to_canonical(&Value::String(item.clone())))
                    .expect("utf-8")
            })
            .collect::<Vec<_>>()
            .join(",")
    };
    let enabled: Vec<String> = barriers.iter().map(|b| b.to_string()).collect();
    format!(
        r#""context":{{"compile":true}},"test_barriers":{{"directory":"{}","enabled":[{}]}},"model":{{"dialect":"responses","model":"{MODEL}","answers":[{}],"usage":{usage},"counting":"when_it_could_admit"}}"#,
        fixture.barriers.display(),
        quoted(&enabled),
        quoted(answers),
    )
}

/// Start a provider answering `answers`, each completion charged 5,000.
pub fn start(fixture: &Fixture, answers: &[String]) -> Running {
    start_with(fixture, answers, &[], 5000)
}

/// Start one that pauses at `barriers`, and charges `usage` a completion.
pub fn start_with(fixture: &Fixture, answers: &[String], barriers: &[&str], usage: u64) -> Running {
    fixture.start_configured(&members(fixture, answers, barriers, usage))
}

/// **Start one whose fake counts before every call**, as the `model.fake`
/// control's `counting: always` makes it: the launch the model crash matrix
/// reaches the count's boundaries with, and one no serving launch is.
pub fn start_counting_always(fixture: &Fixture, answers: &[String]) -> Running {
    let members = members(fixture, answers, &[], 5000);
    let always = members.replace(
        r#""counting":"when_it_could_admit""#,
        r#""counting":"always""#,
    );
    assert_ne!(always, members, "the launch names no counting to change");
    fixture.start_configured(&always)
}

/// The same, with more launch members after the loop's: a conformance test
/// control such as `clock` or `dedupe`, written as JSON members.
pub fn start_with_members(
    fixture: &Fixture,
    answers: &[String],
    barriers: &[&str],
    more: &str,
) -> Running {
    fixture.start_configured(&format!(
        "{},{more}",
        members(fixture, answers, barriers, 5000)
    ))
}

/// The same, charging `usage` a completion.
pub fn start_with_members_charging(
    fixture: &Fixture,
    answers: &[String],
    usage: u64,
    more: &str,
) -> Running {
    fixture.start_configured(&format!("{},{more}", members(fixture, answers, &[], usage)))
}

/// Set a `clock.file` control to `instant`, atomically, as the runner does:
/// the provider reads the file on every call and ignores a torn one.
pub fn set_clock(file: &Path, instant: &str) {
    let temporary = file.with_extension("tmp");
    std::fs::write(&temporary, instant).expect("writes the clock");
    std::fs::rename(&temporary, file).expect("replaces the clock");
}

// ---- driving it through the public client ------------------------------------------------

/// `cbr context` for a loop over the investigated file, with `investigation`
/// units in all.
pub fn loop_arguments(fixture: &Fixture, request: &str, investigation: usize) -> Vec<String> {
    vec![
        "context".into(),
        request.into(),
        "--repo".into(),
        fixture.checkout.to_str().expect("utf-8").into(),
        "--repo-id".into(),
        "app".into(),
        "--task".into(),
        TASK.into(),
        "--capacity".into(),
        "65536".into(),
        "--investigation".into(),
        investigation.to_string(),
        "--want".into(),
        format!("{ITEM}=source:{PATH}"),
        "--loop".into(),
        format!("{ITEM}=investigate"),
    ]
}

fn run(fixture: &Fixture, grant: Option<&str>, arguments: &[String]) -> Output {
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match grant {
        Some(grant) => fixture.cbr_as_reader(grant, &arguments),
        None => fixture.cbr(&arguments),
    }
}

/// Submit a loop request as the owner, and require it accepted.
pub fn submit(fixture: &Fixture, request: &str, investigation: usize) {
    submit_as(fixture, None, request, investigation);
}

/// The same, as the reader under `grant` when one is given.
pub fn submit_as(fixture: &Fixture, grant: Option<&str>, request: &str, investigation: usize) {
    let submitted = run(
        fixture,
        grant,
        &loop_arguments(fixture, request, investigation),
    );
    assert!(
        submitted.status.success(),
        "the loop request {request} was not accepted: {}",
        String::from_utf8_lossy(&submitted.stderr)
    );
}

/// Submit the same request **without** `--loop`, as the owner.
pub fn submit_without_a_loop(fixture: &Fixture, request: &str, investigation: usize) {
    let mut arguments = loop_arguments(fixture, request, investigation);
    arguments.truncate(arguments.len() - 2);
    let submitted = run(fixture, None, &arguments);
    assert!(
        submitted.status.success(),
        "submit {request}: {}",
        String::from_utf8_lossy(&submitted.stderr)
    );
}

/// `cbr request`, parsed. Every call is a poll, and every poll a tick.
pub fn inspect(fixture: &Fixture, grant: Option<&str>, request: &str) -> Value {
    let polled = run(fixture, grant, &["request".into(), request.into()]);
    assert!(
        polled.status.success(),
        "inspect {request}: {}",
        String::from_utf8_lossy(&polled.stderr)
    );
    cbr_encoding::parse(String::from_utf8_lossy(&polled.stdout).trim().as_bytes())
        .expect("canonical JSON")
}

pub fn state(inspected: &Value) -> String {
    inspected
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// Poll until the request is no longer preparing.
pub fn settle(fixture: &Fixture, request: &str) -> Value {
    settle_as(fixture, None, request)
}

pub fn settle_as(fixture: &Fixture, grant: Option<&str>, request: &str) -> Value {
    let started = Instant::now();
    loop {
        let inspected = inspect(fixture, grant, request);
        if state(&inspected) != "preparing" {
            return inspected;
        }
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "{request} never left preparing: {inspected:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Poll until the provider pauses at `barrier`.
///
/// **A loop's barriers are inside a tick**, and a tick runs inside the
/// request that caused it, so a poll made while the provider is paused waits
/// behind the pause. Each poll is therefore a `cbr request` on a thread of
/// its own that is never waited for; it ends when the provider is released
/// or killed.
pub fn wait_for(fixture: &Fixture, request: &str, barrier: &str) {
    let reached = fixture.barriers.join(format!("{barrier}.reached"));
    let started = Instant::now();
    let mut polled: Option<Instant> = None;
    while !reached.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "{request} never reached {barrier}"
        );
        if polled.is_none_or(|at| at.elapsed() >= Duration::from_millis(100)) {
            let socket = fixture.socket.clone();
            let credential = fixture.directory.path().join("credential");
            let request = request.to_string();
            std::thread::spawn(move || {
                let _ = std::process::Command::new(env!("CARGO_BIN_EXE_cbr"))
                    .args(["request", &request])
                    .arg("--socket")
                    .arg(socket)
                    .arg("--credential-file")
                    .arg(credential)
                    .output();
            });
            polled = Some(Instant::now());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Let a paused provider go on.
pub fn release(fixture: &Fixture, barrier: &str) {
    std::fs::write(fixture.barriers.join(format!("{barrier}.release")), b"").expect("release");
}

// ---- reading what a loop left behind -----------------------------------------------------

pub fn store(data: &Path) -> rusqlite::Connection {
    rusqlite::Connection::open(data.join("cbr.sqlite")).expect("opens the store")
}

/// Every evidence artifact whose id starts `prefix`, as `(id, record)`.
pub fn artifacts(data: &Path, prefix: &str) -> Vec<(String, Value)> {
    let connection = store(data);
    let mut statement = connection
        .prepare(
            "SELECT id, value FROM subjects
             WHERE kind = 'evidence.artifact' AND id LIKE ?1 || '%'
             ORDER BY id",
        )
        .expect("the subjects table exists");
    statement
        .query_map([prefix], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .expect("queries")
        .map(|row| {
            let (id, value) = row.expect("row");
            (
                id,
                cbr_encoding::parse(value.as_bytes()).expect("a canonical record"),
            )
        })
        .collect()
}

/// The digest an artifact's record says its bytes have.
pub fn digest_of(record: &Value) -> String {
    record
        .get("descriptor")
        .and_then(|descriptor| descriptor.get("digest"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// An artifact's bytes through `cbr fetch` as the owner, which checks them
/// against their digest before it writes anything.
pub fn fetched(fixture: &Fixture, id: &str, digest: &str) -> Vec<u8> {
    let out = fixture.directory.path().join(format!("{id}.fetched"));
    let _ = std::fs::remove_file(&out);
    let fetched = fixture.cbr(&[
        "fetch",
        id,
        "--digest",
        digest,
        "--out",
        out.to_str().expect("utf-8"),
    ]);
    assert!(
        fetched.status.success(),
        "fetch {id}: {}",
        String::from_utf8_lossy(&fetched.stderr)
    );
    std::fs::read(&out).expect("the fetched bytes")
}

/// Every sealed artifact a loop leaves — turn records, checkpoints and the
/// finding — and every other derivation, fetched as the owner, as text.
pub fn everything_sealed(fixture: &Fixture) -> Vec<(String, String)> {
    let data = fixture.data();
    let mut all = Vec::new();
    for prefix in ["der.", "ckp.", "lfd."] {
        for (id, record) in artifacts(&data, prefix) {
            if record.get("state").and_then(Value::as_str) != Some("sealed") {
                continue;
            }
            let bytes = fetched(fixture, &id, &digest_of(&record));
            all.push((id, String::from_utf8_lossy(&bytes).to_string()));
        }
    }
    all
}

/// Every loop record, as `(id, record)`.
pub fn loop_records(data: &Path) -> Vec<(String, Value)> {
    let connection = store(data);
    let mut statement = connection
        .prepare("SELECT id, value FROM subjects WHERE kind = 'cbr.loop' ORDER BY id")
        .expect("the subjects table exists");
    statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .expect("queries")
        .map(|row| {
            let (id, value) = row.expect("row");
            (
                id,
                cbr_encoding::parse(value.as_bytes()).expect("a canonical record"),
            )
        })
        .collect()
}

/// **The id a loop over `item` of job `job` is kept under**, worked out as
/// anyone can: `loop.` and the digest of the pair as canonical JSON.
pub fn loop_id(job: &str, item: &str) -> String {
    let pair = Value::Array(vec![Value::String(job.into()), Value::String(item.into())]);
    let digest = cbr_encoding::digest_canonical(&pair);
    format!("loop.{}", digest.trim_start_matches("sha256:"))
}

/// The loop a request started, which is the only one its store holds.
pub fn the_loop(data: &Path) -> Value {
    let records = loop_records(data);
    assert_eq!(records.len(), 1, "one loop: {records:?}");
    records[0].1.clone()
}

/// The loop record serving `request`: the one whose subscribers name it.
pub fn loop_of(data: &Path, request: &str) -> Value {
    let quoted = format!("\"{request}\"");
    loop_records(data)
        .into_iter()
        .map(|(_, record)| record)
        .find(|record| {
            record.get("subscribers").is_some_and(|subscribers| {
                String::from_utf8_lossy(&cbr_encoding::to_canonical(subscribers)).contains(&quoted)
            })
        })
        .unwrap_or_else(|| panic!("no loop serves {request}"))
}

/// Why a loop ended, or the empty string while it has not.
pub fn end_reason(record: &Value) -> String {
    match record.get("ended") {
        Some(Value::String(reason)) => reason.clone(),
        Some(ended) => ended
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        None => String::new(),
    }
}

/// Whether a loop's finding was committed.
pub fn committed(record: &Value) -> bool {
    !matches!(
        record.get("committed"),
        None | Some(Value::Null) | Some(Value::Bool(false))
    )
}

/// The command ids a loop recorded for its commit before sending any.
pub fn recorded_commands(record: &Value) -> Vec<String> {
    let pending = record.get("pending_commit").cloned().unwrap_or(Value::Null);
    let commands = pending
        .as_array()
        .map(<[Value]>::to_vec)
        .or_else(|| {
            pending
                .get("commands")
                .and_then(Value::as_array)
                .map(<[Value]>::to_vec)
        })
        .unwrap_or_default();
    commands
        .iter()
        .filter_map(|command| command.get("command_id").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

/// Every command row whose id is one of `ids`, as `(principal, command id)`.
pub fn command_rows(data: &Path, ids: &[String]) -> Vec<(String, String)> {
    let connection = store(data);
    let mut statement = connection
        .prepare("SELECT principal, command_id FROM commands ORDER BY command_id")
        .expect("the commands table exists");
    statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .expect("queries")
        .map(|row| row.expect("row"))
        .filter(|(_, id)| ids.contains(id))
        .collect()
}

/// How many `evidence.artifact.sealed` events name an artifact whose id
/// starts `prefix`.
pub fn sealed_events(data: &Path, prefix: &str) -> usize {
    let connection = store(data);
    connection
        .query_row(
            "SELECT COUNT(*) FROM events
             WHERE type = 'evidence.artifact.sealed' AND subject_id LIKE ?1 || '%'",
            [prefix],
            |row| row.get::<_, i64>(0),
        )
        .expect("the events table exists") as usize
}

/// Every turn record, as `(turn, artifact id, the sealed record)`, in turn
/// order, fetched through `cbr` as the owner.
pub fn turn_records(fixture: &Fixture) -> Vec<(usize, String, Value)> {
    let prefix = format!("loop/1:{ITEM}:turn:");
    let mut turns: Vec<(usize, String, Value)> = serving::answers(fixture)
        .into_iter()
        .filter_map(|(id, selector, _)| {
            let turn = selector.strip_prefix(&prefix)?.parse().ok()?;
            Some((turn, id))
        })
        .map(|(turn, id)| {
            let record = artifacts(&fixture.data(), &id)
                .into_iter()
                .find(|(found, _)| *found == id)
                .expect("the record")
                .1;
            let sealed = cbr_encoding::parse(&fetched(fixture, &id, &digest_of(&record)))
                .expect("a canonical record");
            (turn, id, sealed)
        })
        .collect();
    turns.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    turns
}

/// The distinct turns that have a record.
pub fn turns_taken(fixture: &Fixture) -> usize {
    let mut turns: Vec<usize> = turn_records(fixture)
        .into_iter()
        .map(|(k, _, _)| k)
        .collect();
    turns.dedup();
    turns.len()
}

/// Every request body the provider sent, in order.
pub fn bodies(data: &Path) -> Vec<String> {
    serving::bodies_sent(data)
}

/// The bodies that showed chunk `k`.
pub fn bodies_showing(data: &Path, k: usize) -> Vec<String> {
    let shown = shows_chunk(k);
    bodies(data)
        .into_iter()
        .filter(|body| body.contains(&shown))
        .collect()
}

/// The loop's turns among the bodies sent: every body that showed a chunk
/// of the investigated file.
pub fn turn_bodies(data: &Path) -> Vec<String> {
    bodies(data)
        .into_iter()
        .filter(|body| body.contains("each entry is kept in arrival order by a ledger"))
        .collect()
}

/// The ledger's charges, as `(request, kind, tokens)`.
pub fn charges(data: &Path) -> Vec<(String, String, i64)> {
    serving::ledger(data)
}

/// The sealed packet a request published last, as the owner reads it.
pub fn sealed_packet(fixture: &Fixture, request: &str) -> Value {
    serving::sealed(&serving::packet(fixture, request))
}

/// The packet's sections that carry the loop's findings.
pub fn loop_sections(sealed: &Value) -> Vec<Value> {
    sealed
        .get("sections")
        .and_then(Value::as_array)
        .unwrap_or_default()
        .iter()
        .filter(|section| {
            section.get("label").and_then(Value::as_str) == Some("inferred")
                && section.get("item_id").and_then(Value::as_str) == Some(ITEM)
        })
        .cloned()
        .collect()
}

/// The content of every loop section, joined.
pub fn loop_text(sealed: &Value) -> String {
    loop_sections(sealed)
        .iter()
        .filter_map(|section| section.get("content").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The citation ids a section carries.
pub fn citations(section: &Value) -> Vec<String> {
    section
        .get("citations")
        .and_then(Value::as_array)
        .unwrap_or_default()
        .iter()
        .filter_map(|citation| {
            citation
                .get("citation_id")
                .and_then(Value::as_str)
                .or_else(|| citation.as_str())
        })
        .map(str::to_string)
        .collect()
}

/// The bytes `cbr expand` returns for a citation of `request`'s packet.
pub fn expanded(fixture: &Fixture, request: &str, citation: &str) -> Vec<u8> {
    let printed = fixture.cbr(&["expand", request, citation]);
    assert!(
        printed.status.success(),
        "expand {citation}: {}",
        String::from_utf8_lossy(&printed.stderr)
    );
    printed.stdout
}

/// Every object on disk that no artifact record names: what a crash
/// between publishing an object and committing its row leaves.
pub fn orphans(data: &Path) -> Vec<String> {
    let named: Vec<String> = artifacts(data, "")
        .iter()
        .map(|(_, record)| digest_of(record))
        .collect();
    let mut found = Vec::new();
    let root = data.join("objects").join("sha256");
    let Ok(first) = std::fs::read_dir(&root) else {
        return found;
    };
    for a in first.flatten() {
        let Ok(second) = std::fs::read_dir(a.path()) else {
            continue;
        };
        for b in second.flatten() {
            let Ok(objects) = std::fs::read_dir(b.path()) else {
                continue;
            };
            for object in objects.flatten() {
                let name = object.file_name().to_string_lossy().to_string();
                if name.starts_with('.') {
                    continue;
                }
                let digest = format!(
                    "sha256:{}{}{name}",
                    a.file_name().to_string_lossy(),
                    b.file_name().to_string_lossy()
                );
                if !named.contains(&digest) {
                    found.push(digest);
                }
            }
        }
    }
    found.sort();
    found
}

/// Where the object store keeps the bytes of `digest`.
pub fn object_path(data: &Path, digest: &str) -> std::path::PathBuf {
    let hex = digest.trim_start_matches("sha256:");
    data.join("objects")
        .join("sha256")
        .join(&hex[0..2])
        .join(&hex[2..4])
        .join(&hex[4..])
}

/// Whether an object with `digest` is on disk.
pub fn object_exists(data: &Path, digest: &str) -> bool {
    object_path(data, digest).exists()
}

/// The turn records a store holds, as `(artifact id, digest)`, read off the
/// disk: for a test that edits a store while its provider is stopped, when
/// no `cbr` can fetch anything.
pub fn turn_records_on_disk(data: &Path) -> Vec<(String, String)> {
    let prefix = format!("loop/1:{ITEM}:turn:");
    artifacts(data, "der.")
        .into_iter()
        .filter_map(|(id, record)| {
            let digest = digest_of(&record);
            let bytes = std::fs::read(object_path(data, &digest)).ok()?;
            let sealed = cbr_encoding::parse(&bytes).ok()?;
            let selector = sealed
                .get("question")
                .and_then(|question| question.get("selector"))
                .and_then(Value::as_str)?;
            selector.starts_with(&prefix).then_some((id, digest))
        })
        .collect()
}

// ---- readers ------------------------------------------------------------------------------

/// A grant to the second principal: `evidence.read` over every artifact,
/// the context rights, and the repositories named, with the claim when one
/// is given.
pub fn grant_reading(fixture: &Fixture, id: &str, repositories: &[&str], claim: Option<&str>) {
    let mut rights = vec![
        "evidence.read",
        "context.request",
        "context.read",
        "context.packet.read",
    ];
    let mut resources = vec![
        r#"{"kind":"evidence.artifact"}"#.to_string(),
        r#"{"kind":"context.request"}"#.to_string(),
        r#"{"kind":"context.job"}"#.to_string(),
        r#"{"kind":"context.packet"}"#.to_string(),
    ];
    for repository in repositories {
        resources.push(format!(
            r#"{{"kind":"cbr.repository","id":"{repository}"}}"#
        ));
    }
    if let Some(claim) = claim {
        rights.push("knowledge.read");
        resources.push(format!(r#"{{"kind":"knowledge.claim","id":"{claim}"}}"#));
    }
    fixture.issue_grant(id, &rights, &resources.join(","));
}

/// The error code of a raw JSON-RPC answer, if it is one.
pub fn error_code(answered: &Value) -> Option<String> {
    answered
        .get("error")
        .and_then(|error| error.get("data"))
        .and_then(|data| data.get("code"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// The artifact ids an `evidence.query` listing named, and whether it says
/// it filtered anything.
pub fn listing(answered: &Value) -> (Vec<String>, bool) {
    let result = answered
        .get("result")
        .unwrap_or_else(|| panic!("no result in {answered:?}"));
    let ids = result
        .get("items")
        .and_then(Value::as_array)
        .unwrap_or_default()
        .iter()
        .filter_map(|item| item.get("artifact"))
        .filter_map(|subject| subject.get("id"))
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let filtered = result.get("filtered") == Some(&Value::Bool(true));
    (ids, filtered)
}

// ---- an artifact uploaded by hand ------------------------------------------------------------

/// Upload `bytes` as the owner under the artifact id `id`, over raw frames,
/// through the same prepare, append and seal any client uses — **with no
/// readable set**, since a client has no way to give one. `Err` carries the
/// first refusal.
pub fn upload_as_owner(fixture: &Fixture, id: &str, bytes: &[u8]) -> Result<(), String> {
    use std::io::{BufRead, BufReader, Write};
    let stream = std::os::unix::net::UnixStream::connect(&fixture.socket).expect("connects");
    let mut reader = BufReader::new(stream.try_clone().expect("clone"));
    let mut writer = stream;
    let mut call = |frame: String| -> String {
        writeln!(writer, "{frame}").expect("writes");
        let mut line = String::new();
        reader.read_line(&mut line).expect("reads");
        line
    };
    call(format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"core.authenticate","params":{{"operation":"core.authenticate","message_id":"a","payload":{{"credential":"{CREDENTIAL}"}}}}}}"#
    ));
    call(
        r#"{"jsonrpc":"2.0","id":2,"method":"core.negotiate","params":{"operation":"core.negotiate","message_id":"n","payload":{"caller":{"name":"t","version":"1"},"receive_limits":{"max_frame_bytes":1048576},"profiles":[{"name":"core","majors":[1],"required":true,"required_features":["core.events"],"optional_features":[]},{"name":"evidence","majors":[1],"required":true,"required_features":[],"optional_features":[]}]}}}"#
            .to_string(),
    );
    let digest = cbr_encoding::digest_bytes(bytes);
    let subject = format!(r#"{{"kind":"evidence.artifact","id":"{id}"}}"#);
    let steps = [
        (
            "evidence.upload.prepare",
            0,
            format!(
                r#"{{"digest":"{digest}","size":{},"media_type":"application/json","producer":{{"producer_id":"cbr-cli"}},"source":{{"kind":"file","id":"by-hand"}},"scope":"local","capture":{{"captured_at":"2026-09-26T00:00:00Z","anchors":[]}},"coverage":{{"completeness":"complete"}},"retention_class":"standard"}}"#,
                bytes.len()
            ),
        ),
        (
            "evidence.upload.append",
            1,
            format!(
                r#"{{"offset":0,"data_base64":"{}"}}"#,
                cbr_encoding::encode_base64(bytes)
            ),
        ),
        ("evidence.seal", 2, "{}".to_string()),
    ];
    for (n, (operation, revision, payload)) in steps.iter().enumerate() {
        let envelope = format!(
            r#"{{"operation":"{operation}","message_id":"u{n}","command_id":"{id}.by-hand.{n}","dedupe_generation":1,"subject":{subject},"preconditions":[{{"subject":{subject},"revision":{revision}}}],"requires":[],"payload":{payload}}}"#
        );
        let digest = cbr_encoding::command_digest(
            &cbr_encoding::parse(envelope.as_bytes()).expect("canonical"),
        )
        .expect("digest");
        let envelope = envelope.replacen(
            r#""payload""#,
            &format!(r#""command_digest":"{digest}","payload""#),
            1,
        );
        let answered = call(format!(
            r#"{{"jsonrpc":"2.0","id":{},"method":"{operation}","params":{envelope}}}"#,
            n + 3
        ));
        if !answered.contains("\"result\"") {
            return Err(answered);
        }
    }
    Ok(())
}

// ---- a store edited while its provider is stopped ---------------------------------------------

/// **An upload under an id a loop seals, as a store written before the ids
/// were reserved holds one.** The owner's decision 15 reserves `ckp.`,
/// `lfd.` and `lch.` for CBR's own principal, so a client's
/// `evidence.upload.prepare` under one is refused. What a loop does when
/// its store holds one anyway is still the loop's to get right: the owner
/// uploads `bytes` under a stand-in id while `running` serves, and once it
/// has stopped the row is renamed to `id`. The caller starts it again.
pub fn plant_as_an_upload(fixture: &Fixture, running: Running, id: &str, bytes: &[u8]) {
    let stand_in = format!("planted.{}", id.replace('.', "-"));
    upload_as_owner(fixture, &stand_in, bytes).expect("the owner's upload under a stand-in id");
    running.stop();
    let renamed = store(&fixture.data())
        .execute(
            "UPDATE subjects SET id = ?1 WHERE kind = 'evidence.artifact' AND id = ?2",
            rusqlite::params![id, stand_in],
        )
        .expect("renames the row");
    assert_eq!(renamed, 1, "{stand_in} was not renamed to {id}");
}

/// **Purge `id` as `evidence.purge` would, written while the provider is
/// stopped**, as `derivation_replay` writes a store: the record marked
/// purged and confirmed, and its object gone. A loop keeps advancing on
/// every request a running provider serves, so a purge through the protocol
/// could not be placed between two of its turns.
pub fn purge_while_stopped(data: &Path, id: &str) {
    let (_, record) = artifacts(data, id)
        .into_iter()
        .find(|(found, _)| found == id)
        .unwrap_or_else(|| panic!("no artifact {id}"));
    let digest = digest_of(&record);
    let Value::Object(mut members) = record else {
        panic!("a record is an object")
    };
    members.retain(|(name, _)| name != "purge");
    members.push((
        "purge".into(),
        Value::Object(vec![
            (
                "confirmed_at".into(),
                Value::String("2026-09-26T00:00:00Z".into()),
            ),
            ("released_holds".into(), Value::Array(Vec::new())),
            (
                "requested_at".into(),
                Value::String("2026-09-26T00:00:00Z".into()),
            ),
        ]),
    ));
    let value =
        String::from_utf8(cbr_encoding::to_canonical(&Value::Object(members))).expect("utf-8");
    let updated = store(data)
        .execute(
            "UPDATE subjects SET value = ?1 WHERE kind = 'evidence.artifact' AND id = ?2",
            rusqlite::params![value, id],
        )
        .expect("updates the row");
    assert_eq!(updated, 1, "{id} was not updated");
    std::fs::remove_file(object_path(data, &digest)).expect("removes the object");
}

/// **Rewrite the row of subject `kind`/`id` while the provider is
/// stopped**: `edit` changes its value in place, and the revision stays,
/// so the provider finds the edited value where it left the old one.
pub fn edit_while_stopped(data: &Path, kind: &str, id: &str, edit: impl FnOnce(&mut Value)) {
    let value: String = store(data)
        .query_row(
            "SELECT value FROM subjects WHERE kind = ?1 AND id = ?2",
            rusqlite::params![kind, id],
            |row| row.get(0),
        )
        .unwrap_or_else(|_| panic!("no {kind} {id}"));
    let mut record = cbr_encoding::parse(value.as_bytes()).expect("a canonical record");
    edit(&mut record);
    let updated = store(data)
        .execute(
            "UPDATE subjects SET value = ?1 WHERE kind = ?2 AND id = ?3",
            rusqlite::params![
                String::from_utf8(cbr_encoding::to_canonical(&record)).expect("utf-8"),
                kind,
                id
            ],
        )
        .expect("updates the row");
    assert_eq!(updated, 1, "{kind} {id} was not updated");
}

/// **Delete artifact `id`'s row and its object while the provider is
/// stopped**: a store that never sealed it, as far as anything reading the
/// store can tell.
pub fn delete_while_stopped(data: &Path, id: &str) {
    let (_, record) = artifacts(data, id)
        .into_iter()
        .find(|(found, _)| found == id)
        .unwrap_or_else(|| panic!("no artifact {id}"));
    let deleted = store(data)
        .execute(
            "DELETE FROM subjects WHERE kind = 'evidence.artifact' AND id = ?1",
            [id],
        )
        .expect("deletes the row");
    assert_eq!(deleted, 1, "{id} was not deleted");
    std::fs::remove_file(object_path(data, &digest_of(&record))).expect("removes the object");
}

/// Put `bytes` in the object store while the provider is stopped, where
/// the provider looks for them by their digest, and return that digest.
pub fn publish_while_stopped(data: &Path, bytes: &[u8]) -> String {
    let digest = cbr_encoding::digest_bytes(bytes);
    let path = object_path(data, &digest);
    std::fs::create_dir_all(path.parent().expect("an object has a directory")).expect("creates");
    std::fs::write(&path, bytes).expect("writes the object");
    digest
}

/// The bytes an artifact's record names, read off the disk and parsed.
pub fn sealed_on_disk(data: &Path, record: &Value) -> Value {
    let bytes = std::fs::read(object_path(data, &digest_of(record))).expect("the object");
    cbr_encoding::parse(&bytes).expect("canonical JSON")
}

/// The member at `path` of an object, to change in place; the last name is
/// added when it is absent.
pub fn member_at<'a>(value: &'a mut Value, path: &[&str]) -> &'a mut Value {
    let mut current = value;
    for name in path {
        let Value::Object(members) = current else {
            panic!("{name}: not in an object")
        };
        if !members.iter().any(|(member, _)| member == name) {
            members.push(((*name).to_string(), Value::Null));
        }
        current = &mut members
            .iter_mut()
            .find(|(member, _)| member == name)
            .expect("just added")
            .1;
    }
    current
}

/// Remove member `name` of an object, if it has one.
pub fn remove_member(value: &mut Value, name: &str) {
    if let Value::Object(members) = value {
        members.retain(|(member, _)| member != name);
    }
}

/// **The checkpoint a loop seals before its first turn**, as `(id, the
/// sealed checkpoint)`: the one whose working state has read nothing.
pub fn first_checkpoint(data: &Path) -> (String, Value) {
    artifacts(data, "ckp.")
        .into_iter()
        .map(|(id, record)| (id, sealed_on_disk(data, &record)))
        .find(|(_, sealed)| {
            sealed
                .get("working")
                .and_then(|working| working.get("inspected"))
                .and_then(Value::as_array)
                .is_some_and(<[Value]>::is_empty)
        })
        .expect("the checkpoint sealed with the plan")
}

/// The turn a loop's turn record answered, read off the disk.
pub fn turn_of(data: &Path, id: &str) -> Option<usize> {
    let prefix = format!("loop/1:{ITEM}:turn:");
    let (_, record) = artifacts(data, id)
        .into_iter()
        .find(|(found, _)| found == id)?;
    let bytes = std::fs::read(object_path(data, &digest_of(&record))).ok()?;
    let sealed = cbr_encoding::parse(&bytes).ok()?;
    sealed
        .get("question")
        .and_then(|question| question.get("selector"))
        .and_then(Value::as_str)?
        .strip_prefix(&prefix)?
        .parse()
        .ok()
}
