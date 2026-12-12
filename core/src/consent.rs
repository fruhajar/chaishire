//! Who asked not to be remembered, and the one place anything asks.
//!
//! The request has to be answered where data is written rather than where it is
//! read: deleting a persona while the log keeps collecting the messages it was
//! built from only means it comes back tonight. So the log writer consults this
//! before it appends, and the persona builder before it reads.
//!
//! Keeping a list of the people who objected is itself a record about them, and
//! there is no way to honour the request without one. It holds sender ids and
//! nothing else: no names, no timestamps, no reason.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub struct Excluded {
    path: PathBuf,
    ids: BTreeSet<String>,
}

impl Excluded {
    /// Lives beside the log, which is already 0700, because the two are read
    /// together on every message that arrives.
    pub fn open(dir: &Path) -> Result<Self, String> {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = dir.join("forgotten");
        let ids = match fs::read_to_string(&path) {
            Ok(raw) => raw
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeSet::new(),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        Ok(Self { path, ids })
    }

    pub fn contains(&self, id: &str) -> bool {
        !id.is_empty() && self.ids.contains(id)
    }

    /// True when this id was not already there. Written through at once: a
    /// request to be forgotten that a crash can undo was not honoured.
    pub fn add(&mut self, id: &str) -> Result<bool, String> {
        if id.trim().is_empty() {
            return Err("no sender id to exclude".into());
        }
        if !self.ids.insert(id.trim().to_string()) {
            return Ok(false);
        }
        self.write()?;
        Ok(true)
    }

    /// Undo. The messages already scrubbed from the log do not come back, which
    /// is the point of having scrubbed them.
    pub fn remove(&mut self, id: &str) -> Result<bool, String> {
        if !self.ids.remove(id.trim()) {
            return Ok(false);
        }
        self.write()?;
        Ok(true)
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    fn write(&self) -> Result<(), String> {
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&self.path)
            .map_err(|e| format!("{}: {e}", self.path.display()))?;
        for id in &self.ids {
            writeln!(f, "{id}").map_err(|e| format!("{}: {e}", self.path.display()))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let p =
            std::env::temp_dir().join(format!("chaishire-consent-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn an_exclusion_survives_a_restart() {
        let dir = tmpdir("persist");
        let mut e = Excluded::open(&dir).unwrap();
        assert!(!e.contains("UUID-ONE-HERE"));
        assert!(e.add("UUID-ONE-HERE").unwrap());
        assert!(!e.add("UUID-ONE-HERE").unwrap(), "already there");

        let reopened = Excluded::open(&dir).unwrap();
        assert!(reopened.contains("UUID-ONE-HERE"));
        assert!(!reopened.contains("UUID-TWO-HERE"));
        assert_eq!(reopened.len(), 1);

        let mut e = Excluded::open(&dir).unwrap();
        assert!(e.remove("UUID-ONE-HERE").unwrap());
        assert!(Excluded::open(&dir).unwrap().is_empty());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_list_is_private() {
        let dir = tmpdir("perms");
        let mut e = Excluded::open(&dir).unwrap();
        e.add("UUID-ONE-HERE").unwrap();
        assert_eq!(
            fs::metadata(dir.join("forgotten"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        // an empty id is a bug upstream, not an exclusion of everybody
        assert!(e.add("  ").is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
