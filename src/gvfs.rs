//! Read-only browsing of GVfs locations — `smb://`, `sftp://` and friends — through `gio`.
//! Ferry never mounts them; `gio list` does the talking, so the share's own authentication
//! (secret-service entries, key files, interactive prompts) keeps working exactly as it does
//! for Nautilus.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Schemes Ferry treats as network locations. Everything else stays on disk.
const SCHEMES: [&str; 6] = ["smb", "sftp", "ftp", "dav", "mtp", "afc"];

/// Returns the URI's scheme when it is one Ferry browses through GVfs, else None. Plain
/// paths and `file://` URIs are disk territory, so they return None too.
pub fn classify_uri(input: &str) -> Option<&'static str> {
    for scheme in SCHEMES {
        let prefix = format!("{scheme}://");
        if input.starts_with(&prefix) {
            return Some(scheme);
        }
    }
    None
}

/// Joins a folder URI and a child name the way `Gio::file_resolve_relative_path` does:
/// a trailing slash on the folder never becomes a double one.
pub fn uri_join(base: &str, name: &str) -> String {
    if base.ends_with('/') {
        format!("{base}{name}")
    } else {
        format!("{base}/{name}")
    }
}

/// One entry of a `gio list -l -h` listing, with the child's full URI ready to browse.
#[derive(Debug)]
pub struct Listing {
    pub name: String,
    pub is_dir: bool,
    /// None for directories, whose size gio prints as `-`.
    pub size: Option<u64>,
    pub uri: String,
}

/// Parses `gio list -l -h <uri>` output: one line per entry, fields separated by tabs
/// (name, size, type-in-parens). Names containing tabs are cut off by gio itself; a
/// malformed line is skipped rather than failing the whole listing.
pub fn parse_listing(out: &str, base_uri: &str) -> Vec<Listing> {
    let mut entries = Vec::new();
    for line in out.lines() {
        let mut f = line.split('\t');
        let (Some(name), Some(size), Some(kind)) = (f.next(), f.next(), f.next()) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        entries.push(Listing {
            name: name.to_owned(),
            is_dir: kind == "(directory)",
            size: size.parse().ok(),
            uri: uri_join(base_uri, name),
        });
    }
    entries
}

/// Lists one folder through `gio`, blocking. The error is a message for the status bar.
pub fn list(gio_bin: &str, uri: &str) -> Result<Vec<Listing>, String> {
    let out = Command::new(gio_bin)
        .args(["list", "-l", "-h", uri])
        .output()
        .map_err(|e| format!("gio: {e}"))?;
    if !out.status.success() {
        // gio prints one clean line like "gio: smb://x/y: Error opening directory …".
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if msg.is_empty() {
            format!("gio: {uri}")
        } else {
            msg
        });
    }
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    Ok(parse_listing(&text, uri))
}

/// Builds the `Entry` for one listing line. The path holds the child's URI text, not a
/// disk path — disk-only operations refuse it through `App::on_gvfs`.
pub fn entry_of(l: &Listing) -> crate::files::Entry {
    crate::files::Entry {
        name: l.name.clone(),
        path: PathBuf::from(&l.uri),
        is_dir: l.is_dir,
        is_link: false,
        size: l.size.unwrap_or(0),
        modified: None,
        // No permission bits over GVfs; the read-only guard covers writes instead.
        mode: 0o644,
    }
}

/// The parent of a folder URI, or None at the share's root: "smb://server/share" goes up
/// to "smb://server", and no deeper. Ferry does not list servers themselves.
pub fn uri_parent(uri: &str) -> Option<String> {
    let trimmed = uri.trim_end_matches('/');
    let (base, last) = trimmed.rsplit_once('/')?;
    if last.is_empty() || !base.contains("://") {
        None
    } else {
        Some(base.to_owned())
    }
}

/// Whether a path Ferry holds is really a GVfs URI (an entry inside a network folder).
pub fn is_uri(path: &Path) -> bool {
    classify_uri(&path.to_string_lossy()).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_network_schemes_only() {
        for scheme in ["smb", "sftp", "ftp", "dav", "mtp", "afc"] {
            assert_eq!(
                classify_uri(&format!("{scheme}://server/share")),
                Some(scheme)
            );
        }
        assert_eq!(classify_uri("file:///home"), None);
        assert_eq!(classify_uri("/home/yojahny"), None);
        assert_eq!(classify_uri("mtp://"), Some("mtp")); // still a network scheme
        assert_eq!(classify_uri(""), None);
        // A local path that merely starts like a scheme is not one.
        assert_eq!(classify_uri("smbshare/docs"), None);
    }

    #[test]
    fn joins_without_double_slashes() {
        assert_eq!(
            uri_join("smb://server/share", "docs"),
            "smb://server/share/docs"
        );
        assert_eq!(
            uri_join("smb://server/share/", "docs"),
            "smb://server/share/docs"
        );
        assert_eq!(uri_join("sftp://host/", "x"), "sftp://host/x");
    }

    #[test]
    fn parents_stop_at_the_share_root() {
        assert_eq!(
            uri_parent("smb://server/share/docs"),
            Some("smb://server/share".into())
        );
        assert_eq!(
            uri_parent("smb://server/share"),
            Some("smb://server".into())
        );
        assert_eq!(
            uri_parent("smb://server/share/"),
            Some("smb://server".into())
        );
        // The server itself is not listable through `gio list`, so Up stops at the share.
        assert_eq!(uri_parent("smb://server"), None);
        assert_eq!(uri_parent("smb://server/"), None);
    }

    #[test]
    fn parses_gio_list_output() {
        // Verbatim from `gio list -l -h`: name, size, (type), tab-separated.
        let out = "documents\t-\t(directory)\nnotes.txt\t4096\t(regular)\t\nphoto.jpg\t102400\t(regular)\n";
        let entries = parse_listing(out, "smb://server/share");
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].name, "documents");
        assert!(entries[0].is_dir);
        assert_eq!(entries[0].uri, "smb://server/share/documents");
        assert!(!entries[1].is_dir);
        assert_eq!(entries[1].size, Some(4096));
        assert_eq!(entries[2].size, Some(102400));
    }

    #[test]
    fn skips_malformed_and_empty_lines() {
        let out = "good.txt\t10\t(regular)\nnosize\n\t-\t(regular)\n";
        let entries = parse_listing(out, "ftp://host");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "good.txt");
    }

    #[test]
    fn empty_listing_is_empty() {
        assert!(parse_listing("", "smb://server/share").is_empty());
    }

    #[test]
    fn lists_through_the_real_gio() {
        // gio ships with Omarchy, so this runs anywhere the app runs; a sandbox without
        // it skips instead of failing.
        let dir = std::env::temp_dir().join(format!("ferry-gvfs-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("inner")).unwrap();
        std::fs::write(dir.join("a.txt"), b"hi").unwrap();
        let uri = format!("file://{}", dir.display());
        let entries = list("gio", &uri).expect("gio should list a local folder");
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&"inner") && names.contains(&"a.txt"));
        let inner = entries.iter().find(|e| e.name == "inner").unwrap();
        assert!(inner.is_dir);
        assert_eq!(inner.uri, format!("{uri}/inner"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn errors_survive_from_gio() {
        let missing = format!("file:///definitely-not-here-{}", std::process::id());
        let err = list("gio", &missing).unwrap_err();
        assert!(
            err.contains("No such file") || err.contains("gio"),
            "got: {err}"
        );
    }
}
