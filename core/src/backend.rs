//! The seam between command logic and whatever answers it.

/// One turn of a conversation, in the order a chat model expects them.
#[derive(Debug, Clone)]
pub struct Turn {
    pub role: &'static str,
    pub content: String,
}

/// A model that completes text. `task` is for work that wants an answer rather
/// than a voice: no persona, no examples, lower temperature. `chat` is the
/// opposite, and a backend with no persona to apply may make them the same call.
pub trait Backend {
    fn task(&self, prompt: &str) -> Result<String, String>;
    fn chat(&self, history: &[Turn], user: &str) -> Result<String, String>;
}

/// Messages read back out of wherever they were kept. The persona work consumes
/// this rather than `store::Store` directly, because the two bots that would use
/// it disagree about retention: one keeps a bounded window of group messages on
/// disk and reads months of it, the other keeps nothing and works
/// moment-to-moment. An implementation over an in-memory buffer satisfies this
/// trait exactly as well as one over day files.
pub trait Transcript {
    /// Oldest first, both bounds in epoch milliseconds.
    fn window(
        &self,
        thread: &crate::signal::Thread,
        from_ms: i64,
        to_ms: i64,
    ) -> Result<Vec<crate::store::Logged>, String>;

    /// False when this thread is not kept at all, so a caller can say so
    /// instead of reporting an empty window as a quiet day.
    fn keeps(&self, thread: &crate::signal::Thread) -> bool;

    /// Whether this sender asked not to be remembered. On the trait rather than
    /// on each caller, so the persona builder can honour it before it reads
    /// instead of trusting whoever called it to filter. A consumer that keeps
    /// nothing has nobody to forget, hence the default.
    fn forgotten(&self, _sender: &str) -> bool {
        false
    }
}
