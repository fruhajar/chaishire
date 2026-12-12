//! Append-only log of everything the bot sees, so /summarize can look further
//! back than the few turns it keeps in memory. One JSONL file per local day,
//! which makes both the windowed read and the retention sweep file operations.
//!
//! This holds other people's messages, so the directory is 0700 and the files
//! 0600, and retention_days is enforced rather than advisory.

use crate::clock::{days_in, local_date};
use crate::config::{LogScope, Store as StoreCfg};
use crate::signal::{Incoming, Thread};
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub struct Store {
    dir: PathBuf,
    scope: LogScope,
    retention_days: i64,
    offset_secs: i64,
    /// Last day written, so retention runs when the file rolls instead of only
    /// at startup: this process is meant to stay up for weeks.
    last_day: String,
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
    pub fn open(cfg: &StoreCfg, offset_secs: i64) -> Result<Self, String> {
        let dir = PathBuf::from(&cfg.dir);
        fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        let store = Self {
            dir,
            scope: cfg.scope,
            retention_days: cfg.retention_days,
            offset_secs,
            last_day: String::new(),
        };
        let dropped = store.prune()?;
        if dropped > 0 {
            println!("[chai] log: dropped {dropped} day(s) past retention");
        }
        Ok(store)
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

    fn path(&self, day: &str) -> PathBuf {
        self.dir.join(format!("{day}.jsonl"))
    }

    pub fn append(&mut self, inc: &Incoming) -> Result<(), String> {
        if !self.logs(&inc.thread) {
            return Ok(());
        }
        let day = local_date(inc.timestamp, self.offset_secs);
        if day != self.last_day {
            if !self.last_day.is_empty() {
                self.prune()?;
            }
            self.last_day = day.clone();
        }
        let line = json!({
            "ts": inc.timestamp,
            "thread": key(&inc.thread),
            "sender": inc.sender,
            "name": inc.sender_name,
            "text": inc.text,
        });
        let path = self.path(&day);
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        writeln!(f, "{line}").map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Messages in one thread inside [from, to), oldest first.
    pub fn window(&self, thread: &Thread, from: i64, to: i64) -> Result<Vec<Logged>, String> {
        let want = key(thread);
        let mut out = Vec::new();
        for day in days_in(from, to, self.offset_secs) {
            let path = self.path(&day);
            let Ok(raw) = fs::read_to_string(&path) else {
                continue; // a quiet day simply has no file
            };
            for line in raw.lines() {
                let Ok(v) = serde_json::from_str::<Value>(line) else {
                    continue; // a torn last line after a kill, not worth failing over
                };
                let ts = v.get("ts").and_then(Value::as_i64).unwrap_or(0);
                if ts < from || ts >= to || v.get("thread").and_then(Value::as_str) != Some(&want) {
                    continue;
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
                    text: v
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                });
            }
        }
        out.sort_by_key(|l| l.ts);
        Ok(out)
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
        fs::read_dir(&self.dir)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| day_stem(&e.path()).is_some())
                    .count()
            })
            .unwrap_or(0)
    }
}

/// Only our own YYYY-MM-DD.jsonl files, so a stray file in the directory is
/// never deleted by the retention sweep.
fn day_stem(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let stem = name.strip_suffix(".jsonl")?;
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::days_from_civil;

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
            thread,
            sender: sender.to_string(),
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
    fn windowed_read_filters_thread_and_time() {
        let dir = tmpdir("window");
        let mut s = Store::open(&cfg(&dir), 0).unwrap();
        let base = days_from_civil(2026, 12, 5) * 86_400_000;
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
        let mut s = Store::open(&c, 0).unwrap();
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
        let mut s = Store::open(&c, 0).unwrap();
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
        let none = Store::open(&c, 0).unwrap();
        assert!(!none.logs(&group) && !none.logs(&Thread::SelfNote));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn files_are_private() {
        let dir = tmpdir("perms");
        let mut s = Store::open(&cfg(&dir), 0).unwrap();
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
        let mut s = Store::open(&cfg(&dir), 0).unwrap();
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
