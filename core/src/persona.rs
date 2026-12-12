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
use crate::signal::Thread;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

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

/// Exact token counts, because the small persona has a budget it has to meet and
/// characters are not tokens. llama.cpp serves `/tokenize`; `Chars` is for a
/// caller with no backend to ask.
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
    /// Tokens in large, medium and small, by whatever counter built them.
    pub tokens: [usize; 3],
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
    if lines.is_empty() {
        return Err("no messages from them in that window".into());
    }
    let chunks = chunk_lines(lines, budget.chunk_chars.max(500));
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

    let (large, lt) = fit(
        backend,
        counter,
        subject.display,
        &joined,
        budget.sizes.large,
        budget.attempts,
    )?;
    let (medium, mt) = fit(
        backend,
        counter,
        subject.display,
        &large,
        budget.sizes.medium,
        budget.attempts,
    )?;
    let (small, st) = fit(
        backend,
        counter,
        subject.display,
        &medium,
        budget.sizes.small,
        budget.attempts,
    )?;

    Ok(Persona {
        subject: subject.id.to_string(),
        display: subject.display.to_string(),
        group: group.to_string(),
        large,
        medium,
        small,
        messages: lines.len(),
        built_ms: crate::clock::now_ms(),
        tokens: [lt, mt, st],
    })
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
pub fn card(p: &Persona) -> Value {
    json!({
        "spec": "chara_card_v2",
        "spec_version": "2.0",
        "data": {
            "name": p.display,
            "description": p.medium,
            "personality": p.small,
            "scenario": "",
            "first_mes": "",
            "mes_example": "",
            "creator_notes": format!(
                "Compacted from {} of this person's own Signal messages in one group. \
                 Inferred, not quoted, and not checked by them.",
                p.messages
            ),
            "system_prompt": "",
            "post_history_instructions": "",
            "alternate_greetings": [],
            "tags": ["chaishire", "persona"],
            "creator": "chaishire",
            // Dated in UTC so the same persona renders the same card wherever
            // it is read.
            "character_version": crate::clock::local_date(p.built_ms, 0),
            "extensions": {
                "chaishire": {
                    "messages": p.messages,
                    "built_ms": p.built_ms,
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
    backend: &dyn Backend,
    counter: &dyn Counter,
    display: &str,
    source: &str,
    target: usize,
    attempts: usize,
) -> Result<(String, usize), String> {
    let mut words = words_for(target);
    let mut last: Option<(String, usize)> = None;
    for _ in 0..attempts.max(1) {
        let out = backend.task(&compact_prompt(display, source, words))?;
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

fn notes_prompt(display: &str, index: usize, total: usize, chunk: &str) -> String {
    format!(
        "Below is part {index} of {total} of the messages {display} wrote in a Signal group, \
         between --- markers. In at most four short sentences of plain text, say how this \
         person writes and what they return to: their register, how long their messages run, \
         the subjects they raise, what they ask other people for. Describe the person, not \
         the conversation. Do not quote them and do not guess at anything the messages do not \
         show.\n---\n{chunk}\n---"
    )
}

fn compact_prompt(display: &str, source: &str, words: usize) -> String {
    format!(
        "Below are notes about how {display} writes in a Signal group, between --- markers. \
         Rewrite them as one description of {display}, in at most {words} words of plain \
         text, second person singular addressed to nobody: no markdown, no bullet points, no \
         preamble. Keep what would help someone answer them well and drop everything else. \
         Add nothing the notes do not say.\n---\n{source}\n---"
    )
}

/// Where personas live. One flat directory, one file per person per group, named
/// from a digest of both ids: a sender id arrives over the network and never
/// becomes part of a path.
pub struct Vault {
    dir: PathBuf,
}

impl Vault {
    pub fn open(dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(Self {
            dir: dir.to_path_buf(),
        })
    }

    fn path(&self, group: &str, subject: &str) -> PathBuf {
        self.dir
            .join(format!("p-{}-{}.json", digest(group), digest(subject)))
    }

    fn card_path(&self, group: &str, subject: &str) -> PathBuf {
        self.dir
            .join(format!("c-{}-{}.json", digest(group), digest(subject)))
    }

    /// Writes the persona and its card together. The card is the exportable
    /// form, and a persona saved without one means a second step that nobody
    /// remembers to take.
    pub fn save(&self, p: &Persona) -> Result<PathBuf, String> {
        let path = self.path(&p.group, &p.subject);
        write_private(
            &path,
            &serde_json::to_string_pretty(p).map_err(|e| e.to_string())?,
        )?;
        write_private(
            &self.card_path(&p.group, &p.subject),
            &serde_json::to_string_pretty(&card(p)).map_err(|e| e.to_string())?,
        )?;
        Ok(path)
    }

    pub fn load(&self, group: &str, subject: &str) -> Result<Option<Persona>, String> {
        let path = self.path(group, subject);
        match fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str(&raw)
                .map(Some)
                .map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    /// Everything about one person, in every group. Keyed by what is inside the
    /// files rather than by the digest, so one call answers /forget me however
    /// many rooms they share with the bot.
    pub fn forget(&self, subject: &str) -> Result<usize, String> {
        let mut gone = 0;
        for path in self.files()? {
            let theirs = fs::read_to_string(&path)
                .ok()
                .and_then(|raw| serde_json::from_str::<Persona>(&raw).ok())
                .is_some_and(|p| p.subject == subject);
            if theirs {
                let card = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| self.dir.join(format!("c-{}", n.trim_start_matches("p-"))));
                fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                if let Some(card) = card {
                    // Missing is fine: a persona from before cards were written.
                    let _ = fs::remove_file(card);
                }
                gone += 1;
            }
        }
        Ok(gone)
    }

    /// Whether this group has been told. Written before the first persona in it
    /// exists, which is the only ordering that makes the announcement mean
    /// anything.
    pub fn announced(&self, group: &str) -> bool {
        self.dir
            .join(format!("announced-{}", digest(group)))
            .exists()
    }

    pub fn mark_announced(&self, group: &str) -> Result<(), String> {
        write_private(
            &self.dir.join(format!("announced-{}", digest(group))),
            group,
        )
    }

    pub fn count(&self) -> usize {
        self.files().map(|f| f.len()).unwrap_or(0)
    }

    fn files(&self) -> Result<Vec<PathBuf>, String> {
        let rd = fs::read_dir(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))?;
        Ok(rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("p-") && n.ends_with(".json"))
            })
            .collect())
    }
}

fn write_private(path: &Path, body: &str) -> Result<(), String> {
    let mut f = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    f.write_all(body.as_bytes())
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// FNV-1a, 64 bit. Not a security property: it keeps network text out of path
/// names, and nothing more.
fn digest(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    format!("{h:016x}")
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
            .map(|i| format!("12:0{} {}", i % 10, "something said ".repeat(20)))
            .collect()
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
            tokens: [40, 20, 10],
        };
        let c = card(&p).to_string();
        assert!(c.contains("chara_card_v2"));
        assert!(c.contains("middling") && c.contains("short"));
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
        let v = Vault::open(&dir).unwrap();
        let mut p = Persona {
            subject: "UUID-ONE-HERE".into(),
            display: "Someone".into(),
            group: "GROUP-ONE".into(),
            large: "long".into(),
            medium: "middling".into(),
            small: "short".into(),
            messages: 42,
            built_ms: 1_700_000_000_000,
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
        let card_body = fs::read_to_string(&card_file).unwrap();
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

        assert!(!v.announced("GROUP-ONE"));
        v.mark_announced("GROUP-ONE").unwrap();
        assert!(v.announced("GROUP-ONE") && !v.announced("GROUP-TWO"));

        // /forget me reaches every group, and nobody else's
        assert_eq!(v.forget("UUID-ONE-HERE").unwrap(), 2);
        assert_eq!(v.count(), 1);
        assert!(v.load("GROUP-ONE", "UUID-ONE-HERE").unwrap().is_none());
        assert!(!card_file.exists(), "the card goes with the persona");
        fs::remove_dir_all(&dir).unwrap();
    }
}
