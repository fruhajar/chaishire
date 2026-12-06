use chaishire::{bot, config, llm, rpc};

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mut path: Option<PathBuf> = None;
    let mut once = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-c" | "--config" => path = args.next().map(PathBuf::from),
            "--once" => once = true,
            "-h" | "--help" => {
                println!("chaishire [--config PATH] [--once]");
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("[chai] unknown argument: {other}");
                return ExitCode::from(2);
            }
        }
    }
    let path = path.unwrap_or_else(default_config_path);

    match run(&path, once) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("[chai] {e}");
            ExitCode::FAILURE
        }
    }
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
        Err(e) => eprintln!("[chai] backend {} not answering yet ({e})", cfg.llm.url),
    }
    let rpc = rpc::Rpc::connect(std::path::Path::new(&cfg.signal.socket))
        .map_err(|e| format!("{}: {e}", cfg.signal.socket))?;
    println!("[chai] listening as {}", cfg.signal.account);
    let mut bot = bot::Bot::new(&cfg, rpc);
    if once { bot.run_once() } else { bot.run() }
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
