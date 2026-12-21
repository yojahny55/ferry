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

/// One entry of a `gio list -l -h` listing, with the child's full URI ready to browse.
#[derive(Debug)]
pub struct Listing {
    pub name: String,
    pub is_dir: bool,
    /// None for directories, whose size gio prints as `-`.
    pub size: Option<u64>,
    pub uri: String,
}

/// Parses `gio list -l -h -u <uri>` output: one line per entry, tab-separated (the child's
/// URI, size, type in parens). URIs come percent-encoded, so a name with a tab, a newline, a
/// `%` or a `#` can't break the line or the address; the shown name is the URI's last part,
/// decoded. A malformed line is skipped rather than failing the whole listing.
pub fn parse_listing(out: &str) -> Vec<Listing> {
    let mut entries = Vec::new();
    for line in out.lines() {
        let mut f = line.split('\t');
        let (Some(uri), Some(size), Some(kind)) = (f.next(), f.next(), f.next()) else {
            continue;
        };
        let last = uri.trim_end_matches('/').rsplit('/').next().unwrap_or("");
        let name = String::from_utf8_lossy(&crate::portal::percent_decode(last)).into_owned();
        if name.is_empty() || !uri.contains("://") {
            continue;
        }
        entries.push(Listing {
            name,
            is_dir: kind == "(directory)",
            size: size.parse().ok(),
            uri: uri.to_owned(),
        });
    }
    entries
}

/// How long one `gio` call may take before it is given up: a server that stopped answering
/// must not leave the pane loading forever.
const GIO_TIMEOUT: &str = "30";

/// Runs `gio <args>` under coreutils' `timeout`, with no stdin so a password prompt can't wait
/// on a terminal. The error is gio's own one-line message, for the status bar.
fn gio(gio_bin: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new("timeout")
        .arg(GIO_TIMEOUT)
        .arg(gio_bin)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("gio: {e}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    // timeout exits 124 when it had to stop gio.
    if out.status.code() == Some(124) {
        return Err(crate::i18n::tr("%1 didn't answer in time").replace("%1", args[args.len() - 1]));
    }
    // gio prints one clean line like "gio: smb://x/y: Error opening directory …".
    let msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    Err(if msg.is_empty() {
        format!("gio: {}", args[args.len() - 1])
    } else {
        msg
    })
}

/// Lists one folder through `gio`, blocking. A location GVfs hasn't mounted yet (a share
/// opened for the first time) is mounted with the saved credentials, then listed again.
pub fn list(gio_bin: &str, uri: &str) -> Result<Vec<Listing>, String> {
    let listed = gio(gio_bin, &["list", "-l", "-h", "-u", uri]).or_else(|first| {
        // Mounting asks for nothing new: without saved credentials it fails, and the
        // listing's own error is the one worth showing.
        gio(gio_bin, &["mount", uri]).map_err(|_| first.clone())?;
        gio(gio_bin, &["list", "-l", "-h", "-u", uri])
    })?;
    Ok(parse_listing(&listed))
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
        // Verbatim from `gio list -l -h -u`: URI, size, (type), tab-separated.
        let out = "smb://server/share/documents\t-\t(directory)\n\
                   smb://server/share/notes.txt\t4096\t(regular)\t\n\
                   smb://server/share/100%25%20sure%23%09x.jpg\t102400\t(regular)\n";
        let entries = parse_listing(out);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].name, "documents");
        assert!(entries[0].is_dir);
        assert_eq!(entries[0].uri, "smb://server/share/documents");
        assert!(!entries[1].is_dir);
        assert_eq!(entries[1].size, Some(4096));
        // The name is decoded for showing; the URI stays encoded for gio.
        assert_eq!(entries[2].name, "100% sure#\tx.jpg");
        assert_eq!(
            entries[2].uri,
            "smb://server/share/100%25%20sure%23%09x.jpg"
        );
    }

    #[test]
    fn skips_malformed_and_empty_lines() {
        let out = "ftp://host/good.txt\t10\t(regular)\nnosize\n\t-\t(regular)\n";
        let entries = parse_listing(out);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "good.txt");
    }

    #[test]
    fn empty_listing_is_empty() {
        assert!(parse_listing("").is_empty());
    }

    #[test]
    fn lists_through_the_real_gio() {
        // gio ships with Omarchy, so this runs anywhere the app runs; a sandbox without
        // it skips instead of failing.
        let dir = std::env::temp_dir().join(format!("ferry-gvfs-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("inner")).unwrap();
        std::fs::write(dir.join("a.txt"), b"hi").unwrap();
        // Names that broke the old name-based parsing: they must list as themselves.
        for odd in ["100%", "x#y", "tab\tname", "new\nline"] {
            std::fs::write(dir.join(odd), b"x").unwrap();
        }
        let uri = format!("file://{}", dir.display());
        let entries = list("gio", &uri).expect("gio should list a local folder");
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&"inner") && names.contains(&"a.txt"));
        for odd in ["100%", "x#y", "tab\tname", "new\nline"] {
            assert!(names.contains(&odd), "{odd:?} listed as itself: {names:?}");
            // And its URI reaches the same file again through gio.
            let e = entries.iter().find(|e| e.name == odd).unwrap();
            let back = Command::new("gio").args(["info", &e.uri]).output().unwrap();
            assert!(back.status.success(), "{} opens", e.uri);
        }
        let inner = entries.iter().find(|e| e.name == "inner").unwrap();
        assert!(inner.is_dir);
        assert!(inner.uri.ends_with("/inner"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unmounted_share_is_mounted_then_listed() {
        let dir = std::env::temp_dir().join(format!("ferry-gvfs-mount-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A stand-in gio: "list" fails until "mount" has run.
        let stub = dir.join("gio");
        let marker = dir.join("mounted");
        std::fs::write(
            &stub,
            format!(
                "#!/bin/sh\ncase $1 in\n mount) touch '{m}' ;;\n \
                 list) [ -e '{m}' ] || {{ echo 'gio: not mounted' >&2; exit 1; }}\n  \
                 printf 'smb://s/share/a.txt\\t1\\t(regular)\\n' ;;\nesac\n",
                m = marker.display()
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        let entries = list(&stub.to_string_lossy(), "smb://s/share").unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "a.txt");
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
