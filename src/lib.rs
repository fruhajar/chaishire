// Re-exported under the names they had before the split, so every `crate::signal`
// path inside the bot keeps resolving and the move stays a move.
pub use chaishire_core::{
    backend, base64, card, catchphrase, charx, clock, commands, consent, corpus, crypt, history,
    http, metrics, novelty, persona, rpc, search, signal, store, summarize,
};

pub mod bot;
pub mod config;
pub mod configcli;
pub mod llm;
mod memory;
mod semantic;
mod video;
