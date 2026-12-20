//! A single silent preview, over pipes wherever the format allows. Treat a
//! missing decoder, unknown format or oversized input as unavailable, never as
//! a lost post.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub fn preview(bytes: &[u8]) -> Option<Vec<u8>> {
    let container = if bytes.get(4..8) == Some(b"ftyp") {
        "mov"
    } else if bytes.starts_with(b"\x1a\x45\xdf\xa3") {
        "matroska"
    } else {
        return None;
    };
    let ffmpeg = ffmpeg()?;
    if let Some(jpeg) = run(&ffmpeg, container, Input::Pipe(bytes)) {
        return Some(jpeg);
    }
    // An MP4 whose index comes after its media, as Android's muxer writes
    // them, cannot be read from a pipe: ffmpeg has to seek back to the index.
    // Only then, a private file, read under a whitelist naming nothing else.
    if container == "mov" && index_after_media(bytes) {
        let file = Private::write(bytes)?;
        return run(&ffmpeg, container, Input::File(&file.0));
    }
    None
}

enum Input<'a> {
    Pipe(&'a [u8]),
    File(&'a Path),
}

fn run(ffmpeg: &Path, container: &str, input: Input) -> Option<Vec<u8>> {
    let (source, whitelist) = match &input {
        Input::Pipe(_) => ("pipe:0".to_string(), "pipe"),
        Input::File(path) => (format!("file:{}", path.display()), "file,pipe"),
    };
    // Force the demuxer and restrict nested references. Never pass attachment
    // names or credentials to the decoder; external data references stay off.
    let mut child = Command::new(ffmpeg)
        .env_clear()
        .args(["-hide_banner", "-loglevel", "error", "-timelimit", "6"])
        .args(["-max_alloc", "67108864", "-protocol_whitelist", whitelist])
        .args(["-threads", "1", "-max_pixels", "16777216"])
        .args(["-f", container])
        .args(if container == "mov" {
            &["-enable_drefs", "0"][..]
        } else {
            &[]
        })
        .args(["-i", &source])
        .args(["-map", "0:V:0", "-an", "-sn", "-dn", "-filter_threads", "1"])
        .args([
            "-vf",
            "select='isnan(prev_selected_t)+gte(t-prev_selected_t,selected_n)',\
            scale=320:240:force_original_aspect_ratio=decrease,\
            pad=320:240:(ow-iw)/2:(oh-ih)/2,setsar=1,tile=3x2",
        ])
        .args([
            "-frames:v",
            "1",
            "-threads",
            "1",
            "-f",
            "image2pipe",
            "-c:v",
            "mjpeg",
        ])
        .arg("pipe:1")
        .stdin(match input {
            Input::Pipe(_) => Stdio::piped(),
            Input::File(_) => Stdio::null(),
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let out = match input {
        Input::Pipe(bytes) => {
            let mut stdin = child.stdin.take()?;
            std::thread::scope(|scope| {
                scope.spawn(move || {
                    let _ = stdin.write_all(bytes);
                });
                child.wait_with_output()
            })
            .ok()?
        }
        Input::File(_) => child.wait_with_output().ok()?,
    };
    (out.status.success()
        && out.stdout.starts_with(b"\xff\xd8\xff")
        && out.stdout.ends_with(b"\xff\xd9"))
    .then_some(out.stdout)
}

/// ffmpeg's full path, found before the environment is cleared: with no PATH
/// the exec lookup only tries /bin and /usr/bin, and an ffmpeg in
/// /usr/local/bin, ~/.local/bin or a Nix profile was silently never found.
fn ffmpeg() -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .chain([PathBuf::from("/usr/bin"), PathBuf::from("/bin")])
        .map(|dir| dir.join("ffmpeg"))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

/// Whether the top-level `moov` box comes after `mdat`. Walks box headers only,
/// and gives up on anything malformed rather than guessing.
fn index_after_media(bytes: &[u8]) -> bool {
    let mut at = 0usize;
    let mut seen_media = false;
    while at + 8 <= bytes.len() {
        let size = u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
        let kind = &bytes[at + 4..at + 8];
        let len = match size {
            0 => bytes.len() - at, // to the end of the file
            1 => match bytes.get(at + 8..at + 16).and_then(|b| b.try_into().ok()) {
                Some(b) => u64::from_be_bytes(b) as usize,
                None => return false,
            },
            n => n as usize,
        };
        match kind {
            b"mdat" => seen_media = true,
            b"moov" => return seen_media,
            _ => {}
        }
        if len < 8 {
            return false;
        }
        at = at.saturating_add(len);
    }
    false
}

/// A private file for one decode, removed however the decode ends. Under the
/// service's PrivateTmp, and 0600 besides.
struct Private(PathBuf);

impl Private {
    fn write(bytes: &[u8]) -> Option<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        let name = format!(
            "chai-clip-{}-{}.mp4",
            std::process::id(),
            crate::clock::now_ms()
        );
        let path = std::env::temp_dir().join(name);
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .ok()?;
        let file = Self(path);
        f.write_all(bytes).ok()?;
        Some(file)
    }
}

impl Drop for Private {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn box_(kind: &[u8], body: usize) -> Vec<u8> {
        let mut b = ((body + 8) as u32).to_be_bytes().to_vec();
        b.extend_from_slice(kind);
        b.extend(std::iter::repeat_n(0u8, body));
        b
    }

    #[test]
    fn the_index_position_is_read_from_the_box_headers() {
        let faststart = [box_(b"ftyp", 8), box_(b"moov", 16), box_(b"mdat", 32)].concat();
        let android = [box_(b"ftyp", 8), box_(b"mdat", 32), box_(b"moov", 16)].concat();
        assert!(!index_after_media(&faststart));
        assert!(index_after_media(&android));
        assert!(
            !index_after_media(b"\0\0\0\x04ftyp"),
            "a box shorter than its header"
        );
    }

    /// The layout most phones write: index at the end, which a pipe cannot
    /// read. Needs a real ffmpeg, so it is skipped where there is none.
    #[test]
    fn a_clip_with_its_index_at_the_end_still_gets_a_preview() {
        let Some(ffmpeg) = ffmpeg() else {
            eprintln!("no ffmpeg here; skipped");
            return;
        };
        let dir = std::env::temp_dir().join(format!("chai-video-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("late-index.mp4");
        let made = Command::new(&ffmpeg)
            .args(["-loglevel", "error", "-y", "-f", "lavfi"])
            // Big enough that ffmpeg cannot buffer its way to the index: a tiny
            // clip slips through a pipe and would prove nothing.
            .args(["-i", "testsrc2=size=1280x720:rate=30", "-t", "3"])
            .args(["-c:v", "mpeg4", "-q:v", "2", "-f", "mp4"])
            .arg(&clip)
            .status()
            .unwrap();
        assert!(made.success());
        let bytes = std::fs::read(&clip).unwrap();
        assert!(
            index_after_media(&bytes),
            "ffmpeg's default mp4 is this layout"
        );
        assert!(
            run(&ffmpeg, "mov", Input::Pipe(&bytes)).is_none(),
            "a pipe alone cannot read it, or this test proves nothing"
        );
        let jpeg = preview(&bytes).expect("a preview, through the private file");
        assert!(jpeg.starts_with(b"\xff\xd8\xff"));
        let _ = std::fs::remove_dir_all(&dir);
        let left: Vec<_> = std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(&format!("chai-clip-{}-", std::process::id()))
            })
            .collect();
        assert!(left.is_empty(), "the private copy is removed");
    }
}
