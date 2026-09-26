//! **The provider's half of m5b's loop**: asking, sealing and committing, one
//! turn per tick. What a turn is shown, how its answer is read and what its
//! checkpoint holds are [`crate::investigation`]'s; this is where they meet
//! the store, the work pool and the ledger.
//!
//! # A separate step, one turn a tick
//!
//! The compile emits a `loop` step after its own items and discovery, just
//! before `publish`. Each tick the step runs at most one turn and commits it
//! in the tick's one atomic batch — the turn's record, the chunk it read,
//! its checkpoint and the loop record's pointer — so nothing the compile
//! already answered is asked again between turns, and a kill at any point
//! leaves either the whole turn or none of it. A turn still running holds
//! the step without an error, so the tick's deadline check still runs.
//!
//! # A tick the publication guard refuses
//!
//! The turn's batch is the tick's, which commits only once every packet the
//! tick publishes has passed the guard ([`Provider::seal_packets`]), so a
//! refused tick commits nothing of the loop either. A tick that asks or
//! answers a turn publishes nothing: the step holds the job, and the
//! deadline, the one publication past it, is checked by the turn first.
//! What of the loop can share a tick with a packet is its start, an ending
//! decided before anything is asked, and a finished loop's sections. A
//! refused tick drops them with its batch, and leaves the object of a
//! checkpoint it sealed to the start-time collection pass, as it does a
//! derivation's. The finding is sealed before any job advances
//! ([`Provider::apply_loop_commits`]), in commits of its own, so a refusal
//! later in the tick never reaches it. The job then ends from what is
//! stored ([`Provider::end_refused_job`]), and its loop with it
//! ([`Provider::loop_ended_with`]).
//!
//! # The loop record
//!
//! A store-internal subject of kind [`crate::investigation::RECORD_KIND`],
//! apart from any one request: who started it and who subscribes, its
//! basis, question, source, readable set and limits, how many turns it has
//! taken, the checkpoint it stands on, its state, the commit it recorded,
//! whether that commit applied, and why it ended. **Resume reads the record,
//! then the checkpoint it names, then the next chunk from the pinned tree**,
//! checked against the plan sealed in checkpoint 0; it never reads a
//! recorded exchange or an earlier turn's record.
//!
//! # The commit
//!
//! A finished loop records the commands that seal its finding **before any
//! is sent** — command ids, preconditions, generation — and the next tick
//! sends exactly those, through the evidence upload path, as CBR's own
//! principal ([`Provider::commit_as_cbr`]). After a restart the recorded
//! commands are sent again and never rebuilt, so deduplication answers each
//! from what it stored. `inferred` sections are carried only once every one
//! of them has been acknowledged.

use cbr_encoding::Value;

use super::{Assist, Frontier, Link, Tick, TickError, parse_record};
use crate::context::{self, REQUEST, at, int, key, list, object, set, string, text};
use crate::errors::ProtocolError;
use crate::investigation::{self as inv, Accounting, Checkpoint, Working};
use crate::provider::Provider;
use crate::store::{Change, ProviderWrite, SubjectKey};

/// The selector a turn's question is recorded under: the loop's format, its
/// item and the turn, so a record says which turn of which item it answers.
/// **Unambiguous**: the turn is digits alone, so the last `:turn:` ends the
/// item, whatever the item holds.
fn selector(item: &str, turn: usize) -> String {
    format!("loop/1:{item}:turn:{turn}")
}

fn record_key(id: &str) -> SubjectKey {
    key(inv::RECORD_KIND, id)
}

/// Mark a loop record ended, and why. An ended loop commits nothing unless
/// it ended by finishing and its commit applied.
fn end(record: &mut Value, reason: &str) {
    set(record, "state", string("ended"));
    set(record, "ended", object(vec![("reason", string(reason))]));
}

/// The strings of a job member.
fn strings(job: &Value, member: &str) -> Vec<String> {
    list(job, &[member])
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

/// The support ids a finding cites, each once, in the order written: a
/// section cites a chunk once however often the model named it.
fn cited(support: &[String]) -> Vec<&str> {
    let mut once: Vec<&str> = Vec::new();
    for id in support {
        if !once.contains(&id.as_str()) {
            once.push(id);
        }
    }
    once
}

/// What a store holds under a checkpoint's id
/// ([`Provider::sealed_checkpoint`]).
enum Sealed {
    /// Nothing: the state is not yet sealed.
    Nothing,
    /// A loop's state: the digest of its bytes, and the state they hold.
    State(String, Box<Checkpoint>),
    /// Something that is not a loop's state, which a loop may not stand on
    /// and cannot seal its own state beside: [`inv::CHECKPOINT_DIVERGED`].
    NotAState,
}

impl Provider {
    /// **The `loop` step**: start the loop if it has no record, take one
    /// turn if it is running, and once it has ended carry its findings.
    /// Returns whether the step is done and the cursor may move on.
    pub(super) fn loop_step(
        &self,
        job: &mut Value,
        argument: &Value,
        tick: &mut Tick,
    ) -> Result<bool, TickError> {
        let id = text(argument, &["id"]).to_string();
        if self.tick_record(tick, inv::RECORD_KIND, &id)?.is_none() {
            self.start_loop(job, argument, tick)?;
        }
        let Some((_, mut record)) = self.tick_record(tick, inv::RECORD_KIND, &id)? else {
            return Err(TickError::Protocol(ProtocolError::new_internal_error()));
        };
        // **Only the job's own record is acted on**, the one `start_loop`
        // writes: another's is neither advanced, ended nor carried, and the
        // job says why its loop did not run.
        let job_id = self.loop_job(tick, job)?;
        if !inv::owned_by(&record, &job_id, text(argument, &["item"])) {
            eprintln!(
                "cbr-provider: loop {id}: its record names another job or item; the loop does \
                 not run, and the record is left as it is"
            );
            context::set_in(job, "loop", "refused", string(inv::NOT_ITS_OWN));
            return Ok(true);
        }
        match text(&record, &["state"]) {
            "ended" => {
                // **Carried only once the commit applied**, or, in a rebuild,
                // once the loop finished: a rebuild commits nothing and
                // publishes what it reproduced.
                let finished = text(&record, &["ended", "reason"]) == inv::FINISHED;
                let rebuilt = at(&record, &["rebuilt"]) == &Value::Bool(true);
                if finished && (at(&record, &["committed"]) == &Value::Bool(true) || rebuilt) {
                    self.push_sections(tick, job, &record)?;
                }
                Ok(true)
            }
            // The recorded commit is sent at the start of the next tick.
            "committing" => Ok(false),
            _ => {
                self.take_turn(job, &id, &mut record, tick)?;
                Ok(false)
            }
        }
    }

    /// The id of the job a loop step runs in, as a loop record names it:
    /// the job of the request that started the job, which for a loop's job
    /// is its only request.
    fn loop_job(&self, tick: &Tick, job: &Value) -> Result<String, TickError> {
        let request = strings(job, "requests")
            .first()
            .cloned()
            .unwrap_or_default();
        Ok(self
            .tick_record(tick, REQUEST, &request)?
            .map(|(_, record)| text(&record, &["job"]).to_string())
            .unwrap_or_default())
    }

    /// Write the loop's record, and seal checkpoint 0 with the plan in it —
    /// or, for a loop that cannot start, write the record ended and say why.
    fn start_loop(&self, job: &Value, argument: &Value, tick: &mut Tick) -> Result<(), TickError> {
        let id = text(argument, &["id"]).to_string();
        let item_id = text(argument, &["item"]).to_string();
        let budget = inv::LoopBudget {
            turns: inv::LOOP_MAX_TURNS,
            units: u64::try_from(int(argument, &["units"])).unwrap_or(0),
        };
        let item = list(job, &["items"])
            .iter()
            .find(|item| text(item, &["item_id"]) == item_id)
            .cloned()
            .unwrap_or(Value::Null);
        let repository = text(&item, &["check", "repository"]).to_string();
        let path = text(&item, &["check", "path"]).to_string();
        let view = strings(job, "view");
        let claims = strings(job, "readable_claims");
        let request = strings(job, "requests")
            .first()
            .cloned()
            .unwrap_or_default();
        let request_record = self
            .tick_record(tick, REQUEST, &request)?
            .map_or(Value::Null, |(_, record)| record);
        let tree = list(job, &["basis", "repositories"])
            .iter()
            .find(|entry| text(entry, &["id"]) == repository)
            .map(|entry| text(entry, &["tree"]).to_string())
            .unwrap_or_default();
        let rebuilt = self
            .model
            .as_ref()
            .is_some_and(|serving| matches!(serving.wire, crate::provider::Wire::Replay));
        // **The loop's readable set is the job's**, resolved at the command
        // where the grant is. A loop shows a model repository text and no
        // evidence artifact, so it names none.
        let under = crate::derivation::readable_under(&view, &claims, &[]);
        let mut record = object(vec![
            ("id", string(&id)),
            ("format", string("cbr-loop/1")),
            ("procedure", string(inv::INVESTIGATE)),
            (
                "started_by",
                object(vec![
                    ("kind", string(inv::BY_SUBMISSION)),
                    ("request", string(&request)),
                    ("item", string(&item_id)),
                ]),
            ),
            ("subscribers", Value::Array(vec![string(&request)])),
            ("job", string(text(&request_record, &["job"]))),
            ("request", string(&request)),
            ("item", string(&item_id)),
            ("basis", at(job, &["basis"]).clone()),
            (
                "question",
                string(text(&request_record, &["consumer", "task"])),
            ),
            ("readable_under", under),
            (
                "limits",
                object(vec![
                    ("turns", Value::Int(budget.turns as i64)),
                    ("units", Value::Int(budget.units as i64)),
                    ("floor", Value::Int(inv::LOOP_FLOOR_TURNS as i64)),
                ]),
            ),
            ("turn", Value::Int(0)),
            ("stalled", Value::Int(0)),
            ("checkpoint", Value::Null),
            ("state", string("running")),
            ("rebuilt", Value::Bool(rebuilt)),
            ("pending_commit", Value::Null),
            ("committed", Value::Bool(false)),
            ("ended", Value::Null),
        ]);
        match self.loop_source(&view, &repository, &tree, &path)? {
            None => end(&mut record, inv::SOURCE_ABSENT),
            Some((read_path, blob, bytes)) => {
                let chunks = inv::plan(&bytes);
                let digest = inv::plan_digest(&bytes, &chunks);
                set(
                    &mut record,
                    "source",
                    object(vec![
                        ("repository", string(&repository)),
                        ("tree", string(&tree)),
                        ("path", string(&read_path)),
                        ("blob", string(&blob)),
                    ]),
                );
                set(
                    &mut record,
                    "plan",
                    object(vec![
                        ("digest", string(&digest)),
                        ("chunks", Value::Int(chunks.len() as i64)),
                    ]),
                );
                if !budget.starts() {
                    // **Below its floor a loop is not started**: no turn, no
                    // checkpoint, and the limit that stopped it named.
                    end(&mut record, inv::BUDGET_EXHAUSTED);
                } else if chunks.is_empty() {
                    end(&mut record, inv::PLAN_COMPLETE);
                } else {
                    let working = Working {
                        goal: text(&request_record, &["consumer", "task"]).to_string(),
                        basis: inv::Basis::pinned(at(job, &["basis"]), &repository),
                        // Nothing sets a constraint in m5b; `tests.rs`
                        // sizes the checkpoint with none.
                        constraints: Vec::new(),
                        artifacts: vec![crate::compiler::artifact_id(&blob)],
                        inspected: Vec::new(),
                        pending: inv::Pending {
                            next: 1,
                            of: chunks.len(),
                            plan: digest,
                        },
                        turns_remaining: budget.allowed(),
                        findings: Vec::new(),
                        hypotheses: Vec::new(),
                        unresolved: Vec::new(),
                    };
                    let checkpoint = Checkpoint {
                        working,
                        accounting: Accounting {
                            calls: 0,
                            tokens: 0,
                            repairs: 0,
                            turn_records: Vec::new(),
                            made_at: tick.now.clone(),
                        },
                    };
                    match self.seal_checkpoint(tick, &record, &checkpoint, 0)? {
                        Ok(pointer) => set(&mut record, "checkpoint", pointer),
                        Err(reason) => end(&mut record, reason),
                    }
                }
            }
        }
        self.tick_save(tick, &record_key(&id), &record)?;
        Ok(())
    }

    /// The file a loop reads: the path it names at the pinned tree, through
    /// a link the way an item's source is, bounded before it is read. `None`
    /// when there is no such file for this job — outside the view, absent,
    /// a broken link, or too large to cite — which is one answer for all of
    /// them, as an item's is.
    fn loop_source(
        &self,
        view: &[String],
        repository: &str,
        tree: &str,
        path: &str,
    ) -> Result<Option<(String, String, Vec<u8>)>, TickError> {
        if !view.iter().any(|id| id == repository) {
            return Ok(None);
        }
        let Some(checkout) = self
            .store
            .repository_checkout(repository)
            .map_err(|_| ProtocolError::new_internal_error())?
        else {
            return Ok(None);
        };
        let frontier = Frontier {
            repository: repository.to_string(),
            tree: tree.to_string(),
            checkout,
        };
        let read = match self.follow_link(&frontier, path) {
            Link::Direct => path.to_string(),
            Link::Followed { target } => target,
            Link::Broken { .. } | Link::Absent => return Ok(None),
        };
        let Ok(entries) = cbr_identity::tree_entries(&frontier.checkout, tree) else {
            return Ok(None);
        };
        let Some(entry) = entries.into_iter().find(|entry| entry.path == read) else {
            return Ok(None);
        };
        let Ok(Some(bytes)) = cbr_identity::read_blob_bounded(
            &frontier.checkout,
            &entry.blob,
            cbr_memory::index::MAX_BLOB_BYTES as u64,
        ) else {
            return Ok(None);
        };
        Ok(Some((read, entry.blob, bytes)))
    }

    /// The bytes of the file a running loop reads, by the blob its record
    /// names: the tree is pinned, so the blob is the file.
    fn loop_bytes(&self, record: &Value) -> Result<Option<Vec<u8>>, TickError> {
        let repository = text(record, &["source", "repository"]);
        let Some(checkout) = self
            .store
            .repository_checkout(repository)
            .map_err(|_| ProtocolError::new_internal_error())?
        else {
            return Ok(None);
        };
        Ok(cbr_identity::read_blob_bounded(
            &checkout,
            text(record, &["source", "blob"]),
            cbr_memory::index::MAX_BLOB_BYTES as u64,
        )
        .ok()
        .flatten())
    }

    /// **The checkpoint a loop record stands on, read back — the fifth
    /// door.** A loop is resumed only for a job the set sealed on its record
    /// covers, and one sealed with no set for none ([`inv::may_resume`]).
    /// In m5b the job resuming a loop is the job that started it, so the
    /// door is shut only on a record without a set; m5f's starters are what
    /// bring a second reader to it, and `investigation::tests` holds both
    /// arms until then.
    ///
    /// **The checkpoint is named by this loop and its working state**
    /// ([`Checkpoint::id`]), so its bytes are ones this loop sealed, never
    /// another's that reached the same state, and
    /// [`Self::sealed_checkpoint`] holds them to that state. **A rebuild
    /// alone stands on another loop's**, the live one's it reproduced
    /// ([`Self::live_checkpoint`]), which its pointer names.
    fn loop_checkpoint(
        &self,
        tick: &Tick,
        record: &Value,
        job: &Value,
    ) -> Result<Result<Checkpoint, &'static str>, TickError> {
        if !inv::may_resume(
            record.get("readable_under"),
            &strings(job, "view"),
            &strings(job, "readable_claims"),
            &strings(job, "readable_evidence"),
        ) {
            return Ok(Err("derivation_outside_readable_set"));
        }
        let id = text(record, &["checkpoint", "id"]);
        let digest = text(record, &["checkpoint", "digest"]);
        let own = text(record, &["id"]);
        let owner = text(record, &["checkpoint", "loop"]);
        let rebuilt = at(record, &["rebuilt"]) == &Value::Bool(true);
        if owner != own && !rebuilt {
            return Ok(Err(inv::CHECKPOINT_DIVERGED));
        }
        Ok(match self.sealed_checkpoint(tick, id, owner)? {
            // The bytes the loop's pointer names, and no others.
            Sealed::State(sealed, checkpoint) if sealed == digest => Ok(*checkpoint),
            _ => Err(inv::CHECKPOINT_DIVERGED),
        })
    }

    /// **In a rebuild, the live loop's checkpoint holding `checkpoint`'s
    /// state**: a rebuild is another request, so another loop, and each
    /// loop names its own checkpoints; the state a rebuild reaches is
    /// compared with those of every loop that ran live, under that loop's
    /// id. `None` when no live loop sealed it, which is a divergence.
    /// Several may hold it — the same state — and the first by id is taken.
    ///
    /// **Standing on it shows the rebuild nothing it did not reach**: the
    /// id binds the working state, which the rebuild computed from answers
    /// its own readable set let it read (the fourth door), and the live
    /// loop's accounting it carries is neither shown nor sealed, since a
    /// rebuild seals no checkpoint.
    fn live_checkpoint(
        &self,
        tick: &Tick,
        record: &Value,
        checkpoint: &Checkpoint,
    ) -> Result<Option<(String, String, String)>, TickError> {
        let own = self.loop_record_id(record);
        for (live, value) in self.store.subjects_of_kind(inv::RECORD_KIND)? {
            if live == own || at(&parse_record(&value)?, &["rebuilt"]) == &Value::Bool(true) {
                continue;
            }
            let id = checkpoint.id(&live);
            if let Sealed::State(digest, _) = self.sealed_checkpoint(tick, &id, &live)? {
                return Ok(Some((live, id, digest)));
            }
        }
        Ok(None)
    }

    /// **What is sealed under a checkpoint's id, and whether it is a state
    /// a loop may stand on.** Both a resume and a checkpoint about to be
    /// sealed ask this, a rebuild's included, so a rebuilt state is
    /// compared with the sealed one here.
    ///
    /// Four things make it a loop's. It is **sealed**, and **not purged**:
    /// a purge destroys evidence, and a loop standing on a purged state
    /// would carry what somebody ordered destroyed. It carries a **readable
    /// set**, as everything a loop seals does from its first revision, so
    /// one without it is a client's upload or a defect's. And its bytes are
    /// **the working state its id names**: the id is the digest of `loop`
    /// beside that state's, and anything else under it — a client that
    /// worked out a loop's first state and sealed other bytes there first,
    /// or bytes changed at rest — is not this state, however well its
    /// digests agree with it.
    fn sealed_checkpoint(&self, tick: &Tick, id: &str, loop_id: &str) -> Result<Sealed, TickError> {
        let artifact_key = crate::evidence::artifact_key(id);
        let sealed = match tick.batch.written(&artifact_key) {
            Some(write) => Some(parse_record(&write.value)?),
            None => self
                .store
                .subject(&artifact_key)?
                .map(|state| parse_record(&state.value))
                .transpose()?,
        };
        let Some(sealed) = sealed else {
            return Ok(Sealed::Nothing);
        };
        if text(&sealed, &["state"]) != "sealed"
            || !context::is_null(at(&sealed, &["purge"]))
            || context::is_null(at(&sealed, &["readable_under"]))
        {
            return Ok(Sealed::NotAState);
        }
        let digest = text(&sealed, &["descriptor", "digest"]).to_string();
        Ok(self
            .store
            .read_object(&digest)?
            .filter(|bytes| cbr_encoding::digest_bytes(bytes) == digest)
            .and_then(|bytes| Checkpoint::from_bytes(&bytes))
            .filter(|checkpoint| checkpoint.id(loop_id) == id)
            .map_or(Sealed::NotAState, |checkpoint| {
                Sealed::State(digest, Box::new(checkpoint))
            }))
    }

    /// **Seal a checkpoint**, under the loop's readable set, and return the
    /// pointer the loop record keeps: its id and the digest of its bytes.
    ///
    /// The id is the loop's and the working part's ([`Checkpoint::id`]), so
    /// a checkpoint whose state this loop already sealed is that one, and
    /// is not sealed again — if it is a loop's and holds that state
    /// ([`Self::sealed_checkpoint`]), and otherwise the loop cannot seal its
    /// state under its id and ends [`inv::CHECKPOINT_DIVERGED`]. **In a
    /// rebuild nothing is sealed**: a rebuilt state is the one a live run
    /// sealed, under that run's loop ([`Self::live_checkpoint`]), or a
    /// divergence, never a checkpoint to add. The pointer names the loop
    /// whose checkpoint it is. `turn` is the turn it records, and 0 for the
    /// plan's own; only a turn's pauses at the barrier.
    fn seal_checkpoint(
        &self,
        tick: &mut Tick,
        record: &Value,
        checkpoint: &Checkpoint,
        turn: usize,
    ) -> Result<Result<Value, &'static str>, TickError> {
        let pointer = |owner: &str, id: &str, digest: &str| {
            object(vec![
                ("id", string(id)),
                ("digest", string(digest)),
                ("loop", string(owner)),
            ])
        };
        if at(record, &["rebuilt"]) == &Value::Bool(true) {
            return Ok(match self.live_checkpoint(tick, record, checkpoint)? {
                Some((live, id, digest)) => Ok(pointer(&live, &id, &digest)),
                None => Err(inv::CHECKPOINT_DIVERGED),
            });
        }
        let loop_id = self.loop_record_id(record);
        let id = checkpoint.id(&loop_id);
        let artifact_key = crate::evidence::artifact_key(&id);
        match self.sealed_checkpoint(tick, &id, &loop_id)? {
            Sealed::State(digest, _) => return Ok(Ok(pointer(&loop_id, &id, &digest))),
            Sealed::NotAState => return Ok(Err(inv::CHECKPOINT_DIVERGED)),
            Sealed::Nothing => {}
        }
        let bytes = match checkpoint.sealable() {
            Ok(bytes) => bytes,
            Err(reason) => return Ok(Err(reason)),
        };
        let digest = cbr_encoding::digest_bytes(&bytes);
        let payload = self.loop_descriptor(
            record,
            &digest,
            bytes.len(),
            inv::CHECKPOINT_SOURCE_KIND,
            "application/json",
            &tick.now,
        );
        let descriptor = crate::evidence::parse_descriptor(&payload, &self.config.provider_id)?;
        self.store.publish_object(&digest, &bytes)?;
        if turn > 0 {
            crate::barriers::pause(crate::barriers::LOOP_CHECKPOINT_AFTER_OBJECT);
        }
        let sealed = object(vec![
            ("descriptor", descriptor),
            ("state", string("sealed")),
            ("staged_at", string(&tick.now)),
            ("readable_under", at(record, &["readable_under"]).clone()),
        ]);
        let revision = self.tick_save(tick, &artifact_key, &sealed)?;
        tick.batch.event(
            &artifact_key,
            revision,
            "evidence.artifact.sealed",
            object(vec![
                ("digest", string(&digest)),
                ("size", Value::Int(bytes.len() as i64)),
            ]),
        );
        Ok(Ok(pointer(&loop_id, &id, &digest)))
    }

    /// The descriptor of an artifact a loop seals: produced by the loop, in
    /// the job's scope, anchored to the job and the request, retained as a
    /// derivation is.
    fn loop_descriptor(
        &self,
        record: &Value,
        digest: &str,
        size: usize,
        kind: &str,
        media_type: &str,
        captured_at: &str,
    ) -> Value {
        let loop_id = self.loop_record_id(record);
        object(vec![
            ("digest", string(digest)),
            ("size", Value::Int(size as i64)),
            ("media_type", string(media_type)),
            (
                "producer",
                object(vec![("producer_id", string(inv::PRODUCER))]),
            ),
            (
                "source",
                object(vec![("kind", string(kind)), ("id", string(&loop_id))]),
            ),
            ("scope", string(text(record, &["job"]))),
            (
                "capture",
                object(vec![
                    ("captured_at", string(captured_at)),
                    (
                        "anchors",
                        Value::Array(vec![
                            object(vec![
                                ("kind", string("context_job")),
                                ("id", string(text(record, &["job"]))),
                            ]),
                            object(vec![
                                ("kind", string("context_request")),
                                ("id", string(text(record, &["request"]))),
                            ]),
                        ]),
                    ),
                ]),
            ),
            (
                "coverage",
                object(vec![("completeness", string("complete"))]),
            ),
            ("retention_class", string(inv::RETENTION_CLASS)),
        ])
    }

    /// A loop record's own id, which it carries.
    fn loop_record_id(&self, record: &Value) -> String {
        text(record, &["id"]).to_string()
    }

    /// Seal the bytes a turn read as an artifact of their own, so that a
    /// finding's citation expands to exactly the chunk its support names.
    /// Readable by whoever may read the repository they came from.
    fn seal_chunk(
        &self,
        tick: &mut Tick,
        record: &Value,
        read: &inv::Inspected,
        bytes: &[u8],
    ) -> Result<(), TickError> {
        let repository = text(record, &["source", "repository"]);
        let tree = text(record, &["source", "tree"]);
        let id = inv::chunk_artifact(repository, tree, &read.path, read);
        let artifact_key = crate::evidence::artifact_key(&id);
        if self.store.revision(&artifact_key)? != 0 || tick.batch.written(&artifact_key).is_some() {
            return Ok(());
        }
        let payload = object(vec![
            ("digest", string(&read.digest)),
            ("size", Value::Int(bytes.len() as i64)),
            ("media_type", string(crate::compiler::SOURCE_MEDIA_TYPE)),
            (
                "producer",
                object(vec![("producer_id", string(inv::PRODUCER))]),
            ),
            (
                "source",
                object(vec![
                    ("kind", string(inv::CHUNK_SOURCE_KIND)),
                    ("id", string(&read.path)),
                ]),
            ),
            ("scope", string(repository)),
            (
                "capture",
                object(vec![
                    ("captured_at", string(&tick.now)),
                    (
                        "anchors",
                        Value::Array(vec![
                            object(vec![("kind", string("git_tree")), ("id", string(tree))]),
                            object(vec![
                                ("kind", string("repository")),
                                ("id", string(repository)),
                            ]),
                            object(vec![("kind", string("path")), ("id", string(&read.path))]),
                        ]),
                    ),
                ]),
            ),
            (
                "coverage",
                object(vec![("completeness", string("complete"))]),
            ),
            ("retention_class", string("context-source")),
        ]);
        let descriptor = crate::evidence::parse_descriptor(&payload, &self.config.provider_id)?;
        self.store.publish_object(&read.digest, bytes)?;
        let sealed = object(vec![
            ("descriptor", descriptor),
            ("state", string("sealed")),
            ("staged_at", string(&tick.now)),
            (
                "readable_under",
                crate::derivation::readable_under(&[repository.to_string()], &[], &[]),
            ),
        ]);
        let revision = self.tick_save(tick, &artifact_key, &sealed)?;
        tick.batch.event(
            &artifact_key,
            revision,
            "evidence.artifact.sealed",
            object(vec![
                ("digest", string(&read.digest)),
                ("size", Value::Int(bytes.len() as i64)),
            ]),
        );
        Ok(())
    }

    /// **One turn**, or as much of one as this tick has: the limits checked
    /// before it is asked, the question put or answered from its record, and
    /// once answered, one batch — its record, the chunk, its checkpoint and
    /// the loop's pointer — with what ends the loop decided by code.
    fn take_turn(
        &self,
        job: &Value,
        id: &str,
        record: &mut Value,
        tick: &mut Tick,
    ) -> Result<(), TickError> {
        let finish = |provider: &Provider, record: &mut Value, tick: &mut Tick, reason: &str| {
            end(record, reason);
            provider
                .tick_save(tick, &record_key(id), record)
                .map(|_| ())
        };
        let Some(serving) = self.model.clone() else {
            // A launch with no model runtime cannot ask the turn it owes.
            return Ok(finish(self, record, tick, "model_not_sent")?);
        };
        let taken = inv::number(record, "turn");
        let budget = inv::LoopBudget {
            turns: u64::try_from(int(record, &["limits", "turns"])).unwrap_or(0),
            units: u64::try_from(int(record, &["limits", "units"])).unwrap_or(0),
        };
        if let Some(reason) = budget.ended(taken) {
            return Ok(finish(self, record, tick, reason)?);
        }
        let request = text(record, &["request"]).to_string();
        let request_record = self
            .tick_record(tick, REQUEST, &request)?
            .map_or(Value::Null, |(_, record)| record);
        let deadline = text(&request_record, &["limits", "deadline"]).to_string();
        if tick.now.as_str() >= deadline.as_str() {
            return Ok(finish(self, record, tick, inv::DEADLINE_PASSED)?);
        }
        let checkpoint = match self.loop_checkpoint(tick, record, job)? {
            Ok(checkpoint) => checkpoint,
            Err(reason) => return Ok(finish(self, record, tick, reason)?),
        };
        let working = checkpoint.working;
        // **The next chunk from the tree, checked against the plan** the
        // checkpoint was sealed with.
        let Some(bytes) = self.loop_bytes(record)? else {
            return Ok(finish(self, record, tick, inv::SOURCE_ABSENT)?);
        };
        let chunks = inv::plan(&bytes);
        if inv::plan_digest(&bytes, &chunks) != working.pending.plan {
            return Ok(finish(self, record, tick, inv::PLAN_DIVERGED)?);
        }
        let k = working.pending.next;
        let Some(chunk) = chunks.get(k.wrapping_sub(1)).cloned() else {
            return Ok(finish(self, record, tick, inv::PLAN_COMPLETE)?);
        };
        let chunk_bytes = &bytes[chunk.start_byte..chunk.end_byte];
        let chunk_text = String::from_utf8_lossy(chunk_bytes).to_string();
        let read = inv::read_ids(k);
        let path = text(record, &["source", "path"]).to_string();
        let item = text(record, &["item"]).to_string();
        let job_id = text(record, &["job"]).to_string();
        let task = text(&request_record, &["consumer", "task"]).to_string();
        let body = inv::turn(&serving.model, &task, &working, &chunk_text, &read);
        let offered = crate::derivation::offered(&[crate::selection::Candidate {
            id: inv::chunk_id(k),
            kind: crate::selection::KIND_SPAN,
            path: path.clone(),
            start_line: chunk.start_line,
            end_line: chunk.end_line,
            text: chunk_text,
        }]);
        let context_digest = working.digest();
        let selector = selector(&item, k);
        let question = crate::derivation::Question {
            model: &serving.model,
            dialect: serving.dialect.name(),
            task: &task,
            selector: &selector,
            offered: &offered,
            context: Some(&context_digest),
        };
        let view = strings(job, "view");
        let claims = strings(job, "readable_claims");
        let evidence = strings(job, "readable_evidence");
        let assist = Assist {
            job: &job_id,
            request: &request,
            task: &task,
            investigation: 0,
            asked: std::cell::RefCell::new(Vec::new()),
            deadline: &deadline,
            now: tick.now.clone(),
            view: &view,
            claims: &claims,
            evidence: &evidence,
        };

        // ---- the answer: from its record in a rebuild, else asked -------
        let mut spent: Option<(Value, String)> = None;
        let answer = if matches!(serving.wire, crate::provider::Wire::Replay) {
            match self.retained(&question.digest(), &assist, true)? {
                Some(answer) => answer,
                None => crate::derivation::Answer::Unmet(crate::derivation::NOT_RETAINED),
            }
        } else {
            let key = format!("model:{job_id}:{request}:loop:{id}:turn:{k}:{context_digest}");
            // **The job's ceiling, checked against this turn's worst case
            // before it is asked**, so the loop stops first and says why
            // rather than have the ledger refuse the turn. That holds while
            // nothing else reserves on the job between this check and the
            // turn's admission; the ledger still enforces the ceiling if
            // something does. The turn is asked under serving's counting
            // (`Serving::ask_serving`), the only counting `question_worst`
            // bounds. A turn already in flight was checked when it started,
            // and its own reservation now counts against the job.
            if !self.work.holds(&key) {
                let ledger = crate::budget::Ledger::new(self.store.connection());
                let job_spend = ledger
                    .spend(&tick.now, &job_id)
                    .map_err(|_| ProtocolError::new_internal_error())?
                    .job;
                if !inv::fits_the_job(job_spend, &body, serving.dialect) {
                    return Ok(finish(self, record, tick, inv::JOB_OVER_CEILING)?);
                }
            }
            let pool_deadline = crate::clock::unix_of(&deadline)
                .zip(crate::clock::unix_of(&tick.now))
                .map(|(deadline, now)| {
                    std::time::Instant::now()
                        + std::time::Duration::from_secs(deadline.saturating_sub(now))
                });
            let asking = || {
                let serving = std::sync::Arc::clone(&serving);
                let (job, request, item) = (job_id.clone(), request.clone(), item.clone());
                let (task, selector, now) = (task.clone(), selector.clone(), tick.now.clone());
                let (offered, context_digest, read) =
                    (offered.clone(), context_digest.clone(), read.clone());
                let body = body.clone();
                let beside = self.store.open_beside();
                move || {
                    let beside = beside.map_err(|_| "store_unavailable")?;
                    let started = std::time::Instant::now();
                    let outcome = serving.ask_serving(&beside, &now, &job, &request, &body);
                    let latency_ms =
                        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    let (answer, cost) = crate::derivation::taken(outcome, |reply| {
                        match inv::answered(reply, &read) {
                            Ok(answer) => crate::derivation::Answer::Turn(answer),
                            Err(reason) => crate::derivation::Answer::Unmet(reason),
                        }
                    });
                    Ok(crate::derivation::record(&crate::derivation::Made {
                        question: &crate::derivation::Question {
                            model: &serving.model,
                            dialect: serving.dialect.name(),
                            task: &task,
                            selector: &selector,
                            offered: &offered,
                            context: Some(&context_digest),
                        },
                        answer,
                        spend: crate::derivation::Spend { cost, latency_ms },
                        job: &job,
                        request: &request,
                        item: &item,
                        made_at: &now,
                    }))
                }
            };
            match self.work.progress(&key, pool_deadline, asking) {
                crate::work::Progress::Running | crate::work::Progress::Deferred => return Ok(()),
                crate::work::Progress::Done(value) => {
                    // **The answer is taken, and the turn's batch is not
                    // yet committed**: a kill here loses the answer, and
                    // the turn is asked again, charged again, after a
                    // restart.
                    let sealed = self.seal_derivation_under(
                        tick,
                        &value,
                        at(record, &["readable_under"]).clone(),
                        Some(id),
                    )?;
                    crate::barriers::pause(crate::barriers::LOOP_TURN_AFTER_ANSWER);
                    self.work.release(&key);
                    let answer = crate::derivation::answer_of(&value).unwrap_or(
                        crate::derivation::Answer::Unmet(crate::derivation::UNREADABLE),
                    );
                    spent = Some((value, sealed));
                    answer
                }
                crate::work::Progress::Failed(reason) => {
                    self.work.release(&key);
                    crate::derivation::Answer::Unmet(reason)
                }
                crate::work::Progress::TimedOut => {
                    self.work.release(&key);
                    crate::derivation::Answer::Unmet("model_call_timed_out")
                }
            }
        };
        let answer = match answer {
            crate::derivation::Answer::Turn(answer) => answer,
            // **An answer that failed after repair ends the loop**, with
            // its reason and nothing committed: every later turn's
            // question would include an answer that does not exist.
            crate::derivation::Answer::Unmet(reason) => {
                return Ok(finish(self, record, tick, reason)?);
            }
            _ => return Ok(finish(self, record, tick, crate::derivation::UNREADABLE)?),
        };

        // ---- the turn's batch --------------------------------------------
        let after = inv::advance(&working, &path, &chunk, chunk_bytes, &answer);
        let Some(inspected) = after.inspected.last().cloned() else {
            return Err(TickError::Protocol(ProtocolError::new_internal_error()));
        };
        let mut accounting = checkpoint.accounting;
        if let Some((value, sealed)) = &spent {
            let usage = at(value, &["usage"]);
            for attempt in list(usage, &["attempts"]) {
                for charge in ["tokens", "count_tokens"] {
                    if !context::is_null(at(attempt, &[charge])) {
                        accounting.calls += 1;
                    }
                }
            }
            accounting.tokens += u64::try_from(int(usage, &["tokens"])).unwrap_or(0);
            accounting.repairs += u64::try_from(int(usage, &["repairs"])).unwrap_or(0);
            accounting.turn_records.push(sealed.clone());
        }
        accounting.made_at = tick.now.clone();
        if at(record, &["rebuilt"]) != &Value::Bool(true) {
            self.seal_chunk(tick, record, &inspected, chunk_bytes)?;
        }
        let stalled = if inv::progressed(&working, &after) {
            0
        } else {
            inv::number(record, "stalled") + 1
        };
        let next = Checkpoint {
            working: after,
            accounting,
        };
        match self.seal_checkpoint(tick, record, &next, k)? {
            Ok(pointer) => set(record, "checkpoint", pointer),
            Err(reason) => return Ok(finish(self, record, tick, reason)?),
        }
        set(record, "turn", Value::Int(k as i64));
        set(record, "stalled", Value::Int(stalled as i64));
        // **What ends the loop is code's**: `done` counts only beside a
        // finding with support, and the plan, the stall rule and the
        // limits end it otherwise. The limits are checked before the next
        // turn, so a loop that could not finish ends there.
        if answer.done && next.working.has_supported_finding() {
            if at(record, &["rebuilt"]) == &Value::Bool(true) {
                end(record, inv::FINISHED);
            } else {
                let commit = self.finding_commit(record, &next.working, &chunks, &tick.now)?;
                set(record, "pending_commit", commit);
                set(record, "state", string("committing"));
            }
        } else if next.working.pending.next > chunks.len() {
            end(record, inv::PLAN_COMPLETE);
        } else if stalled >= inv::STALL_TURNS {
            end(record, inv::NO_PROGRESS);
        }
        self.tick_save(tick, &record_key(id), record)?;
        tick.after_commit
            .push(crate::barriers::LOOP_TURN_AFTER_CHECKPOINT);
        Ok(())
    }

    /// **The commands that seal a finished loop's finding, recorded before
    /// any is sent**: prepare at revision 0, its bytes appended, sealed.
    /// Each carries its command id, its one precondition and this
    /// provider's generation, and its digest; the loop sends exactly these,
    /// and after a restart sends them again, never rebuilt.
    fn finding_commit(
        &self,
        record: &Value,
        working: &Working,
        chunks: &[inv::Chunk],
        now: &str,
    ) -> Result<Value, TickError> {
        let finding = inv::finding_id(&self.loop_record_id(record));
        let bytes = inv::finding_bytes(
            working,
            inv::FINISHED,
            &inv::coverage(chunks, working.inspected.len()),
        );
        let digest = cbr_encoding::digest_bytes(&bytes);
        let descriptor = self.loop_descriptor(
            record,
            &digest,
            bytes.len(),
            inv::FINDING_SOURCE_KIND,
            "application/json",
            now,
        );
        let limits = &self.config.limits;
        let chunk_limit = usize::try_from(crate::evidence::chunk_limit(
            limits.max_payload_bytes,
            limits.max_frame_bytes,
            limits.max_string_bytes,
        ))
        .unwrap_or(1)
        .max(1);
        let mut steps: Vec<(String, &str, Value)> = vec![(
            format!("{finding}.prepare"),
            "evidence.upload.prepare",
            descriptor,
        )];
        for (n, piece) in bytes.chunks(chunk_limit).enumerate() {
            steps.push((
                format!("{finding}.append.{n}"),
                "evidence.upload.append",
                object(vec![
                    ("offset", Value::Int((n * chunk_limit) as i64)),
                    ("data_base64", string(&cbr_encoding::encode_base64(piece))),
                ]),
            ));
        }
        steps.push((
            format!("{finding}.seal"),
            "evidence.seal",
            Value::Object(Vec::new()),
        ));
        let subject = object(vec![
            ("kind", string(crate::evidence::ARTIFACT)),
            ("id", string(&finding)),
        ]);
        let mut commands = Vec::new();
        for (revision, (command_id, operation, payload)) in steps.into_iter().enumerate() {
            let mut envelope = object(vec![
                ("operation", string(operation)),
                ("message_id", string(&command_id)),
                ("command_id", string(&command_id)),
                ("dedupe_generation", Value::Int(self.dedupe_current)),
                ("subject", subject.clone()),
                (
                    "preconditions",
                    Value::Array(vec![object(vec![
                        ("subject", subject.clone()),
                        ("revision", Value::Int(revision as i64)),
                    ])]),
                ),
                ("requires", Value::Array(Vec::new())),
                ("payload", payload),
            ]);
            let command_digest = cbr_encoding::command_digest(&envelope)
                .map_err(|_| ProtocolError::new_internal_error())?;
            set(&mut envelope, "command_digest", string(&command_digest));
            commands.push(object(vec![
                ("command_id", string(&command_id)),
                ("operation", string(operation)),
                ("envelope", envelope),
            ]));
        }
        Ok(object(vec![
            ("finding", string(&finding)),
            ("generation", Value::Int(self.dedupe_current)),
            ("commands", Value::Array(commands)),
        ]))
    }

    /// **Send every loop's recorded commit**, before any job advances: each
    /// recorded command exactly as it was recorded, then the loop told what
    /// came of them. A kill between the two sends them again after the
    /// restart, and deduplication answers each from what it stored.
    pub(super) fn apply_loop_commits(&mut self) -> Result<(), ProtocolError> {
        for (id, value) in self.store.subjects_of_kind(inv::RECORD_KIND)? {
            let mut record = parse_record(&value)?;
            if text(&record, &["state"]) != "committing" {
                continue;
            }
            crate::barriers::pause(crate::barriers::LOOP_COMMIT_BEFORE_APPLY);
            let under = at(&record, &["readable_under"]).clone();
            let commands = list(&record, &["pending_commit", "commands"]).to_vec();
            let mut refused: Option<ProtocolError> = None;
            for command in &commands {
                if let Err(error) = self.commit_as_cbr(at(command, &["envelope"]), &under) {
                    refused = Some(error);
                    break;
                }
            }
            crate::barriers::pause(crate::barriers::LOOP_COMMIT_AFTER_APPLY);
            // **With the history gone, the loop reads what it recorded.**
            // Step 5 cannot answer a command whose generation it no longer
            // holds, and the finding it would have answered for may be
            // sealed already. A finding sealed exactly as recorded confirms
            // the commit; anything else confirms nothing, and nothing is
            // rebuilt either way.
            let refused = match refused {
                Some(error)
                    if error.code == "dedupe_history_unavailable"
                        && self.finding_sealed_as_recorded(&record)? =>
                {
                    None
                }
                other => other,
            };
            match refused {
                None => {
                    set(&mut record, "committed", Value::Bool(true));
                    end(&mut record, inv::FINISHED);
                }
                // **A refused commit is a typed end and never a rebuilt
                // one**: a conflict says a later write holds the subject,
                // and anything else — the history to deduplicate against
                // gone above all — says the commit cannot be confirmed.
                Some(error) => {
                    let reason = match error.code {
                        "precondition_failed" | "idempotency_conflict" => inv::COMMIT_CONFLICT,
                        _ => inv::COMMIT_UNCONFIRMED,
                    };
                    eprintln!(
                        "cbr-provider: loop {id}: its finding's commit was refused ({}); the \
                         loop ends {reason} and carries nothing",
                        error.code
                    );
                    end(&mut record, reason);
                }
            }
            let record_key = record_key(&id);
            let base = self.store.revision(&record_key)?;
            let write = ProviderWrite {
                key: record_key,
                base,
                revision: base + 1,
                value: context::canonical(&record),
            };
            let now = self.clock.now();
            self.store.commit_provider_batch(&[write], &[], &now)?;
        }
        Ok(())
    }

    /// **Whether the finding a loop recorded is sealed as it recorded it**:
    /// sealed and not purged, under the loop's readable set, produced by
    /// CBR's own principal, with the recorded digest and size, and those
    /// bytes on disk. Only then does reading it confirm the commit.
    fn finding_sealed_as_recorded(&self, record: &Value) -> Result<bool, ProtocolError> {
        let finding = text(record, &["pending_commit", "finding"]);
        let Some(prepare) = list(record, &["pending_commit", "commands"]).first() else {
            return Ok(false);
        };
        let recorded = at(prepare, &["envelope", "payload"]);
        let Some(state) = self
            .store
            .subject(&crate::evidence::artifact_key(finding))?
        else {
            return Ok(false);
        };
        let sealed = parse_record(&state.value)?;
        let digest = text(recorded, &["digest"]);
        Ok(text(&sealed, &["state"]) == "sealed"
            && context::is_null(at(&sealed, &["purge"]))
            && !context::is_null(at(&sealed, &["readable_under"]))
            && at(&sealed, &["readable_under"]) == at(record, &["readable_under"])
            && text(&sealed, &["descriptor", "producer", "principal"]) == self.config.provider_id
            && text(&sealed, &["descriptor", "digest"]) == digest
            && at(&sealed, &["descriptor", "size"]) == at(recorded, &["size"])
            && self
                .store
                .read_object(digest)?
                .is_some_and(|bytes| cbr_encoding::digest_bytes(&bytes) == digest))
    }

    /// **Send one of a loop's recorded commands to this provider, as CBR's
    /// own principal.** Steps 4, 5 and 7 run exactly as for a client; step 6
    /// is as the owner decided (decision 10): admitted within the job's
    /// resolved view and readable evidence, with no grant minted. The artifact it prepares is sealed
    /// under `under`, the loop's readable set.
    fn commit_as_cbr(&mut self, envelope: &Value, under: &Value) -> Result<Value, ProtocolError> {
        let command = crate::envelope::parse_command(envelope)?;
        let cbr = self.config.provider_id.clone();
        let principal = std::mem::replace(&mut self.config.principal, cbr);
        self.acting_for_loop = Some(under.clone());
        let result = match command.operation.as_str() {
            "evidence.upload.prepare" => self.evidence_prepare(envelope, command),
            "evidence.upload.append" => self.evidence_append(envelope, command),
            "evidence.seal" => self.evidence_seal(envelope, command),
            operation => Err(ProtocolError::method_not_found(operation)),
        };
        self.acting_for_loop = None;
        self.config.principal = principal;
        result
    }

    /// **A finished loop's findings as `inferred` sections** of its item,
    /// each citing the chunks its support names — the chunk artifacts the
    /// turns sealed, so a citation expands to exactly those bytes. A
    /// finding with no support is in the finding artifact and not in the
    /// packet: prose enters a packet only citing what it rests on.
    fn push_sections(&self, tick: &Tick, job: &mut Value, record: &Value) -> Result<(), TickError> {
        let Ok(checkpoint) = self.loop_checkpoint(tick, record, job)? else {
            return Ok(());
        };
        let working = checkpoint.working;
        let item = text(record, &["item"]).to_string();
        let repository = text(record, &["source", "repository"]).to_string();
        let tree = text(record, &["source", "tree"]).to_string();
        let path = text(record, &["source", "path"]).to_string();
        for (n, finding) in working.findings.iter().enumerate() {
            let support = cited(&finding.support);
            let reads: Vec<(&str, &inv::Inspected)> = support
                .iter()
                .filter_map(|id| {
                    let k: usize = id.strip_prefix('r')?.parse().ok()?;
                    Some((*id, working.inspected.get(k.checked_sub(1)?)?))
                })
                .collect();
            if reads.is_empty() {
                continue;
            }
            let ranges: Vec<String> = reads
                .iter()
                .map(|(id, read)| format!("{id} lines {}-{}", read.start_line, read.end_line))
                .collect();
            let citations: Vec<Value> = reads
                .iter()
                .map(|(id, read)| {
                    object(vec![
                        (
                            "citation_id",
                            string(&crate::ids::loop_citation(&item, n + 1, id)),
                        ),
                        (
                            "evidence",
                            object(vec![
                                ("provider", string(&self.config.provider_id)),
                                (
                                    "artifact",
                                    object(vec![
                                        ("kind", string(crate::evidence::ARTIFACT)),
                                        (
                                            "id",
                                            string(&inv::chunk_artifact(
                                                &repository,
                                                &tree,
                                                &read.path,
                                                read,
                                            )),
                                        ),
                                    ]),
                                ),
                                ("digest", string(&read.digest)),
                            ]),
                        ),
                    ])
                })
                .collect();
            let section = object(vec![
                (
                    "section_id",
                    string(&crate::ids::loop_finding(&item, n + 1)),
                ),
                ("item_id", string(&item)),
                ("label", string("inferred")),
                (
                    "content",
                    string(&format!(
                        "{path} {}: inferred by a model from what the loop read; not a \
                         requirement\n{}",
                        ranges.join(", "),
                        finding.statement
                    )),
                ),
                ("citations", Value::Array(citations)),
                ("historical", Value::Bool(false)),
            ]);
            context::push(job, "sections", section);
        }
        Ok(())
    }

    /// **A cancelled request's loop ends `cancelled`** when no other request
    /// subscribes to its job ([`Self::loop_ended_with`]). The change, if
    /// there is one, for the cancel's own commit.
    pub(super) fn loop_cancelled(
        &self,
        job: &Value,
        job_id: &str,
    ) -> Result<Option<Change>, ProtocolError> {
        Ok(self
            .loop_ended_with(job, job_id, inv::CANCELLED)?
            .map(|(key, record)| Change {
                key,
                value: context::canonical(&record),
                event: None,
            }))
    }

    /// **A job's loop, ended with its job, for the job's `reason`**, as
    /// stored: its checkpoints stay, nothing more is asked, and nothing is
    /// committed, a commit it recorded and has not sent included. Nothing
    /// advances a loop whose job has ended, so one left running would be
    /// running for ever. `None` when the job runs no loop, or its loop has
    /// no record, its record is not its own ([`inv::owned_by`]), or it has
    /// ended already. The key and the ended record, for the caller's own
    /// commit.
    pub(super) fn loop_ended_with(
        &self,
        job: &Value,
        job_id: &str,
        reason: &str,
    ) -> Result<Option<(SubjectKey, Value)>, ProtocolError> {
        let id = text(job, &["loop", "id"]);
        if id.is_empty() {
            return Ok(None);
        }
        let Some(state) = self.store.subject(&record_key(id))? else {
            return Ok(None);
        };
        let mut record = parse_record(&state.value)?;
        if !inv::owned_by(&record, job_id, text(job, &["loop", "item"])) {
            eprintln!(
                "cbr-provider: loop {id}: its record names another job or item; job {job_id} \
                 ends without it, and the record is left as it is"
            );
            return Ok(None);
        }
        if text(&record, &["state"]) == "ended" {
            return Ok(None);
        }
        end(&mut record, reason);
        Ok(Some((record_key(id), record)))
    }
}
