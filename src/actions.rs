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

/// Quotes one path for the shell: single quotes around it, with any `'` inside escaped the
/// POSIX way ('\'').
fn quote(path: &Path) -> String {
    let s = path.to_string_lossy();
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Fills a definition's command in for the chosen paths: %f the first, %F all of them
/// (quoted, space-separated), %d the first path's folder. An unknown placeholder stays
/// as written.
pub fn expand(def: &ActionDef, paths: &[PathBuf]) -> String {
    let first = paths.first().map(PathBuf::as_path).unwrap_or(Path::new(""));
    let dir = first.parent().unwrap_or(Path::new(""));
    let all: Vec<String> = paths.iter().map(|p| quote(p)).collect();
    let mut out = String::new();
    let mut chars = def.command.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('f') => out.push_str(&first.to_string_lossy()),
            Some('F') => {
                for (i, q) in all.iter().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    out.push_str(q);
                }
            }
            Some('d') => out.push_str(&dir.to_string_lossy()),
            Some(other) => {
                out.push('%');
                out.push(other);
            }
            None => out.push('%'),
        }
    }
    out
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
    fn expand_fills_placeholders() {
        let d = def("t", "any", "cp %f %d && echo %F %x");
        let a = PathBuf::from("/home/me/one two.txt");
        let b = PathBuf::from("/home/me/it's here.txt");
        assert_eq!(
            expand(&d, std::slice::from_ref(&a)),
            format!(
                "cp {} {} && echo {} %x",
                a.display(),
                a.parent().unwrap().display(),
                quote(&a)
            )
        );
        assert_eq!(
            expand(&d, &[a.clone(), b.clone()]),
            format!(
                "cp {} {} && echo {} {} %x",
                a.display(),
                a.parent().unwrap().display(),
                quote(&a),
                quote(&b)
            )
        );
        // No paths: the placeholders expand to nothing, not to a panic.
        let n = def("n", "any", "run %f %F %d");
        assert_eq!(expand(&n, &[]), "run   ");
    }

    #[test]
    fn quote_escapes_single_quotes() {
        assert_eq!(quote(Path::new("a'b.txt")), r#"'a'\''b.txt'"#);
    }
}
