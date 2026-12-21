//! `chaishire config ...`: read and change the config file from the command
//! line. Comments and layout survive, and no change is written unless the bot's
//! own config reader accepts the result, so a misspelt key or a wrong type is
//! refused here rather than discovered as a crash loop after the next restart.

use crate::config::Config;
use std::fs;
use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, Item, Table, TableLike, Value};

pub const USAGE: &str = "\
chaishire [--config PATH] config COMMAND

  path              the file being read
  show              the whole file
  get KEY           one value or section: llm.temperature, persona
  set KEY VALUE     change one value. VALUE is TOML (0.7, true, [\"a\", \"b\"],
                    \"quoted\"); anything that does not parse is taken as a string
  unset KEY         remove a key so its built-in default applies
  check             load the file exactly as the bot does at startup

A change is written only if the bot would start with it. The previous file is
kept beside it as .bak. A running bot reads its config at startup, so restart
it to apply: systemctl --user restart chaishire
";

pub fn run(path: &Path, args: &[String]) -> Result<String, String> {
    let arg = |i: usize, what: &str| {
        args.get(i)
            .map(String::as_str)
            .ok_or_else(|| format!("config {}: missing {what}\n\n{USAGE}", args[0]))
    };
    match args.first().map(String::as_str) {
        None | Some("help" | "-h" | "--help") => Ok(USAGE.to_string()),
        Some("path") => Ok(format!("{}\n", path.display())),
        Some("show") => read(path),
        Some("check") => Config::load(path).map(|_| format!("{} parses\n", path.display())),
        Some("get") => {
            let key = arg(1, "KEY")?;
            let doc = open(path)?;
            Ok(match get(&doc, key)? {
                Some(text) => text,
                None => format!(
                    "{key} is not in {}: the built-in default applies, if the key exists\n",
                    path.display()
                ),
            })
        }
        Some("set") => {
            let (key, raw) = (arg(1, "KEY")?, arg(2, "VALUE")?);
            let mut doc = open(path)?;
            set(&mut doc, key, raw)?;
            let bak = write_checked(path, &doc)?;
            let shown = get(&doc, key)?.unwrap_or_default();
            Ok(format!("{key} = {}{}", shown.trim(), after_write(&bak)))
        }
        Some("unset") => {
            let key = arg(1, "KEY")?;
            let mut doc = open(path)?;
            if !unset(&mut doc, key)? {
                return Ok(format!("{key} was not set; nothing changed\n"));
            }
            let bak = write_checked(path, &doc)?;
            Ok(format!("{key} removed{}", after_write(&bak)))
        }
        Some(other) => Err(format!("unknown config command: {other}\n\n{USAGE}")),
    }
}

fn after_write(bak: &Option<PathBuf>) -> String {
    let kept = match bak {
        Some(b) => format!("previous file kept as {}\n", b.display()),
        None => String::new(),
    };
    format!("\n{kept}restart to apply: systemctl --user restart chaishire\n")
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn open(path: &Path) -> Result<DocumentMut, String> {
    read(path)?
        .parse::<DocumentMut>()
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn split(key: &str) -> Result<(Vec<&str>, &str), String> {
    let parts: Vec<&str> = key.split('.').collect();
    if parts.iter().any(|p| p.trim().is_empty()) {
        return Err(format!("not a key: {key:?} (write it as section.name)"));
    }
    let (last, parents) = parts.split_last().expect("split yields at least one part");
    Ok((parents.to_vec(), last))
}

/// A value as it appears in the file, or a section as the TOML that holds it.
pub fn get(doc: &DocumentMut, key: &str) -> Result<Option<String>, String> {
    let (parents, last) = split(key)?;
    let mut item = doc.as_item();
    for seg in parents.iter().chain([&last]) {
        match item.get(*seg) {
            Some(next) => item = next,
            None => return Ok(None),
        }
    }
    if let Item::Value(v) = item {
        let mut bare = v.clone();
        bare.decor_mut().clear();
        return Ok(Some(format!("{bare}\n")));
    }
    // Rebuilt under its full path, so [[llm.examples]] prints with its own
    // header instead of as anonymous key = value lines.
    let mut out = DocumentMut::new();
    let mut t: &mut Table = out.as_table_mut();
    for seg in &parents {
        let mut inner = Table::new();
        inner.set_implicit(true);
        t.insert(seg, Item::Table(inner));
        t = t
            .get_mut(seg)
            .and_then(Item::as_table_mut)
            .expect("inserted a table just above");
    }
    t.insert(last, item.clone());
    Ok(Some(out.to_string()))
}

/// TOML when it parses as TOML, otherwise the text itself as a string, so
/// `set llm.model qwen` works without quoting and `set x true` is a bool.
pub fn parse_value(raw: &str) -> Value {
    match raw.trim().parse::<Value>() {
        Ok(mut v) => {
            v.decor_mut().clear();
            v
        }
        Err(_) => Value::from(raw),
    }
}

pub fn set(doc: &mut DocumentMut, key: &str, raw: &str) -> Result<(), String> {
    let (parents, last) = split(key)?;
    let mut t: &mut dyn TableLike = doc.as_table_mut();
    for seg in parents {
        if t.get(seg).is_none() {
            t.insert(seg, toml_edit::table());
        }
        t = t
            .get_mut(seg)
            .and_then(Item::as_table_like_mut)
            .ok_or_else(|| format!("{seg} in {key} is a value, not a section"))?;
    }
    let mut value = parse_value(raw);
    match t.get_mut(last) {
        Some(Item::Value(old)) => {
            // Keep the spacing and any trailing comment on the line.
            *value.decor_mut() = old.decor().clone();
            *old = value;
        }
        Some(Item::None) | None => {
            t.insert(last, Item::Value(value));
        }
        Some(_) => {
            return Err(format!(
                "{key} is a section; set one key inside it, or edit the file for \
                 [[arrays of tables]] such as llm.examples"
            ));
        }
    }
    Ok(())
}

/// True when something was removed.
pub fn unset(doc: &mut DocumentMut, key: &str) -> Result<bool, String> {
    let (parents, last) = split(key)?;
    let mut t: &mut dyn TableLike = doc.as_table_mut();
    for seg in parents {
        match t.get_mut(seg).and_then(Item::as_table_like_mut) {
            Some(next) => t = next,
            None => return Ok(false),
        }
    }
    Ok(t.remove(last).is_some())
}

/// Writes beside the file, loads that through the same reader the bot uses at
/// startup, and only then replaces the original. Returns where the old copy went.
fn write_checked(path: &Path, doc: &DocumentMut) -> Result<Option<PathBuf>, String> {
    let tmp = path.with_extension("toml.new");
    fs::write(&tmp, doc.to_string()).map_err(|e| format!("{}: {e}", tmp.display()))?;
    // The file names a Signal account and key paths: whatever mode it had, the
    // replacement keeps.
    if let Ok(meta) = fs::metadata(path) {
        let _ = fs::set_permissions(&tmp, meta.permissions());
    }
    if let Err(e) = Config::load(&tmp) {
        let _ = fs::remove_file(&tmp);
        let e = e.replace(&tmp.display().to_string(), &path.display().to_string());
        return Err(format!("not written, the bot would refuse it:\n{e}"));
    }
    let bak = if path.exists() {
        let bak = path.with_extension("toml.bak");
        fs::copy(path, &bak).map_err(|e| format!("{}: {e}", bak.display()))?;
        Some(bak)
    } else {
        None
    };
    fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(bak)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
# top comment
[llm]
temperature = 0.7   # warm enough
model = \"local\"

[[llm.examples]]
user = \"hi\"
reply = \"mrrp\"
";

    #[test]
    fn set_keeps_comments_and_trailing_notes() {
        let mut doc: DocumentMut = SAMPLE.parse().unwrap();
        set(&mut doc, "llm.temperature", "0.5").unwrap();
        let out = doc.to_string();
        assert!(out.contains("# top comment"));
        assert!(out.contains("temperature = 0.5   # warm enough"), "{out}");
    }

    #[test]
    fn values_are_toml_when_they_parse_and_strings_otherwise() {
        assert_eq!(parse_value("0.5").as_float(), Some(0.5));
        assert_eq!(parse_value("true").as_bool(), Some(true));
        assert_eq!(parse_value("qwen3:Q4_K_M").as_str(), Some("qwen3:Q4_K_M"));
        assert_eq!(parse_value("\"true\"").as_str(), Some("true"));
        assert_eq!(
            parse_value("[\"a\", \"b\"]").as_array().map(|a| a.len()),
            Some(2)
        );
    }

    #[test]
    fn get_reads_values_and_sections_and_says_when_absent() {
        let doc: DocumentMut = SAMPLE.parse().unwrap();
        assert_eq!(get(&doc, "llm.temperature").unwrap().unwrap(), "0.7\n");
        let examples = get(&doc, "llm.examples").unwrap().unwrap();
        assert!(
            examples.contains("[[llm.examples]]") && examples.contains("mrrp"),
            "{examples}"
        );
        assert_eq!(get(&doc, "llm.nothing").unwrap(), None);
        assert!(get(&doc, "llm..x").is_err());
    }

    #[test]
    fn sections_are_created_and_arrays_of_tables_refused() {
        let mut doc: DocumentMut = SAMPLE.parse().unwrap();
        set(&mut doc, "metrics.listen", "127.0.0.1:9099").unwrap();
        assert!(
            doc.to_string()
                .contains("[metrics]\nlisten = \"127.0.0.1:9099\"")
        );
        assert!(set(&mut doc, "llm.examples", "1").is_err());
        assert!(set(&mut doc, "llm.model.x", "1").is_err());
        assert!(unset(&mut doc, "metrics.listen").unwrap());
        assert!(!unset(&mut doc, "metrics.listen").unwrap());
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("chai-config-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("chaishire.toml");
        let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("chaishire.example.toml");
        fs::copy(example, &path).unwrap();
        path
    }

    #[test]
    fn misplaced_examples_are_rejected_even_at_the_top_level() {
        let path = scratch("examples");
        let valid = fs::read_to_string(&path).unwrap();
        for invalid in [
            format!("examples = []\n{valid}"),
            valid.replacen("[signal]", "[signal]\nexamples = []", 1),
            valid.replacen("[[llm.examples]]", "[[llm.examples]]\nmax_tokens = 20", 1),
        ] {
            fs::write(&path, invalid).unwrap();
            assert!(
                crate::config::Config::load(&path)
                    .unwrap_err()
                    .contains("unknown field")
            );
        }
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_change_the_bot_would_refuse_is_never_written() {
        let path = scratch("refuse");
        let before = fs::read_to_string(&path).unwrap();
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();

        // Misspelt key: deny_unknown_fields in the real reader catches it.
        let e = run(&path, &args(&["set", "llm.temprature", "0.5"])).unwrap_err();
        assert!(e.contains("not written"), "{e}");
        // Wrong type.
        assert!(run(&path, &args(&["set", "llm.temperature", "warm"])).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
        assert!(!path.with_extension("toml.new").exists());

        let ok = run(&path, &args(&["set", "llm.temperature", "0.55"])).unwrap();
        assert!(ok.starts_with("llm.temperature = 0.55"), "{ok}");
        let after = fs::read_to_string(&path).unwrap();
        assert!(after.contains("temperature = 0.55"));
        // The shipped file's comments are still there.
        assert!(after.contains("Demonstrate the shape, never the subject."));
        assert_eq!(
            fs::read_to_string(path.with_extension("toml.bak")).unwrap(),
            before
        );
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
