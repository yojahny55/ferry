// "Open With": which installed apps claim a file's type, and making one the
// system default. All of it through `gio`, which Ferry already runs.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::i18n::tr;

/// One app that claims the file's type.
pub struct App {
    pub id: String,
    pub name: String,
    pub default: bool,
}

/// The file's MIME type and the apps that claim it, ready for the dialog.
pub fn apps(path: &Path) -> Result<(String, Vec<App>), String> {
    let mime = mime_of(path)?;
    let out = gio_mime(&mime)?;
    let (default, registered, recommended) = parse_mime(&out);
    let ids = candidates(&registered, &recommended);
    Ok((
        mime,
        ids.into_iter()
            .map(|id| App {
                name: app_name(&id),
                default: Some(&id) == default.as_ref(),
                id,
            })
            .collect(),
    ))
}

/// Make an app the system default for a type (the user's mimeapps.list).
pub fn set_default(mime: &str, app_id: &str) -> Result<(), String> {
    let status = Command::new("gio")
        .args(["mime", mime, app_id])
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(status.to_string())
    }
}

/// The `standard::content-type:` line of `gio info` for a file; the attribute
/// lines come out indented.
fn mime_of(path: &Path) -> Result<String, String> {
    let out = gio(&["info", "--attributes=standard::content-type"], path)?;
    out.lines()
        .find_map(|l| l.trim_start().strip_prefix("standard::content-type: "))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| tr("Couldn't read the file's type").to_string())
}

/// `gio mime <type>`: the default app and the registered/recommended lists.
fn gio_mime(mime: &str) -> Result<String, String> {
    let out = String::from_utf8_lossy(
        &Command::new("gio")
            .args(["mime", mime])
            .output()
            .map_err(|e| e.to_string())?
            .stdout,
    )
    .to_string();
    Ok(out)
}

fn gio(args: &[&str], path: &Path) -> Result<String, String> {
    let out = Command::new("gio")
        .args(args)
        .arg(path)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Split a `gio mime <type>` answer: (default app, registered, recommended).
/// Unknown types print `No default applications for "…"` and nothing else.
fn parse_mime(text: &str) -> (Option<String>, Vec<String>, Vec<String>) {
    let mut default = None;
    let mut registered = Vec::new();
    let mut recommended = Vec::new();
    let mut section = 0; // 0 none, 1 registered, 2 recommended
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Default application for ") {
            // `… "<type>": <app-id>` — the id is everything after the colon.
            if let Some(id) = rest.rsplit_once(": ").map(|(_, id)| id.trim()) {
                default = Some(id.to_string());
            }
        } else if line.starts_with("Registered applications:") {
            section = 1;
        } else if line.starts_with("Recommended applications:") {
            section = 2;
        } else if let Some(id) = line.strip_prefix('\t').map(|s| s.trim())
            && !id.is_empty()
        {
            if section == 1 {
                registered.push(id.to_string());
            } else if section == 2 {
                recommended.push(id.to_string());
            }
        }
    }
    (default, registered, recommended)
}

/// The list to show: the recommended apps, or the registered ones when there
/// are no recommended.
fn candidates(registered: &[String], recommended: &[String]) -> Vec<String> {
    if recommended.is_empty() {
        registered.to_vec()
    } else {
        recommended.to_vec()
    }
}

/// The human name of a desktop-file id, in the user's locale.
fn app_name(id: &str) -> String {
    let locale = std::env::var("LANG")
        .ok()
        .and_then(|l| l.split('.').next().map(|s| s.to_string()))
        .unwrap_or_default();
    app_name_in(id, &locale, &app_dirs())
}

/// First existing `<dir>/<id>` file wins: `Name[<locale>]=`, then
/// `Name[<lang>]=`, then `Name=`. No file or no name: the id without .desktop.
fn app_name_in(id: &str, locale: &str, dirs: &[PathBuf]) -> String {
    let lang = locale.split('-').next().unwrap_or(locale);
    let wanted = [
        format!("Name[{locale}]="),
        format!("Name[{lang}]="),
        "Name=".to_string(),
    ];
    let path = dirs.iter().map(|d| d.join(id)).find(|p| p.is_file());
    if let Some(file) = path.and_then(|p| std::fs::read_to_string(p).ok()) {
        // Each preference in turn across the whole file: a `Name=` line usually
        // comes first, and must not hide a later `Name[locale]=`.
        for prefix in wanted.iter() {
            for line in file.lines() {
                if let Some(value) = line.strip_prefix(prefix).map(|s| s.trim())
                    && !value.is_empty()
                {
                    return value.to_string();
                }
            }
        }
    }
    id.strip_suffix(".desktop").unwrap_or(id).to_string()
}

/// Where desktop files live: the user's own first, then XDG_DATA_DIRS.
fn app_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".local/share/applications"));
    }
    let xdg = std::env::var("XDG_DATA_DIRS")
        .unwrap_or_else(|_| "/usr/local/share:/usr/share".to_string());
    for d in xdg.split(':') {
        if !d.is_empty() {
            dirs.push(Path::new(d).join("applications"));
        }
    }
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `gio mime <type>` answer with a default and both sections (glib >= 2.90).
    const FULL: &str = "Default application for \u{201c}text/plain\u{201d}: nvim.desktop\n\
                        Registered applications:\n\
                        \topenwith-test-a.desktop\n\
                        \tnvim.desktop\n\
                        \tomawrite.desktop\n\
                        Recommended applications:\n\
                        \tnvim.desktop\n\
                        \tomawrite.desktop\n";

    #[test]
    fn parse_mime_with_both_sections() {
        let (default, registered, recommended) = parse_mime(FULL);
        assert_eq!(default.as_deref(), Some("nvim.desktop"));
        assert_eq!(
            registered,
            [
                "openwith-test-a.desktop",
                "nvim.desktop",
                "omawrite.desktop"
            ]
        );
        assert_eq!(recommended, ["nvim.desktop", "omawrite.desktop"]);
    }

    #[test]
    fn parse_mime_with_no_apps() {
        let (default, registered, recommended) =
            parse_mime("No default applications for \u{201c}application/x-doesnotexist\u{201d}\n");
        assert_eq!(default, None);
        assert!(registered.is_empty() && recommended.is_empty());
    }

    #[test]
    fn parse_mime_registered_only() {
        let (default, registered, recommended) = parse_mime(
            "Default application for \u{201c}image/png\u{201d}: viewer.desktop\n\
             Registered applications:\n\tviewer.desktop\n",
        );
        assert_eq!(default.as_deref(), Some("viewer.desktop"));
        assert_eq!(registered, ["viewer.desktop"]);
        assert!(recommended.is_empty());
    }

    /// The list shown: the recommended apps, or the registered ones when there
    /// are no recommended.
    #[test]
    fn candidates_prefer_recommended() {
        let (_, registered, recommended) = parse_mime(FULL);
        assert_eq!(candidates(&registered, &recommended), recommended);
        // No recommended section (or no apps at all): fall back to registered.
        let (_, registered2, recommended2) = parse_mime(
            "Default application for \u{201c}image/png\u{201d}: viewer.desktop\n\
             Registered applications:\n\tviewer.desktop\n",
        );
        assert!(recommended2.is_empty());
        assert_eq!(candidates(&registered2, &recommended2), registered2);
        let (_, none, also_none) = parse_mime("No default applications for \u{201c}x/y\u{201d}\n");
        assert!(none.is_empty() && also_none.is_empty());
    }

    #[test]
    fn app_name_reads_the_localised_name() {
        let dir = std::env::temp_dir().join(format!("ferry-openwith-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("x.desktop"),
            "Name=Base Player\nName[es]=Reproductor base\nName[fr]=Lecteur de base\n",
        )
        .unwrap();
        let dirs = [dir.clone()];
        assert_eq!(app_name_in("x.desktop", "es", &dirs), "Reproductor base");
        assert_eq!(app_name_in("x.desktop", "fr", &dirs), "Lecteur de base");
        assert_eq!(app_name_in("x.desktop", "en", &dirs), "Base Player");
        // No name at all, or no file: the id, without the .desktop.
        assert_eq!(app_name_in("ghost.desktop", "en", &dirs), "ghost");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
