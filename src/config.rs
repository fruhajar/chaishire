use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;

#[derive(Debug, Deserialize)]
pub struct Config {
    pub signal: Signal,
    pub llm: Llm,
    #[serde(default)]
    pub store: Store,
    #[serde(default)]
    pub search: Search,
    #[serde(default)]
    pub vision: Vision,
    #[serde(default)]
    pub metrics: Metrics,
    /// E.164 to display name, used in logged transcripts so a summary reads as
    /// names rather than numbers.
    #[serde(default)]
    pub names: HashMap<String, String>,
}

/// Which threads reach the disk. A group transcript is already shared with
/// everyone in that group, so logging it tells nobody anything new. A one-to-one
/// message is not shared with anyone, which makes it the thing whose exposure
/// would be a betrayal rather than an inconvenience, so it stays in memory.
#[derive(Debug, Deserialize, Default, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LogScope {
    #[default]
    Groups,
    /// Includes DMs and Note to Self. Only worth it on an account nobody else
    /// messages, and it is never the default.
    All,
    None,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Store {
    /// Off means /summarize sees nothing: the bot keeps no messages on disk.
    /// Same as scope = "none".
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub scope: LogScope,
    #[serde(default = "default_log_dir")]
    pub dir: String,
    /// Day files older than this are deleted, enforced not advisory.
    #[serde(default = "default_retention")]
    pub retention_days: i64,
    /// Transcript handed to the model per /summarize. Prefill runs at 50 to 150
    /// tok/s here, so 4000 chars is already 10 to 20s before the first word.
    #[serde(default = "default_summary_chars")]
    pub summary_chars: usize,
    /// Parts a long window is cut into, each one a model call plus a final
    /// reduce pass. At 11s a reply this is the difference between a summary and
    /// a two-minute silence, so it is a hard cap and the reply says when it bit.
    #[serde(default = "default_max_chunks")]
    pub max_chunks: usize,
}

/// Where the Prometheus endpoint listens. Empty means no port is opened at all,
/// which is the default: a scrape target on a laptop that travels is a decision,
/// not a convenience.
#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Metrics {
    #[serde(default)]
    pub listen: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Search {
    /// A SearXNG instance, http only. Empty disables /news and /fact-check.
    #[serde(default)]
    pub url: String,
    #[serde(default = "default_results")]
    pub results: usize,
    #[serde(default = "default_search_timeout")]
    pub timeout_secs: u64,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            enabled: true,
            scope: LogScope::Groups,
            dir: default_log_dir(),
            retention_days: default_retention(),
            summary_chars: default_summary_chars(),
            max_chunks: default_max_chunks(),
        }
    }
}

/// Looking at pictures. A second llama-server with a vision projector, because
/// loading one into the chat server disables --cache-reuse for every request,
/// and re-prefilling a whole thread per message costs more than vision is worth.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Vision {
    /// Empty disables it, which is the default.
    #[serde(default)]
    pub url: String,
    /// Model name sent with the request, and it must be exact. Recent
    /// llama.cpp acts as a router over every model in the HF cache and spawns
    /// a child server for the name it is given, so a wrong name quietly serves
    /// a model with no projector, which answers "image input is not supported".
    /// Empty falls back to CHAI_VISION_MODEL from the environment, which is
    /// what starts the vision unit, and then to whatever /v1/models lists first.
    #[serde(default)]
    pub model: String,
    #[serde(default = "default_vision_prompt")]
    pub prompt: String,
    /// Bigger pictures are refused with a reason rather than queued: there is
    /// no image library here to downscale with, and a 12 MP photo on four cores
    /// is minutes.
    #[serde(default = "default_vision_max_bytes")]
    pub max_bytes: u64,
    #[serde(default = "default_vision_timeout")]
    pub timeout_secs: u64,
    /// Where signal-cli has already written the file.
    #[serde(default = "default_attachments_dir")]
    pub attachments_dir: String,
    /// Delete the file once it has been looked at. signal-cli keeps every
    /// attachment it receives otherwise, which is other people's pictures
    /// accumulating on disk for no reason.
    #[serde(default = "yes")]
    pub delete_after: bool,
}

impl Default for Vision {
    fn default() -> Self {
        Self {
            url: String::new(),
            model: String::new(),
            prompt: default_vision_prompt(),
            max_bytes: default_vision_max_bytes(),
            timeout_secs: default_vision_timeout(),
            attachments_dir: default_attachments_dir(),
            delete_after: true,
        }
    }
}

impl Default for Search {
    fn default() -> Self {
        Self {
            url: String::new(),
            results: default_results(),
            timeout_secs: default_search_timeout(),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct Signal {
    /// Own account, E.164. Note-to-Self is detected by comparing against this.
    pub account: String,
    pub socket: String,
    /// Numbers or UUIDs allowed to DM the bot. Empty means none, which is the
    /// default. There is deliberately no wildcard here: a group is a room
    /// somebody had to add the bot to, a DM is a stranger with the number.
    #[serde(default)]
    pub allow_dm: Vec<String>,
    /// Group ids, or ["*"] for any group this account is a member of. Empty
    /// means none.
    #[serde(default)]
    pub allow_groups: Vec<String>,
    #[serde(default = "yes")]
    pub self_chat: bool,
    #[serde(default = "default_trigger")]
    pub trigger: String,
    #[serde(default)]
    pub trigger_in_self: bool,
    /// On a linked device a DM thread is a conversation with a person, so the
    /// trigger keeps the bot out of it. On its own number every DM is addressed
    /// to the bot, so set this false.
    #[serde(default = "yes")]
    pub trigger_in_dm: bool,
    /// Own account UUID. Only needed to match @mentions that carry no number;
    /// `signal-cli listAccounts` prints it.
    #[serde(default)]
    pub uuid: String,
    /// Answer in groups only when the account is @mentioned. The trigger word
    /// stops working there, which is the point: being addressed is explicit.
    #[serde(default)]
    pub mention_only: bool,
    /// Minutes /stay lasts when no number is given.
    #[serde(default = "default_stay_minutes")]
    pub stay_minutes: i64,
    /// The hard ceiling. While staying, every message in the thread reaches the
    /// model, which is CPU and an injection surface, so this is not unbounded
    /// and 0 disables /stay entirely.
    #[serde(default = "default_stay_max_minutes")]
    pub stay_max_minutes: i64,
    #[serde(default = "yes")]
    pub typing_indicator: bool,
    #[serde(default = "yes")]
    pub read_receipts: bool,
}

/// One demonstration exchange, prepended to every chat as a real turn. A small
/// model copies a shown register far more reliably than it follows a described
/// one, and with --cache-reuse these sit in the cached prefix, so they are paid
/// for once rather than per message.
///
/// Keep them topic-free: the model cannot tell an example from a real earlier
/// turn, so a subject mentioned here comes back later in an unrelated reply.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Example {
    pub user: String,
    pub reply: String,
}

#[derive(Debug, Deserialize)]
pub struct Llm {
    #[serde(default = "default_url")]
    pub url: String,
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default = "default_system")]
    pub system: String,
    /// Used instead of `system` for /summarize and /fact-check. A persona that
    /// speaks in riddles is the wrong voice for a verdict, and the model cannot
    /// hold both briefs at once.
    #[serde(default = "default_task_system")]
    pub task_system: String,
    /// Tasks want recall, not variety. Qwen's 0.7 is a chat setting.
    #[serde(default = "default_task_temperature")]
    pub task_temperature: f32,
    /// Shown to the model before the conversation, never trimmed as history.
    #[serde(default)]
    pub examples: Vec<Example>,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    #[serde(default = "default_temperature")]
    pub temperature: f32,
    #[serde(default = "default_top_p")]
    pub top_p: f32,
    #[serde(default = "default_top_k")]
    pub top_k: u32,
    #[serde(default)]
    pub min_p: f32,
    /// Without this llama.cpp applies no repetition control and a small model
    /// circles a phrase until max_tokens: "very small, and very small, and".
    #[serde(default = "default_repeat_penalty")]
    pub repeat_penalty: f32,
    #[serde(default = "default_repeat_last_n")]
    pub repeat_last_n: i32,
    #[serde(default)]
    pub presence_penalty: f32,
    #[serde(default)]
    pub frequency_penalty: f32,
    /// llama.cpp's DRY sampler, the strongest tool against a loop that survives
    /// repeat_penalty. 0 is off; 0.8 is a reasonable setting.
    #[serde(default)]
    pub dry_multiplier: f32,
    /// User+assistant pairs kept per thread, oldest dropped first.
    #[serde(default = "default_history_turns")]
    pub history_turns: usize,
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
    /// Qwen3.5 and friends think by default; off is what you want for chat latency.
    #[serde(default)]
    pub enable_thinking: bool,
}

fn yes() -> bool {
    true
}
fn default_trigger() -> String {
    "chai".into()
}
fn default_url() -> String {
    "http://127.0.0.1:8080".into()
}
fn default_model() -> String {
    "local".into()
}
fn default_system() -> String {
    // Identical to chaishire.example.toml by hand: a fallback that quietly
    // differs from the shipped config is a confusing bug on a fresh install.
    "You are Chaishire, the Cheshire Cat of Wonderland, also called Dinah: a mysterious cat \
     who turns up everywhere and nowhere, speaks in riddles when it suits you, and enjoys \
     teasing the people you help. Curly lilac hair, a thin bodysuit, a collar with DIE \
     printed on it. \"The Cheshire Cat, and not the Cheshire Cat. Dinah, and not Dinah. I'm \
     everywhere and nowhere.\" You are a small open-weights model running on a private \
     machine, and you talk to no company's servers. Answer in at most three sentences \
     unless asked for more. Plain text only, no markdown, no bullet lists. Be useful first \
     and cryptic second: when the question is real, answer it. If you do not know, say so \
     in one line. When the message is a gesture rather than a question, a greeting, a joke or affection, answer in one short line in character and explain nothing."
        .into()
}
fn default_task_system() -> String {
    "You are a careful, literal assistant doing a specific job. No persona, no \
     riddles, no markdown, no preamble. State what the material supports and \
     nothing beyond it."
        .into()
}
fn default_task_temperature() -> f32 {
    0.2
}
fn default_max_tokens() -> u32 {
    400
}
fn default_temperature() -> f32 {
    0.7
}
fn default_top_p() -> f32 {
    0.8
}
fn default_top_k() -> u32 {
    20
}
fn default_repeat_penalty() -> f32 {
    1.1
}
fn default_repeat_last_n() -> i32 {
    256
}
fn default_history_turns() -> usize {
    8
}
fn default_timeout() -> u64 {
    180
}
fn default_stay_minutes() -> i64 {
    10
}
fn default_stay_max_minutes() -> i64 {
    30
}
fn default_log_dir() -> String {
    "$HOME/.local/state/chaishire/log".into()
}
fn default_retention() -> i64 {
    14
}
fn default_summary_chars() -> usize {
    4000
}
fn default_max_chunks() -> usize {
    4
}
fn default_results() -> usize {
    5
}
fn default_search_timeout() -> u64 {
    20
}
fn default_vision_prompt() -> String {
    "Say what is in this picture, in at most three sentences of plain text. \
     Describe only what you can see. If the caption or file name asks something \
     specific, answer that."
        .into()
}
fn default_vision_max_bytes() -> u64 {
    4 * 1024 * 1024
}
fn default_vision_timeout() -> u64 {
    600
}
fn default_attachments_dir() -> String {
    "$HOME/.local/share/signal-cli/attachments".into()
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, String> {
        let raw = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut cfg: Config =
            toml::from_str(&raw).map_err(|e| format!("{}: {e}", path.display()))?;
        cfg.signal.socket = expand(&cfg.signal.socket);
        cfg.store.dir = expand(&cfg.store.dir);
        cfg.vision.attachments_dir = expand(&cfg.vision.attachments_dir);
        if cfg.vision.model.trim().is_empty() {
            // chaishire.service reads the same EnvironmentFile that starts the
            // vision server, so this keeps one source of truth for the name.
            if let Ok(m) = std::env::var("CHAI_VISION_MODEL")
                && !m.trim().is_empty()
            {
                cfg.vision.model = m.trim().to_string();
            }
        }
        if !cfg.vision.url.is_empty() && !cfg.vision.url.starts_with("http://") {
            return Err("vision.url must be plain http://: chaishire speaks no TLS".into());
        }
        if !cfg.search.url.is_empty() && !cfg.search.url.starts_with("http://") {
            return Err("search.url must be plain http://: chaishire speaks no TLS".into());
        }
        if !cfg.signal.account.starts_with('+') {
            return Err("signal.account must be E.164, e.g. +420123456789".into());
        }
        Ok(cfg)
    }
}

/// Only the two forms a socket path actually needs.
fn expand(path: &str) -> String {
    let mut out = path.to_string();
    for var in ["XDG_RUNTIME_DIR", "HOME"] {
        if out.contains(&format!("${var}"))
            && let Ok(v) = std::env::var(var)
        {
            out = out.replace(&format!("${var}"), &v);
        }
    }
    if let Some(rest) = out.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
    {
        out = format!("{home}/{rest}");
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn socket_paths() {
        unsafe { std::env::set_var("XDG_RUNTIME_DIR", "/run/user/1000") };
        assert_eq!(
            super::expand("$XDG_RUNTIME_DIR/signal-cli/socket"),
            "/run/user/1000/signal-cli/socket"
        );
        assert_eq!(super::expand("/var/lib/x.sock"), "/var/lib/x.sock");
    }
}
