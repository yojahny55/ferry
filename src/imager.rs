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

/// One block device as lsblk sees it: a disk, a partition, or something built on them (a LUKS
/// mapping, an LVM volume). `parent` is the kernel name of what it sits on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    pub path: String,
    pub kname: String,
    pub parent: Option<String>,
    pub kind: String,
    /// Removable, hot-pluggable or on USB: a drive meant to come and go.
    pub pluggable: bool,
    pub mounts: Vec<String>,
}

/// Every block device, from lsblk. Runs a process, so call it off the UI thread.
pub fn blocks() -> Vec<Block> {
    let out = Command::new("lsblk")
        .args([
            "-J",
            "-b",
            "-o",
            "PATH,KNAME,PKNAME,TYPE,RM,HOTPLUG,TRAN,MOUNTPOINTS",
        ])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    parse_blocks(&out)
}

/// lsblk's JSON, flat or nested (versions differ), into `Block`s.
fn parse_blocks(json: &str) -> Vec<Block> {
    let root: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    let text = |v: &serde_json::Value, k: &str| {
        v.get(k)
            .and_then(|s| s.as_str())
            .unwrap_or_default()
            .to_string()
    };
    // Older lsblk writes flags as "1"/"0", newer as true/false.
    let flag = |v: &serde_json::Value, k: &str| match v.get(k) {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::String(s)) => s == "1",
        _ => false,
    };
    fn walk(v: &serde_json::Value, out: &mut Vec<serde_json::Value>) {
        out.push(v.clone());
        if let Some(children) = v.get("children").and_then(|c| c.as_array()) {
            for c in children {
                walk(c, out);
            }
        }
    }
    let mut nodes = Vec::new();
    if let Some(devs) = root.get("blockdevices").and_then(|d| d.as_array()) {
        for d in devs {
            walk(d, &mut nodes);
        }
    }
    nodes
        .iter()
        .filter(|v| !text(v, "path").is_empty())
        .map(|v| Block {
            path: text(v, "path"),
            kname: text(v, "kname"),
            parent: Some(text(v, "pkname")).filter(|p| !p.is_empty()),
            kind: text(v, "type"),
            pluggable: flag(v, "rm") || flag(v, "hotplug") || text(v, "tran") == "usb",
            mounts: v
                .get("mountpoints")
                .and_then(|m| m.as_array())
                .map(|m| {
                    m.iter()
                        .filter_map(|s| s.as_str())
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default(),
        })
        .collect()
}

/// Everything that sits on `disk`, the disk itself included: its partitions and whatever is
/// built on them, however deep (a LUKS mapping on a partition, an LVM volume inside that).
fn family<'a>(disk: &Block, blocks: &'a [Block]) -> Vec<&'a Block> {
    let by_kname = |k: &str| blocks.iter().find(|b| b.kname == k);
    blocks
        .iter()
        .filter(|b| {
            // Up the parent chain; the bound stops a malformed listing from looping.
            let mut at = Some(*b);
            for _ in 0..16 {
                match at {
                    Some(x) if x.kname == disk.kname => return true,
                    Some(x) => at = x.parent.as_deref().and_then(by_kname),
                    None => return false,
                }
            }
            false
        })
        .collect()
}

/// Where a removable drive is mounted when the desktop mounted it; anything else on a disk is
/// the system's (/, /boot, /efi, /home, swap) or something the user set up on purpose.
fn desktop_mount(m: &str) -> bool {
    m.starts_with("/run/media/") || m.starts_with("/media/")
}

/// The refusal reason when the disk at `disk` (a path such as /dev/sdb) must not be written to,
/// or None when it may. Judged from the whole tree on the disk, so a system on LUKS, LVM or
/// btrfs subvolumes is recognised however its root is spelled.
pub fn refusal(disk: &str, blocks: &[Block]) -> Option<String> {
    let Some(d) = blocks.iter().find(|b| b.path == disk) else {
        return Some(tr("The drive isn't connected anymore."));
    };
    if d.kind != "disk" {
        return Some(tr("Ferry only writes to removable drives."));
    }
    let family = family(d, blocks);
    let system: Vec<&str> = family
        .iter()
        .flat_map(|b| b.mounts.iter())
        .map(String::as_str)
        .filter(|m| !desktop_mount(m))
        .collect();
    if !system.is_empty() {
        return Some(
            tr("This disk runs the system (%1), so Ferry refuses to write to it.")
                .replace("%1", &system.join(" ")),
        );
    }
    if !d.pluggable {
        return Some(tr("Ferry only writes to removable drives."));
    }
    // LVM or RAID on a stick can't be taken down from here; the user closes it first.
    if let Some(b) = family
        .iter()
        .find(|b| !matches!(b.kind.as_str(), "disk" | "part" | "crypt"))
    {
        return Some(
            tr("Something on this drive is still in use (%1); close it first.")
                .replace("%1", &b.path),
        );
    }
    None
}

/// The drive's /dev/disk/by-id link: a name tied to the physical drive (model and serial), not
/// to the order drives were plugged in. None when the drive has none. Reads /dev, so call it
/// off the UI thread.
pub fn stable_path(disk: &str) -> Option<String> {
    let dir = Path::new("/dev/disk/by-id");
    let target = std::fs::canonicalize(disk).ok()?;
    let names: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| !n.contains("-part"))
        .filter(|n| std::fs::canonicalize(dir.join(n)).ok().as_ref() == Some(&target))
        .collect();
    best_id(names).map(|n| dir.join(n).to_string_lossy().into_owned())
}

/// Of a drive's by-id names, the one that names it best: model and serial first, since cheap
/// USB bridges often report the same placeholder WWN (wwn-0x5000000000000001, scsi-3500…),
/// which two different sticks could share.
fn best_id(mut names: Vec<String>) -> Option<String> {
    let rank = |n: &str| {
        ["usb-", "mmc-", "ata-", "nvme-"]
            .iter()
            .position(|p| n.starts_with(p))
            .unwrap_or(4)
    };
    names.sort_by_key(|n| (rank(n), n.clone()));
    names.into_iter().next()
}

/// Writes `image` to the whole drive at `stable` (its /dev/disk/by-id link, from
/// `candidates`), verifies it, and says what happened. The drive is checked again here, since
/// the dialog may have sat open while drives were swapped; writing goes through the by-id link,
/// so another drive that took the old /dev/sdX name can't receive it. dd and the read-back run
/// as root through one pkexec call, so the password is asked once.
pub fn write(image: &Path, stable: &str) -> Result<String, String> {
    let disk = std::fs::canonicalize(stable)
        .map_err(|_| tr("The drive isn't connected anymore."))?
        .to_string_lossy()
        .into_owned();
    let blocks = blocks();
    if let Some(why) = refusal(&disk, &blocks) {
        return Err(why);
    }
    // Whatever the desktop mounted from the drive would be trashed mid-write: unmount it all,
    // deepest first, then close unlocked LUKS containers so no mapping still points into it.
    let d = blocks
        .iter()
        .find(|b| b.path == disk)
        .ok_or_else(|| tr("The drive isn't connected anymore."))?;
    let family = family(d, &blocks);
    // What was unmounted, so a write that never started (the password prompt cancelled, an
    // unmount refused halfway) can mount it back and leave the drive as it was found.
    let mut unmounted: Vec<&str> = Vec::new();
    let remount = |unmounted: &[&str]| {
        for block in unmounted.iter().rev() {
            let _ = devices::mount(block);
        }
    };
    for b in family.iter().rev().filter(|b| !b.mounts.is_empty()) {
        if let Err(e) = devices::unmount(&b.path) {
            remount(&unmounted);
            return Err(e);
        }
        unmounted.push(&b.path);
    }
    // shortcut: a LUKS container locked here stays locked if the write doesn't start; it would
    // need the passphrase again, which Ferry doesn't keep.
    for b in family.iter().rev().filter(|b| b.kind == "crypt") {
        if let Some(container) = b
            .parent
            .as_deref()
            .and_then(|k| blocks.iter().find(|x| x.kname == k))
        {
            devices::lock(&container.path)?;
        }
    }
    write_checked(image, stable).map_err(|(message, untouched)| {
        if untouched {
            remount(&unmounted);
        }
        message
    })
}

/// The root half of `write`: dd the image onto `target` and read it back, once `write` has
/// made sure `target` is a drive that may take it.
/// Writes and verifies in one pkexec run. The error says whether the drive was left untouched:
/// pkexec exits 126 or 127 when the password prompt was cancelled or refused, before dd ran.
fn write_checked(image: &Path, target: &str) -> Result<String, (String, bool)> {
    let size = std::fs::metadata(image)
        .map_err(|e| (format!("{}: {e}", image.display()), true))?
        .len();
    let name = image
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // The paths and size travel as arguments, never inside the script. nocreat: if the drive
    // vanished, dd fails instead of making a file in /dev. head -c reads back exactly the
    // image's length, so the checksums compare like with like.
    let out = Command::new("pkexec")
        .args([
            "sh",
            "-c",
            r#"dd if="$1" of="$2" bs=4M conv=fsync,nocreat status=none \
               && head -c "$3" "$2" | sha256sum && sha256sum < "$1""#,
            "ferry",
        ])
        .arg(image)
        .arg(target)
        .arg(size.to_string())
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| (format!("pkexec: {e}"), true))?;
    if !out.status.success() {
        let untouched = matches!(out.status.code(), Some(126 | 127));
        return Err((failure(&out.stderr, "dd"), untouched));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let sums: Vec<&str> = text
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .collect();
    if sums.len() != 2 || sums[0] != sums[1] {
        return Err((
            tr("The disk's contents don't match the image. Try writing it again."),
            false,
        ));
    }
    Ok(tr("Wrote %1 and verified").replace("%1", &name))
}

/// The whole disks that could take an image, each with its refusal reason when it can't.
/// Built from what the sidebar sees: a device's `disk` is the whole disk its partitions sit
/// on, and a device without one is itself a disk, so several partitions of one stick collapse
/// into a single candidate. Each candidate's `disk` is set to the drive's stable link
/// (`stable_path`, passed in as `stable` so tests needn't touch /dev); a drive without one is
/// refused, since it couldn't be told apart from whatever takes its name later.
pub fn candidates(
    devices: &[devices::Device],
    blocks: &[Block],
    stable: impl Fn(&str) -> Option<String>,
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
        let id = stable(&block);
        let why = refusal(&block, blocks).or_else(|| {
            id.is_none().then(|| {
                tr("Ferry can't tell this drive apart from others, so it won't write to it.")
            })
        });
        // A Device standing for the disk itself, so the dialog reads it like any other device:
        // what it's called, how big, whether it can be written to.
        let disk_dev = devices::Device {
            name: d.name.clone(),
            kind: d.kind,
            mount: None,
            block: Some(block),
            disk: id,
            fstype: String::new(),
            size: d.size,
            used: None,
            detail: d.detail.clone(),
            removable: d.removable,
        };
        out.push((disk_dev, why));
    }
    out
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

    /// lsblk's view of this kind of machine: the system on LUKS + btrfs on an NVMe disk, its
    /// ESP at /boot, a USB stick the desktop mounted, and a second internal disk.
    const LSBLK: &str = r#"{"blockdevices": [
        {"path":"/dev/nvme0n1","kname":"nvme0n1","pkname":null,"type":"disk","rm":false,"hotplug":false,"tran":"nvme","mountpoints":[null]},
        {"path":"/dev/nvme0n1p1","kname":"nvme0n1p1","pkname":"nvme0n1","type":"part","rm":false,"hotplug":false,"tran":"nvme","mountpoints":["/boot"]},
        {"path":"/dev/nvme0n1p2","kname":"nvme0n1p2","pkname":"nvme0n1","type":"part","rm":false,"hotplug":false,"tran":"nvme","mountpoints":[null]},
        {"path":"/dev/mapper/root","kname":"dm-0","pkname":"nvme0n1p2","type":"crypt","rm":false,"hotplug":false,"tran":null,"mountpoints":["/home","/"]},
        {"path":"/dev/sda","kname":"sda","pkname":null,"type":"disk","rm":false,"hotplug":true,"tran":"usb","mountpoints":[null]},
        {"path":"/dev/sda1","kname":"sda1","pkname":"sda","type":"part","rm":false,"hotplug":true,"tran":null,"mountpoints":["/run/media/u/STICK"]},
        {"path":"/dev/sdb","kname":"sdb","pkname":null,"type":"disk","rm":"0","hotplug":"0","tran":"sata","mountpoints":[null],
         "children":[{"path":"/dev/sdb1","kname":"sdb1","pkname":"sdb","type":"part","rm":"0","hotplug":"0","tran":null,"mountpoints":["/mnt/data"]}]},
        {"path":"/dev/sdc","kname":"sdc","pkname":null,"type":"disk","rm":"1","hotplug":"1","tran":"usb","mountpoints":[null]},
        {"path":"/dev/sdc1","kname":"sdc1","pkname":"sdc","type":"part","rm":"1","hotplug":"1","tran":null,"mountpoints":[null]},
        {"path":"/dev/mapper/luks-x","kname":"dm-1","pkname":"sdc1","type":"crypt","rm":false,"hotplug":false,"tran":null,"mountpoints":["[SWAP]"]}
    ]}"#;

    #[test]
    fn parses_flat_and_nested_lsblk() {
        let blocks = parse_blocks(LSBLK);
        assert_eq!(blocks.len(), 11);
        let sdb1 = blocks.iter().find(|b| b.path == "/dev/sdb1").unwrap();
        assert_eq!(sdb1.parent.as_deref(), Some("sdb"));
        assert_eq!(sdb1.mounts, ["/mnt/data"]);
        // A USB stick that only says hotplug (rm is false) still counts as pluggable.
        assert!(
            blocks
                .iter()
                .find(|b| b.path == "/dev/sda")
                .unwrap()
                .pluggable
        );
        assert!(
            !blocks
                .iter()
                .find(|b| b.path == "/dev/nvme0n1")
                .unwrap()
                .pluggable
        );
    }

    #[test]
    fn refuses_a_system_on_luks_found_through_the_mapping() {
        let blocks = parse_blocks(LSBLK);
        let why = refusal("/dev/nvme0n1", &blocks).unwrap();
        // / and /home are found through /dev/mapper/root, not only /boot.
        assert!(why.contains("/home") && why.contains("/boot"), "{why}");
        // Even with /boot elsewhere (an ESP at /efi on another disk), the root still refuses.
        let no_boot: Vec<Block> = blocks
            .into_iter()
            .filter(|b| b.path != "/dev/nvme0n1p1")
            .collect();
        assert!(refusal("/dev/nvme0n1", &no_boot).unwrap().contains("/home"));
    }

    #[test]
    fn refuses_internal_disks_and_anything_mounted_outside_media() {
        let blocks = parse_blocks(LSBLK);
        assert!(refusal("/dev/sdb", &blocks).unwrap().contains("/mnt/data"));
        // A partition is never a target: only whole disks.
        assert!(refusal("/dev/sda1", &blocks).is_some());
        // Active swap on an unlocked stick is the system's too.
        assert!(refusal("/dev/sdc", &blocks).unwrap().contains("[SWAP]"));
        // A drive that is gone is refused, not assumed fine.
        assert!(refusal("/dev/sdz", &blocks).is_some());
    }

    #[test]
    fn prefers_the_by_id_name_with_a_serial() {
        let names = [
            "scsi-35000000000000001",
            "usb-Micron_CT1000X10PROSSD9_2424E8CAC5B3-0:0",
            "wwn-0x5000000000000001",
        ];
        assert_eq!(
            best_id(names.iter().map(|s| s.to_string()).collect()).as_deref(),
            Some("usb-Micron_CT1000X10PROSSD9_2424E8CAC5B3-0:0")
        );
        assert_eq!(best_id(Vec::new()), None);
    }

    #[test]
    fn offers_a_usb_stick_the_desktop_mounted() {
        let blocks = parse_blocks(LSBLK);
        assert_eq!(refusal("/dev/sda", &blocks), None);
    }

    #[test]
    fn collapses_a_sticks_partitions_and_needs_a_stable_name() {
        let blocks = parse_blocks(LSBLK);
        let devs = vec![
            device("/dev/sda1", Some("/dev/sda"), true),
            device("/dev/sda2", Some("/dev/sda"), true),
            device("/dev/sdb1", Some("/dev/sdb"), false),
        ];
        let stable = |d: &str| (d == "/dev/sda").then(|| "/dev/disk/by-id/usb-Stick_1".to_string());
        let out = candidates(&devs, &blocks, stable);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].0.block.as_deref(), Some("/dev/sda"));
        assert_eq!(
            out[0].0.disk.as_deref(),
            Some("/dev/disk/by-id/usb-Stick_1")
        );
        assert_eq!(out[0].1, None);
        assert!(out[1].1.is_some());
        // The same stick with no by-id link can't be told apart from a later one: refused.
        let out = candidates(&devs[..1], &blocks, |_| None);
        assert!(out[0].1.is_some());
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
        // Not a whole number of MiB, so a read-back that rounds up would fail the verify.
        let data: Vec<u8> = (0..3_000_001u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&image, &data).unwrap();
        // A loop device has no by-id link; its own path stands in. Loop devices aren't
        // pluggable, so this calls the writing half directly rather than through refusal.
        let msg = write_checked(&image, &block).expect("writes and verifies");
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
