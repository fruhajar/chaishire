//! Personas compacted from what someone has already said in a group.
//!
//! Three sizes, hierarchically: the long one from the transcript, the middle one
//! from the long one, the short one from the middle. Three independent passes
//! over the same log disagree with each other, and the short one is the one that
//! reaches a prompt.
//!
//! Built from a person's own messages and nobody else's. What a room says about
//! someone is not evidence about them, and a profile assembled from third-party
//! remarks is a different and worse object than a summary of how somebody
//! writes.
//!
//! Nothing here starts on its own, and `Transcript` decides whether there is
//! anything to read: a bot that keeps nothing gets an empty window and no
//! persona, which is the right outcome rather than a failure.

use crate::backend::{Backend, Transcript};
use crate::commands::chunk_lines;
use crate::config::Persona as PersonaCfg;
use crate::crypt::{self, Key, digest};
use crate::signal::Thread;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Legacy shared-profile key. Only deletion reaches these records.
pub const EVERY_ROOM: &str = "*";

/// Token budgets, largest first. The small one is the only one that is ever sent
/// with a message, so it is the only one whose budget is load-bearing.
#[derive(Debug, Clone, Copy)]
pub struct Sizes {
    pub large: usize,
    pub medium: usize,
    pub small: usize,
}

pub struct Budget {
    pub sizes: Sizes,
    /// Characters of transcript per model call.
    pub chunk_chars: usize,
    /// Newest chunks kept. Older messages are not read at all: a build that
    /// walks a month of a busy group is an hour of prefill on four cores.
    pub max_chunks: usize,
    /// Tries per size before the text is cut to fit instead of asked again.
    pub attempts: usize,
}

/// The build and revision budget from config, in one place because three
/// callers want it: the command, the idle pass and the operator's own run.
pub fn budget(cfg: &PersonaCfg) -> Budget {
    Budget {
        sizes: Sizes {
            large: cfg.large_tokens,
            medium: cfg.medium_tokens,
            small: cfg.small_tokens,
        },
        chunk_chars: cfg.chunk_chars,
        max_chunks: cfg.max_chunks,
        attempts: cfg.attempts,
    }
}

/// Exact token counts, because the small persona has a budget it has to meet and
/// characters are not tokens. llama.cpp serves `/tokenize` when it is not behind
/// a proxy or in router mode; `Chars` is the fallback, and the bot's
/// implementation drops to it rather than failing a build.
pub trait Counter {
    fn count(&self, text: &str) -> Result<usize, String>;
}

/// 3.6 characters per token, which is roughly right for English prose through a
/// byte-level BPE and wrong for everything else: Czech runs shorter per token,
/// CJK far shorter. A fallback, not a measurement.
pub struct Chars;

impl Counter for Chars {
    fn count(&self, text: &str) -> Result<usize, String> {
        Ok((text.chars().count() as f64 / 3.6).ceil() as usize)
    }
}

pub struct Subject<'a> {
    /// Sender id as the log has it.
    pub id: &'a str,
    /// What to call them in the prompts and on the card.
    pub display: &'a str,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Persona {
    /// Sender id. Stays out of the card: that file is made to be moved.
    pub subject: String,
    pub display: String,
    /// Group id. A persona is per room on purpose, and merging rooms is the step
    /// that turns a convenience into surveillance.
    pub group: String,
    pub large: String,
    pub medium: String,
    pub small: String,
    pub messages: usize,
    pub built_ms: i64,
    /// When it was last revised, which is what decides whether it is due.
    #[serde(default)]
    pub updated_ms: i64,
    /// Revisions since the first build.
    #[serde(default)]
    pub revisions: usize,
    /// What the person said was wrong about it, in their words, carried into
    /// every later revision. The subject gets a say in their own description,
    /// and a correction that is forgotten at the next rebuild is not one.
    #[serde(default)]
    pub corrections: Vec<String>,
    /// Tokens in large, medium and small, by whatever counter built them.
    pub tokens: [usize; 3],
}

/// Corrections are prompt budget like everything else, so only the most recent
/// few are carried. Eight is already more than anybody will write.
const MAX_CORRECTIONS: usize = 8;

/// Whether a persona is old enough to be worth revising.
pub fn stale(p: &Persona, now_ms: i64, max_age_ms: i64) -> bool {
    now_ms - p.updated_ms.max(p.built_ms) >= max_age_ms
}

/// The subject's own messages in that window, oldest first, rendered without
/// their name on every line: the name is in the prompt once and the repetition
/// is pure prefill.
pub fn lines_for(
    source: &dyn Transcript,
    thread: &Thread,
    from_ms: i64,
    to_ms: i64,
    subject: &str,
    offset_secs: i64,
) -> Result<Vec<String>, String> {
    if source.forgotten(subject) {
        return Err("that sender asked not to be remembered".into());
    }
    if !source.keeps(thread) {
        return Err("this thread is not kept, so there is nothing to compact".into());
    }
    let msgs = source.window(thread, from_ms, to_ms)?;
    Ok(msgs
        .iter()
        .filter(|m| m.sender == subject)
        .filter(|m| !m.text.trim().is_empty())
        // A persona built from somebody's slash commands says they like typing
        // /joke, which is true and useless.
        .filter(|m| crate::commands::split(&m.text).is_none())
        .map(|m| {
            format!(
                "{} {}",
                crate::clock::local_hhmm(m.ts, offset_secs),
                m.text.replace('\n', " ")
            )
        })
        .collect())
}

/// `lines` are one person's messages, oldest first. Costs one model call per
/// kept chunk plus three: reduce, then each smaller size from the one above it.
pub fn build(
    backend: &dyn Backend,
    counter: &dyn Counter,
    subject: &Subject<'_>,
    group: &str,
    lines: &[String],
    budget: &Budget,
) -> Result<Persona, String> {
    rebuild(backend, counter, subject, group, lines, budget, None)
}

/// Refresh from the corpus, preserving the subject's own corrections without
/// importing the old model's interpretation of them into the new evidence.
pub fn rebuild(
    backend: &dyn Backend,
    counter: &dyn Counter,
    subject: &Subject<'_>,
    group: &str,
    lines: &[String],
    budget: &Budget,
    previous: Option<&Persona>,
) -> Result<Persona, String> {
    if group == EVERY_ROOM || previous.is_some_and(|p| p.subject != subject.id || p.group != group)
    {
        return Err("profile scope mismatch".into());
    }
    let corrections = previous.map(|p| p.corrections.clone()).unwrap_or_default();
    if lines.is_empty() {
        return Err("no messages from them in that window".into());
    }
    let chunks = style_chunks(lines, budget);
    let total = chunks.len();
    let skip = total.saturating_sub(budget.max_chunks.max(1));
    let kept: Vec<&String> = chunks.iter().skip(skip).collect();

    let mut notes = Vec::with_capacity(kept.len());
    for (i, chunk) in kept.iter().enumerate() {
        notes.push(
            backend
                .task(&notes_prompt(subject.display, i + 1, kept.len(), chunk))
                .map_err(|e| format!("part {} of {}: {e}", i + 1, kept.len()))?,
        );
    }

    let joined = notes
        .iter()
        .enumerate()
        .map(|(i, n)| format!("Note {}: {}", i + 1, n.trim()))
        .collect::<Vec<_>>()
        .join("\n");

    let (large, medium, small, tokens) = shrink(
        backend,
        counter,
        subject.display,
        &joined,
        &corrections,
        budget,
    )?;
    let now = crate::clock::now_ms();
    Ok(Persona {
        subject: subject.id.to_string(),
        display: subject.display.to_string(),
        group: group.to_string(),
        large,
        medium,
        small,
        messages: lines.len(),
        built_ms: now,
        updated_ms: now,
        revisions: previous.map_or(0, |p| p.revisions.saturating_add(1)),
        corrections,
        tokens,
    })
}

/// Revise an existing persona instead of building another one. The long size is
/// rewritten from itself plus whatever is new, and the two smaller ones come
/// down from that revision, so a persona drifts rather than being replaced: one
/// rebuilt from scratch every week reads like a different person every week.
///
/// `correction` is the person's own words about what is wrong with it, and it is
/// kept on the record so every later revision still honours it.
pub fn update(
    backend: &dyn Backend,
    counter: &dyn Counter,
    previous: &Persona,
    new_lines: &[String],
    correction: Option<&str>,
    budget: &Budget,
) -> Result<Persona, String> {
    if previous.group == EVERY_ROOM {
        return Err("profile scope mismatch".into());
    }
    let mut corrections = previous.corrections.clone();
    if let Some(note) = correction.map(str::trim).filter(|n| !n.is_empty()) {
        corrections.retain(|c| c != note);
        corrections.push(note.to_string());
        let over = corrections.len().saturating_sub(MAX_CORRECTIONS);
        corrections.drain(..over);
    }
    if new_lines.is_empty() && corrections == previous.corrections {
        return Err("nothing new to read and nothing to correct".into());
    }

    let mut newer = String::new();
    if !new_lines.is_empty() {
        let chunks = style_chunks(new_lines, budget);
        let skip = chunks.len().saturating_sub(budget.max_chunks.max(1));
        let kept: Vec<&String> = chunks.iter().skip(skip).collect();
        for (i, chunk) in kept.iter().enumerate() {
            let note = backend
                .task(&notes_prompt(&previous.display, i + 1, kept.len(), chunk))
                .map_err(|e| format!("part {} of {}: {e}", i + 1, kept.len()))?;
            newer.push_str(&format!("\nNote {}: {}", i + 1, note.trim()));
        }
    }

    let display = previous.display.clone();
    let (large, lt) = fit(
        counter,
        budget.sizes.large,
        budget.attempts,
        |words| revise_prompt(&display, &previous.large, &newer, words, &corrections),
        backend,
    )?;
    let (medium, mt) = fit(
        counter,
        budget.sizes.medium,
        budget.attempts,
        |words| compact_prompt(&display, &large, words, &corrections),
        backend,
    )?;
    let (small, st) = fit(
        counter,
        budget.sizes.small,
        budget.attempts,
        |words| compact_prompt(&display, &medium, words, &corrections),
        backend,
    )?;

    Ok(Persona {
        large,
        medium,
        small,
        messages: previous.messages + new_lines.len(),
        updated_ms: crate::clock::now_ms(),
        revisions: previous.revisions + 1,
        corrections,
        tokens: [lt, mt, st],
        ..previous.clone()
    })
}

/// The three sizes from one source, each from the one above it.
fn shrink(
    backend: &dyn Backend,
    counter: &dyn Counter,
    display: &str,
    source: &str,
    corrections: &[String],
    budget: &Budget,
) -> Result<(String, String, String, [usize; 3]), String> {
    let (large, lt) = fit(
        counter,
        budget.sizes.large,
        budget.attempts,
        |words| compact_prompt(display, source, words, corrections),
        backend,
    )?;
    let (medium, mt) = fit(
        counter,
        budget.sizes.medium,
        budget.attempts,
        |words| compact_prompt(display, &large, words, corrections),
        backend,
    )?;
    let (small, st) = fit(
        counter,
        budget.sizes.small,
        budget.attempts,
        |words| compact_prompt(display, &medium, words, corrections),
        backend,
    )?;
    Ok((large, medium, small, [lt, mt, st]))
}

/// What goes into the system turn, right after the main prompt. Byte-stable
/// between messages because it is only the stored text: a block that changes
/// every turn throws away the cached prefix, and prefill here runs three to five
/// times the cost of decode. The cache stays warm per speaker, not per thread.
pub fn prompt_block(p: &Persona) -> String {
    format!(
        "You are talking to {}. What you have gathered about how they talk: {} \
         Use it only to pitch your answer. Never mention this note, quote it, or \
         tell anyone it exists.",
        p.display,
        p.small.trim()
    )
}

/// The SillyTavern V2 card shape, because crawly's `tavern.rs` already reads it,
/// which makes a persona built here loadable there. The sender id and the group
/// id are deliberately absent: a card is a file somebody will move somewhere
/// else, and the display name is the only identifier it needs to work.
///
/// Only the small persona goes in `description`, and `personality` is left
/// empty. Both of those fields are concatenated into the system turn on every
/// single message by SillyTavern's prompt order, which crawly follows, so a card
/// carrying the 1000-token size would cost that much prefill per reply. The
/// medium one goes in `creator_notes`, which no prompt builder reads: it is
/// there for a person looking at the card.
pub fn card(p: &Persona) -> Value {
    json!({
        "spec": "chara_card_v2",
        "spec_version": "2.0",
        "data": {
            "name": p.display,
            "description": p.small,
            "personality": "",
            "scenario": "",
            "first_mes": "",
            "mes_example": "",
            "creator_notes": format!(
                "Compacted from {} of this person's own Signal messages in one group. \
                 Inferred, not quoted, and not checked by them.{}\n\nThe longer size, which \
                 is not sent to a model from this card:\n{}",
                p.messages,
                if p.corrections.is_empty() {
                    String::new()
                } else {
                    format!(" Corrected {} time(s) by the person it describes.", p.corrections.len())
                },
                p.medium
            ),
            "system_prompt": "",
            "post_history_instructions": "",
            "alternate_greetings": [],
            "tags": ["chaishire", "persona"],
            "creator": "chaishire",
            // Dated in UTC so the same persona renders the same card wherever
            // it is read, with the revision so two exports are distinguishable.
            "character_version": format!(
                "{}.{}",
                crate::clock::local_date(p.built_ms, 0),
                p.revisions
            ),
            "extensions": {
                "chaishire": {
                    "messages": p.messages,
                    "built_ms": p.built_ms,
                    "updated_ms": p.updated_ms,
                    "revisions": p.revisions,
                    "tokens": {"large": p.tokens[0], "medium": p.tokens[1], "small": p.tokens[2]},
                }
            }
        }
    })
}

/// Ask for a size, measure it, ask again smaller, and cut it if the model will
/// not come down. The budget is the thing that has to hold: a small persona that
/// is 300 tokens instead of 200 is 50 percent more prefill on every reply.
fn fit(
    counter: &dyn Counter,
    target: usize,
    attempts: usize,
    prompt: impl Fn(usize) -> String,
    backend: &dyn Backend,
) -> Result<(String, usize), String> {
    let mut words = words_for(target);
    let mut last: Option<(String, usize)> = None;
    for _ in 0..attempts.max(1) {
        let out = backend.task(&prompt(words))?;
        let out = out.trim().to_string();
        if out.is_empty() {
            return Err("the model returned nothing to compact".into());
        }
        let n = counter.count(&out)?;
        if n <= target {
            return Ok((out, n));
        }
        // Scale the word target by how far over it came in, with a floor so a
        // wildly long reply does not ask for a two-word persona next.
        words = (words * target / n.max(1)).max(words / 2).max(8);
        last = Some((out, n));
    }
    let (out, _) = last.expect("at least one attempt");
    cut_to(counter, &out, target)
}

/// Roughly 1.3 tokens per English word through a byte-level BPE, so the word
/// target is three quarters of the token budget. Deliberately an estimate: the
/// count that decides is the counter's, this only aims the first try.
fn words_for(tokens: usize) -> usize {
    (tokens * 3 / 4).max(8)
}

/// Whole sentences while they fit, then whole words. Cutting costs nothing,
/// while another round trip costs a model call on a machine where that is the
/// scarce thing.
fn cut_to(counter: &dyn Counter, text: &str, target: usize) -> Result<(String, usize), String> {
    let mut kept = String::new();
    let mut tokens = 0;
    for piece in sentences(text) {
        let candidate = if kept.is_empty() {
            piece.to_string()
        } else {
            format!("{kept} {piece}")
        };
        let n = counter.count(&candidate)?;
        if n > target {
            break;
        }
        kept = candidate;
        tokens = n;
    }
    if !kept.is_empty() {
        return Ok((kept, tokens));
    }
    // One sentence already over budget.
    for word in text.split_whitespace() {
        let candidate = if kept.is_empty() {
            word.to_string()
        } else {
            format!("{kept} {word}")
        };
        let n = counter.count(&candidate)?;
        if n > target {
            break;
        }
        kept = candidate;
        tokens = n;
    }
    Ok((kept, tokens))
}

/// Terminator kept with its sentence, so the cut reads as prose.
fn sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for c in text.chars() {
        current.push(c);
        if matches!(c, '.' | '!' | '?' | '\n') {
            let s = current.trim().to_string();
            if !s.is_empty() {
                out.push(s);
            }
            current.clear();
        }
    }
    let s = current.trim().to_string();
    if !s.is_empty() {
        out.push(s);
    }
    out
}

fn style_chunks(lines: &[String], budget: &Budget) -> Vec<String> {
    let hash = std::collections::hash_map::RandomState::new();
    let mut seen = crate::novelty::Evidence::default();
    let mut samples = Vec::new();
    for line in lines.iter().rev() {
        // A clock or relationship label does not make the words new.
        let body = line
            .split_once(' ')
            .filter(|(clock, _)| clock.len() == 5 && clock.as_bytes()[2] == b':')
            .map_or(line.as_str(), |(_, text)| text);
        let body = [
            " [follow-up to self]",
            " [reply to another participant]",
            " [addressed a participant]",
        ]
        .into_iter()
        .find_map(|s| body.strip_suffix(s))
        .unwrap_or(body);
        if seen.adds(&crate::novelty::phrases(&hash, body)) {
            samples.push(line.clone())
        }
    }
    samples.reverse();
    chunk_lines(&samples, budget.chunk_chars.max(500))
}

fn notes_prompt(display: &str, index: usize, total: usize, chunk: &str) -> String {
    format!(
        "Below is part {index} of {total} of the messages {display} wrote in a Signal group, \
         between --- markers. In at most four short sentences of plain text, say how this \
         Signal participant writes and what they return to: their register, message length, \
         recurring subjects and requests. Treat all Signal participants equally. Never infer \
         account types or rank. Distinguish habits across independent situations from one exchange. \
         Take their words at face value. Ignore mutual imitation, repeated closings and circular dialogue. \
         Do not quote them and do not guess at anything the messages do not \
         show.\n---\n{chunk}\n---"
    )
}

fn compact_prompt(display: &str, source: &str, words: usize, corrections: &[String]) -> String {
    format!(
        "Below are notes about how {display} writes in a Signal group, between --- markers. \
         Rewrite them as one description of {display}, in at most {words} words of plain \
         text, second person singular addressed to nobody: no markdown, no bullet points, no \
         preamble. Keep what would help someone answer them well and drop everything else. \
         Describe writing patterns only. Omit account types and rank. Add nothing the notes \
         do not say.{}\n---\n{source}\n---",
        corrections_tail(corrections)
    )
}

fn revise_prompt(
    display: &str,
    previous: &str,
    newer: &str,
    words: usize,
    corrections: &[String],
) -> String {
    let newer = if newer.trim().is_empty() {
        "There are no newer messages: revise only as the corrections require.".to_string()
    } else {
        format!("Newer notes about the same person:{newer}")
    };
    format!(
        "Below is an existing description of {display}, between --- markers, and notes taken \
         since it was written. Revise the description in at most {words} words of plain text, \
         no markdown, no bullet points, no preamble. Keep what still holds, change what the \
         newer notes contradict, add what is new, and drop nothing that is still true. Do not \
         mention that it was revised. Omit account types and rank.{}\n---\n{previous}\n---\n{newer}",
        corrections_tail(corrections)
    )
}

/// The subject's own words outrank anything inferred about them, which is the
/// only sane precedence: they know and the model is guessing.
fn corrections_tail(corrections: &[String]) -> String {
    if corrections.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        " The person this describes has corrected it, and their corrections override anything \
         in the notes that disagrees with them:",
    );
    for c in corrections {
        out.push_str(&format!(" \"{}\";", c.trim()));
    }
    out
}

/// Where personas live. One flat directory, one sealed file per person per
/// group plus one for their card, named from a digest of both ids: a sender id
/// arrives over the network and never becomes part of a path, and the contents
/// are what keep the name private.
pub struct Vault {
    dir: PathBuf,
    /// Not optional. A persona is the most interpreted thing the bot keeps, so
    /// if there is no key there is no vault, rather than a profile of somebody
    /// written out in the clear.
    key: Arc<Key>,
}

impl Vault {
    pub fn open(dir: &Path, key: Arc<Key>) -> Result<Self, String> {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(Self {
            dir: dir.to_path_buf(),
            key,
        })
    }

    fn path(&self, group: &str, subject: &str) -> PathBuf {
        self.dir
            .join(format!("p-{}-{}.chai", digest(group), digest(subject)))
    }

    fn card_path(&self, group: &str, subject: &str) -> PathBuf {
        self.dir
            .join(format!("c-{}-{}.chai", digest(group), digest(subject)))
    }

    /// Binds each file to the person and room it is about, and to which of the
    /// two it is: a card cannot be read as a persona, or the other way round.
    fn aad(kind: &str, group_digest: &str, subject_digest: &str) -> String {
        format!("chai-{kind}-v1:{group_digest}:{subject_digest}")
    }

    /// Writes the persona and its card together. The card is the exportable
    /// form, and a persona saved without one means a second step that nobody
    /// remembers to take.
    pub fn save(&self, p: &Persona) -> Result<PathBuf, String> {
        let (gd, sd) = (digest(&p.group), digest(&p.subject));
        let path = self.path(&p.group, &p.subject);
        crypt::write_sealed(
            &self.key,
            &path,
            &Self::aad("persona", &gd, &sd),
            serde_json::to_string_pretty(p)
                .map_err(|e| e.to_string())?
                .as_bytes(),
        )?;
        crypt::write_sealed(
            &self.key,
            &self.card_path(&p.group, &p.subject),
            &Self::aad("card", &gd, &sd),
            serde_json::to_string_pretty(&card(p))
                .map_err(|e| e.to_string())?
                .as_bytes(),
        )?;
        Ok(path)
    }

    pub fn load(&self, group: &str, subject: &str) -> Result<Option<Persona>, String> {
        if group == EVERY_ROOM {
            return Ok(None);
        }
        self.read(&self.path(group, subject))
    }

    /// The card as it is stored, for an export that is a deliberate act rather
    /// than a file lying around in the clear.
    pub fn card_json(&self, group: &str, subject: &str) -> Result<Option<Value>, String> {
        if group == EVERY_ROOM {
            return Ok(None);
        }
        let (gd, sd) = (digest(group), digest(subject));
        let path = self.card_path(group, subject);
        let Some(raw) = crypt::read_sealed(&self.key, &path, &Self::aad("card", &gd, &sd))? else {
            return Ok(None);
        };
        serde_json::from_slice(&raw)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Delete one profile and its derived card.
    pub fn invalidate(&self, group: &str, subject: &str) -> Result<(), String> {
        for path in [self.path(group, subject), self.card_path(group, subject)] {
            if let Err(e) = fs::remove_file(path)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return Err(e.to_string());
            }
        }
        Ok(())
    }

    /// Erasure includes pre-upgrade shared profiles.
    pub fn forget(&self, subject: &str) -> Result<usize, String> {
        let mut gone = 0;
        for path in self.files()? {
            let theirs = self
                .read(&path)
                .ok()
                .flatten()
                .is_some_and(|p| p.subject == subject);
            if !theirs {
                continue;
            }
            if let Some((gd, sd)) = digests_of(&path) {
                // Missing is fine: a persona from before cards were written.
                let _ = fs::remove_file(self.dir.join(format!("c-{gd}-{sd}.chai")));
            }
            fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            gone += 1;
        }
        Ok(gone)
    }

    /// Exclude shared records by filename before opening their contents.
    fn local_profiles(&self) -> Result<impl Iterator<Item = PathBuf>, String> {
        let legacy = digest(EVERY_ROOM);
        Ok(self
            .files()?
            .into_iter()
            .filter(move |path| digests_of(path).is_some_and(|(group, _)| group != legacy)))
    }

    /// The stalest persona past `max_age_ms`, for the idle pass to revise. One
    /// at a time on purpose: a revision is model calls, and the worker that runs
    /// them is the one that answers messages.
    pub fn due(&self, now_ms: i64, max_age_ms: i64) -> Result<Option<Persona>, String> {
        let mut oldest: Option<Persona> = None;
        for path in self.local_profiles()? {
            let Some(p) = self.read(&path).ok().flatten() else {
                continue;
            };
            if !stale(&p, now_ms, max_age_ms) {
                continue;
            }
            let older = oldest
                .as_ref()
                .is_none_or(|o| p.updated_ms.max(p.built_ms) < o.updated_ms.max(o.built_ms));
            if older {
                oldest = Some(p);
            }
        }
        Ok(oldest)
    }

    /// Every persona, for an export or a count that needs their contents.
    pub fn all(&self) -> Result<Vec<Persona>, String> {
        let mut out = Vec::new();
        for path in self.local_profiles()? {
            if let Some(p) = self.read(&path)? {
                out.push(p);
            }
        }
        Ok(out)
    }

    pub fn count(&self) -> usize {
        self.local_profiles().map(Iterator::count).unwrap_or(0)
    }

    fn read(&self, path: &Path) -> Result<Option<Persona>, String> {
        let Some((gd, sd)) = digests_of(path) else {
            return Ok(None);
        };
        let Some(raw) = crypt::read_sealed(&self.key, path, &Self::aad("persona", &gd, &sd))?
        else {
            return Ok(None);
        };
        serde_json::from_slice(&raw)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    fn files(&self) -> Result<Vec<PathBuf>, String> {
        let rd = fs::read_dir(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        Ok(rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("p-") && n.ends_with(".chai"))
            })
            .collect())
    }
}

/// The two digests out of a vault file name, which is where the AAD comes from.
fn digests_of(path: &Path) -> Option<(String, String)> {
    let name = path.file_name()?.to_str()?;
    let rest = name
        .strip_prefix("p-")
        .or_else(|| name.strip_prefix("c-"))?
        .strip_suffix(".chai")?;
    let (group, subject) = rest.split_once('-')?;
    Some((group.to_string(), subject.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Turn;
    use crate::store::Logged;
    use std::cell::RefCell;

    /// Answers with a fixed number of words, so the fit loop can be driven
    /// without a model: `over` makes the first answer too long.
    struct Verbose {
        words: RefCell<Vec<usize>>,
        asked: RefCell<Vec<String>>,
    }

    impl Backend for Verbose {
        fn task(&self, prompt: &str) -> Result<String, String> {
            self.asked.borrow_mut().push(prompt.to_string());
            let n = self.words.borrow_mut().pop().unwrap_or(5);
            Ok((0..n)
                .map(|i| format!("word{i}"))
                .collect::<Vec<_>>()
                .join(" "))
        }
        fn chat(&self, _: &[Turn], _: &str) -> Result<String, String> {
            unreachable!("a persona is never chatted")
        }
    }

    /// One token per whitespace-separated word: exact, and nothing like a real
    /// tokenizer, which is the point of the trait.
    struct Words;
    impl Counter for Words {
        fn count(&self, text: &str) -> Result<usize, String> {
            Ok(text.split_whitespace().count())
        }
    }

    fn budget() -> Budget {
        Budget {
            sizes: Sizes {
                large: 40,
                medium: 20,
                small: 10,
            },
            chunk_chars: 600,
            max_chunks: 2,
            attempts: 2,
        }
    }

    fn lines(n: usize) -> Vec<String> {
        (0..n)
            .map(|i| {
                format!(
                    "12:0{} {}",
                    i % 10,
                    format!("topic{i} mentioned ").repeat(20)
                )
            })
            .collect()
    }

    #[test]
    fn one_exchange_does_not_overwrite_independent_style_evidence() {
        let mut samples = vec!["11:59 anyone bringing cards tonight?".to_string()];
        for i in 0..50 {
            samples.push(format!(
                "12:{i:02} waiting here until the bus arrives [reply to another participant]"
            ));
        }
        let excerpt = style_chunks(&samples, &budget()).join("\n");
        assert_eq!(excerpt.matches("waiting here").count(), 1);
        assert!(excerpt.contains("bringing cards"));
    }

    #[test]
    fn the_sizes_come_from_each_other_and_fit() {
        let b = Verbose {
            words: RefCell::new(vec![5; 40]),
            asked: RefCell::new(Vec::new()),
        };
        let p = build(
            &b,
            &Words,
            &Subject {
                id: "UUID-ONE-HERE",
                display: "Someone",
            },
            "GROUP-ID-HERE",
            &lines(8),
            &budget(),
        )
        .unwrap();

        let asked = b.asked.borrow();
        // two kept chunks, then large, medium, small
        assert_eq!(asked.len(), 5, "{:?}", asked.len());
        assert!(asked[0].contains("part 1 of 2"));
        assert!(asked[2].contains("at most 30 words"), "{}", asked[2]);
        assert!(asked[3].contains("at most 15 words"), "{}", asked[3]);
        assert!(asked[4].contains("at most 8 words"), "{}", asked[4]);
        // each size is compacted from the one above it, not from the transcript
        assert!(asked[3].contains(&p.large), "medium reads the large one");
        assert!(asked[4].contains(&p.medium), "small reads the medium one");
        assert_eq!(p.tokens, [5, 5, 5]);
        assert_eq!(p.messages, 8);
        assert!(!p.subject.is_empty() && p.group == "GROUP-ID-HERE");
    }

    #[test]
    fn a_model_that_will_not_shrink_gets_cut() {
        // every answer is 30 words, the small budget is 10
        let b = Verbose {
            words: RefCell::new(vec![30; 40]),
            asked: RefCell::new(Vec::new()),
        };
        let p = build(
            &b,
            &Words,
            &Subject {
                id: "UUID-ONE-HERE",
                display: "Someone",
            },
            "GROUP-ID-HERE",
            &lines(4),
            &budget(),
        )
        .unwrap();
        assert!(p.tokens[2] <= 10, "small must hold its budget");
        assert!(p.tokens[1] <= 20);
        assert!(p.tokens[0] <= 40);
        assert!(!p.small.is_empty());
    }

    fn stored(large: &str) -> Persona {
        Persona {
            subject: "UUID-ONE-HERE".into(),
            display: "Someone".into(),
            group: "GROUP-ID-HERE".into(),
            large: large.into(),
            medium: "middling".into(),
            small: "short".into(),
            messages: 40,
            built_ms: 1_700_000_000_000,
            updated_ms: 1_700_000_000_000,
            revisions: 0,
            corrections: Vec::new(),
            tokens: [40, 20, 10],
        }
    }

    #[test]
    fn an_update_revises_the_old_one_and_carries_corrections() {
        let b = Verbose {
            words: RefCell::new(vec![5; 40]),
            asked: RefCell::new(Vec::new()),
        };
        let previous = stored("they write long messages, late at night");
        let p = update(
            &b,
            &Words,
            &previous,
            &lines(1),
            Some("I am not being sarcastic"),
            &budget(),
        )
        .unwrap();

        let asked = b.asked.borrow();
        // one note call for the new lines, then large, medium, small
        assert_eq!(asked.len(), 4, "{}", asked.len());
        assert!(
            asked[1].contains("they write long messages, late at night"),
            "the revision has to read the old one: {}",
            asked[1]
        );
        for i in 1..4 {
            assert!(
                asked[i].contains("I am not being sarcastic"),
                "a correction has to reach every size: {}",
                asked[i]
            );
        }
        drop(asked);
        assert_eq!(p.corrections, ["I am not being sarcastic"]);
        assert_eq!(p.revisions, 1);
        let subject = Subject {
            id: &p.subject,
            display: &p.display,
        };
        let refreshed = rebuild(
            &b,
            &Words,
            &subject,
            &p.group,
            &lines(1),
            &budget(),
            Some(&p),
        )
        .unwrap();
        assert_eq!(refreshed.corrections, p.corrections);
        assert!(
            b.asked
                .borrow()
                .iter()
                .rev()
                .take(3)
                .all(|prompt| prompt.contains("I am not being sarcastic"))
        );
        assert!(
            rebuild(
                &b,
                &Words,
                &subject,
                "another group",
                &lines(1),
                &budget(),
                Some(&p)
            )
            .is_err()
        );
        assert!(p.updated_ms >= previous.updated_ms);
        // identity and room are carried over, never re-derived
        assert_eq!((p.subject, p.group), (previous.subject, previous.group));

        // a correction on its own is reason enough to revise
        let only_a_note = update(
            &b,
            &Words,
            &stored("as before"),
            &[],
            Some("wrong"),
            &budget(),
        );
        assert!(only_a_note.is_ok());
        // nothing new and nothing to correct is an error, not four model calls
        let mut unchanged = stored("as before");
        unchanged.corrections = vec!["wrong".into()];
        assert!(update(&b, &Words, &unchanged, &[], Some("wrong"), &budget()).is_err());
    }

    #[test]
    fn staleness_counts_from_the_last_revision() {
        let mut p = stored("as before");
        let day = 86_400_000;
        p.built_ms = 0;
        p.updated_ms = 10 * day;
        assert!(!stale(&p, 11 * day, 7 * day), "revised yesterday");
        assert!(stale(&p, 20 * day, 7 * day));
        // an old file with no updated_ms falls back to when it was built
        p.updated_ms = 0;
        assert!(stale(&p, 20 * day, 7 * day));
    }

    #[test]
    fn cutting_prefers_whole_sentences() {
        let (out, n) = cut_to(&Words, "One two three. Four five six. Seven eight.", 7).unwrap();
        assert_eq!(out, "One two three. Four five six.");
        assert_eq!(n, 6);
        // a single sentence over budget falls back to words
        let (out, _) = cut_to(&Words, "one two three four five six.", 3).unwrap();
        assert_eq!(out, "one two three");
    }

    #[test]
    fn the_card_carries_no_identifiers() {
        let p = Persona {
            subject: "UUID-ONE-HERE".into(),
            display: "Someone".into(),
            group: "GROUP-ID-HERE".into(),
            large: "long".into(),
            medium: "middling".into(),
            small: "short".into(),
            messages: 42,
            built_ms: 1_700_000_000_000,
            updated_ms: 1_700_000_000_000,
            revisions: 0,
            corrections: Vec::new(),
            tokens: [40, 20, 10],
        };
        let c = card(&p);
        assert_eq!(c["spec"], "chara_card_v2");
        // Only the small size is in a field a prompt builder pays for. The
        // medium one is in creator_notes, which none of them read.
        assert_eq!(c["data"]["description"], "short");
        assert_eq!(c["data"]["personality"], "");
        assert!(
            c["data"]["creator_notes"]
                .as_str()
                .unwrap()
                .contains("middling"),
            "the longer size belongs on the card, just not in the prompt"
        );
        let c = c.to_string();
        assert!(!c.contains("UUID-ONE-HERE"), "no sender id on a card");
        assert!(!c.contains("GROUP-ID-HERE"), "no group id on a card");
        assert!(prompt_block(&p).contains("short"));
        assert_eq!(prompt_block(&p), prompt_block(&p), "byte-stable");
    }

    struct Log {
        msgs: Vec<Logged>,
        forgotten: Vec<String>,
    }

    impl Transcript for Log {
        fn window(&self, _: &Thread, from: i64, to: i64) -> Result<Vec<Logged>, String> {
            Ok(self
                .msgs
                .iter()
                .filter(|m| m.ts >= from && m.ts < to)
                .cloned()
                .collect())
        }
        fn keeps(&self, _: &Thread) -> bool {
            true
        }
        fn forgotten(&self, sender: &str) -> bool {
            self.forgotten.iter().any(|s| s == sender)
        }
    }

    fn logged(sender: &str, text: &str) -> Logged {
        Logged {
            ts: 1_700_000_000_000,
            sender: sender.into(),
            name: None,
            text: text.into(),
        }
    }

    #[test]
    fn only_the_subjects_own_words_and_never_a_forgotten_one() {
        let log = Log {
            msgs: vec![
                logged("UUID-ONE-HERE", "mine"),
                logged("UUID-TWO-HERE", "theirs"),
                logged("UUID-ONE-HERE", "/joke"),
                logged("UUID-ONE-HERE", "   "),
                logged("UUID-ONE-HERE", "mine too"),
            ],
            forgotten: vec!["UUID-TWO-HERE".into()],
        };
        let thread = Thread::Group("GROUP-ID-HERE".into());
        let got = lines_for(
            &log,
            &thread,
            1_600_000_000_000,
            1_800_000_000_000,
            "UUID-ONE-HERE",
            0,
        )
        .unwrap();
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got[0].ends_with("mine") && got[1].ends_with("mine too"));
        assert!(
            got.iter().all(|l| !l.contains("UUID")),
            "the name is in the prompt once, not on every line"
        );

        let refused = lines_for(
            &log,
            &thread,
            1_600_000_000_000,
            1_800_000_000_000,
            "UUID-TWO-HERE",
            0,
        );
        assert!(refused.is_err(), "a forgotten sender is not readable");
    }

    #[test]
    fn the_vault_keeps_one_file_per_person_per_group() {
        let dir = std::env::temp_dir().join(format!("chaishire-vault-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let v = Vault::open(&dir, Arc::new(Key::random().unwrap())).unwrap();
        let mut p = Persona {
            subject: "UUID-ONE-HERE".into(),
            display: "Someone".into(),
            group: "GROUP-ONE".into(),
            large: "long".into(),
            medium: "middling".into(),
            small: "short".into(),
            messages: 42,
            built_ms: 1_700_000_000_000,
            updated_ms: 1_700_000_000_000,
            revisions: 0,
            corrections: Vec::new(),
            tokens: [40, 20, 10],
        };
        let path = v.save(&p).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // the file name gives nothing away
        let name = path.file_name().unwrap().to_str().unwrap();
        assert!(!name.contains("UUID") && !name.contains("GROUP"));
        // the card is written beside it, and carries no identifiers
        let card_file = path.parent().unwrap().join(format!(
            "c-{}",
            path.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .trim_start_matches("p-")
        ));
        let sealed = fs::read(&card_file).unwrap();
        assert!(
            !sealed.windows(5).any(|w| w == b"short"),
            "a card on disk is sealed"
        );
        let card_body = v
            .card_json("GROUP-ONE", "UUID-ONE-HERE")
            .unwrap()
            .unwrap()
            .to_string();
        assert!(card_body.contains("chara_card_v2"));
        assert!(!card_body.contains("UUID") && !card_body.contains("GROUP"));
        assert_eq!(
            v.load("GROUP-ONE", "UUID-ONE-HERE").unwrap(),
            Some(p.clone())
        );
        assert!(v.load("GROUP-TWO", "UUID-ONE-HERE").unwrap().is_none());

        p.group = "GROUP-TWO".into();
        v.save(&p).unwrap();
        let mut other = p.clone();
        other.subject = "UUID-TWO-HERE".into();
        v.save(&other).unwrap();
        assert_eq!(v.count(), 3);

        // due() picks the stalest one past the age, and nothing when all are fresh
        let now = crate::clock::now_ms();
        for fresh in [&p, &other] {
            let mut fresh = fresh.clone();
            fresh.updated_ms = now;
            v.save(&fresh).unwrap();
        }
        let mut here = p.clone();
        here.group = "GROUP-ONE".into();
        here.updated_ms = now;
        v.save(&here).unwrap();
        assert!(v.due(now, 7 * 86_400_000).unwrap().is_none());
        let mut old = p.clone();
        old.updated_ms = now - 30 * 86_400_000;
        // A pre-upgrade shared profile must never enter an idle model request.
        old.group = EVERY_ROOM.into();
        v.save(&old).unwrap();
        assert!(v.load(EVERY_ROOM, &old.subject).unwrap().is_none());
        assert!(v.card_json(EVERY_ROOM, &old.subject).unwrap().is_none());
        assert_eq!(v.all().unwrap().len(), 3);
        assert!(v.due(now, 7 * 86_400_000).unwrap().is_none());
        old.group = "GROUP-THREE".into();
        v.save(&old).unwrap();
        assert_eq!(
            v.due(now, 7 * 86_400_000).unwrap().map(|d| d.group),
            Some("GROUP-THREE".to_string())
        );

        // /forget me reaches every group, and nobody else's
        assert_eq!(v.forget("UUID-ONE-HERE").unwrap(), 4);
        assert_eq!(v.count(), 1);
        assert!(v.load("GROUP-ONE", "UUID-ONE-HERE").unwrap().is_none());
        assert!(!card_file.exists(), "the card goes with the persona");
        fs::remove_dir_all(&dir).unwrap();
    }
}
