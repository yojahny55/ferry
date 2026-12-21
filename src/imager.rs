// Writing disk images (ISO, IMG) to a whole disk, through dd and sha256sum — tools Arch
// already has. The user runs with root via pkexec (a polkit agent asks for the password),
// because writing a raw block device needs it. Writing verifies itself: the bytes on the
// disk are compared, checksum against checksum, before the run is called done.

use std::path::Path;
use std::process::Command;

use crate::devices;
use crate::i18n::tr;

/// The extensions "Write to device…" offers, matched case-insensitively.
const IMAGES: &[&str] = &["iso", "img"];

pub fn is_disk_image(path: &Path) -> bool {
    path.extension()
        .map(|e| {
            let e = e.to_string_lossy().to_lowercase();
            IMAGES.contains(&e.as_str())
        })
        .unwrap_or(false)
}

/// The refusal reason when this disk must not be written to, or None when it may. `mounts`
/// lists (block, mountpoints) of every device, from lsblk; `root_fs` is the root filesystem's
/// device, `boot` the boot disk.
pub fn refusal(
    device: &devices::Device,
    mounts: &[(String, Vec<String>)],
    root_fs: &str,
    boot: &str,
) -> Option<String> {
    let block = device.block.as_deref()?;
    let disk = device.disk.as_deref().unwrap_or(block);
    // Every partition of this disk, mounted or not.
    let disk_parts: Vec<&(String, Vec<String>)> = mounts
        .iter()
        .filter(|(b, _)| b == disk || parent_disk(b).is_some_and(|d| d == disk))
        .collect();
    // The system disk: a partition holding / or /home, or the root device itself.
    if let Some((b, ms)) = disk_parts
        .iter()
        .find(|(b, ms)| b == root_fs || ms.iter().any(|m| m == "/" || m == "/home"))
    {
        let where_ = if ms.is_empty() {
            b.clone()
        } else {
            ms.join(" ")
        };
        return Some(system_disk_reason(&where_));
    }
    // The boot disk, when /boot lives on it but its partitions aren't listed above.
    if disk == boot {
        return Some(system_disk_reason(tr("the boot disk").as_str()));
    }
    if !device.removable && disk_parts.is_empty() {
        // Built-in and nothing mounted is not enough proof it's idle; only removable sticks
        // and disks the sidebar already shows (plugged or mounted in media folders) are offered.
        return Some(tr("Ferry only offers removable drives and mounted ones."));
    }
    None
}

fn system_disk_reason(where_uses_it: &str) -> String {
    tr("This disk runs the system (%1), so Ferry refuses to write to it.")
        .replace("%1", where_uses_it)
}

/// The disk a partition name points at: "/dev/sdb1" → "/dev/sdb". None when it isn't a
/// numbered partition (sda1, nvme0n1p2, mmcblk0p1 …).
fn parent_disk(block: &str) -> Option<String> {
    // A partition takes its disk by cutting at the partition number: sda1 → sda,
    // nvme0n1p2 → nvme0n1 (the "p" before the number), mmcblk0p1 → mmcblk0.
    let name = block.strip_prefix("/dev/")?;
    if name.is_empty() {
        return None;
    }
    let cut = if let Some(p) = name.rfind('p') {
        // A "p" separates disk from number only with a digit before it (nvme0n1p2,
        // mmcblk0p1); in names like loop0 the "p" is just a letter.
        if !name[..p].ends_with(|c: char| c.is_ascii_digit())
            || !name[p + 1..].starts_with(|c: char| c.is_ascii_digit())
        {
            return None;
        }
        p
    } else {
        // No separator (sda1, vdb2): cut at the first digit, before the number run.
        name.find(|c: char| c.is_ascii_digit())?
    };
    Some(format!("/dev/{}", &name[..cut]))
}

/// The (partition, mountpoints) pairs of every block device, for `refusal` to check against.
/// Runs lsblk, so call it off the UI thread.
pub fn mounts() -> Vec<(String, Vec<String>)> {
    let out = Command::new("lsblk")
        .args(["-J", "-b", "-o", "PATH,MOUNTPOINTS"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let root: serde_json::Value = serde_json::from_str(&out).unwrap_or_default();
    let mut found = Vec::new();
    fn walk(v: &serde_json::Value, found: &mut Vec<(String, Vec<String>)>) {
        let path = v.get("path").and_then(|p| p.as_str()).unwrap_or("");
        let mounts: Vec<String> = v
            .get("mountpoints")
            .and_then(|m| m.as_array())
            .map(|m| {
                m.iter()
                    .filter_map(|s| s.as_str())
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        if !path.is_empty() {
            found.push((path.to_string(), mounts));
        }
        if let Some(children) = v.get("children").and_then(|c| c.as_array()) {
            for c in children {
                walk(c, found);
            }
        }
    }
    if let Some(devs) = root.get("blockdevices").and_then(|d| d.as_array()) {
        for d in devs {
            walk(d, &mut found);
        }
    }
    found
}

/// The root filesystem's device, as lsblk spells it ("/dev/sda3").
pub fn root_fs() -> String {
    Command::new("findmnt")
        .args(["-n", "-o", "SOURCE", "/"])
        .output()
        .ok()
        .and_then(|o| {
            let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
            (!s.is_empty() && s.starts_with('/')).then_some(s)
        })
        .unwrap_or_default()
}

/// Where the boot disk sits: the disk holding the /boot mount, else the one holding /.
pub fn boot_disk() -> String {
    let out = Command::new("findmnt")
        .args(["-rn", "-o", "SOURCE,TARGET"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let mut boot = String::new();
    let mut root = String::new();
    for line in out.lines() {
        let mut cols = line.split_whitespace();
        let (Some(source), Some(target)) = (cols.next(), cols.next()) else {
            continue;
        };
        if target == "/boot" || target.starts_with("/boot/") {
            boot = parent_disk(source).unwrap_or_else(|| source.to_string());
        } else if target == "/" && root.is_empty() {
            root = parent_disk(source).unwrap_or_else(|| source.to_string());
        }
    }
    if !boot.is_empty() { boot } else { root }
}

/// Writes `image` to the whole disk `disk`, verifies it, and says what happened. `dd` needs
/// root, so it runs under pkexec; the desktop's polkit agent asks for the password.
pub fn write(image: &Path, disk: &str) -> Result<String, String> {
    let size = std::fs::metadata(image)
        .map_err(|e| format!("{:?}: {e}", image))?
        .len();
    // Whole MiB plus what's left, so the read-back covers the image exactly.
    let count = size.div_ceil(1024 * 1024);
    let name = image
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let target = disk.to_string();
    // Partitions of this disk that are mounted would be trashed mid-write; unmount them
    // first, the same way the format dialog does.
    for (part, where_) in mounts() {
        if !where_.is_empty() && parent_disk(&part).is_some_and(|d| d == target) {
            devices::unmount(&part)?;
        }
    }
    let write = Command::new("pkexec")
        .arg("dd")
        .arg(format!("if={}", image.display()))
        .arg(format!("of={target}"))
        .arg("bs=4M")
        .arg("conv=fsync")
        .arg("status=none")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("dd: {e}"))?;
    if !write.status.success() {
        return Err(failure(&write.stderr, "dd"));
    }
    // Read the disk back and compare checksums; a partial write shows up here, not later.
    let verify = Command::new("pkexec")
        .arg("sh")
        .arg("-c")
        .arg(format!(
            "dd if={target} bs=1M count={count} status=none | sha256sum; sha256sum {}",
            shell_quote(&image.display().to_string())
        ))
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("sha256sum: {e}"))?;
    if !verify.status.success() {
        return Err(failure(&verify.stderr, "sha256sum"));
    }
    let text = String::from_utf8_lossy(&verify.stdout);
    let sums: Vec<&str> = text
        .lines()
        .filter_map(|l| l.split_once("  "))
        .map(|(sum, _)| sum)
        .collect();
    if sums.len() != 2 || sums[0] != sums[1] {
        return Err(tr(
            "The disk's contents don't match the image. Try writing it again.",
        ));
    }
    Ok(tr("Wrote %1 and verified").replace("%1", &name))
}

/// pkexec's own refusal (user cancelled, auth failed) reads differently from a tool's error.
fn failure(stderr: &[u8], tool: &str) -> String {
    let err = String::from_utf8_lossy(stderr);
    if err.contains("Not authorized") || err.contains("Cancelled by user") {
        return tr("Writing needs your password, which wasn't given.");
    }
    let line = err
        .lines()
        .rfind(|l| !l.trim().is_empty())
        .unwrap_or("failed");
    format!("{tool}: {}", line.trim())
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r#"'"'"'"#))
}

/// The whole disks that could take an image, each with its refusal reason when it can't.
/// Built from what the sidebar sees: a device's `disk` is the whole disk its partitions sit
/// on, and a device without one is itself a disk, so several partitions of one stick collapse
/// into a single candidate. `mounts` comes from `mounts()`.
pub fn candidates(
    devices: &[devices::Device],
    mounts: &[(String, Vec<String>)],
    root_fs: &str,
    boot: &str,
) -> Vec<(devices::Device, Option<String>)> {
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for d in devices {
        if matches!(
            d.kind,
            devices::Kind::Network | devices::Kind::Encrypted | devices::Kind::Image
        ) {
            continue;
        }
        // The whole disk: a partition's parent, or the device itself when it is one.
        let block = d
            .disk
            .clone()
            .or_else(|| d.block.clone())
            .unwrap_or_default();
        if block.is_empty() || seen.contains(&block) {
            continue;
        }
        seen.push(block.clone());
        // A Device standing for the disk itself, so refusal() and the dialog read it like
        // any other device: what it's called, how big, whether it can be written to.
        let disk_dev = devices::Device {
            name: d.name.clone(),
            kind: d.kind,
            mount: None,
            block: Some(block.clone()),
            disk: None,
            fstype: String::new(),
            size: d.size,
            used: None,
            detail: d.detail.clone(),
            removable: d.removable,
        };
        let why = refusal(&disk_dev, mounts, root_fs, boot);
        out.push((disk_dev, why));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(block: &str, disk: Option<&str>, removable: bool) -> devices::Device {
        devices::Device {
            name: block.to_string(),
            kind: if removable {
                devices::Kind::Usb
            } else {
                devices::Kind::Drive
            },
            mount: None,
            block: Some(block.to_string()),
            disk: disk.map(String::from),
            fstype: String::new(),
            size: 16_000_000_000,
            used: None,
            detail: String::new(),
            removable,
        }
    }

    #[test]
    fn recognizes_disk_images() {
        assert!(is_disk_image(Path::new("arch.iso")));
        assert!(is_disk_image(Path::new("backup.IMG")));
        assert!(!is_disk_image(Path::new("notes.txt")));
        assert!(!is_disk_image(Path::new("photo.jpg")));
        assert!(!is_disk_image(Path::new("noext")));
        assert!(!is_disk_image(Path::new(".iso")));
    }

    #[test]
    fn refuses_the_system_disk() {
        // The device stands in for /dev/sda itself (a partitioned disk shown via its
        // partition carries the same disk); its sda3 partition holds /.
        let disk = device("/dev/sda3", Some("/dev/sda"), false);
        let mounts = vec![("/dev/sda3".to_string(), vec!["/".to_string()])];
        let why = refusal(&disk, &mounts, "/dev/sda3", "/dev/sda").unwrap();
        assert!(why.contains("/"), "the reason names where: {why}");
    }

    #[test]
    fn refuses_when_boot_lives_on_the_disk() {
        let disk = device("/dev/sda", None, true);
        assert!(refusal(&disk, &[], "/dev/sda3", "/dev/sda").is_some());
    }

    #[test]
    fn refuses_builtin_disks_that_are_not_plugged_or_mounted() {
        // Nothing mounted and not removable: not enough proof it's idle.
        let disk = device("/dev/sdb", None, false);
        assert!(refusal(&disk, &[], "/dev/sda3", "/dev/sda").is_some());
    }

    #[test]
    fn offers_a_removable_stick() {
        let stick = device("/dev/sdb", None, true);
        assert_eq!(refusal(&stick, &[], "/dev/sda3", "/dev/sda"), None);
    }

    #[test]
    fn offers_a_disk_with_its_own_partitions_when_removable() {
        // A stick that was partitioned once still shows whole-disk writes.
        let stick = device("/dev/sdb", None, true);
        let mounts = vec![(
            "/dev/sdb1".to_string(),
            vec!["/run/media/u/DATA".to_string()],
        )];
        assert_eq!(refusal(&stick, &mounts, "/dev/sda3", "/dev/sda"), None);
    }

    #[test]
    fn finds_parent_disks() {
        assert_eq!(parent_disk("/dev/sdb1").as_deref(), Some("/dev/sdb"));
        assert_eq!(
            parent_disk("/dev/nvme0n1p2").as_deref(),
            Some("/dev/nvme0n1")
        );
        assert_eq!(
            parent_disk("/dev/mmcblk0p1").as_deref(),
            Some("/dev/mmcblk0")
        );
        assert_eq!(parent_disk("/dev/sda").as_deref(), None);
        assert_eq!(parent_disk("/dev/loop0").as_deref(), None);
    }

    #[test]
    fn collapses_a_sticks_partitions_into_one_disk() {
        // What the sidebar shows: two partitions of one stick, plus a bare disk.
        let devs = vec![
            device("/dev/sdb1", Some("/dev/sdb"), true),
            device("/dev/sdb2", Some("/dev/sdb"), true),
            device("/dev/sdc", None, true),
        ];
        let out = candidates(&devs, &[], "/dev/sda3", "/dev/sda");
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].0.block.as_deref(), Some("/dev/sdb"));
        assert_eq!(out[1].0.block.as_deref(), Some("/dev/sdc"));
        assert!(out.iter().all(|(_, why)| why.is_none()));
    }

    /// A real write-and-verify round trip. Only ever point it at a throwaway loop device:
    /// `FERRY_LOOP=/dev/loopN cargo test writes_and_verifies -- --ignored` (it asks for the
    /// password once, for pkexec).
    #[test]
    #[ignore]
    fn writes_and_verifies() {
        let Ok(block) = std::env::var("FERRY_LOOP") else {
            return;
        };
        assert!(block.starts_with("/dev/loop"), "only loop devices");
        let dir = std::env::temp_dir().join(format!(
            "ferry-imager-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let image = dir.join("test.img");
        let data: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&image, &data).unwrap();
        let msg = write(&image, &block).expect("writes and verifies");
        assert!(msg.contains("test.img"), "{msg:?}");
        // Only the image's worth of bytes: the loop device can be larger than the image.
        use std::io::Read;
        let mut back = Vec::new();
        std::fs::File::open(&block)
            .unwrap()
            .take(data.len() as u64)
            .read_to_end(&mut back)
            .unwrap();
        assert_eq!(back, data, "the bytes on the disk match the image");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
