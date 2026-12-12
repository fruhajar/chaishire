use chaishire::{bot, config, llm, metrics, rpc};

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mut path: Option<PathBuf> = None;
    let mut once = false;
    let mut check = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-c" | "--config" => path = args.next().map(PathBuf::from),
            "--once" => once = true,
            "--check" => check = true,
            "-h" | "--help" => {
                println!("chaishire [--config PATH] [--once] [--check]");
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("[chai] unknown argument: {other}");
                return ExitCode::from(2);
            }
        }
    }
    let path = path.unwrap_or_else(default_config_path);

    if check {
        return match describe(&path) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("[chai] {e}");
                ExitCode::FAILURE
            }
        };
    }

    match run(&path, once) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("[chai] {e}");
            ExitCode::FAILURE
        }
    }
}

/// Parse the config and say what it means, without touching Signal or the
/// model. Four config edits in one evening became crash loops before this
/// existed, each one needing the journal to explain itself.
fn describe(path: &std::path::Path) -> Result<(), String> {
    let cfg = config::Config::load(path)?;
    println!("config {} parses", path.display());
    println!("  account      {}", cfg.signal.account);
    println!("  socket       {}", cfg.signal.socket);
    let addressed = if cfg.signal.mention_only {
        "on @mention".to_string()
    } else {
        format!("on \"{}\"", cfg.signal.trigger)
    };
    println!(
        "  answers      {}{}{}",
        addressed,
        if cfg.signal.allow_groups.is_empty() {
            ", no groups".to_string()
        } else {
            format!(", groups {:?}", cfg.signal.allow_groups)
        },
        if cfg.signal.allow_dm.is_empty() {
            ", no DMs".to_string()
        } else {
            format!(", {} DM sender(s)", cfg.signal.allow_dm.len())
        }
    );
    println!("  model        {} at {}", cfg.llm.model, cfg.llm.url);
    println!(
        "  prompts      system {} chars, task {} chars, {} example(s)",
        cfg.llm.system.len(),
        cfg.llm.task_system.len(),
        cfg.llm.examples.len()
    );
    println!(
        "  log          {:?} in {} ({} day retention)",
        cfg.store.scope, cfg.store.dir, cfg.store.retention_days
    );
    let off_or = |u: &str| {
        if u.is_empty() {
            "off".to_string()
        } else {
            u.to_string()
        }
    };
    println!(
        "  personas     {}",
        if !cfg.persona.enabled {
            "off".to_string()
        } else {
            format!(
                "{} ({}/{}/{} tokens, {} in replies)",
                cfg.persona.dir,
                cfg.persona.large_tokens,
                cfg.persona.medium_tokens,
                cfg.persona.small_tokens,
                if cfg.persona.in_replies {
                    "used"
                } else {
                    "not used"
                }
            )
        }
    );
    println!("  metrics      {}", off_or(cfg.metrics.listen.trim()));
    println!("  search       {}", off_or(&cfg.search.url));
    println!(
        "  vision       {}{}",
        off_or(&cfg.vision.url),
        if cfg.vision.url.is_empty() {
            String::new()
        } else if cfg.vision.model.is_empty() {
            ", model unset (asks /v1/models, which a router answers with its whole catalogue)"
                .to_string()
        } else {
            format!(", model {}", cfg.vision.model)
        }
    );
    Ok(())
}

fn run(path: &std::path::Path, once: bool) -> Result<(), String> {
    let cfg = config::Config::load(path)?;
    // signal-cli daemons on SIGNAL_ACCOUNT while this binary answers for
    // signal.account. Different values means the socket carries one account's
    // messages and the bot compares them against another: no mention of itself
    // ever matches, and Note to Self silently stops being Note to Self.
    if let Ok(env_account) = std::env::var("SIGNAL_ACCOUNT")
        && !env_account.is_empty()
        && env_account != cfg.signal.account
    {
        return Err(format!(
            "account mismatch: SIGNAL_ACCOUNT={env_account} but signal.account={} in {}. \
             Fix one of them, or run deploy/setup.sh account {env_account}",
            cfg.signal.account,
            path.display()
        ));
    }
    match llm::Llm::new(&cfg.llm).probe() {
        Ok(id) => println!("[chai] backend {} serving {id}", cfg.llm.url),
        // Not fatal: a 503 means llama.cpp is still loading, and the first
        // message will be along later than the socket anyway.
        Err(e) => eprintln!("[chai] backend {} not answering yet ({e})", cfg.llm.url),
    }
    let rpc = connect_waiting(&cfg.signal.socket)?;
    println!("[chai] listening as {}", cfg.signal.account);
    let mut bot = bot::Bot::new(&cfg, rpc);
    // After the bot exists, so the counters the exporter serves are the ones it
    // will write to, and before the loop starts, so a bad listen address fails
    // here rather than silently serving nothing.
    if !cfg.metrics.listen.trim().is_empty() {
        match metrics::serve(bot.metrics(), cfg.metrics.listen.trim()) {
            Ok(addr) => println!("[chai] metrics on http://{addr}/metrics"),
            Err(e) => eprintln!("[chai] {e}"),
        }
    }
    if once { bot.run_once() } else { bot.run() }
}

/// signal-cli is java and takes tens of seconds to create its socket, longer
/// when the machine is loading models at the same time. Exiting and letting
/// systemd retry worked, but filled the journal with the same error for minutes
/// and left the bot down for all of it.
fn connect_waiting(socket: &str) -> Result<rpc::Rpc, String> {
    let path = std::path::Path::new(socket);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    let mut said = false;
    loop {
        match rpc::Rpc::connect(path) {
            Ok(rpc) => return Ok(rpc),
            Err(e) if std::time::Instant::now() < deadline => {
                if !said {
                    println!("[chai] waiting for {socket} ({e})");
                    said = true;
                }
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
            Err(e) => return Err(format!("{socket}: {e} (waited 2 minutes)")),
        }
    }
}

fn default_config_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_CONFIG_HOME") {
        return PathBuf::from(dir).join("chaishire/chaishire.toml");
    }
    if let Ok(home) = std::env::var("HOME") {
        let p = PathBuf::from(&home).join(".config/chaishire/chaishire.toml");
        if p.exists() {
            return p;
        }
    }
    PathBuf::from("chaishire.toml")
}
