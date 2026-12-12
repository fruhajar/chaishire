//! The configuration a reusable module needs. The bot's own config embeds these
//! and adds what only it cares about.

use serde::Deserialize;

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

/// Personas compacted from the group logs. Off by default, and that is a
/// decision rather than a placeholder: a persona is a profile of a person,
/// inferred from what they wrote without their having asked for it, and whether
/// a room gets one is the room's call and not the code's. See docs/personas.md.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Persona {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_persona_dir")]
    pub dir: String,
    /// How far back a build reads. Bounded by store.retention_days in practice,
    /// since nothing older than that is on disk.
    #[serde(default = "default_persona_days")]
    pub window_days: i64,
    /// Below this, a persona is a guess about somebody from a handful of lines.
    #[serde(default = "default_persona_min")]
    pub min_messages: usize,
    #[serde(default = "default_large_tokens")]
    pub large_tokens: usize,
    #[serde(default = "default_medium_tokens")]
    pub medium_tokens: usize,
    /// The only budget that is load-bearing: this is the one that is sent with
    /// a message.
    #[serde(default = "default_small_tokens")]
    pub small_tokens: usize,
    /// Characters of transcript per model call during a build.
    #[serde(default = "default_persona_chunk")]
    pub chunk_chars: usize,
    /// Newest chunks read. A build is a minute per chunk here, and it happens
    /// while nothing else can use the model.
    #[serde(default = "default_persona_chunks")]
    pub max_chunks: usize,
    /// Tries per size before the text is cut to fit instead of asked again.
    #[serde(default = "default_persona_attempts")]
    pub attempts: usize,
    /// Send the small persona with every reply in a group. Off until the cost
    /// is measured: it is 200 tokens of prefill per message, and the cached
    /// prefix then belongs to one speaker rather than to the thread.
    #[serde(default)]
    pub in_replies: bool,
}

impl Default for Persona {
    fn default() -> Self {
        Self {
            enabled: false,
            dir: default_persona_dir(),
            window_days: default_persona_days(),
            min_messages: default_persona_min(),
            large_tokens: default_large_tokens(),
            medium_tokens: default_medium_tokens(),
            small_tokens: default_small_tokens(),
            chunk_chars: default_persona_chunk(),
            max_chunks: default_persona_chunks(),
            attempts: default_persona_attempts(),
            in_replies: false,
        }
    }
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

impl Default for Search {
    fn default() -> Self {
        Self {
            url: String::new(),
            results: default_results(),
            timeout_secs: default_search_timeout(),
        }
    }
}

fn yes() -> bool {
    true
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
fn default_persona_dir() -> String {
    "$HOME/.local/state/chaishire/personas".into()
}
fn default_persona_days() -> i64 {
    30
}
fn default_persona_min() -> usize {
    20
}
fn default_large_tokens() -> usize {
    2000
}
fn default_medium_tokens() -> usize {
    1000
}
fn default_small_tokens() -> usize {
    200
}
fn default_persona_chunk() -> usize {
    3000
}
fn default_persona_chunks() -> usize {
    4
}
fn default_persona_attempts() -> usize {
    2
}
fn default_results() -> usize {
    5
}
fn default_search_timeout() -> u64 {
    20
}
