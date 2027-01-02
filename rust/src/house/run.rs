//! One run at work: what step 1 found and step 2 proposes is settled, written and logged.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::PathBuf;

use serde_json::{Value, json};

use super::learn::{self, By, Proposal, Statement};
use super::look::{self, Finding, Kind};
use super::sort::{MANY, Pile};
use super::write::{self, Note, Origin, Seat};
use super::{
    Change, House, Mind, Rig, Run, Source, THEIRS, body_mark, changes_in, day, fault, held_of,
    kept_privately, note_of, pairs, request, sort_wanted, sorted_out, tokens, told, words, worst,
};
use crate::native::boot::{self, taught, taught::Entry};
use crate::native::gate::{mark, trust};
use crate::session::block::Block;
use crate::session::event::{Body, Event, Fault, Part, RunEnd, Stop, Touched};
use crate::session::ids::{CallId, ItemId};
use crate::session::list::{Added, How, ListChange};
use crate::session::log::Writer;
use crate::session::pile::Piles;

/// A run at work: everything it does is in the log before the next thing.
struct AtWork<'a, M: Mind> {
    house: &'a House,
    writer: Writer,
    piles: Piles,
    rig: &'a Rig<M>,
    seat: Seat,
    memory: PathBuf,
    private: write::Private,
    /// The marks of what was undone: not written and not retired again.
    undone: BTreeSet<String>,
    /// The seq of this run's first event; its changes are `<start>-<n>`.
    start: u64,
    /// Weighted tokens this run may spend.
    budget: u64,
    /// Something a model was to be asked was left: the cursor stays.
    deferred: bool,
    run: Run,
}

impl<M: Mind> AtWork<'_, M> {
    fn log(&mut self, body: Body) -> Result<Event, Fault> {
        self.writer.append(body).map_err(fault)
    }

    /// What it did and why, for whoever reads the log. Nobody is to answer it.
    fn say(&mut self, text: &str) -> Result<(), Fault> {
        self.run.said.push(text.to_owned());
        self.log(Body::Told {
            key: "house.did".to_owned(),
            value: Value::Null,
            text: text.to_owned(),
            quoted: None,
        })?;
        Ok(())
    }

    fn told(&mut self, key: &str, value: Value) -> Result<(), Fault> {
        self.log(Body::Told {
            key: key.to_owned(),
            value,
            text: String::new(),
            quoted: None,
        })?;
        Ok(())
    }

    /// Log a change that was made; answers its id.
    fn changed(&mut self, what: String, mut touched: Vec<Touched>) -> Result<(), Fault> {
        touched.retain(|t| t.before != t.after);
        if touched.is_empty() {
            return Ok(());
        }
        let id = format!("{}-{}", self.start, self.run.changes.len() + 1);
        self.run.changes.push(Change {
            id: id.clone(),
            what: what.clone(),
            files: touched.iter().map(|t| t.path.clone()).collect(),
            undone: false,
        });
        self.log(Body::Ran {
            call: CallId(id),
            how: RunEnd::Ok,
            shown: vec![Block::text(what)],
            full: None,
            touched,
        })?;
        Ok(())
    }

    /// Put a question in the inbox; it holds nothing up.
    fn ask_person(&mut self, text: String) -> Result<(), Fault> {
        self.say(&text)?;
        let question = Added::new(text).shown_by(How::Answer);
        self.log(Body::listed(ItemId::fresh(), ListChange::Add(question)))?;
        Ok(())
    }

    fn notes(&self) -> Vec<Entry> {
        let folder = self.seat.folder();
        let mut notes = taught::entries(&folder.join("rules"));
        notes.extend(taught::entries(&folder.join("memory")));
        notes
    }

    /// One request, when the budget allows its worst case. `None` leaves the work for later.
    async fn answer(&mut self, body: &str, what: &str) -> Result<Option<String>, Fault> {
        let worst = worst(body);
        if self.run.spent.saturating_add(worst) > self.budget {
            self.deferred = true;
            self.say(&format!(
                "{what} waits: the budget is {} weighted tokens, {} spent, up to {worst} needed",
                self.budget, self.run.spent
            ))?;
            return Ok(None);
        }
        match self.rig.mind.answer(body).await {
            Ok(answer) => {
                let out = tokens(answer.text.len());
                self.run.asked += 1;
                self.run.spent += answer.used.unwrap_or(tokens(body.len()) + out) + out * 4;
                let text = answer.text.clone();
                self.log(Body::Replied {
                    id: ItemId::fresh(),
                    upto: self.writer.last(),
                    parts: vec![Part::Text { text }],
                    stop: Stop::Done,
                    request: answer.request,
                    kept: None,
                    used: None,
                })?;
                Ok(Some(answer.text))
            }
            Err(why) => {
                self.deferred = true;
                self.say(&format!("no answer for {what}: {why}"))?;
                Ok(None)
            }
        }
    }

    /// Write one note where it belongs, or keep it privately.
    fn apply(&mut self, proposal: &Proposal) -> Result<(), Fault> {
        let notes = self.notes();
        let mut note = proposal.rule.clone();
        note.since = day(self.rig.now_ms);
        if self.undone.contains(&body_mark(&note.body)) {
            return self.say(&format!("`{}` was undone, so not learned again", note.name));
        }
        let old = proposal
            .change
            .as_ref()
            .and_then(|n| notes.iter().find(|e| &e.name == n));
        if let Some(old) = old {
            let was = note_of(old);
            if was.from == Origin::You && note.from != Origin::You && note.sign.is_some() {
                // Its words stay the person's: only how a breach is seen is new.
                note = Note {
                    sign: was.sign.clone().or(note.sign),
                    ..was.clone()
                };
            }
            if was.from == Origin::You && note.from != Origin::You {
                return self.ask_person(format!(
                    "Your rule `{}` looks out of date; change it to: {}",
                    old.name, note.body
                ));
            }
            note.when = note.when.or(was.when);
            note.replaces = note.replaces.or(was.replaces);
            note.sign = note.sign.or(was.sign);
            note.refuses = was.refuses;
        } else if notes.iter().any(|e| e.body == note.body) {
            return Ok(());
        }
        if let Some(why) = self.private.refuses(&note.render()) {
            if proposal.instead_of.is_some() {
                return self.say(&format!("`{}` stays private: {why}", note.name));
            }
            let touched = write::to_memory(&self.memory, &note, why, &self.piles).map_err(fault)?;
            return self.changed(kept_privately(why, &note), touched);
        }
        let kind = if proposal.fact { "memory" } else { "rules" };
        let folder = self.seat.folder().join(kind);
        let (path, what) = if let Some(old) = old {
            (old.path.clone(), format!("changed {}", note.name))
        } else {
            let always = write::always_bytes(&notes) + note.about.len() + note.body.len();
            if notes.len() >= write::FILES || (note.when.is_none() && always > write::ALWAYS) {
                return self.ask_person(format!(
                    "No room for `{}`: {} files at most, and about 500 tokens of rules that are \
                     always in force. Retire one, or say when it applies.",
                    note.name,
                    write::FILES
                ));
            }
            let (name, path) = write::free(&folder, &note);
            note.name = name;
            (path, format!("added {}: {}", note.name, note.about))
        };
        trust::is_ours(&self.house.places);
        let one = write::put(&path, &note.render(), &self.piles, self.seat.root());
        let mut touched = vec![one.map_err(fault)?];
        if let Some(words) = &proposal.instead_of {
            let private = learn::plain_note(words, None);
            touched.extend(write::from_memory(&self.memory, &private, &self.piles).map_err(fault)?);
        }
        self.changed(what, touched)
    }

    /// Whether code can look for this text: it is new to the project, says nothing private, and
    /// its file gives it back as it is.
    fn is_a_sign(&self, sign: &str) -> bool {
        let note = Note {
            sign: Some(sign.to_owned()),
            ..learn::plain_note("a rule", None)
        };
        Note::parse(&note.render(), "").sign.as_deref() == Some(sign)
            && self.private.refuses(sign).is_none()
            && look::is_a_sign(&self.house.places.root, sign)
    }

    /// Tell a rule's text no more; its sign goes on being looked for.
    fn hush(&mut self, entry: &Entry, why: &str) -> Result<(), Fault> {
        if self.undone.contains(&body_mark(&entry.body)) {
            return Ok(());
        }
        let note = Note {
            is_silent: true,
            ..note_of(entry)
        };
        let one = write::put(&entry.path, &note.render(), &self.piles, self.seat.root());
        let what = format!("tells {} no more, its sign holds it: {why}", entry.name);
        self.changed(what, vec![one.map_err(fault)?])
    }

    /// A rule of the person's that goes on being broken: they can make a gate of it, once asked.
    fn offer_a_gate(&mut self, entry: &Entry, what: &str, log: &[Event]) -> Result<(), Fault> {
        self.say(&format!("yours, so only listed: {} {what}", entry.name))?;
        let name = Value::String(entry.name.clone());
        if entry.sign.is_none() || entry.refuses || told(log, "house.offered").any(|v| *v == name) {
            return Ok(());
        }
        self.told("house.offered", name)?;
        self.ask_person(format!(
            "`{}` was {what}. Put `refuse: yes` into the head of its file, and what breaks it is \
             refused before it happens.",
            entry.name
        ))
    }

    /// Take a note away. Its text stays in git and in this log, so it can be undone.
    fn retire(&mut self, entry: &Entry, why: &str) -> Result<(), Fault> {
        if !entry.path.exists() || self.undone.contains(&body_mark(&entry.body)) {
            return Ok(());
        }
        let one = write::take(&entry.path, &self.piles, self.seat.root()).map_err(fault)?;
        self.changed(format!("retired {}: {why}", entry.name), vec![one])
    }

    /// Step 3 for a proposal that says it clashes: the plan's order decides, else the person
    /// is asked and the model's choice is taken meanwhile. `false`: the proposal is dropped.
    async fn settle(&mut self, proposal: &Proposal) -> Result<bool, Fault> {
        let Some(other) = proposal
            .clashes
            .as_ref()
            .filter(|c| proposal.change.as_ref() != Some(*c))
        else {
            return Ok(true);
        };
        if THEIRS.contains(&other.as_str()) && self.house.places.root.join(other).is_file() {
            let text = format!(
                "`{}` goes against your {other}, which stands: {}",
                proposal.rule.name, proposal.rule.body
            );
            // The person's newer word against their own file is for them to move there.
            if proposal.rule.from == Origin::You {
                self.ask_person(text)?;
            } else {
                self.say(&text)?;
            }
            return Ok(false);
        }
        let Some(entry) = self.notes().into_iter().find(|e| &e.name == other) else {
            return Ok(true);
        };
        let mine = statement(&proposal.rule, &day(self.rig.now_ms));
        let was = note_of(&entry);
        let theirs = statement(&was, &was.since);
        let Some(keep) = self
            .clash(&mine, &theirs, &proposal.rule.name, other)
            .await?
        else {
            return Ok(false);
        };
        match keep {
            Keep::Both => Ok(true),
            Keep::First => {
                self.retire(&entry, "a newer word stands")?;
                Ok(true)
            }
            Keep::Second => {
                self.say(&format!("`{other}` stands over `{}`", proposal.rule.name))?;
                Ok(false)
            }
        }
    }

    /// Ask whether two statements clash, and which stands. `None`: left for later.
    async fn clash(
        &mut self,
        a: &Statement,
        b: &Statement,
        first: &str,
        second: &str,
    ) -> Result<Option<Keep>, Fault> {
        let body = request(learn::MIDDLE, learn::SETTLE, &learn::settle_text(a, b));
        let Some(text) = self.answer(&body, "settling a clash").await? else {
            return Ok(None);
        };
        let Some((clash, pick)) = learn::parse_settle(&text) else {
            self.deferred = true;
            return Ok(None);
        };
        if !clash {
            return Ok(Some(Keep::Both));
        }
        Ok(Some(match learn::which_stands(a, b) {
            learn::Stands::First => Keep::First,
            learn::Stands::Second => Keep::Second,
            learn::Stands::Ask => {
                let (keep, kept) = if pick == 0 {
                    (Keep::First, first)
                } else {
                    (Keep::Second, second)
                };
                self.ask_person(format!(
                    "`{first}` and `{second}` clash; going on with `{kept}`. `/house` can undo it."
                ))?;
                keep
            }
        }))
    }

    /// Notes that say the same, from step 1.
    async fn doubles(&mut self, findings: &[Finding], log: &[Event]) -> Result<(), Fault> {
        for finding in findings {
            let notes = self.notes();
            let other = finding.what.split('`').nth(1);
            let (Some(first), Some(second)) = (
                notes.iter().find(|e| Some(e.name.as_str()) == other),
                notes.iter().find(|e| e.name == finding.note),
            ) else {
                continue;
            };
            let (a, b) = (note_of(first), note_of(second));
            if finding.kind == Kind::Doubled {
                if let Some(copy) = [(second, &b), (first, &a)]
                    .into_iter()
                    .find(|(_, n)| n.from != Origin::You)
                {
                    self.retire(copy.0, "another note says the same")?;
                } else {
                    self.say(&format!(
                        "yours, so only listed: {} {}",
                        b.name, finding.what
                    ))?;
                }
            } else if finding.kind == Kind::Alike {
                let pair = mark([a.body.as_bytes(), b.body.as_bytes()]);
                if told(log, "house.alike").any(|v| v.as_str() == Some(pair.as_str())) {
                    continue;
                }
                let (x, y) = (statement(&a, &a.since), statement(&b, &b.since));
                let Some(keep) = self.clash(&x, &y, &a.name, &b.name).await? else {
                    continue;
                };
                match keep {
                    Keep::Both => self.told("house.alike", Value::String(pair))?,
                    Keep::First => self.retire(second, "it clashed with a note that stands")?,
                    Keep::Second => self.retire(first, "it clashed with a note that stands")?,
                }
            }
        }
        Ok(())
    }

    /// Go over the person's whole memory folder with what they gave for it, a request at a time.
    /// What was looked at is not read again when a run breaks off.
    async fn sort(&mut self, given: u64, log: &[Event]) -> Result<(), Fault> {
        let pile = Pile::read(&self.memory, &self.house.places.root, &self.rig.path);
        let since = log
            .iter()
            .rposition(|e| matches!(&e.body, Body::Told { key, .. } if key == "house.sort"));
        let since = log.get(since.unwrap_or(0)..).unwrap_or_default();
        let mut out = sorted_out(log);
        let mut seen: BTreeSet<String> = told(since, "house.looked")
            .flat_map(|v| words(v, "seen"))
            .chain(out.iter().cloned())
            .collect();
        let (usual, deferred, before) = (self.budget, self.deferred, self.run.spent);
        self.budget = before.saturating_add(given);
        let mut is_whole = true;
        for batch in pile.batches(&seen) {
            let spent = self.run.spent;
            let body = pile.request(&batch);
            let Some(text) = self.answer(&body, "sorting the notes").await? else {
                is_whole = false;
                break;
            };
            let outs = pile.outs(&text, &batch, &out);
            let names: BTreeSet<&str> = outs.iter().map(|o| o.name.as_str()).collect();
            let goes = |link: &str| link.strip_suffix(".md").is_some_and(|n| names.contains(n));
            let touched = write::out_of_index(&self.memory, &self.piles, goes).map_err(fault)?;
            for one in &outs {
                self.say(&format!("sorted out {}: {}", one.name, one.why))?;
            }
            let looked: Vec<&str> = batch.iter().map(|n| n.name.as_str()).collect();
            let spent = self.run.spent - spent;
            self.told(
                "house.looked",
                json!({ "seen": looked, "out": names, "spent": spent }),
            )?;
            self.changed(
                format!(
                    "took {} notes out of the memory index: {}",
                    names.len(),
                    names.iter().copied().collect::<Vec<_>>().join(", ")
                ),
                touched.into_iter().collect(),
            )?;
            seen.extend(looked.into_iter().map(str::to_owned));
            out.extend(names.into_iter().map(str::to_owned));
        }
        // What this run may spend on the rest, and whether that is done, is as it was.
        self.budget = usual.saturating_add(self.run.spent - before);
        self.deferred = deferred;
        if !is_whole {
            return Ok(());
        }
        let stay: Vec<&Entry> = pile
            .notes
            .iter()
            .filter(|n| !out.contains(&n.name))
            .collect();
        let (touched, left) = write::into_index(&self.memory, &stay, &self.piles).map_err(fault)?;
        let mut what = "gave the notes that stay a line in the memory index".to_owned();
        if left > 0 {
            let _ = write!(what, "; {left} more found no room there");
        }
        self.changed(what, touched.into_iter().collect())?;
        self.told("house.sorted", json!(true))
    }

    /// A memory folder that has grown for long is offered to be sorted, once.
    fn offer_a_sort(&mut self, log: &[Event]) -> Result<(), Fault> {
        let is_known = |key: &str| told(log, key).next().is_some();
        let notes = boot::markdown_in(&self.memory).len();
        if notes <= MANY || is_known("house.sort") || is_known("house.offered_sort") {
            return Ok(());
        }
        let pile = Pile::read(&self.memory, &self.house.places.root, &self.rig.path);
        self.told("house.offered_sort", json!(true))?;
        self.ask_person(format!(
            "{} notes: sort out what is stale or doubled? It takes {} weighted tokens at most; \
             `house sort` starts it.",
            pile.notes.len(),
            pile.cost()
        ))
    }

    /// The end of a run: the commit, the marks, the summary and the cursor.
    fn end(mut self, sources: &[Source], log: &[Event]) -> Result<Run, Fault> {
        if let Seat::Project { root, commits } = self.seat.clone() {
            let text = if commits {
                let before = changes_in(log);
                let all = before.iter().chain(&self.run.changes);
                let files = all.flat_map(|c| c.files.iter().cloned()).collect();
                match write::commit(&root, &files) {
                    Ok(hash) => hash.map(|h| format!("committed .cdeck/ alone as {h}")),
                    Err(why) => Some(why),
                }
            } else {
                Some("this project's agents do not commit: .cdeck/ is left as changes".to_owned())
            };
            if let Some(text) = text {
                self.say(&text)?;
            }
        }
        let ids = look::baseline_ids(crate::native::SYSTEM);
        let marks: BTreeMap<String, String> = self
            .notes()
            .into_iter()
            .filter_map(|r| {
                let id = r.replaces?;
                let line = ids.get(&id)?;
                Some((id, mark([line.as_bytes()])))
            })
            .collect();
        self.told("house.baseline", json!(marks))?;
        let summary = format!(
            "house run over: {} changes, {} requests, {} weighted tokens",
            self.run.changes.len(),
            self.run.asked,
            self.run.spent
        );
        self.say(&summary)?;
        // What had to wait is read again, and paid for from what was used since the cursor.
        if !self.deferred {
            let mut cursor = pairs(log, "house.cursor", Value::as_u64);
            for source in sources {
                let last = source.events.last().map_or(0, |e| e.seq);
                cursor.insert(source.id.0.clone(), last);
            }
            self.told("house.cursor", json!(cursor))?;
        }
        Ok(self.run)
    }
}

enum Keep {
    First,
    Second,
    /// They do not clash.
    Both,
}

fn statement(note: &Note, since: &str) -> Statement {
    Statement {
        by: match note.from {
            Origin::You => By::Word,
            Origin::Code => By::Code,
            Origin::Failures => By::House,
        },
        since: since.to_owned(),
        text: format!("{} {}", note.about, note.body),
    }
}

impl House {
    /// Step 1.
    fn look<M: Mind>(&self, at: &AtWork<'_, M>, sources: &[Source], log: &[Event]) -> Vec<Finding> {
        let index = std::fs::read_to_string(at.memory.join("MEMORY.md")).unwrap_or_default();
        let folder = at.seat.folder();
        let oldest = sources
            .iter()
            .filter_map(|s| s.events.first())
            .map(|e| e.at_ms)
            .min();
        look::over(&look::Look {
            root: &self.places.root,
            rules: &taught::entries(&folder.join("rules")),
            memory: &taught::entries(&folder.join("memory")),
            index: &index,
            notes: &boot::markdown_in(&at.memory),
            sorted_out: &sorted_out(log),
            system: crate::native::SYSTEM,
            baseline: &pairs(log, "house.baseline", |v| v.as_str().map(str::to_owned)),
            told: &look::told(sources, &taught::entries(&folder.join("rules"))),
            path: &at.rig.path,
            oldest_ms: oldest.unwrap_or(at.rig.now_ms),
            now_ms: at.rig.now_ms,
        })
    }

    /// One run: look, learn, settle, write. The person's standing words and notes are written
    /// by code; the rest costs a small request, and none is made beyond the budget.
    pub async fn run<M: Mind>(&self, rig: &Rig<M>, sources: &[Source]) -> Result<Run, Fault> {
        let writer = self.open(false)?;
        let log = writer.read().map_err(fault)?;
        let all = sources.iter().flat_map(|s| s.events.iter());
        let mut at = AtWork {
            house: self,
            piles: writer.piles(),
            start: writer.last() + 1,
            writer,
            rig,
            seat: self.seat(),
            memory: self.places.memory(),
            private: Self::private(rig, all, None),
            undone: told(&log, "house.undone")
                .flat_map(|v| words(v, "marks"))
                .collect(),
            budget: rig.budget,
            deferred: false,
            run: Run::default(),
        };
        if !rig.trusted && !at.notes().is_empty() {
            at.say("nothing was done: say yes to what this project brings along first")?;
            return Ok(at.run);
        }
        let findings = self.look(&at, sources, &log);
        for f in &findings {
            let kind = format!("{:?}", f.kind).to_lowercase();
            at.say(&format!("look, {kind}: {} {}", f.note, f.what))?;
        }
        if let Some(one) = write::prune_index(&at.memory, &at.piles).map_err(fault)? {
            at.changed(
                "removed dead lines of the memory index".to_owned(),
                vec![one],
            )?;
        }
        if let Some(given) = sort_wanted(&log, rig.now_ms) {
            at.sort(given, &log).await?;
        } else {
            at.offer_a_sort(&log)?;
        }
        for proposal in learn::moved(&findings, &at.notes(), &self.places.root) {
            at.apply(&proposal)?;
        }
        let undone: BTreeSet<String> = told(&log, "house.undone")
            .flat_map(|v| words(v, "evidence"))
            .collect();
        let held = held_of(&log);
        let cursor = pairs(&log, "house.cursor", Value::as_u64);
        let (lessons, kept) = learn::gather(sources, &cursor, &self.places.root, &held, &undone);
        for one in kept.iter().filter(|k| !held.iter().any(|h| h.id == k.id)) {
            let value = json!({ "id": one.id, "text": one.text, "evidence": one.evidence });
            at.told("house.held", value)?;
        }
        for proposal in learn::by_code(&lessons) {
            self.learn_one(&mut at, &proposal).await?;
        }
        if lessons.iter().any(learn::Lesson::needs_model) {
            let notes = at.notes();
            let user = learn::user_text(&lessons, &notes);
            let body = request(learn::SMALL, learn::LEARN, &user);
            if let Some(text) = at.answer(&body, "learning").await? {
                let rules: Vec<Entry> = taught::entries(&at.seat.folder().join("rules"));
                let counts = look::told(sources, &rules);
                for mut proposal in learn::parse(&text, &lessons, &notes) {
                    let was_told = counts.get(&proposal.rule.name).is_some_and(|c| c.told > 0);
                    proposal.rule.sign = proposal
                        .rule
                        .sign
                        .filter(|sign| was_told && at.is_a_sign(sign));
                    self.learn_one(&mut at, &proposal).await?;
                }
            }
        }
        at.doubles(&findings, &log).await?;
        for f in &findings {
            let Some(entry) = at.notes().into_iter().find(|e| e.name == f.note) else {
                continue;
            };
            let is_theirs = note_of(&entry).from == Origin::You;
            match f.kind {
                Kind::Unneeded if !is_theirs => at.hush(&entry, &f.what)?,
                Kind::Overruled | Kind::NeverTold if is_theirs => {
                    at.offer_a_gate(&entry, &f.what, &log)?;
                }
                Kind::Overruled | Kind::NeverTold => at.retire(&entry, &f.what)?,
                _ => {}
            }
        }
        at.end(sources, &log)
    }

    /// Settle a proposal, write it, and note which events taught it.
    async fn learn_one<M: Mind>(
        &self,
        at: &mut AtWork<'_, M>,
        proposal: &Proposal,
    ) -> Result<(), Fault> {
        if !at.settle(proposal).await? {
            return Ok(());
        }
        let before = at.run.changes.len();
        at.apply(proposal)?;
        if at.run.changes.len() > before && !proposal.evidence.is_empty() {
            let change = at.run.changes.last().map(|c| c.id.clone());
            at.told(
                "house.learned",
                json!({ "change": change, "evidence": proposal.evidence }),
            )?;
        }
        Ok(())
    }
}
