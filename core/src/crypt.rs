//! Authenticated encryption for everything the bot writes down.
//!
//! **The dependency argument**, since "few dependencies" is a rule here. This
//! is the one place where writing it by hand is worse than taking a crate:
//! AEAD construction, constant-time tag comparison and counter handling are
//! exactly the code that looks right and is not. So `chacha20poly1305` comes in
//! (RustCrypto, audited, no_std) plus `zeroize`, which arrives with it anyway,
//! and nothing else: randomness comes from `/dev/urandom` through `std::fs`,
//! hex is twenty lines below, and there is no passphrase KDF because there is
//! nobody at a keyboard when a systemd unit starts.
//!
//! XChaCha20-Poly1305 with a fresh 24-byte random nonce per record. The long
//! nonce is the point: at 192 bits, random nonces do not need a counter that
//! survives restarts, which is the thing that would otherwise have to be got
//! right on a laptop that loses power.
//!
//! What this protects: a disk pulled out of the machine, a backup copied
//! elsewhere, a snapshot restored on another host. What it does not protect:
//! anything readable by this user while the bot is running, which is what the
//! 0700 directory and the systemd sandboxing are for. See docs/encryption.md
//! for the threat model and where the key should live.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use zeroize::Zeroize;

/// First bytes of every sealed file, so a plaintext file from an older version
/// is recognised rather than decrypted into nonsense.
pub const MAGIC: &[u8] = b"CHAI1\n";

const NONCE: usize = 24;

pub struct Key([u8; 32]);

impl Key {
    pub fn from_hex(s: &str) -> Result<Self, String> {
        let s = s.trim();
        if s.len() != 64 {
            return Err(format!("a key is 64 hex characters, this is {}", s.len()));
        }
        let mut out = [0u8; 32];
        for (i, b) in out.iter_mut().enumerate() {
            *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16)
                .map_err(|_| "a key is 64 hex characters, this has something else in it")?;
        }
        Ok(Self(out))
    }

    pub fn random() -> Result<Self, String> {
        let mut out = [0u8; 32];
        out.copy_from_slice(&random_bytes(32)?);
        Ok(Self(out))
    }

    /// Only for writing the key file, which is why it is not Display.
    pub fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// `aad` binds a record to where it is stored: a sealed line cannot be moved
    /// to another day, another person or another kind of file without the open
    /// failing.
    pub fn seal(&self, aad: &str, plain: &[u8]) -> Result<Vec<u8>, String> {
        let nonce = random_bytes(NONCE)?;
        let ct = XChaCha20Poly1305::new(&self.0.into())
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: plain,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| "sealing failed".to_string())?;
        let mut out = nonce;
        out.extend_from_slice(&ct);
        Ok(out)
    }

    pub fn open(&self, aad: &str, sealed: &[u8]) -> Result<Vec<u8>, String> {
        if sealed.len() <= NONCE {
            return Err("a sealed record shorter than its nonce".into());
        }
        XChaCha20Poly1305::new(&self.0.into())
            .decrypt(
                XNonce::from_slice(&sealed[..NONCE]),
                Payload {
                    msg: &sealed[NONCE..],
                    aad: aad.as_bytes(),
                },
            )
            // Deliberately one message for every failure: wrong key, wrong file
            // and edited bytes are indistinguishable to a caller, and saying
            // which one it was is how a tampering oracle gets built.
            .map_err(|_| "could not open a sealed record: wrong key, or it was altered".to_string())
    }
}

/// `zeroize` arrives with the AEAD crate either way, so the key is wiped by the
/// code that exists for it rather than by a hand-written volatile loop. It
/// cannot undo a copy the allocator or a core dump already made, which is why
/// the unit sets LimitCORE=0 and UMask=0077.
impl Drop for Key {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Key(redacted)")
    }
}

/// In order: the systemd credential, the environment, then the key file. The
/// credential is the only one of the three that a stolen disk does not also
/// hand over, because systemd can seal it to this machine's TPM.
pub fn load(cfg: &crate::config::Crypt) -> Result<Option<Key>, String> {
    if let Ok(dir) = std::env::var("CREDENTIALS_DIRECTORY") {
        let path = Path::new(&dir).join(&cfg.credential);
        if path.exists() {
            let raw = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            return Ok(Some(Key::from_hex(&raw)?));
        }
    }
    if let Ok(hex) = std::env::var(&cfg.env)
        && !hex.trim().is_empty()
    {
        return Ok(Some(Key::from_hex(&hex)?));
    }
    let path = Path::new(&cfg.key_file);
    if !path.exists() {
        return Ok(None);
    }
    let mode = fs::metadata(path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .permissions()
        .mode()
        & 0o777;
    if mode & 0o077 != 0 {
        return Err(format!(
            "{} is mode {mode:o} and must be 0600: chmod 600 it, or move the key into a \
             systemd credential",
            path.display()
        ));
    }
    let raw = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Some(Key::from_hex(&raw)?))
}

/// Writes a new key, and refuses to overwrite one: a lost key is unreadable
/// data, so clobbering it has to be a deliberate `rm` and not a rerun.
pub fn write_key_file(path: &Path) -> Result<bool, String> {
    if path.exists() {
        return Ok(false);
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let key = Key::random()?;
    let mut f = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    writeln!(f, "{}", key.to_hex()).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(true)
}

/// Creates an empty sealed file: a header and no records, which reads back as
/// nothing rather than as a missing file.
pub fn write_header(path: &Path) -> Result<(), String> {
    let mut f = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    f.write_all(MAGIC)
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// What came out of a sealed file, and how much of it would not open. The count
/// is reported rather than swallowed: silently skipping a bad record is how an
/// edited file looks clean.
pub struct Opened {
    pub records: Vec<Vec<u8>>,
    pub unreadable: usize,
}

/// Appends one record. Creates the file with the magic and 0600 if it is new.
pub fn append_record(key: &Key, path: &Path, aad: &str, plain: &[u8]) -> Result<(), String> {
    let fresh = !path.exists();
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if fresh {
        f.write_all(MAGIC)
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let sealed = key.seal(aad, plain)?;
    let mut frame = (sealed.len() as u32).to_be_bytes().to_vec();
    frame.extend_from_slice(&sealed);
    f.write_all(&frame)
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Rewrites a sealed file without the records `keep` rejects, and returns how
/// many went. A record this key cannot open is copied through byte for byte:
/// it may be under an older key, and a filter that cannot read it has no
/// business deciding it is gone. Frames are copied rather than re-sealed, since
/// their nonce and AAD stay valid in the same file. A torn tail is dropped, as
/// reading does. Nothing is written when nothing is removed.
pub fn filter_records(
    key: &Key,
    path: &Path,
    aad: &str,
    mut keep: impl FnMut(&[u8]) -> bool,
) -> Result<usize, String> {
    let raw = match std::fs::read(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    if !raw.starts_with(MAGIC) {
        return Err(format!(
            "{} is not a sealed file: it predates encryption, so it needs migrating",
            path.display()
        ));
    }
    let mut out = MAGIC.to_vec();
    let mut removed = 0;
    let mut at = MAGIC.len();
    while at + 4 <= raw.len() {
        let len = u32::from_be_bytes([raw[at], raw[at + 1], raw[at + 2], raw[at + 3]]) as usize;
        if len == 0 || at + 4 + len > raw.len() {
            break; // torn tail
        }
        let frame = &raw[at..at + 4 + len];
        match key.open(aad, &frame[4..]) {
            Ok(plain) if !keep(&plain) => removed += 1,
            _ => out.extend_from_slice(frame),
        }
        at += 4 + len;
    }
    if removed == 0 {
        return Ok(0);
    }
    let tmp = path.with_extension("filter");
    let mut f = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
    f.write_all(&out)
        .and_then(|()| f.sync_all())
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(removed)
}

/// Reads every record. A torn tail, which is what a kill during a write leaves,
/// ends the read quietly; a record that fails to open is counted and skipped.
pub fn read_records(key: &Key, path: &Path, aad: &str) -> Result<Opened, String> {
    let mut raw = Vec::new();
    match File::open(path) {
        Ok(mut f) => f
            .read_to_end(&mut raw)
            .map(|_| ())
            .map_err(|e| format!("{}: {e}", path.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Opened {
                records: Vec::new(),
                unreadable: 0,
            });
        }
        Err(e) => return Err(format!("{}: {e}", path.display())),
    }
    if !raw.starts_with(MAGIC) {
        return Err(format!(
            "{} is not a sealed file: it predates encryption, so it needs migrating",
            path.display()
        ));
    }
    let mut out = Opened {
        records: Vec::new(),
        unreadable: 0,
    };
    let mut at = MAGIC.len();
    while at + 4 <= raw.len() {
        let len = u32::from_be_bytes([raw[at], raw[at + 1], raw[at + 2], raw[at + 3]]) as usize;
        at += 4;
        if len == 0 || at + len > raw.len() {
            break; // torn tail
        }
        match key.open(aad, &raw[at..at + len]) {
            Ok(plain) => out.records.push(plain),
            Err(_) => out.unreadable += 1,
        }
        at += len;
    }
    Ok(out)
}

/// A whole small file, sealed as one record, written through a temp file so a
/// crash leaves the old version rather than half of a new one.
pub fn write_sealed(key: &Key, path: &Path, aad: &str, plain: &[u8]) -> Result<(), String> {
    let sealed = key.seal(aad, plain)?;
    let tmp = path.with_extension("tmp");
    {
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.write_all(MAGIC)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.write_all(&(sealed.len() as u32).to_be_bytes())
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.write_all(&sealed)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.sync_all()
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
    }
    fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// None when the file is not there. An unopenable file is an error rather than
/// a None: a persona that silently vanishes looks like it was never built.
pub fn read_sealed(key: &Key, path: &Path, aad: &str) -> Result<Option<Vec<u8>>, String> {
    let opened = read_records(key, path, aad)?;
    if opened.unreadable > 0 {
        return Err(format!(
            "{} would not open: wrong key, or it was altered",
            path.display()
        ));
    }
    Ok(opened.records.into_iter().next())
}

/// FNV-1a, 64 bit, for file names. Not a security property and not a secret:
/// it keeps text that arrived over the network out of path names, and nothing
/// more. The sealed contents are what keeps the name private.
pub fn digest(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    format!("{h:016x}")
}

pub fn random_bytes(n: usize) -> Result<Vec<u8>, String> {
    let mut out = vec![0u8; n];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut out))
        .map_err(|e| format!("/dev/urandom: {e}"))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("chaishire-crypt-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn filtering_keeps_what_it_cannot_read() {
        let dir = tmpdir("filter");
        let path = dir.join("2026-01-01.chai");
        let (now, old) = (Key::random().unwrap(), Key::random().unwrap());
        append_record(&now, &path, "day", b"keep me").unwrap();
        append_record(&now, &path, "day", b"forget me").unwrap();
        // A record sealed under an older key, which this key cannot open.
        append_record(&old, &path, "day", b"from before the rotation").unwrap();

        let gone = filter_records(&now, &path, "day", |r| r != b"forget me").unwrap();
        assert_eq!(gone, 1);
        let seen = read_records(&now, &path, "day").unwrap();
        assert_eq!(seen.records, vec![b"keep me".to_vec()]);
        assert_eq!(seen.unreadable, 1, "the old record is still there");
        // and still opens under the key it was sealed with
        let back = read_records(&old, &path, "day").unwrap();
        assert_eq!(back.records, vec![b"from before the rotation".to_vec()]);

        let before = fs::read(&path).unwrap();
        assert_eq!(filter_records(&now, &path, "day", |_| true).unwrap(), 0);
        assert_eq!(
            fs::read(&path).unwrap(),
            before,
            "nothing removed, nothing written"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hex_round_trips_and_rejects_rubbish() {
        let k = Key::random().unwrap();
        let hex = k.to_hex();
        assert_eq!(hex.len(), 64);
        assert_eq!(Key::from_hex(&hex).unwrap().to_hex(), hex);
        assert!(Key::from_hex("short").is_err());
        assert!(Key::from_hex(&"z".repeat(64)).is_err());
        // two keys in a row must not be the same, which /dev/urandom guarantees
        // and a broken random source would not
        assert_ne!(Key::random().unwrap().to_hex(), hex);
    }

    #[test]
    fn a_record_only_opens_with_its_own_key_and_its_own_place() {
        let k = Key::random().unwrap();
        let other = Key::random().unwrap();
        let sealed = k.seal("chai-log-v1:2026-12-12", b"meet at six").unwrap();
        assert!(
            !sealed.windows(4).any(|w| w == b"meet"),
            "plaintext in the output"
        );
        assert_eq!(
            k.open("chai-log-v1:2026-12-12", &sealed).unwrap(),
            b"meet at six"
        );
        assert!(other.open("chai-log-v1:2026-12-12", &sealed).is_err());
        // a line moved to another day, or another kind of file, does not open
        assert!(k.open("chai-log-v1:2026-12-13", &sealed).is_err());
        assert!(k.open("chai-corpus-v1:beef", &sealed).is_err());
        // one flipped bit anywhere
        let mut edited = sealed.clone();
        let last = edited.len() - 1;
        edited[last] ^= 1;
        assert!(k.open("chai-log-v1:2026-12-12", &edited).is_err());
        // the nonce is fresh per record, so the same plaintext twice differs
        let again = k.seal("chai-log-v1:2026-12-12", b"meet at six").unwrap();
        assert_ne!(sealed, again);
    }

    #[test]
    fn records_append_and_a_torn_tail_ends_the_read() {
        let dir = tmpdir("records");
        let path = dir.join("day.bin");
        let k = Key::random().unwrap();
        for text in ["one", "two", "three"] {
            append_record(&k, &path, "aad", text.as_bytes()).unwrap();
        }
        let got = read_records(&k, &path, "aad").unwrap();
        assert_eq!(got.records.len(), 3);
        assert_eq!(got.unreadable, 0);
        assert_eq!(got.records[2], b"three");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        // a kill during a write: half a frame at the end
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(&[0, 0, 0, 90, 1, 2, 3]).unwrap();
        let got = read_records(&k, &path, "aad").unwrap();
        assert_eq!(got.records.len(), 3, "the records before it still read");
        assert_eq!(got.unreadable, 0, "a torn tail is not a tampered record");

        // an edited record is counted, not silently dropped
        let mut raw = fs::read(&path).unwrap();
        let at = MAGIC.len() + 4;
        raw[at + 1] ^= 1;
        fs::write(&path, &raw).unwrap();
        let got = read_records(&k, &path, "aad").unwrap();
        assert_eq!((got.records.len(), got.unreadable), (2, 1));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn whole_files_round_trip_and_plaintext_is_refused() {
        let dir = tmpdir("file");
        let path = dir.join("persona.json");
        let k = Key::random().unwrap();
        assert!(read_sealed(&k, &path, "aad").unwrap().is_none());
        write_sealed(&k, &path, "aad", b"{\"small\":\"short\"}").unwrap();
        assert_eq!(
            read_sealed(&k, &path, "aad").unwrap().unwrap(),
            b"{\"small\":\"short\"}"
        );
        assert!(!fs::read(&path).unwrap().windows(5).any(|w| w == b"short"));
        // a file from before encryption is named as such rather than read as noise
        fs::write(&path, "{\"small\":\"short\"}").unwrap();
        let e = read_sealed(&k, &path, "aad").unwrap_err();
        assert!(e.contains("needs migrating"), "{e}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_key_file_is_written_once_and_only_for_its_owner() {
        let dir = tmpdir("keyfile");
        let path = dir.join("db.key");
        assert!(write_key_file(&path).unwrap());
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let first = fs::read_to_string(&path).unwrap();
        assert!(!write_key_file(&path).unwrap(), "never overwrites a key");
        assert_eq!(fs::read_to_string(&path).unwrap(), first);

        let cfg = crate::config::Crypt {
            key_file: path.to_string_lossy().into_owned(),
            env: "CHAI_TEST_DB_KEY_UNSET".into(),
            credential: "chai-db-key".into(),
            required: true,
        };
        assert_eq!(load(&cfg).unwrap().unwrap().to_hex(), first.trim());

        // a key anybody can read is refused rather than used
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let e = load(&cfg).unwrap_err();
        assert!(e.contains("must be 0600"), "{e}");
        fs::remove_dir_all(&dir).unwrap();
    }
}
