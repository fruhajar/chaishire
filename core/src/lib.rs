//! What a second Signal bot could reuse: envelope parsing, the command table,
//! chunked summarisation, the message log, metrics and the transports under
//! them. Nothing here knows about this bot's persona, config file or event loop.
//!
//! Two traits are the seam. `Backend` is a model that completes text, which is
//! llama.cpp here and something else elsewhere. `Transcript` is a source of
//! messages to read back, which `persona` consumes and which a zero-retention
//! consumer can implement over an in-memory window, or not at all.

pub mod backend;
pub mod base64;
pub mod card;
pub mod catchphrase;
pub mod charx;
pub mod clock;
pub mod commands;
pub mod config;
pub mod consent;
pub mod corpus;
pub mod crypt;
pub mod history;
pub mod http;
pub mod metrics;
pub mod novelty;
pub mod persona;
pub mod rpc;
pub mod search;
pub mod signal;
pub mod store;
pub mod summarize;
