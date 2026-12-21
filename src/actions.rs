// User-defined context-menu actions: one JSON object per *.action file in the actions dir.
// Each entry offers a name, what it applies to (files, folders, or either), and a shell
// command with %f (first path), %F (all paths) and %d (the first path's folder) placeholders.
// Parsed through serde_json::Value like the settings are: no derive, no extra dependency.

use std::path::{Path, PathBuf};

/// What a definition applies to, chosen by what the user right-clicked.
#[derive(Debug, PartialEq)]
pub enum Target {
    File,
    Folder,
    Any,
}

/// One action definition, as stored in its file.
#[derive(Debug, PartialEq)]
pub struct ActionDef {
    pub name: String,
    pub target: Target,
    pub command: String,
}

impl ActionDef {
    /// Reads one definition from a file's text; anything malformed, or missing the name,
    /// target or command, is refused so the caller can skip it.
    pub fn parse(text: &str) -> Option<ActionDef> {
        let v: serde_json::Value = serde_json::from_str(text).ok()?;
        let name = v["name"].as_str()?;
        let command = v["command"].as_str()?;
        let target = match v["target"].as_str()? {
            "file" => Target::File,
            "folder" => Target::Folder,
            "any" => Target::Any,
            _ => return None,
        };
        if name.trim().is_empty() || command.trim().is_empty() {
            return None;
        }
        Some(ActionDef {
            name: name.to_owned(),
            target,
            command: command.to_owned(),
        })
    }
}

/// Where action files live: ~/.config/ferry/actions/, beside the settings.
pub fn dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::files::home().join(".config"))
        .join("ferry/actions")
}

/// Reads every `*.action` file in `dir`, sorted by name. Malformed files are skipped and
/// counted so the caller can warn once instead of failing on one bad entry. A missing
/// directory is not an error: no actions is fine.
pub fn list(dir: &Path) -> (usize, Vec<(PathBuf, ActionDef)>) {
    let mut defs = Vec::new();
    let mut skipped = 0;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (0, defs);
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "action"))
        .collect();
    files.sort();
    for path in files {
        match std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| ActionDef::parse(&text))
        {
            Some(def) => defs.push((path, def)),
            None => skipped += 1,
        }
    }
    defs.sort_by(|a, b| a.1.name.cmp(&b.1.name));
    (skipped, defs)
}

/// Turns a definition's command into a shell script for `sh -c script ferry <paths…>`, with
/// `FERRY_DIR` set to the first path's folder: %f becomes "$1" (the first path), %F "$@" (all
/// of them) and %d "$FERRY_DIR". File names never go into the script's text, so no name, however
/// it's written, can be read as shell code. A placeholder the user already put in quotes is
/// written to fit them, so `"%f"` stays one word too. An unknown placeholder stays as written.
pub fn expand(def: &ActionDef) -> String {
    #[derive(PartialEq)]
    enum Quote {
        None,
        Single,
        Double,
    }
    let mut quote = Quote::None;
    let mut out = String::new();
    let mut chars = def.command.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            match (c, &quote) {
                ('\'', Quote::None) => quote = Quote::Single,
                ('\'', Quote::Single) => quote = Quote::None,
                ('"', Quote::None) => quote = Quote::Double,
                ('"', Quote::Double) => quote = Quote::None,
                // An escaped character is never a quote; copy it through untouched.
                ('\\', Quote::None | Quote::Double) => out.extend(chars.next()),
                _ => {}
            }
            continue;
        }
        let var = match chars.next() {
            Some('f') => "$1",
            Some('F') => "$@",
            Some('d') => "$FERRY_DIR",
            Some(other) => {
                out.push('%');
                out.push(other);
                continue;
            }
            None => {
                out.push('%');
                continue;
            }
        };
        match quote {
            Quote::None => out.push_str(&format!("\"{var}\"")),
            Quote::Double => out.push_str(var),
            // Inside single quotes nothing expands: step out, expand, step back in.
            Quote::Single => out.push_str(&format!("'\"{var}\"'")),
        }
    }
    out
}

/// The command that runs a definition on `paths`: the paths travel as arguments, never as
/// script text (see `expand`).
pub fn command(def: &ActionDef, paths: &[PathBuf]) -> std::process::Command {
    let dir = paths
        .first()
        .and_then(|p| p.parent())
        .unwrap_or(Path::new(""));
    let mut command = std::process::Command::new("sh");
    command
        .arg("-c")
        .arg(expand(def))
        .arg("ferry")
        .args(paths)
        .env("FERRY_DIR", dir);
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ferry-actions-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn def(name: &str, target: &str, command: &str) -> ActionDef {
        ActionDef::parse(&format!(
            r#"{{"name": "{name}", "target": "{target}", "command": "{command}"}}"#
        ))
        .unwrap()
    }

    #[test]
    fn list_reads_sorted_and_counts_skipped() {
        let dir = tmp();
        std::fs::write(
            dir.join("b.action"),
            r#"{"name": "Beta", "target": "any", "command": "echo b"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("a.action"),
            r#"{"name": "Alpha", "target": "file", "command": "echo a"}"#,
        )
        .unwrap();
        // Not an action file, then a broken one, then one missing the command.
        std::fs::write(dir.join("notes.txt"), "ignore me").unwrap();
        std::fs::write(dir.join("bad.action"), "{not json").unwrap();
        std::fs::write(dir.join("nameless.action"), r#"{"target": "file"}"#).unwrap();

        let (skipped, defs) = list(&dir);
        assert_eq!(skipped, 2);
        let names: Vec<&str> = defs.iter().map(|(_, d)| d.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "Beta"]);
        assert_eq!(defs[0].1.target, Target::File);
        // A missing directory is not an error: no actions is fine.
        assert_eq!(list(&dir.join("nowhere")), (0, vec![]));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn parse_refuses_incomplete_definitions() {
        assert!(ActionDef::parse(r#"{"target": "file"}"#).is_none());
        assert!(ActionDef::parse(r#"{"name": "x", "command": "y"}"#).is_none());
        assert!(ActionDef::parse(r#"{"name": " ", "target": "any", "command": "y"}"#).is_none());
        assert!(
            ActionDef::parse(r#"{"name": "x", "target": "wallpaper", "command": "y"}"#).is_none()
        );
        assert_eq!(
            ActionDef::parse(r#"{"name": "x", "target": "folder", "command": "y"}"#),
            Some(ActionDef {
                name: "x".into(),
                target: Target::Folder,
                command: "y".into()
            })
        );
    }

    #[test]
    fn expand_turns_placeholders_into_arguments() {
        let d = def("t", "any", "cp %f %d && echo %F %x 100%");
        assert_eq!(expand(&d), r#"cp "$1" "$FERRY_DIR" && echo "$@" %x 100%"#);
    }

    #[test]
    fn file_names_are_never_run_as_shell_code() {
        let dir = std::env::temp_dir().join(format!("ferry-actions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let evil = dir.join(r#"$(touch pwned) `touch pwned2` it's "x".txt"#);
        let plain = dir.join("two words.txt");
        // A user who quotes the placeholder themselves must not reopen the hole either.
        let d = ActionDef {
            name: "t".into(),
            target: Target::Any,
            command: r#"printf '%s|' %f "%f" '%f' %F; printf '%s' %d > out"#.into(),
        };
        let out = command(&d, &[evil.clone(), plain.clone()])
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(out.status.success());
        assert!(!dir.join("pwned").exists() && !dir.join("pwned2").exists());
        let printed = String::from_utf8(out.stdout).unwrap();
        let e = evil.display();
        let p = plain.display();
        assert_eq!(printed, format!("{e}|{e}|{e}|{e}|{p}|"));
        assert_eq!(
            std::fs::read_to_string(dir.join("out")).unwrap(),
            dir.display().to_string()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
