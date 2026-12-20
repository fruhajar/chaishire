//! A single silent preview, entirely over pipes. Treat a missing decoder,
//! unknown format or oversized input as unavailable, never as a lost post.
use std::io::Write;
use std::process::{Command, Stdio};

pub fn preview(bytes: &[u8]) -> Option<Vec<u8>> {
    let container = if bytes.get(4..8) == Some(b"ftyp") {
        "mov"
    } else if bytes.starts_with(b"\x1a\x45\xdf\xa3") {
        "matroska"
    } else {
        return None;
    };
    // Force the demuxer and restrict nested references to pipes. Never
    // pass attachment names, credentials or paths to the decoder.
    let mut child = Command::new("ffmpeg")
        .env_clear()
        .args(["-hide_banner", "-loglevel", "error", "-timelimit", "6"])
        .args(["-max_alloc", "67108864", "-protocol_whitelist", "pipe"])
        .args([
            "-threads",
            "1",
            "-max_pixels",
            "16777216",
            "-f",
            container,
            "-i",
            "pipe:0",
        ])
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
            "pipe:1",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let out = std::thread::scope(|scope| {
        scope.spawn(move || {
            let _ = stdin.write_all(bytes);
        });
        child.wait_with_output()
    })
    .ok()?;
    (out.status.success()
        && out.stdout.starts_with(b"\xff\xd8\xff")
        && out.stdout.ends_with(b"\xff\xd9"))
    .then_some(out.stdout)
}
