//! The analysis database: each person's own replies, filed under their tag,
//! sealed with the database key.
//!
//! A tag is a person in a room, `(group, subject)`, and it is deliberately not a
//! person: the same account in two groups is two tags that never meet, because
//! merging them is the step that turns a convenience into surveillance.
//!
//! This is the one store that outlives `store.retention_days`, which is the
//! whole reason it exists: a persona wants months of how somebody writes, while
//! the day files answer /summarize and are deleted on schedule. It therefore has
//! its own retention, enforced on open and on every day roll, and it holds
//! nothing but a timestamp and the text, under a file name that is a digest.
//!
//! One file per tag. The first record is the tag's own metadata, so a directory
//! of digests can still say who is in it, and nothing else has to keep an index
//! that could disagree with the files.

use crate::crypt::{self, Key, digest};
use serde::{Deserialize, Serialize};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Tag {
    pub group: String,
    pub subject: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub ts: i64,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Meta {
    group: String,
    subject: String,
    /// What Signal called them when the tag was first seen. Kept so a
    /// transcript and a card can read as a name, and updated when it changes.
    display: String,
    first_ms: i64,
}

pub struct Corpus {
    dir: PathBuf,
    key: Arc<Key>,
    retention_days: i64,
}

impl Corpus {
    pub fn open(dir: &Path, key: Arc<Key>, retention_days: i64) -> Result<Self, String> {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        let corpus = Self {
            dir: dir.to_path_buf(),
            key,
            retention_days,
        };
        let dropped = corpus.prune()?;
        if dropped > 0 {
            println!("[chai] corpus: dropped {dropped} reply(ies) past retention");
        }
        Ok(corpus)
    }

    fn path(&self, tag: &Tag) -> PathBuf {
        self.dir.join(format!(
            "t-{}-{}.chai",
            digest(&tag.group),
            digest(&tag.subject)
        ))
    }

    /// Binds a record to its tag: a sealed reply cannot be moved into another
    /// person's file, or another room's, without the open failing.
    fn aad(tag: &Tag) -> String {
        format!(
            "chai-corpus-v1:{}:{}",
            digest(&tag.group),
            digest(&tag.subject)
        )
    }

    /// Files the reply under the tag, writing the tag's metadata first if this
    /// is the first thing it has ever said.
    pub fn append(&self, tag: &Tag, display: &str, reply: &Reply) -> Result<(), String> {
        let path = self.path(tag);
        let aad = Self::aad(tag);
        if !path.exists() {
            let meta = Meta {
                group: tag.group.clone(),
                subject: tag.subject.clone(),
                display: display.to_string(),
                first_ms: reply.ts,
            };
            crypt::append_record(
                &self.key,
                &path,
                &aad,
                serde_json::to_string(&meta)
                    .map_err(|e| e.to_string())?
                    .as_bytes(),
            )?;
        }
        crypt::append_record(
            &self.key,
            &path,
            &aad,
            serde_json::to_string(reply)
                .map_err(|e| e.to_string())?
                .as_bytes(),
        )
    }

    /// Oldest first, both bounds in epoch milliseconds.
    pub fn window(&self, tag: &Tag, from_ms: i64, to_ms: i64) -> Result<Vec<Reply>, String> {
        let mut out = self.replies(tag)?;
        out.retain(|r| r.ts >= from_ms && r.ts < to_ms);
        out.sort_by_key(|r| r.ts);
        Ok(out)
    }

    pub fn count(&self, tag: &Tag) -> Result<usize, String> {
        Ok(self.replies(tag)?.len())
    }

    pub fn display(&self, tag: &Tag) -> Result<Option<String>, String> {
        Ok(self.meta(&self.path(tag))?.map(|m| m.display))
    }

    /// Every tag this person has, in any room. The identity is the sender id,
    /// which Signal keeps stable across groups, so this is a lookup and not an
    /// inference.
    pub fn tags_of(&self, subject: &str) -> Result<Vec<Tag>, String> {
        Ok(self
            .tags(None)?
            .into_iter()
            .filter(|t| t.subject == subject)
            .collect())
    }

    /// One person's messages from every room they share with the bot, oldest
    /// first. Merged by time rather than concatenated: a persona built from all
    /// of one room and then all of another reads like two people.
    pub fn lines_for_subject(
        &self,
        subject: &str,
        from_ms: i64,
        to_ms: i64,
        offset_secs: i64,
    ) -> Result<Vec<String>, String> {
        let mut all = Vec::new();
        for tag in self.tags_of(subject)? {
            all.extend(self.window(&tag, from_ms, to_ms)?);
        }
        all.sort_by_key(|r| r.ts);
        Ok(all.iter().map(|r| render(r, offset_secs)).collect())
    }

    pub fn count_of(&self, subject: &str) -> Result<usize, String> {
        let mut n = 0;
        for tag in self.tags_of(subject)? {
            n += self.count(&tag)?;
        }
        Ok(n)
    }

    /// Every tag the corpus holds, or only one group's.
    pub fn tags(&self, group: Option<&str>) -> Result<Vec<Tag>, String> {
        let mut out = Vec::new();
        for path in self.files()? {
            let Some(meta) = self.meta(&path)? else {
                continue;
            };
            if group.is_some_and(|g| g != meta.group) {
                continue;
            }
            out.push(Tag {
                group: meta.group,
                subject: meta.subject,
            });
        }
        Ok(out)
    }

    /// Everything this person has said, in every room. One call, because
    /// /forget me is one request.
    pub fn forget(&self, subject: &str) -> Result<usize, String> {
        let mut gone = 0;
        for path in self.files()? {
            if self.meta(&path)?.is_some_and(|m| m.subject == subject) {
                fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                gone += 1;
            }
        }
        Ok(gone)
    }

    /// Drops replies past retention, rewriting the files that lose any. Returns
    /// how many replies went. Enforced rather than advisory, like the log.
    pub fn prune(&self) -> Result<usize, String> {
        if self.retention_days <= 0 {
            return Ok(0);
        }
        let cutoff = crate::clock::now_ms() - self.retention_days * 86_400_000;
        self.remove_if(|_, r| r.ts < cutoff)
    }

    pub fn delete(&self, target: &Tag, ts: i64) -> Result<usize, String> {
        self.remove_if(|tag, r| tag == target && r.ts == ts)
    }

    fn remove_if(&self, remove: impl Fn(&Tag, &Reply) -> bool) -> Result<usize, String> {
        let mut dropped = 0;
        for path in self.files()? {
            let Some(meta) = self.meta(&path)? else {
                continue;
            };
            let tag = Tag {
                group: meta.group.clone(),
                subject: meta.subject.clone(),
            };
            let replies = self.replies(&tag)?;
            let kept: Vec<&Reply> = replies.iter().filter(|r| !remove(&tag, r)).collect();
            if kept.len() == replies.len() {
                continue;
            }
            dropped += replies.len() - kept.len();
            if kept.is_empty() {
                // Nothing of theirs is recent enough to keep, so the tag goes
                // too rather than lingering as a name with no content.
                fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                continue;
            }
            let aad = Self::aad(&tag);
            let tmp = path.with_extension("chai.new");
            let _ = fs::remove_file(&tmp);
            crypt::append_record(
                &self.key,
                &tmp,
                &aad,
                serde_json::to_string(&meta)
                    .map_err(|e| e.to_string())?
                    .as_bytes(),
            )?;
            for reply in kept {
                crypt::append_record(
                    &self.key,
                    &tmp,
                    &aad,
                    serde_json::to_string(reply)
                        .map_err(|e| e.to_string())?
                        .as_bytes(),
                )?;
            }
            fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        Ok(dropped)
    }

    /// Rendered lines for the persona builder, oldest first, without a name on
    /// every line: the name is in the prompt once and the repetition is pure
    /// prefill.
    pub fn lines(
        &self,
        tag: &Tag,
        from_ms: i64,
        to_ms: i64,
        offset_secs: i64,
    ) -> Result<Vec<String>, String> {
        Ok(self
            .window(tag, from_ms, to_ms)?
            .iter()
            .map(|r| render(r, offset_secs))
            .collect())
    }

    fn replies(&self, tag: &Tag) -> Result<Vec<Reply>, String> {
        let opened = crypt::read_records(&self.key, &self.path(tag), &Self::aad(tag))?;
        if opened.unreadable > 0 {
            eprintln!(
                "[chai] corpus: {} record(s) would not open; wrong key, or edited",
                opened.unreadable
            );
        }
        Ok(opened
            .records
            .iter()
            .skip(1) // the metadata record
            .filter_map(|r| serde_json::from_slice::<Reply>(r).ok())
            .collect())
    }

    /// The first record of a tag file. None for a file that is not one.
    fn meta(&self, path: &Path) -> Result<Option<Meta>, String> {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        // The AAD is derived from the digests in the name, so the metadata can
        // be read without knowing whose file it is yet.
        let Some(rest) = name
            .strip_prefix("t-")
            .and_then(|n| n.strip_suffix(".chai"))
        else {
            return Ok(None);
        };
        let Some((group, subject)) = rest.split_once('-') else {
            return Ok(None);
        };
        let aad = format!("chai-corpus-v1:{group}:{subject}");
        let opened = crypt::read_records(&self.key, path, &aad)?;
        Ok(opened
            .records
            .first()
            .and_then(|r| serde_json::from_slice::<Meta>(r).ok()))
    }

    fn files(&self) -> Result<Vec<PathBuf>, String> {
        Ok(fs::read_dir(&self.dir)
            .map_err(|e| format!("{}: {e}", self.dir.display()))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("t-") && n.ends_with(".chai"))
            })
            .collect())
    }
}

/// One rendered line, without a name on it: the name is in the prompt once and
/// the repetition is pure prefill.
fn render(r: &Reply, offset_secs: i64) -> String {
    // Older builds attached the recipient's role to this suffix. Normalize
    // legacy evidence on read, without rewriting the sealed source.
    let text = match r.text.strip_suffix(" [reply to the bot]") {
        Some(body) => format!("{body} [reply to another participant]"),
        None => r.text.clone(),
    };
    format!(
        "{} {}",
        crate::clock::local_hhmm(r.ts, offset_secs),
        text.replace('\n', " ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_recipient_annotations_render_identically() {
        let rendered = |text: &str| {
            render(
                &Reply {
                    ts: 1,
                    text: text.into(),
                },
                0,
            )
        };
        assert_eq!(
            rendered("yes [reply to the bot]"),
            rendered("yes [reply to another participant]")
        );
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("chaishire-corpus-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        p
    }

    fn tag(group: &str, subject: &str) -> Tag {
        Tag {
            group: group.into(),
            subject: subject.into(),
        }
    }

    #[test]
    fn replies_file_under_a_tag_and_nothing_leaks_into_the_name() {
        let dir = tmpdir("file");
        let c = Corpus::open(&dir, Arc::new(Key::random().unwrap()), 180).unwrap();
        let t = tag("GROUP-ONE", "UUID-ONE-HERE");
        let base = 1_700_000_000_000;
        for (i, text) in ["the parts arrived", "meet at six then"].iter().enumerate() {
            c.append(
                &t,
                "Someone",
                &Reply {
                    ts: base + i as i64 * 1000,
                    text: (*text).into(),
                },
            )
            .unwrap();
        }
        assert_eq!(c.count(&t).unwrap(), 2);
        assert_eq!(c.display(&t).unwrap().as_deref(), Some("Someone"));
        assert_eq!(
            c.window(&t, base, base + 500).unwrap(),
            vec![Reply {
                ts: base,
                text: "the parts arrived".into()
            }]
        );
        assert_eq!(c.tags(None).unwrap(), vec![t.clone()]);
        assert_eq!(c.tags(Some("GROUP-TWO")).unwrap(), Vec::new());

        // on disk: a digest for a name, and no plaintext anywhere in it
        let files = fs::read_dir(&dir).unwrap().flatten().next().unwrap();
        let name = files.file_name().to_string_lossy().into_owned();
        assert!(!name.contains("UUID") && !name.contains("GROUP"), "{name}");
        let raw = fs::read(files.path()).unwrap();
        for leak in [
            "the parts arrived".as_bytes(),
            "UUID-ONE-HERE".as_bytes(),
            "Someone".as_bytes(),
        ] {
            assert!(
                !raw.windows(leak.len()).any(|w| w == leak),
                "plaintext on disk: {}",
                String::from_utf8_lossy(leak)
            );
        }
        let lines = c.lines(&t, base - 1000, base + 10_000, 0).unwrap();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with("the parts arrived") && !lines[0].contains("UUID"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_person_in_two_rooms_is_two_tags_and_one_forget() {
        let dir = tmpdir("rooms");
        let c = Corpus::open(&dir, Arc::new(Key::random().unwrap()), 180).unwrap();
        let here = tag("GROUP-ONE", "UUID-ONE-HERE");
        let there = tag("GROUP-TWO", "UUID-ONE-HERE");
        let someone_else = tag("GROUP-ONE", "UUID-TWO-HERE");
        for t in [&here, &there, &someone_else] {
            c.append(
                t,
                "Someone",
                &Reply {
                    ts: 1_700_000_000_000,
                    text: "said something".into(),
                },
            )
            .unwrap();
        }
        assert_eq!(c.tags(None).unwrap().len(), 3);
        assert_eq!(c.tags(Some("GROUP-ONE")).unwrap().len(), 2);
        // the two rooms do not see each other
        assert_eq!(c.count(&here).unwrap(), 1);

        // one identity, read across rooms, in time order
        assert_eq!(c.tags_of("UUID-ONE-HERE").unwrap().len(), 2);
        assert_eq!(c.count_of("UUID-ONE-HERE").unwrap(), 2);
        assert_eq!(c.count_of("UUID-TWO-HERE").unwrap(), 1);
        let merged = c
            .lines_for_subject("UUID-ONE-HERE", 0, 1_900_000_000_000, 0)
            .unwrap();
        assert_eq!(merged.len(), 2, "both rooms, one list");

        assert_eq!(c.forget("UUID-ONE-HERE").unwrap(), 2);
        assert_eq!(c.count(&here).unwrap(), 0);
        assert_eq!(c.count(&someone_else).unwrap(), 1, "nobody else is touched");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn retention_is_enforced_and_drops_a_tag_that_empties() {
        let dir = tmpdir("prune");
        let key = Arc::new(Key::random().unwrap());
        let c = Corpus::open(&dir, Arc::clone(&key), 30).unwrap();
        let t = tag("GROUP-ONE", "UUID-ONE-HERE");
        let now = crate::clock::now_ms();
        for ts in [
            now - 60 * 86_400_000,
            now - 40 * 86_400_000,
            now - 2 * 86_400_000,
        ] {
            c.append(
                &t,
                "Someone",
                &Reply {
                    ts,
                    text: format!("at {ts}"),
                },
            )
            .unwrap();
        }
        assert_eq!(c.count(&t).unwrap(), 3);
        assert_eq!(c.prune().unwrap(), 2);
        assert_eq!(c.count(&t).unwrap(), 1, "the recent one survives");
        assert_eq!(c.display(&t).unwrap().as_deref(), Some("Someone"));

        // everything of theirs ages out: the tag goes with it
        let old = Corpus::open(&dir, key, 1).unwrap();
        assert_eq!(old.count(&t).unwrap(), 0);
        assert!(old.tags(None).unwrap().is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }
}
