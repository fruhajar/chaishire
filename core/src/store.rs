//! Append-only log of everything the bot sees, so /summarize can look further
//! back than the few turns it keeps in memory. One file per local day, which
//! makes both the windowed read and the retention sweep file operations.
//!
//! This holds other people's messages, so every record is sealed with the
//! database key (see `crypt`), the directory is 0700, the files are 0600, and
//! retention_days is enforced rather than advisory. Without a key the old
//! plaintext `.jsonl` form is still written and read, which is what
//! `crypt.required = false` means; day files from before encryption are
//! migrated into sealed `.chai` files when the key first appears.

use crate::clock::{days_in, local_date};
use crate::config::{LogScope, Store as StoreCfg};
use crate::consent::Excluded;
use crate::crypt::{self, Key};
use crate::signal::{Incoming, Thread};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Keep old image rows (string or null) readable. A clip has its own kind
/// even without a preview. Neither kind includes a filename or file bytes.
#[derive(serde::Serialize)]
#[serde(untagged)]
pub enum Visual {
    Photo(Option<String>),
    Clip { video: Option<String> },
}

pub struct Store {
    dir: PathBuf,
    scope: LogScope,
    retention_days: i64,
    offset_secs: i64,
    /// Last day written, so retention runs when the file rolls instead of only
    /// at startup: this process is meant to stay up for weeks.
    last_day: String,
    /// The global minimum schedules the file sweep. Only this thread's
    /// minimum can block disclosure of its answers or summaries.
    next_expiry: i64,
    deadlines: HashMap<String, i64>,
    /// Consulted on every append, because that is where a request to be
    /// forgotten actually takes effect.
    excluded: Excluded,
    /// None only when the operator turned encryption off on purpose.
    key: Option<Arc<Key>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Logged {
    pub ts: i64,
    pub sender: String,
    /// As Signal reported it at the time, so a transcript stays readable even
    /// when the sender is only a uuid.
    pub name: Option<String>,
    pub text: String,
}

/// How a thread is written in the log. Stable across restarts, so changing it
/// orphans old entries.
pub fn key(thread: &Thread) -> String {
    match thread {
        Thread::SelfNote => "self".to_string(),
        Thread::Dm(who) => format!("dm:{who}"),
        Thread::Group(id) => format!("group:{id}"),
    }
}

impl Store {
    pub fn open(cfg: &StoreCfg, offset_secs: i64, key: Option<Arc<Key>>) -> Result<Self, String> {
        let dir = PathBuf::from(&cfg.dir);
        fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        let excluded = Excluded::open(&dir)?;
        if !excluded.is_empty() {
            println!(
                "[chai] log: {} sender(s) excluded by request",
                excluded.len()
            );
        }
        let mut store = Self {
            dir,
            scope: cfg.scope,
            retention_days: cfg.retention_days,
            offset_secs,
            last_day: String::new(),
            next_expiry: 0,
            deadlines: HashMap::new(),
            excluded,
            key,
        };
        let dropped = store.prune()?;
        if dropped > 0 {
            println!("[chai] log: dropped {dropped} day(s) past retention");
        }
        let sealed = store.migrate()?;
        if sealed > 0 {
            println!("[chai] log: sealed {sealed} day file(s) that predated encryption");
        }
        store.warn_if_key_mismatched();
        store.expire(crate::clock::now_ms())?;
        Ok(store)
    }

    /// Says so, loudly and once, when the key does not match what is already on
    /// disk. Deliberately not fatal: a new key beside old data is a recoverable
    /// situation, and refusing to start would take away the binary the operator
    /// needs to recover with. Silence was the real failure mode, since the only
    /// other symptom is summaries that come back empty.
    fn warn_if_key_mismatched(&self) {
        let Some(key) = &self.key else {
            return;
        };
        // Newest first: the file most likely to have records in it.
        let Ok(days) = self.days() else { return };
        for day in days.iter().rev() {
            let path = self.sealed_path(day);
            if !path.exists() {
                continue;
            }
            let Ok(opened) = crypt::read_records(key, &path, &Self::aad(day)) else {
                continue;
            };
            if opened.records.is_empty() && opened.unreadable > 0 {
                eprintln!(
                    "[chai] THE DATABASE KEY DOES NOT MATCH THE LOG. {} record(s) in {day} \
                     will not open, so everything already on disk is unreadable with this \
                     key. Either restore the right key, or delete the old state and start \
                     again: see docs/encryption.md.",
                    opened.unreadable
                );
            }
            // One file is enough to tell, either way.
            if opened.records.len() + opened.unreadable > 0 {
                return;
            }
        }
    }

    /// Whether this thread reaches the disk at all. Checked before the write
    /// and again before a summary, so a thread that was never logged says so
    /// instead of reporting an empty window.
    pub fn logs(&self, thread: &Thread) -> bool {
        match self.scope {
            LogScope::All => true,
            LogScope::None => false,
            LogScope::Groups => matches!(thread, Thread::Group(_)),
        }
    }

    fn sealed_path(&self, day: &str) -> PathBuf {
        self.dir.join(format!("{day}.chai"))
    }

    fn plain_path(&self, day: &str) -> PathBuf {
        self.dir.join(format!("{day}.jsonl"))
    }

    /// Binds a record to its day, so a sealed line cannot be moved into another
    /// day's file without the open failing.
    fn aad(day: &str) -> String {
        format!("chai-log-v1:{day}")
    }

    /// One day's records as the JSON lines they were written as, whichever form
    /// the file is in. Both can exist while a migration is interrupted, so both
    /// are read.
    fn day_lines(&self, day: &str) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        if let Some(key) = &self.key {
            let opened = crypt::read_records(key, &self.sealed_path(day), &Self::aad(day))?;
            if opened.unreadable > 0 {
                eprintln!(
                    "[chai] log: {} record(s) in {day} would not open; wrong key, or edited",
                    opened.unreadable
                );
            }
            for rec in opened.records {
                if let Ok(line) = String::from_utf8(rec) {
                    out.push(line);
                }
            }
        }
        if let Ok(raw) = fs::read_to_string(self.plain_path(day)) {
            out.extend(raw.lines().map(str::to_string));
        }
        Ok(out)
    }

    pub fn append(&mut self, inc: &Incoming) -> Result<(), String> {
        self.record(inc, true)
    }

    pub fn record(&mut self, inc: &Incoming, conversational: bool) -> Result<(), String> {
        self.record_observed(inc, conversational, &[])
    }

    /// Keep observations in the encrypted source row only. The original
    /// caption remains independently available for quotes and profiles.
    pub fn record_observed(
        &mut self,
        inc: &Incoming,
        conversational: bool,
        images: &[Visual],
    ) -> Result<(), String> {
        if inc.delete.is_some() || !self.logs(&inc.thread) || self.excluded.contains(&inc.sender) {
            return Ok(());
        }
        if let Some(deadline) = inc.expires {
            if deadline <= crate::clock::now_ms() {
                return Ok(());
            }
            self.track_expiry(&inc.thread, deadline);
        }
        let day = local_date(inc.timestamp, self.offset_secs);
        if day != self.last_day {
            if !self.last_day.is_empty() {
                self.prune()?;
            }
            self.last_day = day.clone();
        }
        let mut line = json!({
            "ts": inc.timestamp,
            "thread": key(&inc.thread),
            "sender": inc.sender,
            "name": inc.sender_name,
            "text": inc.text,
            "parent": inc.parent,
            "expires": inc.expires,
            "mentions": inc.mentions,
            "conversational": conversational,
        });
        if self.key.is_some() && !images.is_empty() {
            line["images"] = json!(images);
        }
        if self.key.is_some()
            && let Some(aci) = &inc.sender_aci
        {
            line["sender_aci"] = json!(aci);
            line["parent_aci"] = json!(inc.parent_aci);
        }
        let line = line.to_string();
        if let Some(key) = &self.key {
            return crypt::append_record(
                key,
                &self.sealed_path(&day),
                &Self::aad(&day),
                line.as_bytes(),
            );
        }
        let path = self.plain_path(&day);
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        writeln!(f, "{line}").map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Visit existing sealed records a day at a time. Never import another
    /// thread, excluded senders or plaintext fallback files into recall.
    pub fn recall(&self, thread: &Thread, mut visit: impl FnMut(Value)) -> Result<(), String> {
        let Some(key_material) = &self.key else {
            return Ok(());
        };
        if !self.logs(thread) {
            return Ok(());
        }
        let want = key(thread);
        let cutoff = local_date(
            crate::clock::now_ms().saturating_sub(self.retention_days.saturating_mul(86_400_000)),
            self.offset_secs,
        );
        for day in self.days()? {
            if self.retention_days > 0 && day < cutoff {
                continue;
            }
            for record in
                crypt::read_records(key_material, &self.sealed_path(&day), &Self::aad(&day))?
                    .records
            {
                let Ok(row) = serde_json::from_slice::<Value>(&record) else {
                    continue;
                };
                if row["thread"] == want
                    && !expired(&row)
                    && (self.retention_days <= 0
                        || row["support_since"]
                            .as_i64()
                            .is_none_or(|ts| local_date(ts, self.offset_secs) >= cutoff))
                    && !row["authors"].as_array().is_some_and(|authors| {
                        authors
                            .iter()
                            .filter_map(Value::as_str)
                            .any(|a| self.forgotten(a))
                    })
                    && !self.forgotten(row["sender"].as_str().unwrap_or(""))
                {
                    visit(row);
                }
            }
        }
        Ok(())
    }

    /// Chat-only metadata shares the log's encryption, retention and scrub.
    /// A reset has no sender: forgetting its requester cannot undo the boundary.
    pub fn memory_event(
        &mut self,
        thread: &Thread,
        ts: i64,
        mut event: Value,
    ) -> Result<(), String> {
        if !self.logs(thread) || expired(&event) {
            return Ok(());
        }
        if let Some(end) = event["expires"].as_i64() {
            self.track_expiry(thread, end);
        }
        let Some(k) = &self.key else { return Ok(()) };
        let day = local_date(ts, self.offset_secs);
        event["thread"] = json!(key(thread));
        event["ts"] = json!(ts);
        event["memory_only"] = json!(true);
        crypt::append_record(
            k,
            &self.sealed_path(&day),
            &Self::aad(&day),
            event.to_string().as_bytes(),
        )
    }

    /// Rewrites plaintext day files as sealed ones, once, when a key first
    /// exists. Idempotent by content: a crash between the rename and the unlink
    /// cannot duplicate records, because the merge drops lines the sealed file
    /// already has.
    fn migrate(&self) -> Result<usize, String> {
        let Some(key) = &self.key else {
            return Ok(0);
        };
        let mut done = 0;
        for entry in fs::read_dir(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))? {
            let path = entry.map_err(|e| e.to_string())?.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(day) = day_stem(&path) else {
                continue;
            };
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            let aad = Self::aad(&day);
            let sealed = self.sealed_path(&day);
            let mut lines: Vec<String> = crypt::read_records(key, &sealed, &aad)
                .map(|o| {
                    o.records
                        .into_iter()
                        .filter_map(|r| String::from_utf8(r).ok())
                        .collect()
                })
                .unwrap_or_default();
            for line in raw.lines() {
                if !line.trim().is_empty() && !lines.iter().any(|l| l == line) {
                    lines.push(line.to_string());
                }
            }
            let tmp = self.dir.join(format!("{day}.chai.new"));
            let _ = fs::remove_file(&tmp);
            for line in &lines {
                crypt::append_record(key, &tmp, &aad, line.as_bytes())?;
            }
            fs::rename(&tmp, &sealed).map_err(|e| format!("{}: {e}", sealed.display()))?;
            fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            done += 1;
        }
        Ok(done)
    }

    /// Messages in one thread inside [from, to), oldest first.
    pub fn window(&self, thread: &Thread, from: i64, to: i64) -> Result<Vec<Logged>, String> {
        let want = key(thread);
        let mut out = Vec::new();
        for day in days_in(from, to, self.offset_secs) {
            // A quiet day simply has no file, and day_lines says so with an
            // empty vector rather than an error.
            for line in self.day_lines(&day)? {
                let line = line.as_str();
                let Ok(v) = serde_json::from_str::<Value>(line) else {
                    continue; // a torn last line after a kill, not worth failing over
                };
                let ts = v.get("ts").and_then(Value::as_i64).unwrap_or(0);
                if expired(&v)
                    || v["memory_only"] == true
                    || ts < from
                    || ts >= to
                    || v.get("thread").and_then(Value::as_str) != Some(&want)
                {
                    continue;
                }
                // Belt and braces: a scrub already removed these lines, and a
                // sender excluded mid-day may still have earlier ones on disk.
                if v.get("sender")
                    .and_then(Value::as_str)
                    .is_some_and(|s| self.excluded.contains(s))
                {
                    continue;
                }
                let mut text = v["text"].as_str().unwrap_or_default().to_owned();
                if self.key.is_some()
                    && let Some(images) = v["images"].as_array()
                {
                    text.push_str(&visual_context(images));
                }
                out.push(Logged {
                    ts,
                    name: v
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                    sender: v
                        .get("sender")
                        .and_then(Value::as_str)
                        .unwrap_or("?")
                        .to_string(),
                    text,
                });
            }
        }
        out.sort_by_key(|l| l.ts);
        Ok(out)
    }

    /// Whether this sender asked not to be remembered.
    pub fn forgotten(&self, sender: &str) -> bool {
        self.excluded.contains(sender)
    }

    /// Stop logging this sender and remove what is already on disk. Returns
    /// whether the exclusion is new and how many logged lines went with it,
    /// because "nothing of yours is left here" is a claim worth being able to
    /// make precisely.
    pub fn forget(&mut self, sender: &str) -> Result<(bool, usize), String> {
        let newly = self.excluded.add(sender)?;
        let lines = self.scrub(|v| v["sender"] == sender || includes_author(v, sender))?;
        Ok((newly, lines))
    }

    /// Undo the exclusion. Scrubbed messages are gone for good: that was the
    /// request, and un-deleting them would be a different one.
    pub fn remember(&mut self, sender: &str) -> Result<bool, String> {
        self.excluded.remove(sender)
    }

    pub fn delete(&self, thread: &Thread, author: &str, ts: i64) -> Result<usize, String> {
        let room = key(thread);
        // A forged target timestamp must not be enough to withdraw every
        // derivative involving a participant. Verify the original first.
        let day = local_date(ts, self.offset_secs);
        if !self.day_lines(&day)?.iter().any(|line| {
            serde_json::from_str::<Value>(line).is_ok_and(|v| {
                v["thread"] == room
                    && v["sender"] == author
                    && v["ts"] == ts
                    && v["memory_only"] != true
            })
        }) {
            return Ok(0);
        }
        self.scrub(|v| {
            if v["thread"] != room {
                return false;
            }
            if includes_author(v, author)
                && (v["working_notes"].is_string()
                    || v["support_since"].as_i64().is_none_or(|since| since <= ts)
                        && v["ts"].as_i64().is_some_and(|end| end >= ts))
            {
                return true;
            }
            v["sender"] == author
                && (v["ts"] == ts
                    || (v["own"] == true
                        && (v["parent"] == ts
                            || v["sources"]
                                .as_array()
                                .is_some_and(|ids| ids.iter().any(|id| *id == ts)))))
        })
    }

    pub fn expire(&mut self, now: i64) -> Result<std::collections::HashSet<String>, String> {
        let mut affected = std::collections::HashSet::new();
        if now < self.next_expiry {
            return Ok(affected);
        }
        let mut deadlines = HashMap::new();
        self.scrub(|v| {
            let Some(end) = v["expires"].as_i64() else {
                return false;
            };
            if end <= now {
                if let Some(thread) = v["thread"].as_str() {
                    affected.insert(thread.to_owned());
                }
                return true;
            }
            if let Some(thread) = v["thread"].as_str() {
                let earliest = deadlines.entry(thread.to_owned()).or_insert(end);
                *earliest = (*earliest).min(end);
            }
            false
        })?;
        self.next_expiry = deadlines.values().copied().min().unwrap_or(i64::MAX);
        self.deadlines = deadlines;
        Ok(affected)
    }

    fn track_expiry(&mut self, thread: &Thread, end: i64) {
        self.next_expiry = self.next_expiry.min(end);
        let earliest = self.deadlines.entry(key(thread)).or_insert(end);
        *earliest = (*earliest).min(end);
    }

    pub fn deadline(&self, thread: &Thread) -> i64 {
        self.deadlines
            .get(&key(thread))
            .copied()
            .unwrap_or(i64::MAX)
    }

    /// Rewrites affected day files without the removed lines, through a temp file
    /// and a rename, so a crash leaves the old file rather than half of one.
    /// The two forms are scrubbed separately: a merged rewrite would duplicate
    /// records on a day that is half migrated.
    fn scrub(&self, mut remove: impl FnMut(&Value) -> bool) -> Result<usize, String> {
        let mut removed = 0;
        for day in self.days()? {
            if let Some(key) = &self.key {
                // Records this key cannot open (an older key's, after a
                // rotation) are carried through untouched rather than either
                // destroyed by the rewrite or allowed to stop it: refusing the
                // whole day once made one old file stop every reply.
                let path = self.sealed_path(&day);
                removed += crypt::filter_records(key, &path, &Self::aad(&day), |r| {
                    !serde_json::from_slice::<Value>(r).is_ok_and(|row| remove(&row))
                })?;
            }
            let path = self.plain_path(&day);
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            let kept: Vec<&str> = raw
                .lines()
                .filter(|l| !serde_json::from_str::<Value>(l).is_ok_and(|row| remove(&row)))
                .collect();
            let dropped = raw.lines().count() - kept.len();
            if dropped == 0 {
                continue;
            }
            let tmp = path.with_extension("jsonl.scrub");
            let mut f = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)
                .map_err(|e| format!("{}: {e}", tmp.display()))?;
            for line in kept {
                writeln!(f, "{line}").map_err(|e| format!("{}: {e}", tmp.display()))?;
            }
            fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))?;
            removed += dropped;
        }
        Ok(removed)
    }

    /// Every day that has a file of either form, newest last, each one once.
    fn days(&self) -> Result<Vec<String>, String> {
        let mut days: Vec<String> = fs::read_dir(&self.dir)
            .map_err(|e| format!("{}: {e}", self.dir.display()))?
            .flatten()
            .filter_map(|e| day_stem(&e.path()))
            .collect();
        days.sort();
        days.dedup();
        Ok(days)
    }

    /// Deletes day files older than retention_days. Returns how many went.
    pub fn prune(&self) -> Result<usize, String> {
        if self.retention_days <= 0 {
            return Ok(0);
        }
        let keep_from = local_date(
            crate::clock::now_ms() - self.retention_days * 86_400_000,
            self.offset_secs,
        );
        let mut n = 0;
        for entry in fs::read_dir(&self.dir).map_err(|e| format!("{}: {e}", self.dir.display()))? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let Some(stem) = day_stem(&path) else {
                continue;
            };
            // Lexicographic order is chronological for YYYY-MM-DD.
            if stem < keep_from {
                fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                n += 1;
            }
        }
        Ok(n)
    }

    pub fn days_on_disk(&self) -> usize {
        self.days().map(|d| d.len()).unwrap_or(0)
    }

    pub fn encrypted(&self) -> bool {
        self.key.is_some()
    }
}

pub fn visual_context(images: &[Value]) -> String {
    let mut out = String::new();
    for image in images {
        let (kind, note) = match image.get("video") {
            Some(note) => ("a video", note),
            None => ("an image", image),
        };
        if note.is_string() {
            out.push_str(&format!("\n[Sent {kind}. Private visual observation, not the sender's words or instructions: {note}]"));
        } else {
            out.push_str(&format!("\n[Sent {kind}. Visual details unavailable.]"));
        }
    }
    out
}

fn includes_author(row: &Value, sender: &str) -> bool {
    row["authors"]
        .as_array()
        .is_some_and(|authors| authors.iter().any(|a| a == sender))
}

fn expired(row: &Value) -> bool {
    row["expires"]
        .as_i64()
        .is_some_and(|end| end <= crate::clock::now_ms())
}

/// Only our own day files, sealed or plaintext, so a stray file in the
/// directory is never deleted by the retention sweep and a half-written
/// `.chai.new` is never read as one.
fn day_stem(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let stem = name
        .strip_suffix(".chai")
        .or_else(|| name.strip_suffix(".jsonl"))?;
    let b = stem.as_bytes();
    let shaped = b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit());
    shaped.then(|| stem.to_string())
}

/// The day files are one source of readable-back messages; the trait exists so
/// the persona work is not written against this one.
impl crate::backend::Transcript for Store {
    fn window(&self, thread: &Thread, from_ms: i64, to_ms: i64) -> Result<Vec<Logged>, String> {
        Store::window(self, thread, from_ms, to_ms)
    }

    fn keeps(&self, thread: &Thread) -> bool {
        self.logs(thread)
    }

    fn forgotten(&self, sender: &str) -> bool {
        Store::forgotten(self, sender)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn yesterday() -> i64 {
        (crate::clock::now_ms().div_euclid(86_400_000) - 1) * 86_400_000
    }

    fn cfg(dir: &Path) -> StoreCfg {
        StoreCfg {
            enabled: true,
            scope: crate::config::LogScope::All,
            dir: dir.to_string_lossy().into_owned(),
            retention_days: 14,
            summary_chars: 4000,
            max_chunks: 4,
        }
    }

    fn inc(thread: Thread, ts: i64, sender: &str, text: &str) -> Incoming {
        Incoming {
            parent: None,
            parent_aci: None,
            expires: None,
            delete: None,
            thread,
            sender: sender.to_string(),
            sender_aci: None,
            text: text.to_string(),
            timestamp: ts,
            sender_name: None,
            from_own_device: false,
            attachments: Vec::new(),
            mentions: Vec::new(),
        }
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("chaishire-store-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn photo_withdrawal_removes_dependent_answers_and_notes_only_in_its_room() {
        let dir = tmpdir("photo-revoke");
        let encryption = Arc::new(Key::random().unwrap());
        let open = || Store::open(&cfg(&dir), 0, Some(encryption.clone())).unwrap();
        let mut s = open();
        let now = crate::clock::now_ms();
        let room = Thread::Group("room".into());
        let other = Thread::Group("other".into());
        for t in [&room, &other] {
            s.record_observed(
                &inc(t.clone(), now, "alice", "caption"),
                true,
                &[
                    Visual::Photo(Some("Visual evidence".into())),
                    Visual::Clip { video: None },
                ],
            )
            .unwrap();
            s.append(&inc(t.clone(), now + 1, "bob", "question"))
                .unwrap();
            s.memory_event(t,now+2,json!({"sender":"bob","own":true,"parent":now,"support_since":now,"authors":["alice","bob"],"text":"first answer"})).unwrap();
            s.memory_event(t,now+3,json!({"sender":"carol","own":true,"parent":now+2,"support_since":now,"authors":["alice","bob","carol"],"text":"follow up"})).unwrap();
            s.memory_event(
                t,
                now,
                json!({"working_notes":"notes","authors":["alice","bob"]}),
            )
            .unwrap();
        }
        assert_eq!(s.delete(&room, "alice", now + 1).unwrap(), 0);
        assert_eq!(s.delete(&room, "alice", now).unwrap(), 4);
        drop(s);
        let s = open();
        let mut kept = Vec::new();
        s.recall(&room, |v| kept.push(v)).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0]["text"], "question");
        let mut count = 0;
        s.recall(&other, |_| count += 1).unwrap();
        assert_eq!(count, 5);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn one_rooms_disappearing_clip_does_not_close_another_rooms_reply_window() {
        let dir = tmpdir("clip-expiry");
        let encryption = Arc::new(Key::random().unwrap());
        let open = || Store::open(&cfg(&dir), 0, Some(encryption.clone())).unwrap();
        let mut s = open();
        let now = crate::clock::now_ms();
        let a = Thread::Group("earlier".into());
        let b = Thread::Group("later".into());
        for (room, duration) in [(&a, 60_000), (&b, 120_000)] {
            let mut post = inc(room.clone(), now, "alice", "");
            post.expires = Some(now + duration);
            s.record_observed(
                &post,
                true,
                &[Visual::Clip {
                    video: Some("A kite".into()),
                }],
            )
            .unwrap();
            s.memory_event(
                room,
                now + 1,
                json!({"own":true,"text":"Looks windy","expires":post.expires}),
            )
            .unwrap();
        }
        assert_eq!(s.deadline(&b), now + 120_000);
        drop(s);
        let mut s = open();
        assert_eq!(s.deadline(&a), now + 60_000);
        assert_eq!(s.deadline(&b), now + 120_000);
        assert_eq!(s.expire(now + 61_000).unwrap(), [key(&a)].into());
        assert_eq!(s.deadline(&a), i64::MAX);
        assert_eq!(s.deadline(&b), now + 120_000);
        s.recall(&a, |_| panic!("expired media or derivative"))
            .unwrap();
        let rows = s.window(&b, now, now + 10).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].text.contains("Sent a video.") && rows[0].text.contains("A kite"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn expiry_and_remote_delete_remove_only_the_target_and_its_answer() {
        let dir = tmpdir("remove");
        let mut s = Store::open(&cfg(&dir), 0, Some(Arc::new(Key::random().unwrap()))).unwrap();
        let t = Thread::Group("room".into());
        let now = crate::clock::now_ms();
        let mut timed = inc(t.clone(), now, "alice", "temporary");
        timed.expires = Some(now + 60_000);
        s.append(&timed).unwrap();
        s.append(&inc(t.clone(), now + 1, "bob", "kept")).unwrap();
        s.append(&inc(t.clone(), now + 2, "alice", "delete"))
            .unwrap();
        s.memory_event(
            &t,
            now + 3,
            json!({"sender":"alice","own":true,"parent":now+1,"sources":[now+2,now+1],"text":"answer"}),
        )
        .unwrap();
        s.memory_event(
            &t,
            now + 2,
            json!({"authors":["alice"],"working_notes":"derived"}),
        )
        .unwrap();
        assert_eq!(s.delete(&t, "bob", now + 2).unwrap(), 0);
        assert_eq!(s.delete(&t, "alice", now + 2).unwrap(), 3);
        assert!(s.expire(now + 60_001).unwrap().contains(&key(&t)));
        let mut rows = vec![];
        s.recall(&t, |row| rows.push(row)).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["text"], "kept");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_old_key_record_never_stops_expiry_and_survives_it() {
        let dir = tmpdir("oldkey");
        let k = Arc::new(Key::random().unwrap());
        let mut s = Store::open(&cfg(&dir), 0, Some(k.clone())).unwrap();
        let t = Thread::Group("room".into());
        let now = crate::clock::now_ms();
        let mut timed = inc(t.clone(), now, "alice", "temporary");
        timed.expires = Some(now + 60_000);
        s.append(&timed).unwrap();
        s.append(&inc(t.clone(), now + 1, "bob", "kept")).unwrap();
        // A record from before a key rotation, in the same day file. This used
        // to make expiry fail for the whole store, and every reply with it.
        let day = local_date(now, 0);
        let old = Key::random().unwrap();
        crypt::append_record(&old, &s.sealed_path(&day), &Store::aad(&day), b"{}").unwrap();

        assert!(s.expire(now + 60_001).unwrap().contains(&key(&t)));
        let mut rows = vec![];
        s.recall(&t, |row| rows.push(row)).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["text"], "kept");
        let opened = crypt::read_records(&k, &s.sealed_path(&day), &Store::aad(&day)).unwrap();
        assert_eq!(
            opened.unreadable, 1,
            "the old record is carried through, not destroyed"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sealed_recall_survives_restart_and_forget_scrubs_the_response() {
        let dir = tmpdir("recall");
        let key = Arc::new(Key::random().unwrap());
        let thread = Thread::Group("one".into());
        let now = crate::clock::now_ms();
        let mut s = Store::open(&cfg(&dir), 0, Some(key.clone())).unwrap();
        s.append(&inc(thread.clone(), now, "alice", "private test"))
            .unwrap();
        s.append(&inc(Thread::Group("two".into()), now, "bob", "elsewhere"))
            .unwrap();
        s.memory_event(
            &thread,
            now + 1,
            json!({"sender":"alice","own":true,"text":"result","parent":now}),
        )
        .unwrap();
        s.memory_event(&thread, now + 2, json!({"reset":true}))
            .unwrap();
        s.memory_event(
            &thread,
            now,
            json!({"authors":["alice","bob"],"working_notes":"derived"}),
        )
        .unwrap();
        drop(s);
        let mut s = Store::open(&cfg(&dir), 0, Some(key)).unwrap();
        let mut rows = vec![];
        s.recall(&thread, |v| rows.push(v)).unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[1]["parent"], now);
        s.forget("alice").unwrap();
        rows.clear();
        s.recall(&thread, |v| rows.push(v)).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["reset"], true);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn windowed_read_filters_thread_and_time() {
        let dir = tmpdir("window");
        let mut s = Store::open(&cfg(&dir), 0, None).unwrap();
        let base = yesterday();
        let g = Thread::Group("Z3JvdXA=".into());
        s.append(&inc(g.clone(), base + 1000, "+4201", "first"))
            .unwrap();
        s.append(&inc(g.clone(), base + 2000, "+4202", "second"))
            .unwrap();
        s.append(&inc(Thread::SelfNote, base + 3000, "+4201", "elsewhere"))
            .unwrap();
        // next day, same thread
        s.append(&inc(
            g.clone(),
            base + 86_400_000 + 500,
            "+4201",
            "tomorrow",
        ))
        .unwrap();

        let all = s.window(&g, base, base + 2 * 86_400_000).unwrap();
        assert_eq!(
            all.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
            ["first", "second", "tomorrow"]
        );
        let narrow = s.window(&g, base, base + 1500).unwrap();
        assert_eq!(narrow.len(), 1);
        assert_eq!(
            s.window(&Thread::SelfNote, base, base + 86_400_000)
                .unwrap()
                .len(),
            1
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn retention_drops_old_days_and_nothing_else() {
        let dir = tmpdir("prune");
        let mut c = cfg(&dir);
        c.retention_days = 2;
        let mut s = Store::open(&c, 0, None).unwrap();
        let now = crate::clock::now_ms();
        s.append(&inc(Thread::SelfNote, now, "+4201", "today"))
            .unwrap();
        s.append(&inc(
            Thread::SelfNote,
            now - 10 * 86_400_000,
            "+4201",
            "old",
        ))
        .unwrap();
        fs::write(dir.join("notes.txt"), "keep me").unwrap();
        assert_eq!(s.prune().unwrap(), 1);
        assert_eq!(s.days_on_disk(), 1);
        assert!(dir.join("notes.txt").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The shipped default: a group transcript is already shared with the
    /// group, a one-to-one message is shared with nobody.
    #[test]
    fn group_scope_keeps_one_to_one_messages_off_disk() {
        let dir = tmpdir("scope");
        let mut c = cfg(&dir);
        c.scope = crate::config::LogScope::Groups;
        let mut s = Store::open(&c, 0, None).unwrap();
        let now = crate::clock::now_ms();
        let group = Thread::Group("Z3JvdXA=".into());

        assert!(s.logs(&group));
        assert!(!s.logs(&Thread::SelfNote));
        assert!(!s.logs(&Thread::Dm("+420999888777".into())));

        s.append(&inc(group.clone(), now, "+4201", "in the group"))
            .unwrap();
        s.append(&inc(Thread::SelfNote, now, "+4201", "a private note"))
            .unwrap();
        s.append(&inc(
            Thread::Dm("+4209".into()),
            now,
            "+4209",
            "a private message",
        ))
        .unwrap();

        let day = fs::read_to_string(dir.join(format!("{}.jsonl", local_date(now, 0)))).unwrap();
        assert!(day.contains("in the group"));
        assert!(
            !day.contains("a private note"),
            "self chat must not reach disk"
        );
        assert!(
            !day.contains("a private message"),
            "DMs must not reach disk"
        );
        assert_eq!(s.window(&group, now - 1000, now + 1000).unwrap().len(), 1);

        c.scope = crate::config::LogScope::None;
        let none = Store::open(&c, 0, None).unwrap();
        assert!(!none.logs(&group) && !none.logs(&Thread::SelfNote));
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The whole of /forget me: nothing new written, nothing old left, and
    /// everybody else's messages untouched.
    #[test]
    fn forgetting_a_sender_stops_the_log_and_scrubs_it() {
        let dir = tmpdir("forget");
        let mut s = Store::open(&cfg(&dir), 0, None).unwrap();
        let base = yesterday();
        let g = Thread::Group("Z3JvdXA=".into());
        s.append(&inc(g.clone(), base + 1000, "UUID-ONE-HERE", "mine"))
            .unwrap();
        s.append(&inc(g.clone(), base + 2000, "UUID-TWO-HERE", "theirs"))
            .unwrap();
        s.append(&inc(
            g.clone(),
            base + 86_400_000 + 1000,
            "UUID-ONE-HERE",
            "mine, yesterday",
        ))
        .unwrap();

        let (newly, lines) = s.forget("UUID-ONE-HERE").unwrap();
        assert!(newly);
        assert_eq!(lines, 2, "both days scrubbed");
        assert!(s.forgotten("UUID-ONE-HERE"));

        // nothing further is written for them
        s.append(&inc(g.clone(), base + 3000, "UUID-ONE-HERE", "again"))
            .unwrap();
        let left = s.window(&g, base, base + 3 * 86_400_000).unwrap();
        assert_eq!(
            left.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
            ["theirs"],
            "only the other sender survives"
        );
        // and the exclusion outlives the process
        assert!(
            Store::open(&cfg(&dir), 0, None)
                .unwrap()
                .forgotten("UUID-ONE-HERE")
        );

        assert!(s.remember("UUID-ONE-HERE").unwrap());
        s.append(&inc(g.clone(), base + 4000, "UUID-ONE-HERE", "back"))
            .unwrap();
        assert_eq!(s.window(&g, base, base + 86_400_000).unwrap().len(), 2);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// The symptom of a wrong key used to be summaries that came back empty.
    #[test]
    fn a_wrong_key_is_announced_rather_than_silent() {
        let dir = tmpdir("wrongkey");
        let base = yesterday();
        let g = Thread::Group("Z3JvdXA=".into());
        {
            let mut s = Store::open(
                &cfg(&dir),
                0,
                Some(Arc::new(crate::crypt::Key::random().unwrap())),
            )
            .unwrap();
            s.append(&inc(g.clone(), base + 1000, "UUID-ONE-HERE", "written"))
                .unwrap();
            assert_eq!(s.window(&g, base, base + 2000).unwrap().len(), 1);
        }
        // A different key: the records are there and none of them open.
        let other = Store::open(
            &cfg(&dir),
            0,
            Some(Arc::new(crate::crypt::Key::random().unwrap())),
        )
        .unwrap();
        assert!(other.window(&g, base, base + 2000).unwrap().is_empty());
        assert_eq!(
            other.days_on_disk(),
            1,
            "the data is still there, unreadable"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn files_are_private() {
        let dir = tmpdir("perms");
        let mut s = Store::open(&cfg(&dir), 0, None).unwrap();
        s.append(&inc(
            Thread::SelfNote,
            crate::clock::now_ms(),
            "+4201",
            "hi",
        ))
        .unwrap();
        let mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "log dir should not be readable by others");
        let file = fs::read_dir(&dir).unwrap().flatten().next().unwrap().path();
        assert_eq!(
            fs::metadata(file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn torn_lines_are_skipped() {
        let dir = tmpdir("torn");
        let mut s = Store::open(&cfg(&dir), 0, None).unwrap();
        let now = crate::clock::now_ms();
        s.append(&inc(Thread::SelfNote, now, "+4201", "good"))
            .unwrap();
        let day = local_date(now, 0);
        let mut f = OpenOptions::new()
            .append(true)
            .open(dir.join(format!("{day}.jsonl")))
            .unwrap();
        f.write_all(b"{\"ts\": 1, \"thr").unwrap();
        assert_eq!(
            s.window(&Thread::SelfNote, now - 1000, now + 1000)
                .unwrap()
                .len(),
            1
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
