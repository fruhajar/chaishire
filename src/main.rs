use chaishire::{bot, config, crypt, llm, metrics, persona, rpc, signal};

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mut path: Option<PathBuf> = None;
    let mut once = false;
    let mut check = false;
    let mut keygen = false;
    let mut apply = false;
    let mut set_name: Option<String> = None;
    let mut set_about: Option<String> = None;
    let mut personas = false;
    let mut build_personas = false;
    let mut export: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-c" | "--config" => path = args.next().map(PathBuf::from),
            "--once" => once = true,
            "--check" => check = true,
            "--keygen" => keygen = true,
            "--apply-character" => apply = true,
            "--set-name" => set_name = args.next(),
            "--set-about" => set_about = args.next(),
            "--personas" => personas = true,
            "--build-personas" => build_personas = true,
            "--export-cards" => export = args.next().map(PathBuf::from),
            // Everything after `config` belongs to it, so --config must come first.
            "config" => {
                let rest: Vec<String> = args.by_ref().collect();
                let path = path.clone().unwrap_or_else(default_config_path);
                return match chaishire::configcli::run(&path, &rest) {
                    Ok(out) => {
                        print!("{out}");
                        ExitCode::SUCCESS
                    }
                    Err(e) => {
                        eprintln!("[chai] {e}");
                        ExitCode::FAILURE
                    }
                };
            }
            "-h" | "--help" => {
                println!(
                    "chaishire [--config PATH] [--once] [--check] [--keygen] \
                     [--apply-character] [--set-name NAME] [--set-about TEXT] \
                     [--personas] [--build-personas] [--export-cards DIR]\n\
                     chaishire [--config PATH] config path|show|get|set|unset|check ...\n\
                     \n\
                     chaishire config help    for the configuration commands"
                );
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("[chai] unknown argument: {other}");
                return ExitCode::from(2);
            }
        }
    }
    let path = path.unwrap_or_else(default_config_path);

    if keygen {
        return match make_key(&path) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("[chai] {e}");
                ExitCode::FAILURE
            }
        };
    }

    if let Some(about) = set_about {
        return match describe_self(&path, &about) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("[chai] {e}");
                ExitCode::FAILURE
            }
        };
    }

    if build_personas {
        return match build_all_personas(&path) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("[chai] {e}");
                ExitCode::FAILURE
            }
        };
    }

    if personas {
        return match list_personas(&path) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("[chai] {e}");
                ExitCode::FAILURE
            }
        };
    }

    if let Some(dir) = export {
        return match export_cards(&path, &dir) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("[chai] {e}");
                ExitCode::FAILURE
            }
        };
    }

    if let Some(name) = set_name {
        return match rename(&path, &name) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("[chai] {e}");
                ExitCode::FAILURE
            }
        };
    }

    if apply {
        return match apply_character(&path) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("[chai] {e}");
                ExitCode::FAILURE
            }
        };
    }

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
        "  character    {}",
        match (&cfg.card, cfg.character.card.trim()) {
            (Some(c), path) => format!("{} (from {path})", c.summary()),
            // The path can be named before a card is there, so that one can be
            // sent to it. Until then the prompt in [llm] is the voice.
            (None, "") => "off, using the prompt in [llm]".to_string(),
            (None, path) => format!("none at {path} yet, using the prompt in [llm]"),
        }
    );
    println!(
        "  database     {}",
        match crypt::load(&cfg.crypt) {
            Ok(Some(_)) => format!("sealed, key from {}", key_source(&cfg.crypt)),
            // A systemd credential exists only inside the unit's own
            // environment, so this check, run from a shell, cannot see one. The
            // service can be perfectly happy while this line says it is not.
            Ok(None) if cfg.crypt.required => format!(
                "no key visible here. If {} is a LoadCredentialEncrypted unit, that is \
                 expected: the credential is only in the service's environment, and \
                 `systemctl --user show -p LoadCredentialEncrypted chaishire` is what \
                 confirms it. Otherwise the start is refused and chaishire --keygen writes {}",
                cfg.crypt.credential, cfg.crypt.key_file
            ),
            Ok(None) => "NOT ENCRYPTED (crypt.required = false)".to_string(),
            Err(e) => format!("key unusable: {e}"),
        }
    );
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
    println!(
        "  corpus       {}",
        if cfg.persona.enabled {
            format!(
                "{} ({} day retention)",
                cfg.persona.corpus_dir, cfg.persona.corpus_retention_days
            )
        } else {
            "off".to_string()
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

/// The database key, once, before anything can write a message down. A bot that
/// starts without one and logs in the clear is the failure this prevents, which
/// is why it is a refusal and not a warning.
fn make_key(path: &std::path::Path) -> Result<(), String> {
    let cfg = config::Config::load(path)?;
    let key_path = std::path::Path::new(&cfg.crypt.key_file);
    if crypt::write_key_file(key_path)? {
        println!("[chai] wrote a new database key to {}", key_path.display());
        println!(
            "[chai] back it up somewhere else: without it the log, the analysis database \
             and every persona are unreadable, including by you"
        );
    } else {
        println!(
            "[chai] {} already exists, leaving it alone",
            key_path.display()
        );
    }
    Ok(())
}

/// Build or revise a persona for everybody the analysis database has enough of.
///
/// In a chat the only trigger is the person themselves asking, which is the
/// right rule there and useless for getting started: nothing exists until
/// somebody thinks to ask. This is the operator's own run, on the machine, with
/// the key, over data already held. It still never shows one person's persona to
/// another, which is the part that matters.
///
/// Each build is several model calls over months of somebody's messages, so this
/// is minutes per person and the bot answers nothing while it runs.
fn build_all_personas(path: &std::path::Path) -> Result<(), String> {
    let cfg = config::Config::load(path)?;
    if !cfg.persona.enabled {
        return Err("personas are off (persona.enabled = false)".into());
    }
    let key = std::sync::Arc::new(
        crypt::load(&cfg.crypt)?.ok_or("no database key here; see docs/encryption.md")?,
    );
    let vault = persona::Vault::open(
        std::path::Path::new(&cfg.persona.dir),
        std::sync::Arc::clone(&key),
    )?;
    let corpus = chaishire::corpus::Corpus::open(
        std::path::Path::new(&cfg.persona.corpus_dir),
        key,
        cfg.persona.corpus_retention_days,
    )?;
    let offset = chaishire::clock::local_offset_secs();
    let llm = llm::Llm::new(&cfg.llm);
    let budget = persona::budget(&cfg.persona);
    let now = chaishire::clock::now_ms();
    let from = now - cfg.persona.window_days.max(1) * 86_400_000;

    // One job per person per room, or one per person when identities are
    // tracked across rooms. Without the dedup the same person would be built
    // once for every room they talk in, from the same merged material.
    let mut jobs: Vec<(String, String)> = Vec::new(); // (room key, subject)
    for tag in corpus.tags(None)? {
        let room = if cfg.persona.across_groups {
            persona::EVERY_ROOM.to_string()
        } else {
            tag.group.clone()
        };
        if !jobs.iter().any(|(r, s)| *r == room && *s == tag.subject) {
            jobs.push((room, tag.subject));
        }
    }
    if jobs.is_empty() {
        println!("[chai] nothing collected yet, so there is nobody to compact");
        return Ok(());
    }
    println!("[chai] {} person(s) in the analysis database", jobs.len());

    let mut built = 0;
    let mut revised = 0;
    for (room, subject) in jobs {
        let display = corpus
            .tags_of(&subject)?
            .iter()
            .find_map(|t| corpus.display(t).ok().flatten())
            .unwrap_or_else(|| subject.chars().take(8).collect());
        let previous = vault.load(&room, &subject)?;

        let lines = if cfg.persona.across_groups {
            corpus.lines_for_subject(&subject, from, now, offset)?
        } else {
            corpus.lines(
                &chaishire::corpus::Tag {
                    group: room.clone(),
                    subject: subject.clone(),
                },
                from,
                now,
                offset,
            )?
        };

        match previous {
            Some(previous) => {
                let since = previous.updated_ms.max(previous.built_ms);
                let newer: Vec<String> = if cfg.persona.across_groups {
                    corpus.lines_for_subject(&subject, since, now, offset)?
                } else {
                    corpus.lines(
                        &chaishire::corpus::Tag {
                            group: room.clone(),
                            subject: subject.clone(),
                        },
                        since,
                        now,
                        offset,
                    )?
                };
                if newer.is_empty() {
                    println!("  {display}: nothing new, left alone");
                    continue;
                }
                print!("  {display}: revising from {} new line(s)... ", newer.len());
                use std::io::Write as _;
                let _ = std::io::stdout().flush();
                match persona::update(&llm, &llm, &previous, &newer, None, &budget) {
                    Ok(p) => {
                        vault.save(&p)?;
                        println!("revision {}, {} tokens", p.revisions, p.tokens[2]);
                        revised += 1;
                    }
                    Err(e) => println!("failed: {e}"),
                }
            }
            None => {
                if lines.len() < cfg.persona.min_messages {
                    println!(
                        "  {display}: {} line(s), below the {} minimum",
                        lines.len(),
                        cfg.persona.min_messages
                    );
                    continue;
                }
                print!("  {display}: building from {} line(s)... ", lines.len());
                use std::io::Write as _;
                let _ = std::io::stdout().flush();
                let subj = persona::Subject {
                    id: &subject,
                    display: &display,
                };
                match persona::build(&llm, &llm, &subj, &room, &lines, &budget) {
                    Ok(p) => {
                        vault.save(&p)?;
                        println!("{} tokens", p.tokens[2]);
                        built += 1;
                    }
                    Err(e) => println!("failed: {e}"),
                }
            }
        }
    }
    println!(
        "[chai] {built} built, {revised} revised. --personas lists them, --export-cards writes the cards out"
    );
    Ok(())
}

/// Every persona the bot holds, for the person who runs it. Nobody can see
/// anybody else's over Signal, by design, so this is the only way to read them
/// and it needs the machine and the key rather than a message.
fn list_personas(path: &std::path::Path) -> Result<(), String> {
    let cfg = config::Config::load(path)?;
    if !cfg.persona.enabled {
        println!("[chai] personas are off (persona.enabled = false), so there are none");
        return Ok(());
    }
    let key = std::sync::Arc::new(crypt::load(&cfg.crypt)?.ok_or(
        "no database key here. With the key in a systemd credential this command needs it          too: see docs/encryption.md",
    )?);
    let vault = persona::Vault::open(
        std::path::Path::new(&cfg.persona.dir),
        std::sync::Arc::clone(&key),
    )?;
    let mut all = vault.all()?;
    // Stalest first, which is also the order the idle pass will revise them in.
    all.sort_by_key(|p| p.updated_ms.max(p.built_ms));
    let offset = chaishire::clock::local_offset_secs();
    let corpus = chaishire::corpus::Corpus::open(
        std::path::Path::new(&cfg.persona.corpus_dir),
        std::sync::Arc::clone(&key),
        cfg.persona.corpus_retention_days,
    );
    for p in &all {
        // The room as a digest rather than its id: enough to tell two apart,
        // and not an identifier to paste anywhere. A persona built across rooms
        // is filed under one key and says how many it draws on instead.
        if p.group == chaishire::persona::EVERY_ROOM {
            let rooms = corpus
                .as_ref()
                .ok()
                .and_then(|c| c.tags_of(&p.subject).ok())
                .map_or_else(|| "?".to_string(), |t| t.len().to_string());
            println!("\n{} across {rooms} room(s)", p.display);
        } else {
            println!(
                "\n{} in room {}",
                p.display,
                &chaishire::crypt::digest(&p.group)[..8]
            );
        }
        println!(
            "  {} messages, revision {}, {}/{}/{} tokens",
            p.messages, p.revisions, p.tokens[0], p.tokens[1], p.tokens[2]
        );
        println!(
            "  built {}, last revised {}",
            chaishire::clock::local_date(p.built_ms, offset),
            chaishire::clock::local_date(p.updated_ms.max(p.built_ms), offset)
        );
        for c in &p.corrections {
            println!("  corrected by them: {c}");
        }
        println!("  {}", p.small);
    }
    println!("\n{} persona(s) in {}", all.len(), cfg.persona.dir);
    match corpus {
        Ok(c) => println!(
            "{} tag(s) collected in {} ({} day retention, {}); --export-cards writes the \
             cards out",
            c.tags(None).map(|t| t.len()).unwrap_or(0),
            cfg.persona.corpus_dir,
            cfg.persona.corpus_retention_days,
            if cfg.persona.across_groups {
                "one identity across rooms"
            } else {
                "one per person per room"
            }
        ),
        Err(e) => eprintln!("[chai] corpus: {e}"),
    }
    Ok(())
}

/// Cards out of the vault and into a directory, in the clear, because that is
/// what an export is. Deliberately a command somebody has to run rather than a
/// file left lying around next to the sealed ones.
fn export_cards(path: &std::path::Path, dir: &std::path::Path) -> Result<(), String> {
    let cfg = config::Config::load(path)?;
    let key = crypt::load(&cfg.crypt)?.ok_or("no database key, so there is nothing to read")?;
    let vault = persona::Vault::open(
        std::path::Path::new(&cfg.persona.dir),
        std::sync::Arc::new(key),
    )?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut done = 0;
    for p in vault.all()? {
        let Some(card) = vault.card_json(&p.group, &p.subject)? else {
            continue;
        };
        // Named after the person, since that is the only thing on a card, and
        // sanitised because a display name comes from a message.
        let name: String = p
            .display
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '-' })
            .collect();
        let out = dir.join(format!("{}-{}.json", name.trim_matches('-'), p.revisions));
        std::fs::write(&out, format!("{card:#}\n"))
            .map_err(|e| format!("{}: {e}", out.display()))?;
        println!("[chai] {}", out.display());
        done += 1;
    }
    println!(
        "[chai] exported {done} card(s) in the clear into {}",
        dir.display()
    );
    Ok(())
}

/// The account's "about" line, the one under the name in a Signal profile.
/// Through the daemon for the same reason as the name, and a separate command
/// because it is what everyone the account has messaged sees.
fn describe_self(path: &std::path::Path, about: &str) -> Result<(), String> {
    let cfg = config::Config::load(path)?;
    let mut rpc = connect_waiting(&cfg.signal.socket)?;
    signal::Api {
        rpc: &mut rpc,
        account: cfg.signal.account.clone(),
    }
    .set_about(about, None)?;
    println!("[chai] profile about set to {about:?}");
    Ok(())
}

/// The account's Signal profile name. Through the daemon rather than through
/// signal-cli directly, because the running daemon holds the account lock and a
/// second process touching the same account is the one mistake that needs a
/// relink to undo.
fn rename(path: &std::path::Path, name: &str) -> Result<(), String> {
    let cfg = config::Config::load(path)?;
    let mut rpc = connect_waiting(&cfg.signal.socket)?;
    signal::Api {
        rpc: &mut rpc,
        account: cfg.signal.account.clone(),
    }
    .set_name(name)?;
    println!("[chai] profile name set to {name}");
    println!("[chai] everyone this account has messaged sees it; nothing else changed");
    Ok(())
}

/// The Signal profile picture, from the card's art. The profile name is left
/// alone on purpose: the account has a name somebody chose, and a card is about
/// a voice rather than about who owns the number.
///
/// One personality for the whole run means this runs once rather than per
/// message, and it is a command rather than a startup side effect: changing the
/// account's public picture is not something a service restart should do behind
/// anybody's back.
fn apply_character(path: &std::path::Path) -> Result<(), String> {
    let cfg = config::Config::load(path)?;
    let card = cfg
        .card
        .as_ref()
        .ok_or("no character card configured: set character.card")?;
    let file = cfg.character.card.trim();
    let bytes = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
    // signal-cli reads the picture from a path. A PNG card is its own picture;
    // a CHARX keeps it inside the archive, so it is written out beside the card,
    // where signal-cli can read it and nothing else needs to.
    let picture = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        file.to_string()
    } else if chaishire::charx::is_zip(&bytes) {
        let Some(icon) = chaishire::charx::icon(&bytes)? else {
            println!("[chai] {file} is a CHARX with no icon asset, so there is nothing to set");
            return Ok(());
        };
        let out = format!("{file}.icon");
        bot::write_private(std::path::Path::new(&out), &icon)?;
        out
    } else {
        println!("[chai] {file} is a JSON card, so it carries no art and there is nothing to set");
        return Ok(());
    };

    let mut rpc = connect_waiting(&cfg.signal.socket)?;
    signal::Api {
        rpc: &mut rpc,
        account: cfg.signal.account.clone(),
    }
    .set_avatar(&picture)?;
    println!("[chai] profile picture set from {picture} ({})", card.name);
    println!("[chai] everyone this account has messaged sees it; the name is untouched");
    Ok(())
}

/// Which of the three the key came from, so a surprise is visible in --check
/// rather than at the first message.
fn key_source(cfg: &config::Crypt) -> String {
    if std::env::var("CREDENTIALS_DIRECTORY")
        .is_ok_and(|d| std::path::Path::new(&d).join(&cfg.credential).exists())
    {
        return format!("the systemd credential {}", cfg.credential);
    }
    if std::env::var(&cfg.env).is_ok_and(|v| !v.trim().is_empty()) {
        return format!("${}", cfg.env);
    }
    cfg.key_file.clone()
}

fn run(path: &std::path::Path, once: bool) -> Result<(), String> {
    let cfg = config::Config::load(path)?;
    if cfg.crypt.required && crypt::load(&cfg.crypt)?.is_none() {
        return Err(format!(
            "no database key: the log and the analysis database would be written in the \
             clear. Run `chaishire --keygen --config {}`, or set crypt.required = false to \
             say that is what you want",
            path.display()
        ));
    }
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
