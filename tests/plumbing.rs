//! End to end over the real transports: a fake signal-cli daemon on a unix
//! socket and a fake OpenAI-compatible server on TCP.

use chaishire::bot::Bot;
use chaishire::config::Config;
use chaishire::rpc::Rpc;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::net::UnixListener;
use std::sync::mpsc;
use std::thread;

fn fake_llm(reply: &'static str) -> (String, mpsc::Receiver<Value>, thread::JoinHandle<()>) {
    fake_llm_opts(reply, false)
}

/// `see_primes`: whether the one-token request that puts the character in the
/// cache at startup is passed on. Most tests count replies, and the prime is
/// not one.
fn fake_llm_opts(
    reply: &'static str,
    see_primes: bool,
) -> (String, mpsc::Receiver<Value>, thread::JoinHandle<()>) {
    fake_backend(move |_| reply, see_primes, false)
}

fn fake_backend(
    answer: impl Fn(&Value) -> &'static str + Send + 'static,
    see_primes: bool,
    fail_warmup: bool,
) -> (String, mpsc::Receiver<Value>, thread::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let handle = thread::spawn(move || {
        // Generous: every startup also reads /metrics and primes the cache.
        for stream in listener.incoming().take(64) {
            let mut stream = stream.unwrap();
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            // read until end of headers, then the declared body
            while !head.ends_with(b"\r\n\r\n") {
                if stream.read(&mut byte).unwrap() == 0 {
                    return;
                }
                head.push(byte[0]);
            }
            let head = String::from_utf8_lossy(&head).into_owned();
            let len: usize = head
                .lines()
                .find_map(|l| l.strip_prefix("Content-Length: "))
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            let mut body = vec![0u8; len];
            stream.read_exact(&mut body).unwrap();

            let payload = if head.starts_with("GET /v1/models") {
                r#"{"data":[{"id":"qwen3.5-4b"}]}"#.to_string()
            } else if head.starts_with("POST /tokenize") {
                // One fabricated token per four bytes, which is all a history
                // budget needs to see.
                let req: Value = serde_json::from_slice(&body).unwrap_or_default();
                let n = req["content"].as_str().map_or(0, |c| c.len().div_ceil(4));
                format!(r#"{{"tokens":{:?}}}"#, vec![1; n])
            } else if head.starts_with("GET /metrics") {
                // A counter that never moves: one prime per run, then quiet.
                "llamacpp:n_decode_total 0\n".to_string()
            } else {
                let req: Value = serde_json::from_slice(&body).unwrap();
                let failed = fail_warmup && req["max_tokens"] == 1;
                let reply = answer(&req);
                if see_primes || req["max_tokens"] != 1 {
                    let _ = tx.send(req);
                }
                if failed {
                    stream
                        .write_all(b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\n\r\n")
                        .unwrap();
                    continue;
                }
                // usage and timings are llama.cpp's own shape, and the
                // numbers are fabricated: nothing here came off a real server.
                format!(
                    concat!(
                        r#"{{"choices":[{{"message":{{"role":"assistant","content":{}}}}}],"#,
                        r#""usage":{{"prompt_tokens":41,"completion_tokens":9}},"#,
                        r#""timings":{{"predicted_per_second":12.5}}}}"#
                    ),
                    serde_json::to_string(reply).unwrap()
                )
            };
            let res = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
                payload.len()
            );
            stream.write_all(res.as_bytes()).unwrap();
            stream.flush().unwrap();
        }
    });
    (url, rx, handle)
}

fn fake_signal(
    name: &str,
    notification: String,
) -> (String, mpsc::Receiver<Value>, thread::JoinHandle<()>) {
    fake_signal_seq(name, vec![notification])
}

/// Pushes each notification in turn, then answers every request with a send
/// timestamp. listAccounts is answered so the bot can learn its own uuid.
fn fake_signal_seq(
    name: &str,
    notifications: Vec<String>,
) -> (String, mpsc::Receiver<Value>, thread::JoinHandle<()>) {
    fake_signal_closing(name, notifications, None)
}

/// `close_after` drops the connection once that many replies have been sent,
/// which is how a test of the long-running `run` loop ends: the bot sees the
/// socket close and returns.
fn fake_signal_closing(
    name: &str,
    notifications: Vec<String>,
    close_after: Option<usize>,
) -> (String, mpsc::Receiver<Value>, thread::JoinHandle<()>) {
    fake_signal_interleaved(name, notifications, close_after, None)
}

fn fake_signal_interleaved(
    name: &str,
    notifications: Vec<String>,
    close_after: Option<usize>,
    mut after_send: Option<String>,
) -> (String, mpsc::Receiver<Value>, thread::JoinHandle<()>) {
    let path = std::env::temp_dir().join(format!("chai-{name}-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).unwrap();
    let (tx, rx) = mpsc::channel();
    // A daemon that will not take any quote, as signal-cli does for an author
    // it cannot resolve: named in the test, so no other caller changes.
    let refuse_quotes = name.contains("refuse-quote");
    let profile = name == "card";
    // A single-account daemon: no listAccounts, and getUserStatus gives the PNI.
    let single = name == "stale-uuid";
    let handle = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut writer = stream.try_clone().unwrap();
        for n in &notifications {
            writer.write_all(n.as_bytes()).unwrap();
            writer.write_all(b"\n").unwrap();
        }
        writer.flush().unwrap();
        let mut sent = 0usize;
        for line in BufReader::new(stream).lines() {
            let Ok(line) = line else { break };
            let req: Value = serde_json::from_str(&line).unwrap();
            let id = req["id"].clone();
            let method = req["method"].as_str().unwrap_or("").to_string();
            let quoted = !req["params"]["quoteTimestamp"].is_null();
            tx.send(req).unwrap();
            // listAccounts is asked once at startup to learn the bot's own uuid
            let result = if single && method == "listContacts" {
                r#"[{"number":"+420111222333","uuid":"11111111-2222-3333-4444-555555555555"}]"#
                    .to_string()
            } else if single && method == "getUserStatus" {
                r#"[{"number":"+420111222333","uuid":"99999999-2222-3333-4444-555555555555"}]"#
                    .to_string()
            } else if method == "listAccounts" {
                r#"[{"number":"+420111222333","uuid":"11111111-2222-3333-4444-555555555555"}]"#
                    .to_string()
            } else if method == "listContacts" && profile {
                r#"[{"number":"+420111222333","uuid":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","profile":{"givenName":"Other"}},{"uuid":"11111111-2222-3333-4444-555555555555","name":"Address book","profile":{"givenName":"Robin"}}]"#.to_string()
            } else if method == "getAvatar" {
                // The PNG magic, base64, which is all the sniffing needs.
                r#"{"data":"iVBORw0KGgo="}"#.to_string()
            } else {
                r#"{"timestamp":1700000000999}"#.to_string()
            };
            let res = if refuse_quotes && method == "send" && quoted {
                format!(
                    r#"{{"jsonrpc":"2.0","error":{{"code":-1,"message":"no quote"}},"id":{id}}}"#
                )
            } else if single && method == "listAccounts" {
                format!(
                    r#"{{"jsonrpc":"2.0","error":{{"code":-32601,"message":"Method not implemented"}},"id":{id}}}"#
                )
            } else {
                format!(r#"{{"jsonrpc":"2.0","result":{result},"id":{id}}}"#)
            };
            if method == "send"
                && let Some(n) = after_send.take()
            {
                writeln!(writer, "{n}").unwrap();
            }
            if writer.write_all(format!("{res}\n").as_bytes()).is_err() {
                break;
            }
            if method == "send" {
                sent += 1;
                if close_after == Some(sent) {
                    break;
                }
            }
        }
    });
    (path.to_string_lossy().into_owned(), rx, handle)
}

/// Nothing the bot says to a person. The startup listAccounts is not that, so
/// "no traffic at all" is the wrong assertion once the bot asks for its uuid.
fn assert_no_reply(requests: &mpsc::Receiver<Value>, why: &str) {
    let mut spoke = Vec::new();
    while let Ok(req) = requests.recv_timeout(std::time::Duration::from_millis(400)) {
        let method = req["method"].as_str().unwrap_or("").to_string();
        if matches!(method.as_str(), "send" | "sendTyping" | "sendReceipt") {
            spoke.push(method);
        }
    }
    assert!(spoke.is_empty(), "{why}: {spoke:?}");
}

fn log_dir(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("chai-{name}-log-{}", std::process::id()))
}

fn config(name: &str, socket: &str, llm_url: &str) -> Config {
    config_extra(name, socket, llm_url, "")
}

/// Every plumbing test runs with a database key, so the sealed path is what
/// gets covered rather than the plaintext fallback.
fn test_key(name: &str) -> Option<std::sync::Arc<chaishire::crypt::Key>> {
    let path = log_dir(name).join("db.key");
    chaishire::crypt::write_key_file(&path).unwrap();
    let raw = std::fs::read_to_string(&path).unwrap();
    Some(std::sync::Arc::new(
        chaishire::crypt::Key::from_hex(&raw).unwrap(),
    ))
}

fn config_extra(name: &str, socket: &str, llm_url: &str, extra: &str) -> Config {
    config_with_names(name, socket, llm_url, extra, r#""+420111222333" = "Jerry""#)
}

fn config_with_names(name: &str, socket: &str, llm_url: &str, extra: &str, names: &str) -> Config {
    let path = std::env::temp_dir().join(format!("chai-{name}-{}.toml", std::process::id()));
    // Before the config is loaded, because the bot expects to find it.
    let _ = test_key(name);
    std::fs::write(
        &path,
        format!(
            r#"
[signal]
account = "+420111222333"
socket = "{socket}"
{extra}

[llm]
url = "{llm_url}"
system = "be brief"

[crypt]
key_file = "{log}/db.key"

[store]
dir = "{log}"
retention_days = 2
summary_chars = 1200
max_chunks = 4
# "all" so the Note-to-Self tests exercise the log; the shipped default is
# "groups", covered by store.rs unit tests.
scope = "all"

[names]
{names}
"#,
            log = log_dir(name).display(),
            extra = extra
        ),
    )
    .unwrap();
    Config::load(&path).unwrap()
}

#[test]
fn assembled_prompt_reserves_generation_and_keeps_the_live_question() {
    let (url, asked, _llm) = fake_llm("ok");
    let mut cfg = config("budget", "unused", &url);
    cfg.llm.context_tokens = 512;
    cfg.llm.max_tokens = 100;
    let llm = chaishire::llm::Llm::new(&cfg.llm);
    let turns = [
        chaishire::llm::Turn {
            role: "user",
            content: "old ".repeat(600),
        },
        chaishire::llm::Turn {
            role: "assistant",
            content: "old reply".into(),
        },
    ];
    llm.chat_with("profile", "lore", &turns, "live question")
        .unwrap();
    let request = asked
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap();
    assert_eq!(request["messages"].as_array().unwrap().len(), 2);
    let last = request["messages"][1]["content"].as_str().unwrap();
    assert!(last.contains("profile") && last.contains("lore") && last.ends_with("live question"));
    llm.chat_branch(
        "profile",
        &"lore ".repeat(1200),
        &turns,
        "which one?",
        Some("the exact parent"),
        true,
    )
    .unwrap();
    let request = asked
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap();
    let last = request["messages"][1]["content"].as_str().unwrap();
    assert!(last.contains("the exact parent") && last.ends_with("which one?"));
    assert!(llm.chat(&[], &"x".repeat(4096)).is_err());
    assert!(asked.try_recv().is_err());
    let _ = std::fs::remove_dir_all(log_dir("budget"));
}

#[test]
fn note_to_self_round_trip() {
    let (llm_url, asked, _llm) = fake_llm("<think>trains, hm</think>Every 20 minutes until 23:40.");
    let notification = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "receive",
        "params": {
            "account": "+420111222333",
            "envelope": {
                "source": "+420111222333",
                "sourceNumber": "+420111222333",
                "sourceDevice": 1,
                "timestamp": 1700000000000i64,
                "syncMessage": {
                    "sentMessage": {
                        "destination": "+420111222333",
                        "destinationNumber": "+420111222333",
                        "timestamp": 1700000000000i64,
                        "message": "what time do the trains run",
                        "expiresInSeconds": 0,
                        "viewOnce": false
                    }
                }
            }
        }
    })
    .to_string();
    let (socket, requests, _signal) = fake_signal("self", notification);
    let cfg = config("self", &socket, &llm_url);

    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();

    let mut methods = Vec::new();
    let mut sent = None;
    while let Ok(req) = requests.recv_timeout(std::time::Duration::from_secs(5)) {
        methods.push(req["method"].as_str().unwrap().to_string());
        if req["method"] == "send" {
            sent = Some(req["params"].clone());
            break;
        }
    }
    assert!(
        methods.contains(&"sendTyping".to_string()),
        "no typing indicator: {methods:?}"
    );
    // Quoted replies are a group manners thing: in a one-to-one chat there is
    // nothing to disambiguate and the quoted strip is noise.
    assert!(
        sent.as_ref().is_some_and(|p| p["quoteTimestamp"].is_null()),
        "a note to self should not be quoted: {sent:?}"
    );
    let req = asked
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("model was never asked");
    assert_eq!(req["stream"], false);
    assert_eq!(req["chat_template_kwargs"]["enable_thinking"], false);
    // Repetition control must reach llama.cpp: its own default is none, and a
    // small model loops without it.
    // f32 1.1 widens to 1.1000000238..., so compare with a tolerance
    let penalty = req["repeat_penalty"]
        .as_f64()
        .expect("repeat_penalty missing");
    assert!((penalty - 1.1).abs() < 1e-6, "{penalty}");
    assert_eq!(req["repeat_last_n"], 256);
    assert!(
        req.get("dry_multiplier").is_none(),
        "DRY stays off unless configured"
    );
    let msgs = req["messages"].as_array().unwrap();
    assert_eq!(msgs[0]["role"], "system");
    assert_eq!(
        msgs.last().unwrap()["content"],
        "what time do the trains run"
    );

    let sent = sent.expect("bot never sent a reply");
    assert_eq!(
        sent["recipient"][0], "+420111222333",
        "Note to Self goes back to our own number"
    );
    assert_eq!(
        sent["message"], "Every 20 minutes until 23:40.",
        "thinking trace must be stripped"
    );
}

#[test]
fn ignores_unauthorised_dm() {
    let (llm_url, _asked, _llm) = fake_llm("should never be asked");
    let notification = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "receive",
        "params": {"envelope": {
            "sourceNumber": "+420999888777",
            "timestamp": 1700000001000i64,
            "dataMessage": {"timestamp": 1700000001000i64, "message": "chai hello?"}
        }}
    })
    .to_string();
    let (socket, requests, _signal) = fake_signal("dm", notification);
    let cfg = config("dm", &socket, &llm_url);
    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();
    assert_no_reply(&requests, "a stranger's DM must not be answered");
}

/// One envelope shaped like a Note to Self message carrying `text`.
fn self_note(text: &str, ts: i64) -> String {
    serde_json::json!({
        "jsonrpc": "2.0",
        "method": "receive",
        "params": {"envelope": {
            "sourceNumber": "+420111222333",
            "timestamp": ts,
            "syncMessage": {"sentMessage": {
                "destinationNumber": "+420111222333",
                "timestamp": ts,
                "message": text
            }}
        }}
    })
    .to_string()
}

fn reply_to(name: &str, text: &str, llm_reply: &'static str) -> (String, mpsc::Receiver<Value>) {
    let (llm_url, asked, _llm) = fake_llm(llm_reply);
    let (socket, requests, _signal) = fake_signal(name, self_note(text, 1700000002000));
    let cfg = config(name, &socket, &llm_url);
    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();
    let mut out = String::new();
    while let Ok(req) = requests.recv_timeout(std::time::Duration::from_secs(5)) {
        if req["method"] == "send" {
            out = req["params"]["message"].as_str().unwrap_or("").to_string();
            break;
        }
    }
    let _ = std::fs::remove_dir_all(log_dir(name));
    (out, asked)
}

#[test]
fn metrics_count_a_round_trip_and_its_tokens() {
    let (llm_url, _asked, _llm) = fake_llm("Four.");
    let notification = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "receive",
        "params": {
            "account": "+420111222333",
            "envelope": {
                "source": "+420111222333",
                "sourceNumber": "+420111222333",
                "sourceDevice": 1,
                "timestamp": 1700000000000i64,
                "syncMessage": {
                    "sentMessage": {
                        "destination": "+420111222333",
                        "destinationNumber": "+420111222333",
                        "timestamp": 1700000000000i64,
                        "message": "what is 2+2",
                        "expiresInSeconds": 0,
                        "viewOnce": false
                    }
                }
            }
        }
    })
    .to_string();
    // Not "self": the socket path is derived from this name, and sharing it with
    // note_to_self_round_trip makes whichever test runs second fail.
    let (socket, _requests, _signal) = fake_signal("metrics", notification);
    let cfg = config("metrics", &socket, &llm_url);

    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    let mut bot = Bot::new(&cfg, rpc);
    bot.run_once().unwrap();

    let out = bot.metrics().render();
    for line in [
        "chai_messages_total{outcome=\"accepted\"} 1\n",
        "chai_replies_total{path=\"chat\"} 1\n",
        "chai_llm_requests_total{kind=\"chat\"} 1\n",
        // from the backend's usage object, so a wrong number here means the
        // bot is counting its own guesses instead
        "chai_llm_tokens_total{kind=\"chat\",direction=\"prompt\"} 41\n",
        "chai_llm_tokens_total{kind=\"chat\",direction=\"completion\"} 9\n",
        "chai_llm_tokens_per_second{kind=\"chat\"} 12.5\n",
    ] {
        assert!(out.contains(line), "missing {line:?} in:\n{out}");
    }
    // nothing that identifies anybody, which is the point of static labels
    for leak in ["+420111222333", "2+2", "Four."] {
        assert!(
            !out.contains(leak),
            "{leak:?} reached the metrics endpoint:\n{out}"
        );
    }
}

#[test]
fn usage_answers_without_the_model() {
    let (reply, asked) = reply_to("usage", "/usage", "the model must not be asked");
    for cmd in [
        "/usage",
        "/introduce",
        "/joke",
        "/news",
        "/fact-check",
        "/summarize",
    ] {
        assert!(reply.contains(cmd), "{cmd} missing from /usage: {reply}");
    }
    // Being able to ask a bot to forget you is assumed, not advertised.
    assert!(
        !reply.contains("/forget"),
        "/forget should not be listed: {reply}"
    );
    assert!(
        asked
            .recv_timeout(std::time::Duration::from_millis(300))
            .is_err(),
        "/usage is a local answer and must not cost a generation"
    );
}

#[test]
fn unknown_command_says_so() {
    let (reply, _) = reply_to("unknown", "/weather", "unused");
    assert!(reply.contains("/usage"), "{reply}");
    assert!(reply.contains("weather"), "{reply}");
}

#[test]
fn search_commands_explain_themselves_when_disabled() {
    // search.url is empty in the test config, which is also the shipped default.
    let (reply, _) = reply_to("nosearch", "/news prague trams", "unused");
    assert!(reply.contains("search.url"), "{reply}");
    let (reply, _) = reply_to("notopic", "/news", "unused");
    assert!(reply.contains("topic"), "{reply}");
}

#[test]
fn summarize_feeds_the_log_to_the_model() {
    use chaishire::clock::now_ms;
    use chaishire::signal::{Incoming, Thread};
    use chaishire::store::Store;

    let (llm_url, asked, _llm) = fake_llm("You agreed to meet at six.");
    let (socket, requests, _signal) =
        // A relative window, not "today": messages seeded at now - 1h fall into
        // yesterday for the first hour after local midnight, and the bot would
        // correctly answer "only 0 messages" instead of calling the model. Day
        // boundaries are covered by clock.rs tests, which do not depend on when
        // the suite runs.
        fake_signal("summ", self_note("/summarize 6h", 1700000002000));
    let cfg = config("summ", &socket, &llm_url);

    // Seed the log as if the bot had been listening all day.
    {
        let mut store = Store::open(&cfg.store, 0, test_key("summ")).unwrap();
        for (i, text) in ["the parts arrived", "meet at six then"].iter().enumerate() {
            store
                .append(&Incoming {
                    parent: None,
                    parent_aci: None,
                    expires: None,
                    delete: None,
                    thread: Thread::SelfNote,
                    sender: "+420111222333".into(),
                    text: (*text).into(),
                    timestamp: now_ms() - 3_600_000 + i as i64 * 1000,
                    sender_name: None,
                    sender_aci: None,
                    from_own_device: true,
                    attachments: Vec::new(),
                    mentions: Vec::new(),
                })
                .unwrap();
        }
    }

    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();

    let req = asked
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("model was never handed a transcript");
    let system = req["messages"].as_array().unwrap()[0]["content"]
        .as_str()
        .unwrap();
    assert!(
        system.contains("careful, literal"),
        "a summary must use the task prompt, not the persona: {system}"
    );
    assert!(system.contains("You are \"Jerry\" on Signal."));
    assert_eq!(
        req["temperature"].as_f64().map(|t| (t * 100.0).round()),
        Some(20.0)
    );
    let prompt = req["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(prompt.contains("the parts arrived"), "{prompt}");
    assert!(prompt.contains("meet at six then"), "{prompt}");
    assert!(
        prompt.contains("Jerry"),
        "names from config should replace numbers: {prompt}"
    );
    assert!(
        !prompt.contains("+420111222333"),
        "no raw numbers in a transcript: {prompt}"
    );

    let mut reply = String::new();
    while let Ok(req) = requests.recv_timeout(std::time::Duration::from_secs(5)) {
        if req["method"] == "send" {
            reply = req["params"]["message"].as_str().unwrap_or("").to_string();
            break;
        }
    }
    assert!(reply.contains("You agreed to meet at six."), "{reply}");
    assert!(reply.contains("2 messages"), "{reply}");
    assert!(
        reply.contains("6h"),
        "the window label comes back with the summary: {reply}"
    );
    assert!(
        !prompt.contains("/summarize"),
        "the command itself is not part of the transcript"
    );
    let _ = std::fs::remove_dir_all(log_dir("summ"));
}

/// Its own number: every DM is addressed to the bot, so no trigger word.
#[test]
fn dm_without_a_trigger_when_configured() {
    let (llm_url, asked, _llm) = fake_llm("After midnight, only the night trams.");
    let notification = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "receive",
        "params": {"envelope": {
            "sourceNumber": "+420999888777",
            "timestamp": 1700000003000i64,
            "dataMessage": {"timestamp": 1700000003000i64, "message": "do the trams run late?"}
        }}
    })
    .to_string();
    let (socket, requests, _signal) = fake_signal("ownnum", notification);
    let cfg = config_extra(
        "ownnum",
        &socket,
        &llm_url,
        "allow_dm = [\"+420999888777\"]\ntrigger_in_dm = false\nself_chat = false",
    );
    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();

    let req = asked
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("an allowlisted DM should reach the model with no trigger word");
    let msgs = req["messages"].as_array().unwrap();
    assert_eq!(msgs.last().unwrap()["content"], "do the trams run late?");

    let mut sent = None;
    while let Ok(req) = requests.recv_timeout(std::time::Duration::from_secs(5)) {
        if req["method"] == "send" {
            sent = Some(req["params"].clone());
            break;
        }
    }
    assert_eq!(sent.expect("no reply")["recipient"][0], "+420999888777");
    let _ = std::fs::remove_dir_all(log_dir("ownnum"));
}

/// Dropping the trigger must not drop the allowlist with it.
#[test]
fn trigger_free_dms_are_still_allowlisted() {
    let (llm_url, asked, _llm) = fake_llm("never asked");
    let notification = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "receive",
        "params": {"envelope": {
            "sourceNumber": "+420111000111",
            "timestamp": 1700000004000i64,
            "dataMessage": {"timestamp": 1700000004000i64, "message": "hello?"}
        }}
    })
    .to_string();
    let (socket, requests, _signal) = fake_signal("stranger", notification);
    let cfg = config_extra(
        "stranger",
        &socket,
        &llm_url,
        "allow_dm = [\"+420999888777\"]\ntrigger_in_dm = false",
    );
    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();
    assert!(
        asked
            .recv_timeout(std::time::Duration::from_millis(300))
            .is_err(),
        "an unlisted number must not reach the model even with no trigger"
    );
    assert_no_reply(&requests, "an unlisted number must not be answered");
    let _ = std::fs::remove_dir_all(log_dir("stranger"));
}

/// A real range addresses the bot with either supported wire encoding.
#[test]
fn ranged_command_addresses_dispatch_locally() {
    for (name, body, len) in [
        ("range", "\u{fffc} /help", 1),
        ("literal", "@Finch /help", 6),
    ] {
        let notification = serde_json::json!({"jsonrpc":"2.0","method":"receive","params":{"envelope":{
            "sourceNumber":"+420999888777","timestamp":1700000005000i64,"dataMessage":{
                "message":body,"groupInfo":{"groupId":"Z3JvdXA="},
                "mentions":[{"uuid":"11111111-2222-3333-4444-555555555555","start":0,"length":len}]
            }
        }}}).to_string();
        let (url, asked, _llm) = fake_llm("not a command");
        let (socket, requests, _signal) = fake_signal(name, notification);
        let cfg = config_extra(
            name,
            &socket,
            &url,
            "allow_groups = [\"Z3JvdXA=\"]\nmention_only = true\nself_chat = false",
        );
        let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
        Bot::new(&cfg, rpc).run_once().unwrap();
        let sent = requests
            .try_iter()
            .find(|r| r["method"] == "send")
            .expect("command reply");
        assert!(
            sent["params"]["message"]
                .as_str()
                .unwrap()
                .contains("/introduce")
        );
        assert!(asked.try_recv().is_err());
        let _ = std::fs::remove_dir_all(log_dir(name));
    }
}

/// mention_only: being named is the whole address, and the trigger word stops
/// working in that group.
#[test]
fn group_answers_only_when_mentioned() {
    let group = "Z3JvdXA=";
    let mention = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "receive",
        "params": {"envelope": {
            "sourceNumber": "+420999888777",
            "sourceName": "Petra",
            "timestamp": 1700000005000i64,
            "dataMessage": {
                "timestamp": 1700000005000i64,
                "message": "\u{FFFC} do the trams run late?",
                "groupInfo": {"groupId": group},
                "mentions": [{"number": "+420111222333", "uuid": "abc-123",
                              "start": 0, "length": 1}]
            }
        }}
    })
    .to_string();
    let extra = format!("allow_groups = [\"{group}\"]\nmention_only = true\nself_chat = false");

    let (llm_url, asked, _llm) = fake_llm("Only the night trams after midnight.");
    let (socket, requests, _signal) = fake_signal("mention", mention);
    let cfg = config_extra("mention", &socket, &llm_url, &extra);
    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();

    let req = asked
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("a mention of this account should reach the model");
    let msgs = req["messages"].as_array().unwrap();
    let rules = msgs[0]["content"].as_str().unwrap();
    assert!(rules.contains(chaishire::novelty::REAL));
    assert!(rules.contains(chaishire::novelty::PERSONA));
    let live = msgs.last().unwrap()["content"].as_str().unwrap();
    assert!(!live.contains('\u{fffc}'));
    assert_eq!(
        live.lines().last(),
        Some("Petra: do the trams run late?"),
        "in a group the model has to know who is talking, and the placeholder \
         addressing the bot is not content"
    );
    let mut sent = None;
    while let Ok(req) = requests.recv_timeout(std::time::Duration::from_secs(5)) {
        if req["method"] == "send" {
            sent = Some(req["params"].clone());
            break;
        }
    }
    let sent = sent.expect("no reply");
    assert_eq!(sent["groupId"], group);
    // the answer hangs off the message that asked, so a busy group keeps them
    // together: this is the default
    assert_eq!(sent["quoteTimestamp"], 1700000005000i64);
    assert_eq!(sent["quoteAuthor"], "+420999888777");
    assert_eq!(
        sent["quoteMessage"], "\u{FFFC} do the trams run late?",
        "the strip shows what they wrote, placeholder and all"
    );
    let _ = std::fs::remove_dir_all(log_dir("mention"));

    // Same group, trigger word, nobody mentioned: silence.
    let triggered = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "receive",
        "params": {"envelope": {
            "sourceNumber": "+420999888777",
            "timestamp": 1700000006000i64,
            "dataMessage": {
                "timestamp": 1700000006000i64,
                "message": "chai do the trams run late?",
                "groupInfo": {"groupId": group}
            }
        }}
    })
    .to_string();
    let (llm_url, asked, _llm) = fake_llm("never asked");
    let (socket, requests, _signal) = fake_signal("nomention", triggered);
    let cfg = config_extra("nomention", &socket, &llm_url, &extra);
    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();
    assert!(
        asked
            .recv_timeout(std::time::Duration::from_millis(300))
            .is_err(),
        "with mention_only the trigger word must not work"
    );
    assert_no_reply(
        &requests,
        "with mention_only the trigger word must not work",
    );
    let _ = std::fs::remove_dir_all(log_dir("nomention"));
}

/// A mention of somebody else in an allowlisted group is not an address.
#[test]
fn a_mention_of_someone_else_is_ignored() {
    let group = "Z3JvdXA=";
    let other = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "receive",
        "params": {"envelope": {
            "sourceNumber": "+420999888777",
            "timestamp": 1700000007000i64,
            "dataMessage": {
                "timestamp": 1700000007000i64,
                "message": "\u{FFFC} are you coming?",
                "groupInfo": {"groupId": group},
                "mentions": [{"number": "+420555444333", "start": 0, "length": 1}]
            }
        }}
    })
    .to_string();
    let (llm_url, asked, _llm) = fake_llm("never asked");
    let (socket, requests, _signal) = fake_signal("other", other);
    let cfg = config_extra(
        "other",
        &socket,
        &llm_url,
        &format!("allow_groups = [\"{group}\"]\nmention_only = true"),
    );
    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();
    assert!(
        asked
            .recv_timeout(std::time::Duration::from_millis(300))
            .is_err(),
        "somebody else being mentioned is not the bot being addressed"
    );
    assert_no_reply(&requests, "a mention of someone else is not an address");
    let _ = std::fs::remove_dir_all(log_dir("other"));
}

/// allow_groups = ["*"]: added to the group is the authorisation.
#[test]
fn star_allows_any_group_it_is_added_to() {
    let notification = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "receive",
        "params": {"envelope": {
            "sourceNumber": "+420999888777",
            "timestamp": 1700000008000i64,
            "dataMessage": {
                "timestamp": 1700000008000i64,
                "message": "\u{FFFC} ping",
                "groupInfo": {"groupId": "bmV2ZXJsaXN0ZWQ="},
                "mentions": [{"number": "+420111222333", "start": 0, "length": 1}]
            }
        }}
    })
    .to_string();
    let (llm_url, asked, _llm) = fake_llm("pong");
    let (socket, requests, _signal) = fake_signal("star", notification);
    let cfg = config_extra(
        "star",
        &socket,
        &llm_url,
        "allow_groups = [\"*\"]\nmention_only = true\nself_chat = false",
    );
    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();

    let req = asked
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("a mention in any group should reach the model with allow_groups = [*]");
    // Missing profile names use room-local labels, never a phone suffix.
    let said = req["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(said.ends_with(": ping"), "{said}");
    assert!(said.contains("Member-") && !said.contains("8777"));
    let mut sent = None;
    while let Ok(r) = requests.recv_timeout(std::time::Duration::from_secs(5)) {
        if r["method"] == "send" {
            sent = Some(r["params"].clone());
            break;
        }
    }
    assert_eq!(sent.expect("no reply")["groupId"], "bmV2ZXJsaXN0ZWQ=");
    let _ = std::fs::remove_dir_all(log_dir("star"));
}

/// An empty list still means no groups, so a linked device stays quiet.
#[test]
fn empty_allow_groups_still_means_none() {
    let notification = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "receive",
        "params": {"envelope": {
            "sourceNumber": "+420999888777",
            "timestamp": 1700000009000i64,
            "dataMessage": {
                "timestamp": 1700000009000i64,
                "message": "\u{FFFC} ping",
                "groupInfo": {"groupId": "bmV2ZXJsaXN0ZWQ="},
                "mentions": [{"number": "+420111222333", "start": 0, "length": 1}]
            }
        }}
    })
    .to_string();
    let (llm_url, asked, _llm) = fake_llm("never asked");
    let (socket, requests, _signal) = fake_signal("noneg", notification);
    let cfg = config_extra("noneg", &socket, &llm_url, "mention_only = true");
    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();
    assert!(
        asked
            .recv_timeout(std::time::Duration::from_millis(300))
            .is_err()
    );
    assert_no_reply(&requests, "an empty allow_groups admits nothing");
    let _ = std::fs::remove_dir_all(log_dir("noneg"));
}

/// A window too long for one pass is summarised in parts, then combined.
#[test]
fn long_windows_are_chunked_and_reduced() {
    use chaishire::clock::now_ms;
    use chaishire::signal::{Incoming, Thread};
    use chaishire::store::Store;

    let (llm_url, asked, _llm) = fake_llm("a part summary");
    let (socket, requests, _signal) =
        fake_signal("chunked", self_note("/summarize 6h", 1700000010000));
    let cfg = config_extra("chunked", &socket, &llm_url, "");

    {
        let mut store = Store::open(&cfg.store, 0, test_key("chunked")).unwrap();
        // ~2.4 KB of transcript against a 1200 char budget: at least two parts
        for i in 0..40 {
            store
                .append(&Incoming {
                    parent: None,
                    parent_aci: None,
                    expires: None,
                    delete: None,
                    thread: Thread::SelfNote,
                    sender: "+420111222333".into(),
                    text: format!("message {i} with enough words in it to take up room"),
                    timestamp: now_ms() - 3_600_000 + i as i64 * 1000,
                    sender_name: None,
                    sender_aci: None,
                    from_own_device: true,
                    attachments: Vec::new(),
                    mentions: Vec::new(),
                })
                .unwrap();
        }
    }

    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();

    let mut prompts = Vec::new();
    // Short: this drains until the sender stops, so the timeout is paid once.
    while let Ok(req) = asked.recv_timeout(std::time::Duration::from_millis(800)) {
        prompts.push(
            req["messages"].as_array().unwrap().last().unwrap()["content"]
                .as_str()
                .unwrap()
                .to_string(),
        );
    }
    assert!(
        prompts.len() >= 3,
        "expected parts plus a reduce, got {}",
        prompts.len()
    );
    assert!(prompts[0].contains("part 1 of"), "{}", prompts[0]);
    let last = prompts.last().unwrap();
    assert!(
        last.contains("Part 1: a part summary"),
        "the reduce pass sees the parts: {last}"
    );
    assert!(
        !last.contains("message 0"),
        "the reduce pass must not re-read the transcript"
    );

    let mut reply = String::new();
    while let Ok(req) = requests.recv_timeout(std::time::Duration::from_secs(5)) {
        if req["method"] == "send" {
            reply = req["params"]["message"].as_str().unwrap_or("").to_string();
            break;
        }
    }
    assert!(
        reply.contains("parts"),
        "the reply states how many parts: {reply}"
    );
    let _ = std::fs::remove_dir_all(log_dir("chunked"));
}

/// A mention by uuid alone, with signal.uuid unset: the bot asks the daemon.
#[test]
fn the_account_uuid_is_learned_from_the_daemon() {
    let group = "Z3JvdXA=";
    let notification = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "receive",
        "params": {"envelope": {
            "sourceNumber": "+420999888777",
            "timestamp": 1700000011000i64,
            "dataMessage": {
                "timestamp": 1700000011000i64,
                "message": "\u{FFFC} ping",
                "groupInfo": {"groupId": group},
                // no number, only the uuid the fake daemon reports for us
                "mentions": [{"uuid": "11111111-2222-3333-4444-555555555555",
                              "start": 0, "length": 1}]
            }
        }}
    })
    .to_string();
    let (llm_url, asked, _llm) = fake_llm("pong");
    let (socket, requests, _signal) = fake_signal("uuid", notification);
    let cfg = config_extra(
        "uuid",
        &socket,
        &llm_url,
        &format!("allow_groups = [\"{group}\"]\nmention_only = true\nself_chat = false"),
    );
    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();

    assert!(
        asked
            .recv_timeout(std::time::Duration::from_secs(5))
            .is_ok(),
        "a uuid-only mention should match once the uuid is learned"
    );
    let mut methods = Vec::new();
    while let Ok(req) = requests.recv_timeout(std::time::Duration::from_millis(800)) {
        methods.push(req["method"].as_str().unwrap_or("").to_string());
    }
    assert!(methods.contains(&"listAccounts".to_string()), "{methods:?}");
    let _ = std::fs::remove_dir_all(log_dir("uuid"));
}

/// A signal.uuid that belongs to somebody else in the room: their tag is not
/// ours, and our own tag, number and uuid both present, still is.
#[test]
fn a_stale_configured_uuid_loses_to_signal_clis_own_record() {
    let group = "Z3JvdXA=";
    let other = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let tagged = |ts: i64, text: &str, mention: Value| {
        serde_json::json!({"jsonrpc":"2.0","method":"receive","params":{"envelope":{
            "sourceNumber":"+420999888777","timestamp":ts,
            "dataMessage":{"timestamp":ts,"message":format!("\u{FFFC} {text}"),
                "groupInfo":{"groupId":group},"mentions":[mention]}
        }}})
        .to_string()
    };
    let (llm_url, asked, _llm) = fake_llm("pong");
    let (socket, requests, _signal) = fake_signal_seq(
        "stale-uuid",
        vec![
            tagged(
                1700000011000,
                "theirs",
                serde_json::json!({"uuid":other,"start":0,"length":1}),
            ),
            tagged(
                1700000012000,
                "ours",
                serde_json::json!({"number":"+420111222333",
                    "uuid":"11111111-2222-3333-4444-555555555555","start":0,"length":1}),
            ),
        ],
    );
    let cfg = config_with_names(
        "stale-uuid",
        &socket,
        &llm_url,
        &format!(
            "allow_groups = [\"{group}\"]\nmention_only = true\nself_chat = false\nuuid = \"{other}\""
        ),
        &format!(r#""{other}" = "Alice""#),
    );
    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    let mut bot = Bot::new(&cfg, rpc);
    bot.run_once().unwrap();
    assert!(asked.try_recv().is_err(), "somebody else's tag is not ours");
    bot.run_once().unwrap();

    let body = asked
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("our own tag is answered");
    let system = body["messages"][0]["content"].as_str().unwrap();
    assert!(
        system.contains("You are one participant on Signal."),
        "{system}"
    );
    let last = body["messages"].as_array().unwrap().last().unwrap()["content"].to_string();
    assert!(last.contains("ours"), "{last}");
    let methods: Vec<_> = requests
        .try_iter()
        .map(|r| r["method"].as_str().unwrap_or("").to_string())
        .collect();
    assert_eq!(methods.iter().filter(|m| *m == "listContacts").count(), 1);
    assert!(
        !methods.contains(&"getUserStatus".to_string()),
        "{methods:?}"
    );
    let _ = std::fs::remove_dir_all(log_dir("stale-uuid"));
}

#[test]
fn stay_preserves_an_inline_self_reference_and_someone_elses_command() {
    let name = "group-perspective";
    let now = chaishire::clock::now_ms();
    let me = "11111111-2222-3333-4444-555555555555";
    let other = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let event = |ts, text: &str, people: Vec<&str>| {
        let mentions: Vec<_> = text
            .encode_utf16()
            .enumerate()
            .filter(|(_, c)| *c == 0xfffc)
            .zip(people)
            .map(|((start, _), uuid)| serde_json::json!({"uuid":uuid,"length":1,"start":start}))
            .collect();
        serde_json::json!({"method":"receive","params":{"envelope":{
            "sourceUuid":"bbbbbbbb-bbbb-cccc-dddd-eeeeeeeeeeee","sourceName":"Mira","timestamp":ts,
            "dataMessage":{"groupInfo":{"groupId":"room"},"message":text,"mentions":mentions}
        }}})
        .to_string()
    };
    let (url, asked, _m) = fake_llm("Which ferry?");
    let (socket, requests, _s) = fake_signal_seq(
        name,
        vec![
            event(now - 3000, "\u{fffc} /stay 10", vec![me]),
            event(
                now - 2000,
                "\u{fffc} I heard \u{fffc} booked the ferry.",
                vec![other, me],
            ),
            event(now - 1000, "\u{fffc} stay", vec![other]),
            event(now - 800, "\u{fffc} persona 0", vec![other]),
            event(now - 500, "\u{fffc} Persona off? Why?", vec![other]),
            event(now, "Sunday works.", vec![]),
        ],
    );
    let mut cfg = config_extra(
        name,
        &socket,
        &url,
        "allow_groups = [\"room\"]\nmention_only = true",
    );
    cfg.names.insert(other.into(), "Alex".into());
    let rpc = Rpc::connect(std::path::Path::new(&socket)).unwrap();
    let mut bot = Bot::new(&cfg, rpc);
    for _ in 0..6 {
        bot.run_once().unwrap();
    }
    let prompts: Vec<_> = asked
        .try_iter()
        .map(|req| {
            req["messages"].as_array().unwrap().last().unwrap()["content"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    let (edits, prompts): (Vec<_>, Vec<_>) = prompts
        .into_iter()
        .partition(|s| s.starts_with("Edit a draft reply"));
    assert_eq!(prompts.len(), 5);
    assert!(edits.iter().any(|e| e.contains("command for them")));
    assert!(prompts[0].ends_with("Mira: @Alex I heard @Jerry booked the ferry."));
    assert!(prompts[0].contains("@Jerry means YOU") && prompts[0].contains("addresses @Alex"));
    assert!(
        prompts[1].contains("command for them")
            && prompts[1].ends_with("Mira sent a command to @Alex: \"stay\"")
    );
    assert!(prompts[2].ends_with("Mira sent a command to @Alex: \"persona 0\""));
    assert!(prompts[3].ends_with("Mira: @Alex Persona off? Why?"));
    assert!(prompts[4].ends_with("Mira: Sunday works."));
    assert!(
        prompts
            .iter()
            .all(|p| !p.contains('\u{fffc}') && !p.contains(me))
    );
    assert_eq!(
        requests
            .try_iter()
            .filter(|r| r["method"] == "send")
            .count(),
        6
    );
    std::fs::remove_dir_all(log_dir(name)).unwrap();
}

#[test]
fn a_live_tag_carries_the_room_local_name_source_into_the_sealed_reply() {
    let name = "tag-source";
    let me = "11111111-2222-3333-4444-555555555555";
    let tag = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let author = "bbbbbbbb-bbbb-cccc-dddd-eeeeeeeeeeee";
    // Earlier than the fake daemon's send timestamp. The name comes from
    // a nonconversational row, not a quoted or recalled message.
    let ts = 1700000000000i64;
    let named = serde_json::json!({"method":"receive","params":{"envelope":{
        "sourceUuid":tag,"sourceName":"Mira","timestamp":ts,
        "dataMessage":{"groupInfo":{"groupId":"room"},"message":"/usage"}
    }}});
    let ask = serde_json::json!({"method":"receive","params":{"envelope":{
        "sourceUuid":author,"sourceName":"Sam","timestamp":ts+100,
        "dataMessage":{"groupInfo":{"groupId":"room"},"message":"\u{fffc} ask \u{fffc}",
        "mentions":[{"uuid":me,"start":0,"length":1},{"uuid":tag,"start":6,"length":1}]}
    }}});
    let (url, asked, _m) = fake_llm("Which day?");
    let (socket, _requests, _s) = fake_signal_seq(name, vec![named.to_string(), ask.to_string()]);
    let mut cfg = config_extra(
        name,
        &socket,
        &url,
        "allow_groups = [\"room\"]\nmention_only = true",
    );
    cfg.store.retention_days = 0;
    let rpc = Rpc::connect(std::path::Path::new(&socket)).unwrap();
    let mut bot = Bot::new(&cfg, rpc);
    bot.run_once().unwrap();
    bot.run_once().unwrap();
    assert!(
        asked
            .try_iter()
            .any(|r| r["messages"].to_string().contains("ask @Mira"))
    );
    drop(bot);
    let store = chaishire::store::Store::open(&cfg.store, 0, test_key(name)).unwrap();
    let room = chaishire::signal::Thread::Group("room".into());
    let delivered = || {
        let mut count = 0;
        store
            .recall(&room, |row| {
                if row["own"] == true {
                    count += 1;
                }
            })
            .unwrap();
        count
    };
    assert_eq!(delivered(), 1);
    store.delete(&room, tag, ts).unwrap();
    assert_eq!(delivered(), 0);
    std::fs::remove_dir_all(log_dir(name)).unwrap();
}

/// /stay makes a mention_only thread answer plain messages, /shut ends it.
#[test]
fn staying_answers_without_being_named() {
    let group = "Z3JvdXA=";
    let msg = |text: &str, ts: i64| {
        serde_json::json!({
            "jsonrpc": "2.0",
            "method": "receive",
            "params": {"envelope": {
                "sourceNumber": "+420999888777",
                "timestamp": ts,
                "dataMessage": {
                    "timestamp": ts, "message": text,
                    "groupInfo": {"groupId": group}
                }
            }}
        })
        .to_string()
    };
    // "chai /stay" is addressed by the trigger word, which mention_only ignores,
    // so the first one carries a mention of the bot's learned uuid.
    let mention = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "receive",
        "params": {"envelope": {
            "sourceNumber": "+420999888777",
            "timestamp": 1700000020000i64,
            "dataMessage": {
                "timestamp": 1700000020000i64,
                "message": "\u{FFFC} /stay 5",
                "groupInfo": {"groupId": group},
                "mentions": [{"uuid": "11111111-2222-3333-4444-555555555555",
                              "start": 0, "length": 1}]
            }
        }}
    })
    .to_string();

    let (llm_url, asked, _llm) = fake_llm("I am here.");
    let (socket, requests, _signal) = fake_signal_seq(
        "stay",
        vec![
            mention,
            msg("what about the trams?", 1700000021000),
            msg("/shut", 1700000022000),
            msg("still there?", 1700000023000),
        ],
    );
    let cfg = config_extra(
        "stay",
        &socket,
        &llm_url,
        &format!("allow_groups = [\"{group}\"]\nmention_only = true\nself_chat = false"),
    );
    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    let mut bot = Bot::new(&cfg, rpc);
    for _ in 0..4 {
        bot.run_once().unwrap();
    }

    let mut replies = Vec::new();
    while let Ok(req) = requests.recv_timeout(std::time::Duration::from_millis(800)) {
        if req["method"] == "send" {
            replies.push(req["params"]["message"].as_str().unwrap_or("").to_string());
        }
    }
    assert!(
        replies.len() >= 3,
        "stay, the plain question, and shut: {replies:?}"
    );
    assert!(replies[0].contains("5 minutes"), "{:?}", replies[0]);
    assert!(
        replies[1].contains("I am here."),
        "a plain message must be answered: {replies:?}"
    );
    assert_eq!(replies[2], "Stay mode off.");
    assert_eq!(
        replies.len(),
        3,
        "after /shut the last message is ignored: {replies:?}"
    );

    // and the plain question actually reached the model
    let mut prompts = Vec::new();
    while let Ok(req) = asked.recv_timeout(std::time::Duration::from_millis(400)) {
        prompts.push(
            req["messages"].as_array().unwrap().last().unwrap()["content"]
                .as_str()
                .unwrap()
                .to_string(),
        );
    }
    assert!(
        prompts
            .iter()
            .any(|p| p.contains("group traffic") && p.ends_with(": what about the trams?")),
        "a group message reaches the model with its speaker named: {prompts:?}"
    );
    assert!(
        !prompts.contains(&"still there?".to_string()),
        "{prompts:?}"
    );
    let _ = std::fs::remove_dir_all(log_dir("stay"));
}

/// A voice note with no caption must not become an empty prompt.
#[test]
fn a_caption_less_voice_note_is_declined_not_sent() {
    let notification = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "receive",
        "params": {"envelope": {
            "sourceNumber": "+420111222333",
            "timestamp": 1700000030000i64,
            "syncMessage": {"sentMessage": {
                "destinationNumber": "+420111222333",
                "timestamp": 1700000030000i64,
                "message": "",
                "attachments": [{"id": "snd1", "contentType": "audio/aac", "size": 4096u64}]
            }}
        }}
    })
    .to_string();
    let (llm_url, asked, _llm) = fake_llm("the model must not be asked");
    let (socket, requests, _signal) = fake_signal("voice", notification);
    let cfg = config_extra("voice", &socket, &llm_url, "");
    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();

    let mut reply = String::new();
    while let Ok(req) = requests.recv_timeout(std::time::Duration::from_secs(5)) {
        if req["method"] == "send" {
            reply = req["params"]["message"].as_str().unwrap_or("").to_string();
            break;
        }
    }
    assert!(
        reply.contains("audio/aac"),
        "it should say what it got: {reply}"
    );
    assert!(
        asked
            .recv_timeout(std::time::Duration::from_millis(300))
            .is_err(),
        "an empty prompt must never reach the model"
    );
    let _ = std::fs::remove_dir_all(log_dir("voice"));
}

#[test]
fn bare_tag_swipe_uses_only_available_photo_evidence() {
    let me = "11111111-2222-3333-4444-555555555555";
    let sender = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let now = chaishire::clock::now_ms();
    for (name, describe, retained) in [
        ("bare-photo", true, true),
        ("bare-unseen", false, true),
        ("bare-missing", false, false),
    ] {
        let event = |ts, mut data: Value| {
            data["groupInfo"] = serde_json::json!({"groupId":"room"});
            serde_json::json!({"method":"receive","params":{"envelope":{
                "sourceUuid":sender,"sourceName":"Mira","timestamp":ts,"dataMessage":data
            }}})
            .to_string()
        };
        let mut events = Vec::new();
        if retained {
            events.push(event(
                now - 1,
                serde_json::json!({"attachments":[
                    {"id":"photo","contentType":"image/jpeg","size":4}
                ]}),
            ));
        }
        events.push(event(
            now,
            serde_json::json!({
                "message":"\u{fffc}","mentions":[{"uuid":me,"start":0,"length":1}],
                "quote":{"id":now-1,"authorUuid":sender,"text":"stale embedded description"}
            }),
        ));
        let (vision, viewed, _v) = fake_llm("A turquoise canoe beside the reeds.");
        let response = if describe {
            "I'd paddle out there."
        } else {
            "Can you resend it?"
        };
        let (chat, asked, _m) = fake_llm(response);
        let (socket, requests, _s) = fake_signal_seq(name, events);
        let cfg = config_extra(
            name,
            &socket,
            &chat,
            &format!(
                "allow_groups = [\"room\"]\nmention_only = true\n[vision]\nurl = \"{vision}\"\nmodel = \"fixture\"\ndescribe_unasked = {describe}\nattachments_dir = \"{}\"",
                log_dir(name).display()
            ),
        );
        let rpc = Rpc::connect(std::path::Path::new(&socket)).unwrap();
        let mut bot = Bot::new(&cfg, rpc);
        if retained {
            std::fs::write(log_dir(name).join("photo"), [0xff, 0xd8, 0xff, 0xe0]).unwrap();
            bot.run_once().unwrap();
            assert!(asked.try_recv().is_err());
        }
        bot.run_once().unwrap();
        let prompt = asked.try_recv().unwrap()["messages"].to_string();
        assert!(
            prompt.contains("Mira:") && prompt.contains("quoted their own earlier post"),
            "{prompt}"
        );
        assert!(!prompt.contains("stale embedded description"));
        assert_eq!(prompt.contains("Direct reply to: Mira:"), retained);
        assert_eq!(
            prompt.contains("Visual details unavailable"),
            retained && !describe
        );
        assert_eq!(prompt.contains("quoted original is unavailable"), !retained);
        assert_eq!(prompt.contains("turquoise canoe"), describe);
        assert_eq!(viewed.try_iter().count(), usize::from(describe));
        let sent = requests.try_iter().find(|r| r["method"] == "send").unwrap();
        assert_eq!(sent["params"]["message"], response);
        assert_eq!(sent["params"]["quoteTimestamp"], now);
        assert!(!sent.to_string().contains("turquoise canoe"));
        std::fs::remove_dir_all(log_dir(name)).unwrap();
    }
}

#[test]
fn pictures_survive_restart_as_private_evidence_and_only_captions_go_into_quotes() {
    let name = "image-recall";
    let now = chaishire::clock::now_ms();
    let then = now - 6 * 86_400_000;
    let sender = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let message = |ts: i64, text: &str, photo: bool| {
        let mut data =
            serde_json::json!({"timestamp":ts,"message":text,"groupInfo":{"groupId":"room"}});
        if photo {
            data["attachments"] =
                serde_json::json!([{"id":"photo","contentType":"image/jpeg","size":4}]);
        }
        serde_json::json!({"method":"receive","params":{"envelope":{
            "sourceUuid":sender,"sourceName":"Sam","timestamp":ts,"dataMessage":data
        }}})
        .to_string()
    };
    let (vision, viewed, _v) = fake_llm("A turquoise canoe beside the reeds.");
    let (chat, asked, _m) = fake_llm("[reply PickRef1] I would take that one out at dawn!");
    let (socket, requests, _s) = fake_signal(name, message(then, "by the lake", true));
    let extra = format!(
        "allow_groups = [\"room\"]\nmention_only = false\n[vision]\nurl = \"{vision}\"\nmodel = \"fixture\"\ndescribe_unasked = true\nattachments_dir = \"{}\"",
        log_dir(name).display()
    );
    let mut cfg = config_extra(name, &socket, &chat, &extra);
    cfg.store.retention_days = 10;
    let path = log_dir(name).join("photo");
    std::fs::write(&path, [0xff, 0xd8, 0xff, 0xe0]).unwrap();
    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    let mut bot = Bot::new(&cfg, rpc);
    bot.run_once().unwrap();
    assert!(!path.exists());
    assert_eq!(viewed.try_recv().unwrap()["cache_prompt"], false);
    assert!(asked.try_recv().is_err());
    assert!(!requests.try_iter().any(|r| r["method"] == "send"));
    drop(bot);
    let (socket, requests, _s2) = fake_signal_seq(
        "image-restored",
        vec![
            message(now, "chai do you remember the canoe?", false),
            message(now + 1, "chai do you like this one?", true),
        ],
    );
    let rpc = Rpc::connect(std::path::Path::new(&socket)).unwrap();
    let mut bot = Bot::new(&cfg, rpc);
    bot.run_once().unwrap();
    let prompt = asked.try_recv().unwrap()["messages"].to_string();
    assert!(
        prompt.contains("6d ago")
            && prompt.contains("Sam: by the lake")
            && prompt.contains("turquoise canoe")
    );
    let sent = requests.try_iter().find(|r| r["method"] == "send").unwrap();
    assert_eq!(
        sent["params"]["message"],
        "I would take that one out at dawn!"
    );
    assert_eq!(sent["params"]["quoteTimestamp"], then);
    assert_eq!(sent["params"]["quoteAuthor"], sender);
    assert_eq!(sent["params"]["quoteMessage"], "by the lake");
    std::fs::write(&path, [0xff, 0xd8, 0xff, 0xe0]).unwrap();
    bot.run_once().unwrap();
    let prompt = asked.try_recv().unwrap()["messages"].to_string();
    assert!(prompt.contains("React to the picture") && prompt.contains("do you like this one?"));
    assert!(viewed.try_recv().is_ok() && !path.exists());
    let sent = requests.try_iter().find(|r| r["method"] == "send").unwrap();
    assert_eq!(
        sent["params"]["message"],
        "I would take that one out at dawn!"
    );
    std::fs::remove_dir_all(log_dir(name)).unwrap();
}

#[test]
fn captionless_video_in_a_passive_album_reopens_after_restart_as_a_video() {
    let name = "clip-recall";
    let now = chaishire::clock::now_ms();
    let then = now - 60_000;
    let sender = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let receive = |ts, text: &str, files: Value| {
        serde_json::json!({"method":"receive","params":{"envelope":{
            "sourceUuid":sender,"sourceName":"Rio","timestamp":ts,
            "dataMessage":{"timestamp":ts,"message":text,"groupInfo":{"groupId":"room"},"attachments":files}
        }}})
        .to_string()
    };
    let files = serde_json::json!([
        {"id":"clip","contentType":"video/mp4","filename":"private-name.mp4"},
        {"id":null,"contentType":"image/jpeg"},
        {"id":"huge","contentType":"video/webm","size":50_000_000}
    ]);
    let (vision, viewed, _v) = fake_llm("Orange pennants fluttering.");
    let (chat, asked, _m) = fake_llm("[reply PickRef1] That was your clip!");
    let (socket, requests, _s) = fake_signal(name, receive(then, "", files));
    let cfg = config_extra(
        name,
        &socket,
        &chat,
        &format!(
            "allow_groups = [\"room\"]\nmention_only = false\n[vision]\nurl = \"{vision}\"\nmodel = \"fixture\"\ndescribe_unasked = true\nattachments_dir = \"{}\"",
            log_dir(name).display()
        ),
    );
    let clip = match std::process::Command::new("ffmpeg")
        .args([
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=orange:size=160x90:rate=5",
            "-t",
            "0.4",
            "-c:v",
            "mpeg4",
            "-f",
            "mp4",
            "-movflags",
            "frag_keyframe+empty_moov",
            "pipe:1",
        ])
        .output()
    {
        Ok(out) => {
            assert!(out.status.success());
            Some(out.stdout)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => panic!("test clip: {e}"),
    };
    let dir = log_dir(name);
    std::fs::write(dir.join("clip"), clip.as_deref().unwrap_or(b"unavailable")).unwrap();
    std::fs::write(dir.join("huge"), b"unavailable").unwrap();
    let rpc = Rpc::connect(std::path::Path::new(&socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();
    assert!(!dir.join("clip").exists() && !dir.join("huge").exists());
    assert!(asked.try_recv().is_err());
    assert!(!requests.try_iter().any(|r| r["method"] == "send"));
    if clip.is_some() {
        let req = viewed.try_recv().unwrap();
        assert_eq!(req["cache_prompt"], false);
        assert!(!req.to_string().contains("private-name"));
        let content = &req["messages"][0]["content"];
        assert!(
            content[0]["text"]
                .as_str()
                .unwrap()
                .contains("sampled video frames")
        );
        assert!(
            content[1]["image_url"]["url"]
                .as_str()
                .unwrap()
                .starts_with("data:image/jpeg;base64,/9j/")
        );
    }
    assert!(viewed.try_recv().is_err());

    let (socket, requests, _s2) = fake_signal(
        "clip-restored",
        receive(now, "chai which video was mine?", Value::Null),
    );
    let rpc = Rpc::connect(std::path::Path::new(&socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();
    let prompt = asked.try_recv().unwrap()["messages"].to_string();
    assert!(prompt.contains("Rio:") && !prompt.contains("private-name"));
    assert_eq!(prompt.matches("Sent a video.").count(), 2);
    assert_eq!(prompt.matches("Sent an image.").count(), 1);
    assert_eq!(prompt.contains("Orange pennants"), clip.is_some());
    let sent = requests.try_iter().find(|r| r["method"] == "send").unwrap();
    assert_eq!(sent["params"]["message"], "That was your clip!");
    assert_eq!(sent["params"]["quoteTimestamp"], then);
    assert_eq!(sent["params"]["quoteAuthor"], sender);
    assert_eq!(sent["params"]["quoteMessage"], "");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn private_history_and_prompt_slot_follow_the_aci_not_a_reassigned_number() {
    let name = "dm-owner";
    let (url, asked, _m) = fake_llm_opts("answered", true);
    let now = chaishire::clock::now_ms();
    let dm = |ts: i64, aci: &str, body: &str| {
        serde_json::json!({"method":"receive","params":{"envelope":{
            "sourceNumber":"+420999888777","sourceUuid":aci,"timestamp":ts,
            "dataMessage":{"timestamp":ts,"message":body}
        }}})
        .to_string()
    };
    let a = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let b = "bbbbbbbb-bbbb-cccc-dddd-eeeeeeeeeeee";
    let (socket, req, _s) = fake_signal_seq(
        name,
        vec![
            dm(now, a, "golden canoe"),
            dm(now + 1, a, "which colour?"),
            dm(now + 2, b, "which colour?"),
        ],
    );
    let cfg = config_extra(
        name,
        &socket,
        &url,
        "allow_dm = [\"+420999888777\"]\ntrigger_in_dm = false",
    );
    let rpc = Rpc::connect(std::path::Path::new(&socket)).unwrap();
    let mut bot = Bot::new(&cfg, rpc);
    for _ in 0..3 {
        bot.run_once().unwrap();
    }
    let calls: Vec<_> = asked.try_iter().collect();
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[0]["cache_prompt"], false);
    assert_eq!(calls[1]["cache_prompt"], true);
    assert!(calls[1]["messages"].to_string().contains("golden canoe"));
    assert_eq!(calls[2]["max_tokens"], 1);
    assert!(
        calls[2..]
            .iter()
            .all(|c| !c["messages"].to_string().contains("golden canoe"))
    );
    let sent: Vec<_> = req.try_iter().filter(|v| v["method"] == "send").collect();
    assert_eq!(sent.len(), 3);
    assert!(sent[2]["params"].to_string().contains(b));
    std::fs::remove_dir_all(log_dir(name)).unwrap();
}

#[test]
fn withdrawal_queued_during_rpc_blocks_quotes_plain_replies_and_summaries() {
    for (name, answer) in [
        ("fence-plain", "private answer"),
        ("fence-quote", "[reply PickRef1] private answer"),
    ] {
        let (url, asked, _m) = fake_llm(answer);
        let now = chaishire::clock::now_ms();
        let note = |ts: i64, data: Value| {
            serde_json::json!({"method":"receive","params":{"envelope":{
                "sourceUuid":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","timestamp":ts,
                "dataMessage":data
            }}})
            .to_string()
        };
        let group = serde_json::json!({"groupId":"room"});
        let (socket, req, _s) = fake_signal_seq(
            name,
            vec![
                note(
                    now - 5000,
                    serde_json::json!({"message":"blue canoe","groupInfo":group}),
                ),
                note(
                    now - 4000,
                    serde_json::json!({"message":"chai which canoe?","groupInfo":group}),
                ),
                note(
                    now - 3000,
                    serde_json::json!({"message":"chai /summarize 6h","groupInfo":group}),
                ),
                note(
                    now - 2000,
                    serde_json::json!({"remoteDelete":{"targetTimestamp":now-5000},"groupInfo":group}),
                ),
                note(
                    now - 1000,
                    serde_json::json!({"message":"chai what colour was it?","groupInfo":group}),
                ),
            ],
        );
        let cfg = config_extra(
            name,
            &socket,
            &url,
            "allow_groups = [\"room\"]\nmention_only = false",
        );
        let rpc = Rpc::connect(std::path::Path::new(&socket)).unwrap();
        let mut bot = Bot::new(&cfg, rpc);
        for _ in 0..4 {
            bot.run_once().unwrap();
        }
        assert!(!req.try_iter().any(|r| r["method"] == "send"));
        assert!(
            asked.try_recv().is_err(),
            "pending deletion must precede inference"
        );
        bot.run_once().unwrap();
        assert!(
            !asked.try_recv().unwrap()["messages"]
                .to_string()
                .contains("blue canoe")
        );
        let sent = req.try_iter().find(|r| r["method"] == "send").unwrap();
        assert_ne!(sent["params"]["quoteTimestamp"], now - 5000);
        assert_eq!(sent["params"]["message"], "private answer");
        std::fs::remove_dir_all(log_dir(name)).unwrap();
    }
}

#[test]
fn failed_cache_cleanup_requires_cold_prefill_and_disabled_cache_never_primes() {
    for disabled in [false, true] {
        let name = if disabled { "disabledslot" } else { "coldslot" };
        let (url, asked, _m) = fake_backend(|_| "answer", true, true);
        let now = chaishire::clock::now_ms();
        // Establish a real private prefix first. A reset already pending
        // before generation must now prevent even the first model call.
        let next = format!(
            "{}\n{}",
            self_note("/reset", now + 1),
            self_note("new topic", now + 2),
        );
        let (socket, _requests, _s) = fake_signal_interleaved(
            name,
            vec![self_note("a private topic", now)],
            None,
            Some(next),
        );
        let mut cfg = config(name, &socket, &url);
        cfg.llm.prompt_cache = !disabled;
        let rpc = Rpc::connect(std::path::Path::new(&socket)).unwrap();
        let mut bot = Bot::new(&cfg, rpc);
        for _ in 0..3 {
            bot.run_once().unwrap();
        }
        let calls: Vec<_> = asked.try_iter().collect();
        assert_eq!(calls.len(), if disabled { 2 } else { 3 });
        if !disabled {
            assert_eq!(calls[1]["max_tokens"], 1);
            assert!(!calls[1].to_string().contains("private topic"));
        }
        let last = calls.last().unwrap();
        assert_eq!(last["cache_prompt"], false);
        assert_eq!(last["n_cache_reuse"], 0);
        assert!(!last.to_string().contains("private topic"));
        std::fs::remove_dir_all(log_dir(name)).unwrap();
    }
}

/// A catchphrase is offered in the live turn and never written into the
/// system turn, where it would be recited in every reply and break the cache.
#[test]
fn a_catchphrase_is_offered_in_the_live_turn_only() {
    let card = std::env::temp_dir().join(format!("chai-phrase-{}.json", std::process::id()));
    std::fs::write(
        &card,
        r#"{"spec":"chara_card_v2","data":{"name":"Testcat","description":"You are a test cat.",
            "extensions":{"chaishire":{"catchphrases":["Mrrp, as ever."]}}}}"#,
    )
    .unwrap();
    let notes = vec![self_note("hello there", 1700000060000)];
    let (llm_url, asked, _llm) = fake_llm("answered");
    let (socket, _requests, _signal) = fake_signal_closing("phrase", notes, Some(1));
    // A gap of nothing and a certain chance, so the first reply gets the offer.
    let extra = format!(
        "\n[character]\ncard = \"{}\"\ncatchphrase_gap = 0\ncatchphrase_chance = 1.0\n",
        card.display()
    );
    let cfg = config_extra("phrase", &socket, &llm_url, &extra);

    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    let _ = Bot::new(&cfg, rpc).run();

    let req = asked
        .recv_timeout(std::time::Duration::from_millis(500))
        .expect("a reply");
    let messages = req["messages"].as_array().unwrap();
    let last = messages.last().unwrap()["content"].as_str().unwrap();
    assert!(last.contains("\"Mrrp, as ever.\""), "{last}");
    assert!(last.contains("If it does not fit, leave it out"), "{last}");
    assert!(
        last.ends_with("hello there"),
        "the message itself comes last: {last}"
    );
    let system = messages[0]["content"].as_str().unwrap();
    assert!(!system.contains("Mrrp"), "never in the cached system turn");
    let _ = std::fs::remove_file(&card);
    let _ = std::fs::remove_dir_all(log_dir("phrase"));
}

/// The character goes into the server's cache before anyone speaks, through
/// the same request shape as a reply, so the reply's prefix matches it.
#[test]
fn the_character_is_primed_before_anyone_speaks() {
    let notes = vec![self_note("hello there", 1700000050000)];
    let (llm_url, asked, _llm) = fake_llm_opts("answered", true);
    let (socket, _requests, _signal) = fake_signal_closing("prime", notes, Some(1));
    let cfg = config_extra("prime", &socket, &llm_url, "");

    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    let _ = Bot::new(&cfg, rpc).run();

    let wait = std::time::Duration::from_millis(500);
    let prime = asked.recv_timeout(wait).expect("a prime at startup");
    assert_eq!(prime["max_tokens"], 1, "the prime is one throwaway token");
    let reply = asked.recv_timeout(wait).expect("then the reply");
    assert_ne!(reply["max_tokens"], 1);
    // The system turn is byte-identical, which is what makes it a cache hit.
    assert_eq!(prime["messages"][0], reply["messages"][0]);
    assert_eq!(prime["messages"][0]["role"], "system");
    assert_eq!(prime["chat_template_kwargs"], reply["chat_template_kwargs"]);
    assert_eq!(prime["cache_prompt"], false);
    assert_eq!(reply["cache_prompt"], true);
    assert_eq!(reply["id_slot"], 0);
    assert_eq!(reply["n_cache_reuse"], 0);
    let _ = std::fs::remove_dir_all(log_dir("prime"));
}

#[test]
fn group_burst_keeps_branches_and_commands_separate() {
    let now = chaishire::clock::now_ms();
    let mut notes: Vec<_> = [
        "chai first",
        "chai correction",
        "chai different branch",
        "chai /reset",
    ]
    .iter()
    .enumerate()
    .map(|(i, text)| {
        let parent = if i < 2 { 100 } else { 200 };
        serde_json::json!({"method":"receive","params":{"envelope":{
            "sourceNumber":"alice","sourceName":"Alice","timestamp":now+i as i64,
            "dataMessage":{"groupInfo":{"groupId":"group"},"quote":{"id":parent},"message":text}
        }}})
        .to_string()
    })
    .collect();
    let (url, asked, _llm) = fake_llm("received");
    // Reset arrives while the first send is in flight. Its ACK must not
    // accidentally release the second branch from the worker queue.
    let reset = notes.pop();
    let (socket, requests, _signal) = fake_signal_interleaved("groupbatch", notes, Some(2), reset);
    let cfg = config_extra(
        "groupbatch",
        &socket,
        &url,
        "allow_groups = [\"group\"]\nmention_only = false",
    );
    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    Bot::new(&cfg, rpc).run().unwrap_err();
    let calls: Vec<_> = asked.try_iter().collect();
    assert_eq!(
        calls.len(),
        1,
        "the pending reset also blocks the second inference"
    );
    assert!(
        calls[0]["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap()
            .ends_with("first\ncorrection")
    );
    let sends: Vec<_> = requests
        .try_iter()
        .filter(|r| r["method"] == "send")
        .collect();
    assert_eq!(sends[0]["params"]["quoteTimestamp"], now + 1);
    assert!(
        sends[1]["params"]["message"]
            .as_str()
            .unwrap()
            .contains("forgot 2 messages")
    );
    let _ = std::fs::remove_dir_all(log_dir("groupbatch"));
}

#[test]
fn typing_grace_holds_one_group_without_blocking_another() {
    let then = chaishire::clock::now_ms() - 60_000;
    let receive = |envelope: Value| {
        serde_json::json!({"method":"receive","params":{"envelope":envelope}}).to_string()
    };
    let notes = vec![
        receive(
            serde_json::json!({"sourceNumber":"bob","typingMessage":{"groupId":"one","action":"STARTED"}}),
        ),
        receive(
            serde_json::json!({"sourceNumber":"bob","typingMessage":{"groupId":"one","action":"STOPPED"}}),
        ),
        receive(
            serde_json::json!({"sourceNumber":"alice","timestamp":then,"dataMessage":{"groupInfo":{"groupId":"one"},"message":"chai first room"}}),
        ),
        receive(
            serde_json::json!({"sourceNumber":"alice","timestamp":then+1,"dataMessage":{"groupInfo":{"groupId":"two"},"message":"chai second room"}}),
        ),
    ];
    let (url, asked, _llm) = fake_llm("ready");
    let (socket, requests, _signal) = fake_signal_closing("timed", notes, Some(2));
    let cfg = config_extra(
        "timed",
        &socket,
        &url,
        "allow_groups = [\"*\"]\nmention_only = false",
    );
    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    let start = std::time::Instant::now();
    let bot = Bot::new(&cfg, rpc);
    std::thread::scope(|scope| {
        scope.spawn(move || bot.run().unwrap_err());
        let next = || loop {
            let req = requests
                .recv_timeout(std::time::Duration::from_secs(15))
                .unwrap();
            if req["method"] == "send" {
                break req;
            }
        };
        assert_eq!(next()["params"]["groupId"], "two");
        assert!(start.elapsed().as_secs() < 10);
        assert_eq!(next()["params"]["groupId"], "one");
        assert!(start.elapsed().as_secs() >= 10);
    });
    let calls: Vec<_> = asked.try_iter().collect();
    assert_eq!(calls.len(), 2);
    assert!(!calls[1].to_string().contains("first room"));
    let _ = std::fs::remove_dir_all(log_dir("timed"));
}

#[test]
fn correction_while_preparing_revises_one_draft_and_quotes_the_latest_message() {
    let now = chaishire::clock::now_ms();
    // Outside the initial four-second burst. The worker has read the next
    // envelope by the time the first answer is ready.
    let notes = ["chai Tuesday", "chai actually Friday", "chai /usage"]
        .iter()
        .enumerate()
        .map(|(i, text)| {
            serde_json::json!({"method":"receive","params":{"envelope":{
                "sourceNumber":"alice","timestamp":now-1000+5000*i as i64,
                "dataMessage":{"groupInfo":{"groupId":"group"},"message":text}
            }}})
            .to_string()
        })
        .collect();
    let (url, asked, _llm) = fake_llm("working copy");
    let (socket, requests, _signal) = fake_signal_closing("revise", notes, Some(2));
    let cfg = config_extra(
        "revise",
        &socket,
        &url,
        "allow_groups = [\"group\"]\nmention_only = false",
    );
    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    Bot::new(&cfg, rpc).run().unwrap_err();
    let calls: Vec<_> = asked.try_iter().collect();
    assert_eq!(calls.len(), 2);
    let messages = calls[1]["messages"].as_array().unwrap();
    assert!(!messages.iter().any(|m| m["role"] == "assistant"));
    let last = messages.last().unwrap()["content"].as_str().unwrap();
    assert!(last.contains("Private unsent draft") && last.ends_with("Tuesday\nactually Friday"));
    let sends: Vec<_> = requests
        .try_iter()
        .filter(|r| r["method"] == "send")
        .collect();
    assert_eq!(sends[0]["params"]["quoteTimestamp"], now + 4000);
    assert_ne!(sends[1]["params"]["message"], "working copy");
    let _ = std::fs::remove_dir_all(log_dir("revise"));
}

/// Private Note-to-Self requests remain individual.
#[test]
fn the_queue_answers_everything_it_receives() {
    let notes: Vec<String> = (0..12)
        .map(|i| self_note(&format!("question {i}"), 1700000040000 + i))
        .collect();
    let (llm_url, asked, _llm) = fake_llm("answered");
    let (socket, requests, _signal) = fake_signal_closing("queue", notes, Some(12));
    let cfg = config_extra("queue", &socket, &llm_url, "");

    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    // run returns once the daemon closes the socket, which it does after the
    // last reply.
    let err = Bot::new(&cfg, rpc).run().unwrap_err();
    assert!(
        err.contains("closed the socket") || err.contains("read"),
        "{err}"
    );

    let mut replies = 0;
    while let Ok(req) = requests.recv_timeout(std::time::Duration::from_millis(500)) {
        if req["method"] == "send" {
            replies += 1;
        }
    }
    assert_eq!(replies, 12, "every queued message gets an answer");
    let mut calls = 0;
    while asked
        .recv_timeout(std::time::Duration::from_millis(300))
        .is_ok()
    {
        calls += 1;
    }
    assert_eq!(calls, 12, "one model call each, none dropped or doubled");
    let _ = std::fs::remove_dir_all(log_dir("queue"));
}

/// /forget me has to be real before the first persona exists, which means one
/// message stops the collecting and removes what is already on disk.
#[test]
fn forget_me_scrubs_the_log_and_stops_collecting() {
    use chaishire::clock::{local_date, now_ms};
    use chaishire::signal::{Incoming, Thread};
    use chaishire::store::Store;

    let (llm_url, asked, _llm) = fake_llm("the model must not be asked");
    let (socket, requests, _signal) = fake_signal("forget", self_note("/forget me", 1700000002000));
    let cfg = config("forget", &socket, &llm_url);
    let seeded = now_ms() - 3_600_000;

    {
        let mut store = Store::open(&cfg.store, 0, test_key("forget")).unwrap();
        for (i, text) in ["the parts arrived", "meet at six then"].iter().enumerate() {
            store
                .append(&Incoming {
                    parent: None,
                    parent_aci: None,
                    expires: None,
                    delete: None,
                    thread: Thread::SelfNote,
                    sender: "+420111222333".into(),
                    text: (*text).into(),
                    timestamp: seeded + i as i64 * 1000,
                    sender_name: None,
                    sender_aci: None,
                    from_own_device: true,
                    attachments: Vec::new(),
                    mentions: Vec::new(),
                })
                .unwrap();
        }
    }

    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();

    let mut reply = String::new();
    while let Ok(req) = requests.recv_timeout(std::time::Duration::from_secs(5)) {
        if req["method"] == "send" {
            reply = req["params"]["message"].as_str().unwrap_or("").to_string();
            break;
        }
    }
    assert!(
        reply.contains("removed") && reply.contains("log no more"),
        "{reply}"
    );
    assert!(
        asked
            .recv_timeout(std::time::Duration::from_millis(300))
            .is_err(),
        "/forget me is a local answer and must not reach the model"
    );

    let dir = log_dir("forget");
    // The day file is sealed, so this reads it back through the store rather
    // than grepping it, and then greps the bytes to prove they were sealed.
    let left = Store::open(&cfg.store, 0, test_key("forget"))
        .unwrap()
        .window(&Thread::SelfNote, seeded - 86_400_000, now_ms() + 1000)
        .unwrap();
    assert!(left.is_empty(), "{left:?} survived the scrub");
    let raw = std::fs::read(dir.join(format!("{}.chai", local_date(seeded, 0)))).unwrap();
    for gone in ["the parts arrived", "+420111222333"] {
        assert!(
            !raw.windows(gone.len()).any(|w| w == gone.as_bytes()),
            "{gone:?} is on disk in the clear"
        );
    }
    // and the exclusion is on disk, so a restart keeps honouring it
    let forgotten = std::fs::read_to_string(dir.join("forgotten")).unwrap();
    assert_eq!(forgotten.trim(), "+420111222333");

    let _ = std::fs::remove_dir_all(&dir);
}

/// The shipped default, and the thing a group should hear if it asks.
#[test]
fn personas_are_off_until_someone_turns_them_on() {
    let (reply, asked) = reply_to("persona", "/persona", "the model must not be asked");
    assert!(reply.contains("persona.enabled = false"), "{reply}");
    assert!(
        asked
            .recv_timeout(std::time::Duration::from_millis(300))
            .is_err(),
        "an off switch is not a generation"
    );
}

/// One personality for the whole run, read from a card: the assembled system
/// turn, the card's examples as real turns, and the lorebook arriving after the
/// conversation rather than in front of it.
#[test]
fn a_character_card_becomes_the_prompt() {
    let card = std::env::temp_dir().join(format!("chai-card-{}.json", std::process::id()));
    std::fs::write(
        &card,
        r#"{"spec":"chara_card_v2","data":{
            "name":"Testcat",
            "description":"A test cat who is {{char}}.",
            "personality":"Terse.",
            "scenario":"{{user}} asks, {{char}} answers.",
            "system_prompt":"{{original}} Stay in character.",
            "post_history_instructions":"Roleplay only. Answer as Testcat.",
            "mes_example":"<START>\nYOU: knock knock\nTestcat: Who is not there.",
            "character_book":{"entries":[
                {"keys":["tram"],"content":"The night tram is the 91.","insertion_order":100},
                {"keys":["never-mentioned"],"content":"UNRELATED-LORE","insertion_order":101}
            ]}}}"#,
    )
    .unwrap();

    let (llm_url, asked, _llm) = fake_llm("The 91, until morning.");
    let (socket, _requests, _signal) = fake_signal(
        "card",
        self_note("chai when is the last tram", 1700000002000),
    );
    let extra = format!("\n[character]\ncard = \"{}\"", card.display());
    let cfg = config_extra("card", &socket, &llm_url, &extra);
    assert_eq!(cfg.card.as_ref().unwrap().name, "Testcat");

    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();

    let req = asked
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("the model was never asked");
    let msgs = req["messages"].as_array().unwrap();
    let system = msgs[0]["content"].as_str().unwrap();
    assert!(system.contains("You are \"Robin\" on Signal."));
    assert!(!system.contains("Jerry") && !system.contains("Address book"));
    assert!(system.contains("be brief Stay in character."), "{system}");
    assert!(system.contains("A test cat who is Testcat."), "{system}");
    assert!(system.contains("Testcat's personality: Terse."), "{system}");
    assert!(
        system.contains("Scenario: the person you are talking to asks, Testcat answers."),
        "{system}"
    );
    assert!(
        !system.contains("{{"),
        "macros left unsubstituted: {system}"
    );
    // the card's example became a real pair of turns, before the live question
    assert_eq!(msgs[1]["content"], "knock knock");
    assert_eq!(msgs[2]["content"], "Who is not there.");
    // The lorebook and post-history ride inside the last user turn rather than
    // in a second system message: Qwen's chat template refuses one of those, and
    // the position is what the cache cares about either way.
    assert_eq!(
        msgs.iter().filter(|m| m["role"] == "system").count(),
        1,
        "one system message, or the template refuses the whole request"
    );
    assert_eq!(msgs.last().unwrap()["role"], "user");
    let last = msgs.last().unwrap()["content"].as_str().unwrap();
    assert!(last.contains("The night tram is the 91."), "{last}");
    assert!(
        !last.contains("UNRELATED-LORE"),
        "unkeyed lore must stay out"
    );
    assert!(last.contains("Answer as Testcat."), "{last}");
    // trigger_in_self is off by default, so the whole note is the question, and
    // it comes last so the model answers it rather than the notes
    assert!(last.ends_with("chai when is the last tram"), "{last}");

    std::fs::remove_file(&card).ok();
    let _ = std::fs::remove_dir_all(log_dir("card"));
}

/// A card sent over Signal replaces the whole voice. Who may do that is a pure
/// rule, tested in card.rs; this is the plumbing around it.
#[test]
fn a_card_sent_to_note_to_self_installs() {
    let dir = std::env::temp_dir().join(format!("chai-install-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dest = dir.join("character.card");
    // Written where signal-cli would have put it, under the id in the envelope.
    std::fs::write(
        dir.join("att1"),
        br#"{"spec":"chara_card_v2","data":{"name":"Newcat","description":"A replacement.",
            "mes_example":"<START>\nYOU: hi\nNewcat: Mrrp."}}"#,
    )
    .unwrap();

    let note = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "receive",
        "params": {"envelope": {
            "sourceNumber": "+420111222333",
            "timestamp": 1700000040000i64,
            "syncMessage": {"sentMessage": {
                "destinationNumber": "+420111222333",
                "timestamp": 1700000040000i64,
                "message": "/character",
                "attachments": [{"id": "att1", "contentType": "application/json", "size": 180u64}]
            }}
        }}
    })
    .to_string();

    let (llm_url, _asked, _llm) = fake_llm("the model is only asked to count tokens");
    let (socket, requests, _signal) = fake_signal("install", note);
    let extra = format!(
        "\n[character]\ncard = \"{}\"\n\n[vision]\nattachments_dir = \"{}\"",
        dest.display(),
        dir.display()
    );
    let cfg = config_extra("install", &socket, &llm_url, &extra);
    assert!(cfg.card.is_none(), "nothing is installed yet");

    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();

    let mut reply = String::new();
    while let Ok(req) = requests.recv_timeout(std::time::Duration::from_secs(5)) {
        if req["method"] == "send" {
            reply = req["params"]["message"].as_str().unwrap_or("").to_string();
            break;
        }
    }
    assert!(reply.starts_with("Installed Newcat,"), "{reply}");
    assert!(reply.contains("1 example(s)"), "{reply}");
    // it landed where the config said, and nowhere else
    let on_disk = std::fs::read_to_string(&dest).unwrap();
    assert!(on_disk.contains("Newcat"));
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&dest).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // signal-cli's copy is gone
    assert!(!dir.join("att1").exists(), "the downloaded file should go");
    // and the next start would load it
    let next = config_extra("install", &socket, &llm_url, &extra);
    assert_eq!(next.card.unwrap().name, "Newcat");

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(log_dir("install"));
}

/// Its own picture, described by the vision model rather than guessed at.
#[test]
fn it_can_look_at_its_own_profile_picture() {
    // The vision server speaks the same API as the chat one, so the chat fake
    // stands in for it.
    let (vision_url, looked, _vision) = fake_llm("A lilac cat, grinning, on a dark background.");
    let (llm_url, asked, _llm) = fake_llm("the chat model must not be asked");
    let (socket, requests, _signal) = fake_signal("avatar", self_note("/avatar", 1700000070000));
    let extra = format!("\n[vision]\nurl = \"{vision_url}\"\nmodel = \"fake-vlm\"");
    let cfg = config_extra("avatar", &socket, &llm_url, &extra);

    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();

    let seen = looked
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("the vision model was never shown anything");
    let content = seen["messages"][0]["content"].clone();
    let text = content[0]["text"].as_str().unwrap();
    assert!(text.contains("your own profile picture"), "{text}");
    let url = content[1]["image_url"]["url"].as_str().unwrap();
    assert!(
        url.starts_with("data:image/png;base64,iVBORw0KGgo"),
        "{url}"
    );

    let mut reply = String::new();
    while let Ok(req) = requests.recv_timeout(std::time::Duration::from_secs(5)) {
        if req["method"] == "send" {
            reply = req["params"]["message"].as_str().unwrap_or("").to_string();
            break;
        }
    }
    assert_eq!(reply, "A lilac cat, grinning, on a dark background.");
    assert!(
        asked
            .recv_timeout(std::time::Duration::from_millis(300))
            .is_err(),
        "looking at a picture is not a job for the chat model"
    );
    let _ = std::fs::remove_dir_all(log_dir("avatar"));
}

/// And post it, which is a file on the wire rather than a sentence.
#[test]
fn it_can_post_its_own_profile_picture() {
    let (llm_url, _asked, _llm) = fake_llm("never asked");
    let (socket, requests, _signal) =
        fake_signal("avatarpost", self_note("/avatar show", 1700000071000));
    // signal-cli reads attachments from its own directory, so the bot writes
    // there; in a test that is wherever the log already is.
    let extra = format!(
        "\n[vision]\nattachments_dir = \"{}\"",
        log_dir("avatarpost").display()
    );
    let cfg = config_extra("avatarpost", &socket, &llm_url, &extra);

    let rpc = Rpc::connect(std::path::Path::new(&cfg.signal.socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();

    let mut sent = None;
    while let Ok(req) = requests.recv_timeout(std::time::Duration::from_secs(5)) {
        if req["method"] == "send" {
            sent = Some(req["params"].clone());
            break;
        }
    }
    let sent = sent.expect("nothing was sent");
    let path = sent["attachments"][0].as_str().expect("no attachment");
    assert!(path.ends_with(".png"), "{path}");
    assert!(
        !std::path::Path::new(path).exists(),
        "the file should be gone once it has been sent"
    );
    assert_eq!(sent["message"], "", "the picture is the message");
    let _ = std::fs::remove_dir_all(log_dir("avatarpost"));
}

/// Every metric the source increments or sets is in the registry. An
/// undescribed one is a debug panic in the worker thread, which hangs a test
/// rather than failing it, and in a release build exports a series with no HELP
/// or TYPE. Two of them shipped that way before this test existed.
#[test]
fn every_metric_in_the_source_is_described() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let (mut missing, mut seen) = (Vec::new(), 0);
    for dir in ["src", "core/src"] {
        for entry in std::fs::read_dir(root.join(dir)).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for call in [".incr(\"", ".add(\"", ".set(\""] {
                for piece in text.split(call).skip(1) {
                    let name = piece.split('"').next().unwrap_or("");
                    if !name.starts_with("chai_") {
                        continue;
                    }
                    seen += 1;
                    if !chaishire::metrics::described(name) {
                        missing.push(format!("{}: {name}", path.display()));
                    }
                }
            }
        }
    }
    // A scan that matched nothing would pass, so it has to have seen the real ones.
    assert!(
        seen > 20,
        "only {seen} metric call sites found; the scan is broken"
    );
    assert!(missing.is_empty(), "undescribed metrics: {missing:?}");
}

#[test]
fn a_historical_swipe_keeps_its_target_when_a_copied_passage_is_revised() {
    let name = "review-quote";
    let now = chaishire::clock::now_ms();
    let note = |ts: i64, text: &str| {
        serde_json::json!({"method":"receive","params":{"envelope":{
            "sourceUuid":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","sourceName":"Sam","timestamp":ts,
            "dataMessage":{"message":text,"groupInfo":{"groupId":"room"}}
        }}})
        .to_string()
    };
    let (url, asked, _m) = fake_backend(
        |req| {
            let last = req["messages"].as_array().unwrap().last().unwrap()["content"]
                .as_str()
                .unwrap();
            if last.starts_with("Edit a draft reply") {
                r#"{"repeat_of":1,"revision":"Do weekends include Friday evening?"}"#
            } else if last.contains("weekends") {
                "[reply PickRef1] @Sam, Yes. I would take the early boat to avoid the evening rush."
            } else {
                "I would take the early boat to avoid the evening rush."
            }
        },
        false,
        false,
    );
    let (socket, requests, _s) = fake_signal_seq(
        name,
        vec![
            note(now - 60_000, "chai which boat?"),
            note(now, "chai fares are lower on weekends"),
        ],
    );
    let cfg = config_extra(name, &socket, &url, "allow_groups = [\"room\"]");
    let rpc = Rpc::connect(std::path::Path::new(&socket)).unwrap();
    let mut bot = Bot::new(&cfg, rpc);
    bot.run_once().unwrap();
    bot.run_once().unwrap();
    let prompts: Vec<_> = asked.try_iter().collect();
    assert_eq!(prompts.len(), 3);
    let review = prompts[2]["messages"].to_string();
    assert!(review.contains("passage of your reply 1") && review.contains("which boat?"));
    assert!(!review.contains("PickRef") && !review.contains("@Sam"));
    let last = requests
        .try_iter()
        .filter(|r| r["method"] == "send")
        .last()
        .unwrap();
    assert_eq!(
        last["params"]["message"],
        "@Sam, Do weekends include Friday evening?"
    );
    assert_eq!(last["params"]["quoteTimestamp"], now - 60_000);
    assert_eq!(last["params"]["quoteMessage"], "chai which boat?");
    let _ = std::fs::remove_dir_all(log_dir(name));
}

/// The model may answer by quoting an earlier message. If the daemon will not
/// take that quote, the answer still goes out, plainly, the same as a refused
/// quote of the live message.
#[test]
fn a_refused_historical_quote_still_delivers_the_answer() {
    let name = "refuse-quote-history";
    let now = chaishire::clock::now_ms();
    let group = serde_json::json!({"groupId":"room"});
    let note = |ts: i64, text: &str| {
        serde_json::json!({"method":"receive","params":{"envelope":{
            "sourceUuid":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","sourceName":"Sam","timestamp":ts,
            "dataMessage":{"message":text,"groupInfo":group}
        }}})
        .to_string()
    };
    let (url, _asked, _m) = fake_llm("[reply PickRef1] It is turquoise.");
    let (socket, requests, _s) = fake_signal_seq(
        name,
        vec![
            note(now - 60_000, "the canoe is turquoise"),
            note(now, "chai what colour is the canoe?"),
        ],
    );
    let cfg = config_extra(
        name,
        &socket,
        &url,
        "allow_groups = [\"room\"]\nmention_only = false",
    );
    let rpc = Rpc::connect(std::path::Path::new(&socket)).unwrap();
    let mut bot = Bot::new(&cfg, rpc);
    bot.run_once().unwrap();
    bot.run_once().unwrap();
    let sends: Vec<_> = requests
        .try_iter()
        .filter(|r| r["method"] == "send")
        .collect();
    let refused = sends
        .iter()
        .find(|r| !r["params"]["quoteTimestamp"].is_null())
        .expect("the quote was attempted first");
    assert_eq!(refused["params"]["quoteTimestamp"], now - 60_000);
    let plain = sends.last().unwrap();
    assert!(plain["params"]["quoteTimestamp"].is_null(), "{plain}");
    assert_eq!(plain["params"]["message"], "It is turquoise.");
    drop(bot);
    // The fake daemon uses a fixed send timestamp in 2023.
    let mut store = cfg.store;
    store.retention_days = 0;
    let log = chaishire::store::Store::open(&store, 0, test_key(name)).unwrap();
    let mut delivered = Vec::new();
    log.recall(&chaishire::signal::Thread::Group("room".into()), |v| {
        if v["own"] == true {
            delivered.push(v);
        }
    })
    .unwrap();
    assert_eq!(delivered.len(), 1);
    assert!(delivered[0]["parent"].is_null());
    assert_eq!(delivered[0]["sources"][0], now);
    std::fs::remove_dir_all(log_dir(name)).unwrap();
}

/// A photo nobody showed the bot keeps its type in the log but is not sent to
/// the vision server unless describe_unasked says so.
#[test]
fn an_unasked_group_photo_is_not_described_by_default() {
    let name = "unasked-photo";
    let now = chaishire::clock::now_ms();
    let (vision, viewed, _v) = fake_llm("A red kite.");
    let (chat, asked, _m) = fake_llm("answered");
    let post = serde_json::json!({"method":"receive","params":{"envelope":{
        "sourceUuid":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee","sourceName":"Sam","timestamp":now,
        "dataMessage":{"message":"","groupInfo":{"groupId":"room"},
            "attachments":[{"id":"photo","contentType":"image/jpeg"}]}
    }}})
    .to_string();
    let (socket, requests, _s) = fake_signal(name, post);
    let extra = format!(
        "allow_groups = [\"room\"]\nmention_only = false\n[vision]\nurl = \"{vision}\"\nmodel = \"fixture\"\nattachments_dir = \"{}\"",
        log_dir(name).display()
    );
    let cfg = config_extra(name, &socket, &chat, &extra);
    let path = log_dir(name).join("photo");
    std::fs::write(&path, [0xff, 0xd8, 0xff, 0xe0]).unwrap();
    let rpc = Rpc::connect(std::path::Path::new(&socket)).unwrap();
    Bot::new(&cfg, rpc).run_once().unwrap();
    assert!(
        viewed.try_recv().is_err(),
        "the vision server was not asked"
    );
    assert!(asked.try_recv().is_err(), "nor was the chat model");
    assert!(!requests.try_iter().any(|r| r["method"] == "send"));
    assert!(!path.exists(), "the attachment is still swept");
    std::fs::remove_dir_all(log_dir(name)).unwrap();
}
