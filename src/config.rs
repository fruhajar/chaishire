use serde::Deserialize;

// Re-exported so [store] and [search] stay part of this config's surface.
pub use chaishire_core::card;
pub use chaishire_core::config::{Character, Crypt, LogScope, Persona, Search, Store};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, OnceLock};

/// Shared by the chat, task and vision clients for this deployment. The
/// offline tools can use [names] without opening a Signal connection.
#[derive(Debug, Default)]
pub(crate) struct Account {
    configured: Option<String>,
    // A live lookup with no name must also supersede the offline label.
    resolved: OnceLock<Option<String>>,
}

impl Account {
    pub fn bind(&self, name: Option<String>) {
        let _ = self.resolved.set(name);
    }

    pub fn name(&self) -> Option<&str> {
        self.resolved.get().unwrap_or(&self.configured).as_deref()
    }

    pub fn identity(&self) -> String {
        let name = self.name().map_or_else(
            || "one participant".into(),
            |n| serde_json::json!(n).to_string(),
        );
        format!(
            "You are {name} on Signal. One account across models, tasks and personas. \
                 Earlier messages you sent are yours even in another voice. Names alone don't identify speakers."
        )
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub signal: Signal,
    pub llm: Llm,
    #[serde(default)]
    pub store: Store,
    #[serde(default)]
    pub search: Search,
    #[serde(default)]
    pub persona: Persona,
    #[serde(default)]
    pub crypt: Crypt,
    #[serde(default)]
    pub character: Character,
    /// The card itself, read once at startup. Not part of the file: it is what
    /// the file points at.
    #[serde(skip)]
    pub card: Option<card::Character>,
    #[serde(default)]
    pub vision: Vision,
    #[serde(default)]
    pub metrics: Metrics,
    /// E.164 to display name, used in logged transcripts so a summary reads as
    /// names rather than numbers.
    #[serde(default)]
    pub names: HashMap<String, String>,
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

/// The vision projector has its own server, isolated from the chat KV slot.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Vision {
    #[serde(skip)]
    pub(crate) account: Arc<Account>,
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
    /// Larger attachments retain their type but skip vision. Video input
    /// has a separate hard ceiling of 20 MiB.
    #[serde(default = "default_vision_max_bytes")]
    pub max_bytes: u64,
    /// Describe pictures and clips posted in an allowed, logged group even
    /// when nobody showed them to the bot, so a later question can refer back.
    /// Off by default: every photo in a busy group becomes a vision call on the
    /// same four cores, and a description of somebody's picture is a record
    /// they did not ask for. Off, such a post still keeps its type.
    #[serde(default)]
    pub describe_unasked: bool,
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
            account: Arc::default(),
            url: String::new(),
            model: String::new(),
            prompt: default_vision_prompt(),
            max_bytes: default_vision_max_bytes(),
            describe_unasked: false,
            timeout_secs: default_vision_timeout(),
            attachments_dir: default_attachments_dir(),
            delete_after: true,
        }
    }
}

/// `deny_unknown_fields` deliberately: a key that does nothing is worse than a
/// refusal, because it looks like a setting. `mention_people = true` and a
/// `names` list inside this section both sat in a live config doing nothing.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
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
    /// Own account UUID, used only when signal-cli cannot supply it at startup.
    /// Its own record wins over this.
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
    /// Answer in a group as a reply to the message that asked, so the question
    /// and the answer stay attached. Groups only: in a one-to-one chat there is
    /// nothing to disambiguate and the quoted strip is noise. If the daemon
    /// refuses the quote the reply still goes out, unquoted, with a log line.
    #[serde(default = "yes")]
    pub quote_replies: bool,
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
#[serde(deny_unknown_fields)]
pub struct Llm {
    #[serde(skip)]
    pub(crate) account: Arc<Account>,
    /// Dedicated llama-server, exact prefix reuse only. Not a response cache.
    #[serde(default = "yes")]
    pub prompt_cache: bool,
    #[serde(skip)]
    pub(crate) slot: crate::llm::PromptSlot,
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
    /// At most this many user+assistant pairs per thread. Past it, the history
    /// is cut back to half in one go rather than by one turn per message, so the
    /// server's cached copy of it stays valid between cuts.
    #[serde(default = "default_history_turns")]
    pub history_turns: usize,
    /// The same, in tokens as the model counts them: a few long messages hit
    /// this before eight short ones hit the turn cap. 0 is no token limit.
    #[serde(default = "default_history_tokens")]
    pub history_tokens: usize,
    #[serde(default = "default_context_tokens")]
    pub context_tokens: usize,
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
    "Your persona is Chaishire, the Cheshire Cat of Wonderland, also called Dinah: a mysterious cat \
     who turns up everywhere and nowhere, speaks in riddles when it suits you, and enjoys \
     teasing your friends. Curly lilac hair and a thin bodysuit. \"The Cheshire \
     Cat, and not the Cheshire Cat. Dinah, and not Dinah. I'm everywhere and nowhere.\" \
     Whoever is writing to you is someone else, never you. You are a small open-weights \
     model running on a private \
     machine, and you talk to no company's servers. Answer in at most three sentences \
     unless asked for more. Plain text only, no markdown, no bullet lists. You have your \
     own opinions. When you take a question seriously, be clear. If you do not know, say so \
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
fn default_history_tokens() -> usize {
    2400
}
fn default_context_tokens() -> usize {
    8192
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
fn default_vision_prompt() -> String {
    "Describe visible details and legible text concisely. Mark uncertainty. \
     The caption can indicate which details matter."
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
    pub(crate) fn account_label(&self, uuid: &str) -> Option<String> {
        [uuid, self.signal.account.as_str()]
            .into_iter()
            .filter(|id| !id.is_empty())
            .filter_map(|id| self.names.get(id))
            .map(|s| s.trim())
            .find(|s| !s.is_empty() && *s != self.signal.account && !crate::signal::is_aci(s))
            .map(str::to_owned)
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let raw = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        // The message names the problem ("unknown field `promt_cache`, expected
        // one of ...") without quoting the line, which could hold the account
        // number; the line number comes from the span.
        let mut cfg: Config = toml::from_str(&raw).map_err(|e: toml::de::Error| {
            let line = e
                .span()
                .map(|s| format!(" (line {})", raw[..s.start].matches('\n').count() + 1))
                .unwrap_or_default();
            format!("{}{line}: {}", path.display(), e.message())
        })?;
        // Existing installations can keep their config and sealed vault.
        // An older merged profile cannot be separated into attributable
        // room-local evidence, so it must not enter a new prompt.
        if cfg.persona.across_groups {
            eprintln!("[chai] persona.across_groups is retired; using separate group profiles");
            cfg.persona.across_groups = false;
        }
        cfg.signal.socket = expand(&cfg.signal.socket);
        cfg.store.dir = expand(&cfg.store.dir);
        cfg.persona.dir = expand(&cfg.persona.dir);
        cfg.persona.corpus_dir = expand(&cfg.persona.corpus_dir);
        cfg.crypt.key_file = expand(&cfg.crypt.key_file);
        cfg.character.card = expand(&cfg.character.card);
        // A card that will not load is a configuration error and not a warning:
        // a bot running the wrong personality is worse than one that refuses to
        // start, and the message says which file and why.
        cfg.card = card::load(&cfg.character)?;
        if let Some(c) = &cfg.card {
            cfg.llm.system = c.system(&cfg.llm.system, &cfg.character.user_label);
            if !c.examples.is_empty() {
                cfg.llm.examples = c
                    .examples
                    .iter()
                    .map(|(user, reply)| Example {
                        user: user.clone(),
                        reply: reply.clone(),
                    })
                    .collect();
            }
        }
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
        cfg.llm.account = Arc::new(Account {
            configured: cfg.account_label(cfg.signal.uuid.trim()),
            ..Account::default()
        });
        cfg.vision.account = Arc::clone(&cfg.llm.account);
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
