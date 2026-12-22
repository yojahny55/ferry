// Everything ferry does to the disk, kept apart from the window so it can be tested.

use std::cmp::Ordering;
use std::ffi::CString;
use std::fs;
use std::io;
use std::iter::Peekable;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::str::Chars;
use std::time::SystemTime;

use grep_matcher::{Captures as _, Matcher as _};

use crate::i18n::tr;

#[derive(Clone)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_link: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// Permission bits (st_mode & 0o7777), from the same look at the disk as the rest.
    pub mode: u32,
}

impl Entry {
    pub fn hidden(&self) -> bool {
        self.name.starts_with('.')
    }
}

pub fn list(dir: &Path) -> io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for item in fs::read_dir(dir)? {
        // A file removed while the folder is being read is not an error worth showing.
        let Ok(item) = item else { continue };
        let path = item.path();
        let is_link = item.file_type().is_ok_and(|t| t.is_symlink());
        // Links are followed so a link to a folder opens like one; a dangling link shows as itself.
        let meta = fs::metadata(&path).or_else(|_| fs::symlink_metadata(&path));
        let (is_dir, size, modified, mode) = match meta {
            Ok(m) => (
                m.is_dir(),
                m.len(),
                m.modified().ok(),
                std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o7777,
            ),
            Err(_) => (false, 0, None, 0),
        };
        out.push(Entry {
            name: item.file_name().to_string_lossy().into_owned(),
            path,
            is_dir,
            is_link,
            size,
            modified,
            mode,
        });
    }
    Ok(out)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortKey {
    Name,
    Size,
    Modified,
}

/// Folders first, like Dolphin, then by the chosen column.
pub fn sort(entries: &mut [Entry], key: SortKey, ascending: bool) {
    entries.sort_by(|a, b| {
        let by_name = natural(&a.name, &b.name);
        let order = match key {
            SortKey::Name => by_name,
            SortKey::Size => a.size.cmp(&b.size).then(by_name),
            SortKey::Modified => a.modified.cmp(&b.modified).then(by_name),
        };
        b.is_dir
            .cmp(&a.is_dir)
            .then(if ascending { order } else { order.reverse() })
    });
}

/// Case-insensitive order that reads runs of digits as numbers, so "file2" comes before "file10".
pub fn natural(a: &str, b: &str) -> Ordering {
    fn digits(chars: &mut Peekable<Chars>) -> String {
        let mut run = String::new();
        while let Some(&c) = chars.peek().filter(|c| c.is_ascii_digit()) {
            run.push(c);
            chars.next();
        }
        run
    }
    let (lower_a, lower_b) = (a.to_lowercase(), b.to_lowercase());
    let (mut x, mut y) = (lower_a.chars().peekable(), lower_b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let (n, m) = (digits(&mut x), digits(&mut y));
                let (n0, m0) = (n.trim_start_matches('0'), m.trim_start_matches('0'));
                let order = n0
                    .len()
                    .cmp(&m0.len())
                    .then_with(|| n0.cmp(m0))
                    .then(n.len().cmp(&m.len()));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(c), Some(d)) => {
                if c != d {
                    return c.cmp(&d);
                }
                x.next();
                y.next();
            }
        }
    }
}

/// `dir/name`, or `dir/name (1).ext` and up when that is taken, so nothing is ever overwritten.
pub fn unique_name(dir: &Path, name: &str) -> PathBuf {
    let taken = |p: &Path| p.symlink_metadata().is_ok();
    let first = dir.join(name);
    if !taken(&first) {
        return first;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (1..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !taken(p))
        .unwrap()
}

/// Copies or moves `sources` into `dir` with coreutils, renaming on a clash instead of overwriting.
/// Returns the (source, actual destination) pairs it made: the destinations are the truth for
/// undo, since a clash gets a new name through unique_name.
pub fn paste(
    sources: &[PathBuf],
    dir: &Path,
    cut: bool,
) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let mut done = Vec::new();
    for src in sources {
        let Some(name) = src.file_name() else {
            continue;
        };
        if dir.starts_with(src) {
            return Err(tr("Can't put %1 inside itself").replace("%1", &name.to_string_lossy()));
        }
        if cut && src.parent() == Some(dir) {
            continue;
        }
        let dest = unique_name(dir, &name.to_string_lossy());
        let (program, flags) = if cut { ("mv", "-T") } else { ("cp", "-aT") };
        let out = Command::new(program)
            .args([flags, "--"])
            .arg(src)
            .arg(&dest)
            .output()
            .map_err(|e| format!("{program}: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_owned());
        }
        done.push((src.clone(), dest));
    }
    Ok(done)
}

/// Moves a trashed path back to where it was, the inverse of `trash`.
pub fn restore(path: &Path) -> Result<(), String> {
    let out = Command::new("gio")
        .args(["trash", "restore", "--"])
        .arg(path)
        .output()
        .map_err(|e| format!("gio: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

/// Moves files to the freedesktop trash, where the desktop's other tools can restore them.
pub fn trash(paths: &[PathBuf]) -> Result<(), String> {
    let out = Command::new("gio")
        .args(["trash", "--"])
        .args(paths)
        .output()
        .map_err(|e| format!("gio: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

pub fn delete(paths: &[PathBuf]) -> Result<(), String> {
    for p in paths {
        let is_dir = p.symlink_metadata().is_ok_and(|m| m.is_dir());
        let result = if is_dir {
            fs::remove_dir_all(p)
        } else {
            fs::remove_file(p)
        };
        result.map_err(|e| format!("{}: {e}", p.display()))?;
    }
    Ok(())
}

/// Checks a new name for a file in `dir`, returning where it would go.
pub fn check_name(dir: &Path, name: &str, current: Option<&Path>) -> Result<PathBuf, String> {
    let name = name.trim();
    if name.is_empty() || name == "." || name == ".." || name.contains('/') {
        return Err(tr("That name can't be used"));
    }
    let target = dir.join(name);
    if Some(target.as_path()) != current && target.symlink_metadata().is_ok() {
        return Err(tr("%1 already exists").replace("%1", name));
    }
    Ok(target)
}

/// The bulk rename's plan: every target's name with `pattern` replaced — all occurrences when
/// literal, every match when regex (`$1`-style captures allowed) — refused when a name comes out
/// unusable, lands on a file that is not being renamed, or two targets would take one name.
/// Targets must share one folder; a target whose name does not change stays in the plan so the
/// preview can grey it, and `bulk_apply` skips those.
pub fn bulk_plan(
    targets: &[PathBuf],
    pattern: &str,
    replacement: &str,
    regex: bool,
) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    if pattern.is_empty() {
        return Err(tr("Enter something to find"));
    }
    if targets
        .iter()
        .map(|p| p.parent())
        .collect::<Vec<_>>()
        .windows(2)
        .any(|w| w[0] != w[1])
    {
        return Err(tr("Bulk rename needs files from one folder"));
    }
    let matcher = if regex {
        Some(grep_regex::RegexMatcher::new(pattern).map_err(|e| e.to_string())?)
    } else {
        None
    };
    let mut caps = match &matcher {
        Some(m) => Some(m.new_captures().map_err(|e| e.to_string())?),
        None => None,
    };
    let mut plan = Vec::with_capacity(targets.len());
    for path in targets {
        // Bytes, not text: a name that isn't valid UTF-8 keeps every byte the pattern didn't
        // touch instead of being rewritten with replacement characters.
        let name = path.file_name().map(|n| n.as_bytes()).unwrap_or_default();
        let new_name: Vec<u8> = match (&matcher, caps.as_mut()) {
            (Some(m), Some(c)) => {
                let mut dst = Vec::new();
                m.replace_with_captures(name, c, &mut dst, |caps, dst| {
                    // $1-style numbers and $name-style groups both expand; an unknown name
                    // expands to nothing, as in sed and grep.
                    caps.interpolate(
                        |name| m.capture_index(name),
                        name,
                        replacement.as_bytes(),
                        dst,
                    );
                    true
                })
                .map_err(|e| e.to_string())?;
                dst
            }
            _ => replace_bytes(name, pattern.as_bytes(), replacement.as_bytes()),
        };
        if new_name.is_empty() || new_name == b"." || new_name == b".." || new_name.contains(&b'/')
        {
            return Err(tr("That name can't be used"));
        }
        let to = path.with_file_name(std::ffi::OsStr::from_bytes(&new_name));
        plan.push((path.clone(), to));
    }
    // With every new name known, check the spots: a renamed file may take a spot another
    // renamed file is leaving, but never one that stays put, and never the same spot as
    // another rename. Keeping a name is fine — the preview greys it.
    for (i, (from, to)) in plan.iter().enumerate() {
        if from == to {
            continue;
        }
        let leaves = plan.iter().any(|(f2, t2)| f2 == to && f2 != t2);
        let twin = plan
            .iter()
            .enumerate()
            .any(|(j, (_, t2))| j != i && t2 == to);
        if twin || (to.symlink_metadata().is_ok() && !leaves) {
            return Err(tr("%1 already exists").replace("%1", &to.display().to_string()));
        }
    }
    Ok(plan)
}

/// Renames `from` to `to` only if nothing is at `to`, in one step (Linux's
/// `renameat2(RENAME_NOREPLACE)`), so a file that appears in the meantime is never replaced.
/// Filesystems that don't support it fall back to checking first, which is as good as it gets
/// there.
pub fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &Path| {
        std::ffi::CString::new(p.as_os_str().as_bytes())
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))
    };
    let (cf, ct) = (c(from)?, c(to)?);
    // SAFETY: both are valid NUL-terminated paths that live across the call.
    let r = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            cf.as_ptr(),
            libc::AT_FDCWD,
            ct.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if r == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() != Some(libc::EINVAL) {
        return Err(err);
    }
    if to.symlink_metadata().is_ok() {
        return Err(std::io::Error::from(std::io::ErrorKind::AlreadyExists));
    }
    fs::rename(from, to)
}

/// Renames each planned pair, reverting the ones already done when one fails, so a batch is never
/// left half-renamed. Pairs whose name does not change are skipped; returns what was renamed.
/// A pair waits while another pair still sits on its destination, so chains (a takes b's name
/// while b moves on) work; a pure cycle (a swap) goes through temp names, since nothing can move
/// until something moves.
/// Every `pattern` in `haystack` replaced, left to right; `pattern` is never empty here.
fn replace_bytes(haystack: &[u8], pattern: &[u8], replacement: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(haystack.len());
    let mut i = 0;
    while i < haystack.len() {
        if haystack[i..].starts_with(pattern) {
            out.extend_from_slice(replacement);
            i += pattern.len();
        } else {
            out.push(haystack[i]);
            i += 1;
        }
    }
    out
}

pub fn bulk_apply(plan: Vec<(PathBuf, PathBuf)>) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    // Every move refuses to land on something: a file that appeared after the preview makes the
    // batch fail and roll back instead of being replaced.
    let rename = |from: &Path, to: &Path| rename_no_replace(from, to);
    // In reverse, best effort. The failure that started it is reported first; a file that
    // couldn't be put back is named with where it is now, so nothing stays lost under a
    // hidden temp name.
    let revert = |steps: &[(PathBuf, PathBuf)], error: std::io::Error| -> String {
        let stuck: Vec<String> = steps
            .iter()
            .rev()
            .filter(|(old, new)| rename(new, old).is_err())
            .map(|(old, new)| format!("{} → {}", old.display(), new.display()))
            .collect();
        if stuck.is_empty() {
            error.to_string()
        } else {
            tr("%1; these couldn't be put back: %2")
                .replace("%1", &error.to_string())
                .replace("%2", &stuck.join(", "))
        }
    };
    let mut pending: Vec<(PathBuf, PathBuf)> = plan.into_iter().filter(|(a, b)| a != b).collect();
    // Every rename actually performed, in order — reversing these undoes the batch exactly.
    let mut steps: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut done: Vec<(PathBuf, PathBuf)> = Vec::new();
    while !pending.is_empty() {
        let ready = pending
            .iter()
            .position(|(_, to)| !pending.iter().any(|(from, _)| from == to));
        match ready {
            Some(i) => {
                let (from, to) = pending.remove(i);
                if let Err(e) = rename(&from, &to) {
                    return Err(revert(&steps, e));
                }
                steps.push((from.clone(), to.clone()));
                done.push((from, to));
            }
            None => {
                // Every remaining pair waits on another: a cycle. Set all sources aside under
                // temp names first, then move each into its final spot.
                let dir = pending[0].0.parent().unwrap_or(Path::new("")).to_path_buf();
                let mut serial = 0;
                let mut temps = Vec::with_capacity(pending.len());
                for (from, _) in &pending {
                    let mut temp =
                        dir.join(format!(".ferry-rename-{}-{}", std::process::id(), serial));
                    while temp.symlink_metadata().is_ok() {
                        serial += 1;
                        temp = dir.join(format!(".ferry-rename-{}-{}", std::process::id(), serial));
                    }
                    serial += 1;
                    if let Err(e) = rename(from, &temp) {
                        return Err(revert(&steps, e));
                    }
                    steps.push((from.clone(), temp.clone()));
                    temps.push(temp);
                }
                for ((from, to), temp) in pending.drain(..).zip(temps) {
                    if let Err(e) = rename(&temp, &to) {
                        return Err(revert(&steps, e));
                    }
                    steps.push((temp, to.clone()));
                    done.push((from, to));
                }
            }
        }
    }
    Ok(done)
}

pub fn free_space(path: &Path) -> Option<u64> {
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statvfs(c.as_ptr(), &mut s) } == 0)
        .then(|| s.f_bavail as u64 * s.f_frsize as u64)
}

/// Whether `path` sits on a network or FUSE filesystem (NFS, SMB/CIFS, sshfs, rclone, 9p…),
/// where listing a folder costs a round trip. Unknown answers count as local.
pub fn is_network(path: &Path) -> bool {
    // The kernel's superblock magic numbers (linux/magic.h); FUSE covers sshfs and rclone.
    const NETWORK: [i64; 9] = [
        0x6969,               // NFS
        0x517B,               // SMB
        0xFF534D42u32 as i64, // CIFS
        0xFE534D42u32 as i64, // SMB2
        0x65735546,           // FUSE
        0x01021997,           // 9p
        0x00C36400,           // Ceph
        0x5346414F,           // AFS
        0x73757245,           // Coda
    ];
    let Ok(c) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    let mut s: libc::statfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statfs(c.as_ptr(), &mut s) } == 0)
        && NETWORK.contains(&(s.f_type as i64 & 0xFFFF_FFFF))
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit]).replace('.', &crate::i18n::decimal().to_string())
    }
}

// shortcut: ISO-style dates in every language; switch to the language's date format if users ask.
pub fn format_time(time: SystemTime) -> String {
    let secs = time
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs() as libc::time_t)
        .unwrap_or(0);
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&secs, &mut tm) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min
    )
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// The sidebar's places: home, the XDG user folders that exist, the trash, and the root.
pub fn places() -> Vec<(String, PathBuf, char)> {
    let home = home();
    let user_dirs = fs::read_to_string(home.join(".config/user-dirs.dirs")).unwrap_or_default();
    let xdg = |key: &str, fallback: &str| {
        user_dirs
            .lines()
            .find_map(|l| l.strip_prefix(&format!("XDG_{key}_DIR=")))
            .map(|v| {
                PathBuf::from(
                    v.trim_matches('"')
                        .replace("$HOME", &home.to_string_lossy()),
                )
            })
            .unwrap_or_else(|| home.join(fallback))
    };
    let mut places = vec![(tr("Home"), home.clone(), '\u{f015}')];
    for (key, label, icon) in [
        ("DESKTOP", "Desktop", '\u{f108}'),
        ("DOCUMENTS", "Documents", '\u{f15c}'),
        ("DOWNLOAD", "Downloads", '\u{f019}'),
        ("MUSIC", "Music", '\u{f001}'),
        ("PICTURES", "Pictures", '\u{f03e}'),
        ("VIDEOS", "Videos", '\u{f03d}'),
    ] {
        let path = xdg(key, label);
        if path != home && path.is_dir() {
            places.push((tr(label), path, icon));
        }
    }
    let trash = home.join(".local/share/Trash/files");
    if trash.is_dir() {
        places.push((tr("Trash"), trash, '\u{f1f8}'));
    }
    places.push((tr("Root"), PathBuf::from("/"), '\u{f0a0}'));
    places
}

/// Folder shortcuts live in GTK's bookmarks file, so they are shared with the desktop's
/// file pickers and other file managers.
pub fn bookmarks_file() -> PathBuf {
    home().join(".config/gtk-3.0/bookmarks")
}

/// Each line is `file:///percent/encoded/path [optional label]`; other URI schemes are left alone.
fn parse_bookmark(line: &str) -> Option<(PathBuf, Option<String>)> {
    let (uri, label) = match line.trim().split_once(' ') {
        Some((uri, label)) => (uri, Some(label.trim().to_owned()).filter(|l| !l.is_empty())),
        None => (line.trim(), None),
    };
    let encoded = uri.strip_prefix("file://")?;
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut rest = encoded.as_bytes();
    while let Some((&b, tail)) = rest.split_first() {
        let hex = tail
            .get(..2)
            .and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        match (b, hex) {
            (b'%', Some(v)) => {
                bytes.push(v);
                rest = &tail[2..];
            }
            _ => {
                bytes.push(b);
                rest = tail;
            }
        }
    }
    Some((PathBuf::from(std::ffi::OsStr::from_bytes(&bytes)), label))
}

/// A file:// URI with everything but unreserved characters percent-encoded.
pub fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            uri.push(b as char);
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// (label, path) for every local folder bookmark. They are not checked on disk: a bookmark
/// can point at a network mount, and asking an unreachable one blocks until it times out.
pub fn bookmarks(file: &Path) -> Vec<(String, PathBuf)> {
    fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .filter_map(parse_bookmark)
        .map(|(path, label)| {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "/".into());
            (label.unwrap_or(name), path)
        })
        .collect()
}

/// Adds folders that aren't bookmarked yet and removes `remove`, keeping every other line as it was.
/// Returns how many were added.
pub fn update_bookmarks(file: &Path, add: &[PathBuf], remove: Option<&Path>) -> io::Result<usize> {
    let text = fs::read_to_string(file).or_else(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            Ok(String::new())
        } else {
            Err(e)
        }
    })?;
    let mut lines: Vec<String> = text
        .lines()
        .filter(|l| remove.is_none_or(|r| parse_bookmark(l).is_none_or(|(p, _)| p != r)))
        .map(String::from)
        .collect();
    let mut added = 0;
    for path in add {
        if !lines
            .iter()
            .any(|l| parse_bookmark(l).is_some_and(|(p, _)| &p == path))
        {
            lines.push(file_uri(path));
            added += 1;
        }
    }
    // Write beside the file and rename over it, so a crash never leaves it half written.
    // A symlinked file (dotfiles) is followed, so the link itself survives.
    let target = fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    if let Some(dir) = target.parent() {
        fs::create_dir_all(dir)?;
    }
    let temp = target.with_extension("ferry-tmp");
    fs::write(
        &temp,
        lines.iter().map(|l| format!("{l}\n")).collect::<String>(),
    )?;
    fs::rename(&temp, &target)?;
    Ok(added)
}

/// Removable and mounted drives, from the kernel's mount table.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Folder,
    Image,
    Audio,
    Video,
    Archive,
    Code,
    Document,
    Other,
}

pub fn kind(entry: &Entry) -> Kind {
    if entry.is_dir {
        return Kind::Folder;
    }
    // Everything bsdtar can open, compound suffixes (.tar.zst) and single files (.gz) included.
    if crate::archive::kind(&entry.name).is_some() {
        return Kind::Archive;
    }
    let ext = entry
        .name
        .rsplit_once('.')
        .map(|(_, e)| e.to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "avif" | "heic" | "tiff"
        | "ico" => Kind::Image,
        "mp3" | "flac" | "ogg" | "opus" | "wav" | "m4a" | "aac" => Kind::Audio,
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" => Kind::Video,
        "zip" | "tar" | "gz" | "xz" | "zst" | "bz2" | "7z" | "rar" | "tgz" | "deb" | "rpm" => {
            Kind::Archive
        }
        "rs" | "c" | "h" | "cpp" | "hpp" | "py" | "js" | "ts" | "tsx" | "jsx" | "go" | "rb"
        | "php" | "java" | "sh" | "lua" | "json" | "toml" | "yaml" | "yml" | "html" | "css"
        | "qml" | "sql" | "conf" => Kind::Code,
        "pdf" | "txt" | "md" | "doc" | "docx" | "odt" | "rtf" | "csv" | "xls" | "xlsx" | "ods"
        | "ppt" | "pptx" | "epub" => Kind::Document,
        _ => Kind::Other,
    }
}

/// Nerd Font glyphs, which Omarchy's default fonts carry.
pub fn glyph(entry: &Entry) -> char {
    let ext = entry
        .name
        .rsplit_once('.')
        .map(|(_, e)| e.to_lowercase())
        .unwrap_or_default();
    match kind(entry) {
        Kind::Folder if entry.is_link => '\u{f0c1}',
        Kind::Folder => '\u{f07b}',
        Kind::Image => '\u{f1c5}',
        Kind::Audio => '\u{f1c7}',
        Kind::Video => '\u{f1c8}',
        Kind::Archive => '\u{f1c6}',
        Kind::Code => '\u{f1c9}',
        Kind::Document if ext == "pdf" => '\u{f1c1}',
        Kind::Document => '\u{f15c}',
        Kind::Other => '\u{f15b}',
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn local_folders_are_not_network() {
        assert!(!is_network(&std::env::temp_dir()));
        assert!(!is_network(Path::new("/definitely/not/here")));
        // The document portal is a FUSE mount on any desktop session that has one.
        let doc = PathBuf::from(format!("/run/user/{}/doc", unsafe { libc::getuid() }));
        if doc.is_dir() {
            assert!(is_network(&doc));
        }
    }
    use super::*;

    fn temp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ferry-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn natural_order_reads_numbers() {
        let mut names = vec!["file10", "File2", "file1", "a", "file02"];
        names.sort_by(|a, b| natural(a, b));
        assert_eq!(names, ["a", "file1", "File2", "file02", "file10"]);
    }

    #[test]
    fn folders_sort_first() {
        let dir = temp();
        fs::write(dir.join("a.txt"), "x").unwrap();
        fs::create_dir(dir.join("zeta")).unwrap();
        let mut entries = list(&dir).unwrap();
        sort(&mut entries, SortKey::Name, true);
        assert_eq!(entries[0].name, "zeta");
        sort(&mut entries, SortKey::Name, false);
        assert_eq!(entries[0].name, "zeta");
    }

    #[test]
    fn unique_name_never_overwrites() {
        let dir = temp();
        assert_eq!(unique_name(&dir, "a.txt"), dir.join("a.txt"));
        fs::write(dir.join("a.txt"), "x").unwrap();
        assert_eq!(unique_name(&dir, "a.txt"), dir.join("a (1).txt"));
        assert_eq!(unique_name(&dir, ".bashrc"), dir.join(".bashrc"));
        fs::write(dir.join(".bashrc"), "x").unwrap();
        assert_eq!(unique_name(&dir, ".bashrc"), dir.join(".bashrc (1)"));
    }

    #[test]
    fn paste_copies_moves_and_refuses_recursion() {
        let dir = temp();
        let sub = dir.join("sub");
        fs::create_dir(&sub).unwrap();
        fs::write(dir.join("a.txt"), "x").unwrap();
        let a = dir.join("a.txt");
        assert_eq!(
            paste(std::slice::from_ref(&a), &dir, false).unwrap(),
            [(a.clone(), dir.join("a (1).txt"))]
        );
        assert!(dir.join("a (1).txt").exists());
        assert_eq!(
            paste(std::slice::from_ref(&a), &sub, true).unwrap(),
            [(a, sub.join("a.txt"))]
        );
        assert!(sub.join("a.txt").exists() && !dir.join("a.txt").exists());
        assert!(paste(std::slice::from_ref(&dir), &sub, false).is_err());
    }

    #[test]
    fn names_are_checked() {
        let dir = temp();
        fs::write(dir.join("a"), "x").unwrap();
        assert!(check_name(&dir, "a/b", None).is_err());
        assert!(check_name(&dir, "a", None).is_err());
        assert_eq!(
            check_name(&dir, "a", Some(&dir.join("a"))),
            Ok(dir.join("a"))
        );
        assert_eq!(check_name(&dir, " b ", None), Ok(dir.join("b")));
    }

    #[test]
    fn bulk_plan_literal_replaces_all_occurrences() {
        let dir = temp();
        let a = dir.join("x-ray-x");
        let b = dir.join("plain");
        assert_eq!(
            bulk_plan(&[a.clone(), b.clone()], "x", "1", false).unwrap(),
            [
                (a.clone(), dir.join("1-ray-1")),
                // A name the pattern misses stays in the plan, unchanged.
                (b.clone(), dir.join("plain"))
            ]
        );
        assert!(bulk_plan(&[a], "", "1", false).is_err());
    }

    #[test]
    fn bulk_plan_keeps_bytes_that_are_not_text() {
        use std::os::unix::ffi::OsStrExt;
        let dir = temp();
        // "photo-\xff.jpg": the \xff is no UTF-8, and must survive both kinds of rename.
        let odd = dir.join(std::ffi::OsStr::from_bytes(b"photo-\xff.jpg"));
        let want = dir.join(std::ffi::OsStr::from_bytes(b"pic-\xff.jpg"));
        assert_eq!(
            bulk_plan(std::slice::from_ref(&odd), "photo", "pic", false).unwrap(),
            [(odd.clone(), want.clone())]
        );
        assert_eq!(
            bulk_plan(std::slice::from_ref(&odd), "^photo", "pic", true).unwrap(),
            [(odd, want)]
        );
    }

    #[test]
    fn bulk_plan_regex_uses_captures() {
        let dir = temp();
        let a = dir.join("IMG_1234.jpg");
        let plan = bulk_plan(
            std::slice::from_ref(&a),
            r"IMG_(\d+)\.jpg",
            "vacation-$1.jpg",
            true,
        )
        .unwrap();
        assert_eq!(plan, [(a.clone(), dir.join("vacation-1234.jpg"))]);
        // Named groups expand too; an unknown name expands to nothing.
        let b = dir.join("IMG_7.jpg");
        let plan = bulk_plan(
            std::slice::from_ref(&b),
            r"IMG_(?<n>\d+)\.jpg",
            "$n-$nope.jpg",
            true,
        )
        .unwrap();
        assert_eq!(plan, [(b, dir.join("7-.jpg"))]);
        // A pattern that does not compile is refused, not panicked on.
        assert!(bulk_plan(&[a], "(", "", true).is_err());
    }

    #[test]
    fn bulk_plan_refuses_clashes_and_bad_names() {
        let dir = temp();
        let a = dir.join("a.txt");
        let b = dir.join("b.txt");
        fs::write(&b, "x").unwrap();
        // Landing on a file that is not being renamed.
        let err = bulk_plan(std::slice::from_ref(&a), "a", "b", false).unwrap_err();
        assert!(err.contains("b.txt"), "{err}");
        // Two targets landing on one name.
        let c = dir.join("ca.txt");
        let d = dir.join("cb.txt");
        assert!(bulk_plan(&[c, d], "^[a-z]+", "X", true).is_err());
        // A name that comes out empty, and files from more than one folder.
        assert!(bulk_plan(std::slice::from_ref(&a), "a.txt", "", false).is_err());
        let sub = dir.join("sub");
        fs::create_dir(&sub).unwrap();
        assert!(bulk_plan(&[a, sub.join("a.txt")], "a", "z", false).is_err());
    }

    #[test]
    fn bulk_plan_allows_chains_but_not_stays() {
        let dir = temp();
        // a.txt takes b.txt's spot while b.txt moves on: allowed, apply orders it.
        let p = dir.join("a.txt");
        let q = dir.join("b.txt");
        let r = dir.join("b.txt2");
        for f in [&p, &q, &r] {
            fs::write(f, "x").unwrap();
        }
        assert_eq!(
            bulk_plan(&[p, q, r], "b.txt", "c.txt", false)
                .unwrap()
                .len(),
            3
        );
        // A spot held by a target that stays put would overwrite it: refused.
        let s = dir.join("s.txt");
        let t = dir.join("t.txt");
        fs::write(&t, "x").unwrap();
        assert!(bulk_plan(&[s, t], "s", "t", false).is_err());
    }

    #[test]
    fn bulk_apply_renames_and_reverts_on_failure() {
        let dir = temp();
        let a = dir.join("a");
        let b = dir.join("b");
        fs::write(&a, "1").unwrap();
        fs::write(&b, "2").unwrap();
        // Unchanged pairs are skipped, not renamed onto themselves.
        let plan = vec![(a.clone(), dir.join("a")), (b.clone(), dir.join("b2"))];
        assert_eq!(bulk_apply(plan).unwrap(), [(b.clone(), dir.join("b2"))]);
        assert!(dir.join("a").exists() && dir.join("b2").exists());

        // A pair that cannot be renamed reverts the ones before it.
        let locked = dir.join("locked");
        fs::create_dir(&locked).unwrap();
        fs::write(locked.join("keep"), "x").unwrap();
        // The destination holds a folder of its own, so the rename fails.
        let c = dir.join("c");
        fs::create_dir(&c).unwrap();
        fs::write(c.join("keep"), "x").unwrap();
        let plan = vec![(dir.join("b2"), dir.join("b3")), (locked, c)];
        assert!(bulk_apply(plan).is_err());
        assert!(dir.join("b2").exists() && !dir.join("b3").exists());
    }

    #[test]
    fn bulk_apply_never_replaces_a_file_that_appeared_after_the_plan() {
        let dir = temp();
        fs::write(dir.join("c"), "C").unwrap();
        fs::write(dir.join("e"), "E").unwrap();
        let plan = bulk_plan(&[dir.join("c"), dir.join("e")], "c", "d", false).unwrap();
        // Something else creates "d" while the preview is open.
        fs::write(dir.join("d"), "precious").unwrap();
        assert!(bulk_apply(plan).is_err());
        assert_eq!(fs::read_to_string(dir.join("d")).unwrap(), "precious");
        assert_eq!(fs::read_to_string(dir.join("c")).unwrap(), "C");
    }

    #[test]
    fn bulk_apply_orders_chains_and_swaps() {
        let dir = temp();
        // a takes b's name while b moves on: b must go first.
        let a = dir.join("a");
        let b = dir.join("b");
        fs::write(&a, "1").unwrap();
        fs::write(&b, "2").unwrap();
        let plan = vec![(a.clone(), dir.join("b")), (b.clone(), dir.join("c"))];
        assert_eq!(bulk_apply(plan).unwrap().len(), 2);
        assert!(!a.exists() && dir.join("b").exists() && dir.join("c").exists());
        assert_eq!(fs::read(dir.join("c")).unwrap(), b"2");

        // A pure swap: neither can move first, so both go through temp names.
        let x = dir.join("x");
        let y = dir.join("y");
        fs::write(&x, "X").unwrap();
        fs::write(&y, "Y").unwrap();
        bulk_apply(vec![(x.clone(), y.clone()), (y.clone(), x.clone())]).unwrap();
        assert_eq!(fs::read(&x).unwrap(), b"Y");
        assert_eq!(fs::read(&y).unwrap(), b"X");
        // No temp name is left behind.
        assert!(
            !dir.read_dir()
                .unwrap()
                .filter_map(|e| e.ok())
                .any(|e| e.file_name().to_string_lossy().starts_with(".ferry-rename"))
        );
    }

    #[test]
    fn bookmarks_round_trip_and_keep_other_lines() {
        let dir = temp();
        let spaced = dir.join("Tax 2026 ñ");
        fs::create_dir(&spaced).unwrap();
        let file = dir.join("gtk/bookmarks");
        fs::create_dir_all(dir.join("gtk")).unwrap();
        fs::write(
            &file,
            "sftp://server/home Server\nfile:///nowhere/at/all Gone\n",
        )
        .unwrap();

        assert_eq!(
            update_bookmarks(&file, std::slice::from_ref(&spaced), None).unwrap(),
            1
        );
        assert_eq!(
            update_bookmarks(&file, std::slice::from_ref(&spaced), None).unwrap(),
            0
        );
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("Tax%202026%20%C3%B1"), "{text}");
        let gone = ("Gone".to_owned(), PathBuf::from("/nowhere/at/all"));
        assert_eq!(
            bookmarks(&file),
            vec![gone.clone(), ("Tax 2026 ñ".to_owned(), spaced.clone())]
        );

        update_bookmarks(&file, &[], Some(&spaced)).unwrap();
        assert_eq!(bookmarks(&file), vec![gone]);
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "sftp://server/home Server\nfile:///nowhere/at/all Gone\n"
        );
    }

    #[test]
    fn bookmark_labels_are_read() {
        assert_eq!(
            parse_bookmark("file:///home/a%20b My stuff"),
            Some((PathBuf::from("/home/a b"), Some("My stuff".into())))
        );
        assert_eq!(parse_bookmark("sftp://x/y"), None);
    }

    #[test]
    fn sizes_are_human() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1536), "1.5 KiB");
    }
}
