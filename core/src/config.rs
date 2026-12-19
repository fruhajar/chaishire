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

/// The bot's own character, read from a Tavern card. One personality for the
/// whole run: there is nothing to switch, which is what lets the system turn be
/// assembled once and stay byte-identical for every message.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Character {
    /// A .card or .png with the JSON in a text chunk, or a .json card. Empty
    /// means the prompt in [llm] is used as it stands.
    #[serde(default)]
    pub card: String,
    /// Characters of lorebook entries sent with one message, before the
    /// post-history line. Entries go in by insertion order and the budget cuts
    /// the tail.
    #[serde(default = "default_lore_chars")]
    pub lore_chars: usize,
    /// What `{{user}}` becomes. Deliberately not a sender's name: substituting
    /// whoever is talking would make the system turn differ per speaker, and
    /// with it every cached token after it.
    #[serde(default = "default_user_label")]
    pub user_label: String,
    /// Numbers or UUIDs allowed to install a card by sending one. Empty, the
    /// default, means only Note to Self can, which is the account itself.
    /// Replacing this is replacing the bot's whole voice, so there is no
    /// wildcard and a group can never do it.
    #[serde(default)]
    pub owners: Vec<String>,
    /// Replies in a thread, at least, between two of the card's catchphrases.
    #[serde(default = "default_catchphrase_gap")]
    pub catchphrase_gap: usize,
    /// Once the gap has passed, the chance per reply that one is offered. The
    /// model still decides whether it fits, so the real rate is lower again.
    #[serde(default = "default_catchphrase_chance")]
    pub catchphrase_chance: f32,
}

impl Default for Character {
    fn default() -> Self {
        Self {
            card: String::new(),
            lore_chars: default_lore_chars(),
            user_label: default_user_label(),
            owners: Vec::new(),
            catchphrase_gap: default_catchphrase_gap(),
            catchphrase_chance: default_catchphrase_chance(),
        }
    }
}

fn default_catchphrase_gap() -> usize {
    5
}
fn default_catchphrase_chance() -> f32 {
    0.35
}

/// Where the database key comes from, and whether running without one is
/// allowed at all. Tried in order: the systemd credential, the environment,
/// then the key file. The credential is the only one of the three that a stolen
/// disk does not also hand over, because systemd can seal it to this machine's
/// TPM. See docs/encryption.md.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Crypt {
    #[serde(default = "default_key_file")]
    pub key_file: String,
    #[serde(default = "default_key_env")]
    pub env: String,
    #[serde(default = "default_key_credential")]
    pub credential: String,
    /// Refuse to start without a key rather than write anybody's messages in
    /// the clear. Turning this off is a decision about the people in the log.
    #[serde(default = "yes")]
    pub required: bool,
}

impl Default for Crypt {
    fn default() -> Self {
        Self {
            key_file: default_key_file(),
            env: default_key_env(),
            credential: default_key_credential(),
            required: true,
        }
    }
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
    /// Build one persona per person from what they write in every group, rather
    /// than one per person per room.
    ///
    /// This is the line the rest of the module was written to avoid crossing,
    /// and crossing it deliberately is different from crossing it by accident:
    /// what somebody is like in one room stops being separate from what they are
    /// like in another, and the note that follows them is built from all of it.
    /// The group notice says so when this is on, because a room that is told
    /// "only in this room" and then merged was lied to.
    #[serde(default)]
    pub across_groups: bool,
    /// Send the small persona with every reply in a group. Off until the cost
    /// is measured: it is 200 tokens of prefill per message, and the cached
    /// prefix then belongs to one speaker rather than to the thread.
    #[serde(default)]
    pub in_replies: bool,
    /// The analysis database: each person's own replies under their tag, sealed
    /// with the database key. Separate from the log because it is the one store
    /// that deliberately outlives store.retention_days.
    #[serde(default = "default_corpus_dir")]
    pub corpus_dir: String,
    /// Enforced, like the log's. This is the real answer to "how long does the
    /// bot remember you", so it is a number somebody has to choose.
    #[serde(default = "default_corpus_retention")]
    pub corpus_retention_days: i64,
    /// A persona older than this is due for a revision.
    #[serde(default = "default_refresh_days")]
    pub refresh_days: i64,
    /// Revise due personas while nothing else is happening. The alternative is
    /// a persona that is only ever as current as the last time somebody asked.
    #[serde(default = "yes")]
    pub auto_update: bool,
    /// How long the worker must have had nothing to do before it starts one.
    /// A revision is minutes of model time, and a message that arrives during
    /// one waits for it.
    #[serde(default = "default_idle_secs")]
    pub idle_secs: u64,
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
            across_groups: false,
            in_replies: false,
            corpus_dir: default_corpus_dir(),
            corpus_retention_days: default_corpus_retention(),
            refresh_days: default_refresh_days(),
            auto_update: true,
            idle_secs: default_idle_secs(),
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
fn default_key_file() -> String {
    "$HOME/.local/state/chaishire/db.key".into()
}
fn default_key_env() -> String {
    "CHAI_DB_KEY".into()
}
fn default_key_credential() -> String {
    "chai-db-key".into()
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
fn default_lore_chars() -> usize {
    1200
}
fn default_user_label() -> String {
    "the person you are talking to".into()
}
fn default_corpus_dir() -> String {
    "$HOME/.local/state/chaishire/corpus".into()
}
fn default_corpus_retention() -> i64 {
    180
}
fn default_refresh_days() -> i64 {
    7
}
fn default_idle_secs() -> u64 {
    300
}
fn default_results() -> usize {
    5
}
fn default_search_timeout() -> u64 {
    20
}
