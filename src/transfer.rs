// Copying and moving files: every paste, drop and move (and their undo) goes through `run`, on a
// thread of its own. An item is written under a hidden name beside its destination and renamed
// into place once complete, so a cancelled or failed copy never looks like a finished one, and a
// move deletes the original only after its copy is whole and on the drive.

use std::collections::{HashMap, HashSet};
use std::ffi::CString;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileExt, FileTypeExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use crate::files;
use crate::i18n::tr;

/// Files below this are copied several at a time; larger ones already keep the drive busy.
const SMALL: u64 = 1 << 20;
/// How much is copied between looks at pause and cancel.
const CHUNK: usize = 8 << 20;
/// What counting one file adds to the bar, so thousands of tiny files move it too.
const FILE_WEIGHT: u64 = 16 << 10;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Stage {
    Counting,
    /// Another transfer is using the same drive.
    Waiting,
    Copying,
    /// Everything is written; the drive is still catching up.
    Finishing,
}

const RUN: u8 = 0;
const PAUSE: u8 = 1;
const CANCEL: u8 = 2;

/// What the window shows of a transfer, and its pause and cancel buttons.
pub struct Progress {
    pub bytes: AtomicU64,
    pub total_bytes: AtomicU64,
    pub files: AtomicU64,
    pub total_files: AtomicU64,
    stage: Mutex<Stage>,
    current: Mutex<String>,
    control: AtomicU8,
    drives: Mutex<Vec<String>>,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            bytes: AtomicU64::new(0),
            total_bytes: AtomicU64::new(0),
            files: AtomicU64::new(0),
            total_files: AtomicU64::new(0),
            stage: Mutex::new(Stage::Counting),
            current: Mutex::default(),
            control: AtomicU8::new(RUN),
            drives: Mutex::default(),
        }
    }
}

impl Progress {
    pub fn stage(&self) -> Stage {
        *self.stage.lock().unwrap()
    }

    fn set_stage(&self, stage: Stage) {
        *self.stage.lock().unwrap() = stage;
    }

    /// The file being copied.
    pub fn current(&self) -> String {
        self.current.lock().unwrap().clone()
    }

    pub fn fraction(&self) -> f32 {
        let part = self.bytes.load(Relaxed) + self.files.load(Relaxed) * FILE_WEIGHT;
        let whole = self.total_bytes.load(Relaxed) + self.total_files.load(Relaxed) * FILE_WEIGHT;
        (part as f64 / whole.max(1) as f64).min(1.0) as f32
    }

    pub fn paused(&self) -> bool {
        self.control.load(Relaxed) == PAUSE
    }

    /// Pauses or resumes; a cancelled transfer stays cancelled.
    pub fn toggle_pause(&self) {
        let set = |from, to| {
            self.control
                .compare_exchange(from, to, Relaxed, Relaxed)
                .is_ok()
        };
        let _ = set(RUN, PAUSE) || set(PAUSE, RUN);
    }

    pub fn cancel(&self) {
        self.control.store(CANCEL, Relaxed);
    }

    pub fn cancelled(&self) -> bool {
        self.control.load(Relaxed) == CANCEL
    }

    /// Sits out a pause; an error once cancelled.
    fn check(&self) -> io::Result<()> {
        while self.paused() {
            std::thread::sleep(Duration::from_millis(50));
        }
        if self.cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        Ok(())
    }
}

/// The transfers that take turns: two at once on one drive are slower than one after the other.
#[derive(Default)]
pub struct Line(Mutex<Vec<Arc<Progress>>>);

struct Turn<'a>(&'a Line, Arc<Progress>);

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0
            .0
            .lock()
            .unwrap()
            .retain(|p| !Arc::ptr_eq(p, &self.1));
    }
}

impl Line {
    /// Waits until no transfer that came earlier is using one of the same drives. A paused one
    /// lets the others pass.
    fn wait(&self, p: &Arc<Progress>, drives: Vec<String>) -> io::Result<Turn<'_>> {
        *p.drives.lock().unwrap() = drives.clone();
        self.0.lock().unwrap().push(p.clone());
        let turn = Turn(self, p.clone());
        loop {
            p.check()?;
            let busy = self
                .0
                .lock()
                .unwrap()
                .iter()
                .take_while(|q| !Arc::ptr_eq(q, p))
                .any(|q| {
                    !q.paused() && q.drives.lock().unwrap().iter().any(|d| drives.contains(d))
                });
            if !busy {
                return Ok(turn);
            }
            p.set_stage(Stage::Waiting);
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

pub enum Plan {
    /// Into a folder; names already taken there are asked about.
    Into { paths: Vec<PathBuf>, dir: PathBuf },
    /// Each to its own exact path, for undo and redo.
    Exact(Vec<(PathBuf, PathBuf)>),
}

/// One side of a name clash, as the question shows it.
pub struct Side {
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

impl Side {
    fn of(m: &Metadata) -> Self {
        Side {
            is_dir: m.is_dir(),
            size: m.len(),
            modified: m.modified().ok(),
        }
    }
}

pub struct Clash {
    pub dest: PathBuf,
    pub new: Side,
    pub old: Side,
    /// False when what holds the name contains the very item being pasted.
    pub can_replace: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Choice {
    KeepBoth,
    Replace,
    Skip,
}

/// What a transfer did. The pairs are (source, actual destination): the truth for undo.
#[derive(Default, Debug)]
pub struct Report {
    pub moved: Vec<(PathBuf, PathBuf)>,
    /// Copies, and moves whose original had to stay.
    pub copied: Vec<(PathBuf, PathBuf)>,
    /// Paths whose old file went to the trash to make room.
    pub replaced: Vec<PathBuf>,
    pub errors: Vec<String>,
}

struct Item {
    src: PathBuf,
    dest: PathBuf,
    replace: bool,
}

struct Node {
    from: PathBuf,
    to: PathBuf,
    meta: Metadata,
}

/// Everything below one item, counted before copying starts.
struct Tree {
    item: Item,
    temp: PathBuf,
    /// Parents before their children.
    dirs: Vec<Node>,
    files: Vec<Node>,
    /// Further names of a file already in `files`, with that file's copy.
    links: Vec<(Node, PathBuf)>,
    /// Something in it couldn't be copied, so a move must leave the original alone.
    incomplete: AtomicBool,
}

type Ask<'a> = &'a dyn Fn(Vec<Clash>) -> Option<Vec<Choice>>;
type Trash = fn(&[PathBuf]) -> Result<(), String>;

struct Run<'a> {
    p: &'a Progress,
    cut: bool,
    trash: Trash,
    report: Mutex<Report>,
    /// Destinations this run already filled: a second item of the same name never replaces them.
    placed: Mutex<HashSet<PathBuf>>,
    /// Finished copies whose originals are deleted once the drive has everything.
    leaving: Mutex<Vec<(&'a Tree, PathBuf)>>,
    workers: usize,
    /// Set for drives that get unplugged: the bar only counts what they really hold.
    flush: bool,
    unflushed: AtomicU64,
    flush_every: AtomicU64,
    /// Set when going on is pointless, such as a full drive.
    stop: AtomicBool,
}

/// Copies or moves what `plan` says. `ask` settles name clashes (None gives up) and is only
/// called when there are any; `trash` takes away what gets replaced.
pub fn run(
    plan: Plan,
    cut: bool,
    p: &Arc<Progress>,
    line: &Line,
    ask: Ask,
    trash: Trash,
) -> Report {
    let mut report = Report::default();
    let Some(items) = resolve(plan, cut, &mut report, ask) else {
        p.cancel();
        return report;
    };
    let mut run = Run {
        p,
        cut,
        trash,
        report: Mutex::new(report),
        placed: Mutex::default(),
        leaving: Mutex::default(),
        workers: 1,
        flush: false,
        unflushed: AtomicU64::new(0),
        flush_every: AtomicU64::new(32 << 20),
        stop: AtomicBool::new(false),
    };
    let mut trees = Vec::new();
    for item in items {
        if p.check().is_err() {
            break;
        }
        // On one filesystem a move is only a rename.
        if let Some(item) = if cut { run.rename(item) } else { Some(item) } {
            trees.extend(run.count(item, trees.len()));
        }
    }
    let Some(dir) = trees.first().and_then(|t| t.item.dest.parent()) else {
        return run.report.into_inner().unwrap();
    };
    let dir = dir.to_path_buf();
    // shortcut: undo can put items into several folders; the first one's drive stands for all.
    let to = drive(&dir);
    let mut from: Vec<Drive> = Vec::new();
    let mut parents = HashSet::new();
    for t in &trees {
        if let Some(parent) = t.item.src.parent()
            && parents.insert(parent)
        {
            from.push(drive(parent));
        }
    }
    let clones = to.clones && from.iter().all(|d| d.key == to.key);
    // Seeking between many files at once slows a spinning disk down.
    run.workers = if to.spins || from.iter().any(|d| d.spins) {
        1
    } else {
        std::thread::available_parallelism().map_or(4, |n| n.get().min(8))
    };
    run.flush = to.external;
    let total = p.total_bytes.load(Relaxed);
    if !clones
        && !to.compresses
        && let Some(free) = files::free_space(&dir)
        && free < total
    {
        run.report.lock().unwrap().errors.push(
            tr("Not enough space: %1 needed, %2 free")
                .replace("%1", &files::human_size(total))
                .replace("%2", &files::human_size(free)),
        );
        return run.report.into_inner().unwrap();
    }
    // Something small, or a copy that only shares blocks, doesn't sit behind a long one.
    let quick = clones || (total < 64 << 20 && p.total_files.load(Relaxed) < 2000);
    let mut turn = None;
    if !quick {
        let drives = from.into_iter().map(|d| d.key).chain([to.key]).collect();
        match line.wait(p, drives) {
            Ok(t) => turn = Some(t),
            Err(_) => return run.report.into_inner().unwrap(),
        }
    }
    p.set_stage(Stage::Copying);
    let report = run.copy(&trees, &dir);
    drop(turn);
    report
}

/// Decides where each source goes, asking about names that are taken. None when the user gives up.
fn resolve(plan: Plan, cut: bool, report: &mut Report, ask: Ask) -> Option<Vec<Item>> {
    let (paths, dir) = match plan {
        Plan::Exact(pairs) => {
            return Some(
                pairs
                    .into_iter()
                    .map(|(src, dest)| Item {
                        src,
                        dest,
                        replace: false,
                    })
                    .collect(),
            );
        }
        Plan::Into { paths, dir } => (paths, dir),
    };
    // Compared by real paths: a folder reached through a link is still the same folder.
    let real_dir = dir.canonicalize().unwrap_or_else(|_| dir.clone());
    let mut items: Vec<Item> = Vec::new();
    let mut clashes = Vec::new();
    let mut clashing = Vec::new();
    for src in paths {
        let (Some(name), Some(parent)) = (src.file_name(), src.parent()) else {
            continue;
        };
        let name = name.to_os_string();
        let real_parent = parent.canonicalize().unwrap_or_else(|_| parent.into());
        let real = real_parent.join(&name);
        let meta = match src.symlink_metadata() {
            Ok(m) => m,
            Err(e) => {
                report.errors.push(explain(&src, &e));
                continue;
            }
        };
        if meta.is_dir() && real_dir.starts_with(&real) {
            report
                .errors
                .push(tr("Can't put %1 inside itself").replace("%1", &name.to_string_lossy()));
            continue;
        }
        let mut dest = dir.join(&name);
        if real_parent == real_dir {
            if cut {
                continue;
            }
            // Copying where it already is makes a duplicate; there is nothing to ask.
            dest = files::unique_name(&dir, &name.to_string_lossy());
        } else if let Ok(old) = dest.symlink_metadata() {
            clashes.push(Clash {
                dest: dest.clone(),
                new: Side::of(&meta),
                old: Side::of(&old),
                can_replace: !real.starts_with(real_dir.join(&name)),
            });
            clashing.push(items.len());
        }
        items.push(Item {
            src,
            dest,
            replace: false,
        });
    }
    if clashes.is_empty() {
        return Some(items);
    }
    let can: Vec<bool> = clashes.iter().map(|c| c.can_replace).collect();
    let choices = ask(clashes)?;
    let mut skip = HashSet::new();
    for (n, &i) in clashing.iter().enumerate() {
        match choices.get(n) {
            Some(Choice::Replace) => items[i].replace = can[n],
            Some(Choice::KeepBoth) => {}
            Some(Choice::Skip) | None => {
                skip.insert(i);
            }
        }
    }
    let mut i = 0;
    items.retain(|_| {
        i += 1;
        !skip.contains(&(i - 1))
    });
    Some(items)
}

impl<'a> Run<'a> {
    fn error(&self, message: String) {
        let mut report = self.report.lock().unwrap();
        // A drive pulled out mid-copy fails for every file left; nobody reads them all.
        if report.errors.len() < 1000 {
            report.errors.push(message);
        }
    }

    /// Whether to go on with the next file.
    fn going(&self) -> bool {
        !self.stop.load(Relaxed) && self.p.check().is_ok()
    }

    /// Notes a failed file; a full or vanished drive stops the whole run.
    fn failed(&self, path: &Path, e: &io::Error) {
        if e.kind() == io::ErrorKind::Interrupted {
            return;
        }
        let fatal = matches!(
            e.raw_os_error(),
            Some(libc::ENOSPC | libc::EDQUOT | libc::EROFS | libc::ENODEV | libc::ENOTCONN)
        );
        // Several workers can hit the full drive at once; it is one problem.
        if !(fatal && self.stop.swap(true, Relaxed)) {
            self.error(explain(path, e));
        }
    }

    /// Gives a finished item its name, first moving what it replaces to the trash. A name that is
    /// taken after all gets a number instead: nothing is ever overwritten.
    fn place(&self, made: &Path, item: &Item) -> io::Result<PathBuf> {
        let dir = item.dest.parent().unwrap_or(Path::new("/"));
        if item.replace
            && !self.placed.lock().unwrap().contains(&item.dest)
            && item.dest.symlink_metadata().is_ok()
        {
            match (self.trash)(std::slice::from_ref(&item.dest)) {
                Ok(()) => self.report.lock().unwrap().replaced.push(item.dest.clone()),
                Err(_) => self.error(
                    tr("%1 couldn't go to the trash, so both files were kept")
                        .replace("%1", &name_of(&item.dest)),
                ),
            }
        }
        let mut to = item.dest.clone();
        loop {
            match files::rename_no_replace(made, &to) {
                Ok(()) => {
                    self.placed.lock().unwrap().insert(to.clone());
                    return Ok(to);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    to = files::unique_name(dir, &name_of(&item.dest));
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Moves by renaming; gives the item back when it has to be copied to another filesystem.
    fn rename(&self, item: Item) -> Option<Item> {
        // With something to replace, step aside first: the old file must not go to the trash for
        // a move that then can't happen.
        let aside = temp(&item.dest, usize::MAX);
        let result = if item.replace {
            files::rename_no_replace(&item.src, &aside).and_then(|()| {
                self.place(&aside, &item).inspect_err(|_| {
                    let _ = files::rename_no_replace(&aside, &item.src);
                })
            })
        } else {
            self.place(&item.src, &item)
        };
        match result {
            Ok(to) => self.report.lock().unwrap().moved.push((item.src, to)),
            Err(e) if e.raw_os_error() == Some(libc::EXDEV) => return Some(item),
            Err(e) => self.error(explain(&item.src, &e)),
        }
        None
    }

    /// Lists everything in an item and adds it to the totals.
    fn count(&self, item: Item, n: usize) -> Option<Tree> {
        let root = match item.src.symlink_metadata() {
            Ok(m) => m,
            Err(e) => {
                self.error(explain(&item.src, &e));
                return None;
            }
        };
        let mut tree = Tree {
            temp: temp(&item.dest, n),
            item,
            dirs: Vec::new(),
            files: Vec::new(),
            links: Vec::new(),
            incomplete: AtomicBool::new(false),
        };
        let mut seen: HashMap<(u64, u64), PathBuf> = HashMap::new();
        let mut left = vec![Node {
            from: tree.item.src.clone(),
            to: tree.temp.clone(),
            meta: root,
        }];
        while let Some(node) = left.pop() {
            if !node.meta.is_dir() {
                self.p.total_files.fetch_add(1, Relaxed);
                let id = (node.meta.dev(), node.meta.ino());
                if node.meta.nlink() > 1
                    && let Some(first) = seen.get(&id)
                {
                    tree.links.push((node, first.clone()));
                    continue;
                }
                if node.meta.nlink() > 1 {
                    seen.insert(id, node.to.clone());
                }
                if node.meta.is_file() {
                    self.p.total_bytes.fetch_add(node.meta.len(), Relaxed);
                }
                tree.files.push(node);
                continue;
            }
            // Cancelled while counting: `copy` won't start, so a half list does no harm.
            if self.p.check().is_err() {
                break;
            }
            let children = fs::read_dir(&node.from).and_then(|d| {
                d.map(|e| {
                    let e = e?;
                    Ok(Node {
                        from: e.path(),
                        to: node.to.join(e.file_name()),
                        meta: e.metadata()?,
                    })
                })
                .collect::<io::Result<Vec<_>>>()
            });
            match children {
                Ok(c) => left.extend(c),
                Err(e) => {
                    tree.incomplete.store(true, Relaxed);
                    self.error(explain(&node.from, &e));
                }
            }
            tree.dirs.push(node);
        }
        Some(tree)
    }

    fn copy(self, trees: &'a [Tree], dir: &Path) -> Report {
        // Small loose files go several at a time, like the small files inside a folder.
        let (loose, rest): (Vec<&Tree>, Vec<&Tree>) = trees
            .iter()
            .partition(|t| t.dirs.is_empty() && t.files.iter().all(|f| f.meta.len() < SMALL));
        self.each(&loose, |t| self.item(t));
        for t in rest {
            if !self.going() {
                break;
            }
            self.item(t);
        }
        let leaving = std::mem::take(&mut *self.leaving.lock().unwrap());
        if !leaving.is_empty() || (self.flush && !self.p.cancelled()) {
            self.p.set_stage(Stage::Finishing);
            let flushed = File::open(dir).and_then(|d| flush(&d));
            if let Err(e) = &flushed {
                self.error(explain(dir, e));
            }
            for (tree, to) in leaving {
                let pair = (tree.item.src.clone(), to);
                let left = if flushed.is_ok() {
                    remove_original(tree)
                } else {
                    Left::Kept(None)
                };
                match left {
                    Left::Gone => self.report.lock().unwrap().moved.push(pair),
                    Left::Kept(why) => {
                        why.into_iter().for_each(|w| self.error(w));
                        self.report.lock().unwrap().copied.push(pair);
                    }
                    // Not recorded: undoing it would delete the only whole copy.
                    Left::Partly(why) => self.error(why),
                }
            }
        }
        self.report.into_inner().unwrap()
    }

    /// Runs `work` on each, on several threads when that helps.
    fn each<T: Sync>(&self, list: &[T], work: impl Fn(&T) + Sync) {
        let next = AtomicUsize::new(0);
        let go = || {
            while let Some(one) = list.get(next.fetch_add(1, Relaxed)) {
                if !self.going() {
                    break;
                }
                work(one);
            }
        };
        std::thread::scope(|s| {
            for _ in 1..self.workers.min(list.len().div_ceil(8)) {
                s.spawn(go);
            }
            go();
        });
    }

    /// Copies one item under its hidden name, then puts it in place.
    fn item(&self, tree: &'a Tree) {
        self.fill(tree);
        let made = tree.temp.symlink_metadata().is_ok();
        if !self.going() || !made {
            return discard(&tree.temp);
        }
        match self.place(&tree.temp, &tree.item) {
            Ok(to) if self.cut && !tree.incomplete.load(Relaxed) => {
                self.leaving.lock().unwrap().push((tree, to));
            }
            Ok(to) => {
                let pair = (tree.item.src.clone(), to);
                self.report.lock().unwrap().copied.push(pair);
            }
            Err(e) => {
                self.error(explain(&tree.item.dest, &e));
                discard(&tree.temp);
            }
        }
    }

    fn fill(&self, tree: &Tree) {
        let fail = |path: &Path, e: &io::Error| {
            tree.incomplete.store(true, Relaxed);
            self.failed(path, e);
        };
        for d in &tree.dirs {
            // Private until its contents are in; the real permissions come last.
            let made = std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700)
                .create(&d.to);
            if let Err(e) = made {
                return fail(&d.from, &e);
            }
        }
        let one = |n: &Node| {
            if let Err(e) = self.node(n) {
                fail(&n.from, &e);
            }
            self.p.files.fetch_add(1, Relaxed);
        };
        let (small, large): (Vec<&Node>, Vec<&Node>) =
            tree.files.iter().partition(|n| n.meta.len() < SMALL);
        self.each(&small, |n| one(n));
        for n in large {
            if !self.going() {
                return;
            }
            one(n);
        }
        for (n, first) in &tree.links {
            if !self.going() {
                return;
            }
            // Filesystems without hard links get a second copy.
            if fs::hard_link(first, &n.to).is_ok() {
                self.p.files.fetch_add(1, Relaxed);
            } else {
                one(n);
            }
        }
        for d in tree.dirs.iter().rev() {
            if let Ok(to) = File::open(&d.to) {
                set_meta(&to, &d.meta, File::open(&d.from).ok().as_ref());
            }
        }
    }

    /// Copies one file, link, or special file.
    fn node(&self, n: &Node) -> io::Result<()> {
        let kind = n.meta.file_type();
        if kind.is_file() {
            *self.p.current.lock().unwrap() = name_of(&n.from);
            let from = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&n.from)?;
            let to = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&n.to)?;
            return self
                .contents(&from, &to, &n.meta)
                .map(|()| set_meta(&to, &n.meta, Some(&from)))
                .inspect_err(|_| {
                    let _ = fs::remove_file(&n.to);
                });
        }
        let path = c_path(&n.to)?;
        if kind.is_symlink() {
            std::os::unix::fs::symlink(fs::read_link(&n.from)?, &n.to)?;
        } else {
            debug_assert!(
                kind.is_fifo()
                    || kind.is_socket()
                    || kind.is_char_device()
                    || kind.is_block_device()
            );
            // SAFETY: `path` is a valid NUL-terminated string.
            check(unsafe { libc::mknod(path.as_ptr(), n.meta.mode(), n.meta.rdev()) })?;
        }
        let _ = std::os::unix::fs::lchown(&n.to, Some(n.meta.uid()), Some(n.meta.gid()));
        // SAFETY: `path` and the two times live across the call.
        unsafe {
            libc::utimensat(
                libc::AT_FDCWD,
                path.as_ptr(),
                times(&n.meta).as_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            );
        }
        Ok(())
    }

    fn contents(&self, from: &File, to: &File, meta: &Metadata) -> io::Result<()> {
        let done = |n: u64| self.p.bytes.fetch_add(n, Relaxed);
        // Sharing the blocks is instant where the filesystem can (Btrfs, XFS).
        // SAFETY: both descriptors are open for the whole call.
        if unsafe { libc::ioctl(to.as_raw_fd(), libc::FICLONE, from.as_raw_fd()) } == 0 {
            done(meta.len());
            return Ok(());
        }
        let sparse = meta.blocks() * 512 < meta.len();
        let mut buffer = Vec::new();
        let mut at = 0u64;
        'file: loop {
            let mut end = u64::MAX;
            if sparse {
                // Only the parts that hold data are copied, so a disk image stays small.
                match seek(from, at, libc::SEEK_DATA) {
                    Ok(data) => {
                        done(data - at);
                        at = data;
                        end = seek(from, at, libc::SEEK_HOLE)?;
                    }
                    Err(e) if e.raw_os_error() == Some(libc::ENXIO) => break,
                    Err(_) => {}
                }
            }
            while at < end {
                self.p.check()?;
                let want = CHUNK.min((end - at).min(CHUNK as u64) as usize);
                let n = copy_part(from, to, at, want, &mut buffer)?;
                if n == 0 {
                    break 'file;
                }
                at += n;
                done(n);
                self.wrote(n, to)?;
            }
        }
        if sparse && at < meta.len() {
            to.set_len(meta.len())?;
            done(meta.len() - at);
        }
        Ok(())
    }

    /// Makes a removable drive really take what was written, every so often, so the bar doesn't
    /// race ahead into memory and then sit at the end.
    fn wrote(&self, n: u64, to: &File) -> io::Result<()> {
        let every = self.flush_every.load(Relaxed);
        if !self.flush || self.unflushed.fetch_add(n, Relaxed) + n < every {
            return Ok(());
        }
        self.unflushed.store(0, Relaxed);
        let start = Instant::now();
        flush(to)?;
        // About twice a second, whatever the drive's speed.
        let took = start.elapsed();
        if took < Duration::from_millis(200) {
            self.flush_every.store((every * 2).min(1 << 30), Relaxed);
        } else if took > Duration::from_secs(1) {
            self.flush_every.store((every / 2).max(4 << 20), Relaxed);
        }
        Ok(())
    }
}

/// What became of a moved item's original.
enum Left {
    Gone,
    Kept(Option<String>),
    Partly(String),
}

/// Deletes exactly what was copied, and nothing if any of it changed since.
fn remove_original(tree: &Tree) -> Left {
    let nodes = || tree.files.iter().chain(tree.links.iter().map(|(n, _)| n));
    let changed = nodes().find(|n| {
        !n.from.symlink_metadata().is_ok_and(|m| {
            (m.ino(), m.len(), m.mtime(), m.mtime_nsec())
                == (
                    n.meta.ino(),
                    n.meta.len(),
                    n.meta.mtime(),
                    n.meta.mtime_nsec(),
                )
        })
    });
    if let Some(n) = changed {
        return Left::Kept(Some(
            tr("%1 changed while it was being moved, so the original was kept")
                .replace("%1", &name_of(&n.from)),
        ));
    }
    let mut removed = false;
    for (path, is_dir) in nodes()
        .map(|n| (&n.from, false))
        .chain(tree.dirs.iter().rev().map(|d| (&d.from, true)))
    {
        // A folder that got a new file meanwhile isn't empty, and stays.
        let result = if is_dir {
            fs::remove_dir(path)
        } else {
            fs::remove_file(path)
        };
        match result {
            Ok(()) => removed = true,
            Err(e) if removed => return Left::Partly(explain(path, &e)),
            Err(e) => return Left::Kept(Some(explain(path, &e))),
        }
    }
    Left::Gone
}

/// A hidden name beside the destination, on the same filesystem.
fn temp(dest: &Path, n: usize) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let id = NEXT.fetch_add(1, Relaxed);
    dest.with_file_name(format!(".ferry-copy-{}-{id}-{n}", std::process::id()))
}

fn discard(temp: &Path) {
    match temp.symlink_metadata() {
        Ok(m) if m.is_dir() => drop(fs::remove_dir_all(temp)),
        Ok(_) => drop(fs::remove_file(temp)),
        Err(_) => {}
    }
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn explain(path: &Path, e: &io::Error) -> String {
    match e.raw_os_error() {
        Some(libc::ENOSPC | libc::EDQUOT) => tr("The drive is full"),
        Some(libc::EFBIG) => {
            tr("%1 is too big for this drive's format").replace("%1", &name_of(path))
        }
        _ => format!("{}: {e}", name_of(path)),
    }
}

fn check(result: libc::c_int) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn c_path(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
}

/// Waits until everything written to this file's filesystem is on the drive.
fn flush(on: &File) -> io::Result<()> {
    // SAFETY: the descriptor is open for the whole call.
    check(unsafe { libc::syncfs(on.as_raw_fd()) })
}

fn seek(file: &File, at: u64, whence: libc::c_int) -> io::Result<u64> {
    // SAFETY: the descriptor is open for the whole call.
    let r = unsafe { libc::lseek(file.as_raw_fd(), at as libc::off_t, whence) };
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(r as u64)
    }
}

/// Copies up to `want` bytes at `at`: inside the kernel when it can, through memory otherwise.
fn copy_part(
    from: &File,
    to: &File,
    at: u64,
    want: usize,
    buffer: &mut Vec<u8>,
) -> io::Result<u64> {
    // A buffer means the kernel already declined this file.
    if buffer.is_empty() {
        let (mut a, mut b) = (at as libc::off_t, at as libc::off_t);
        // SAFETY: the descriptors and both offsets live across the call.
        let n = unsafe {
            libc::copy_file_range(from.as_raw_fd(), &mut a, to.as_raw_fd(), &mut b, want, 0)
        };
        if n > 0 {
            return Ok(n as u64);
        }
        if n < 0 {
            let e = io::Error::last_os_error();
            if !matches!(
                e.raw_os_error(),
                Some(
                    libc::EXDEV
                        | libc::EINVAL
                        | libc::ENOSYS
                        | libc::EOPNOTSUPP
                        | libc::EPERM
                        | libc::ETXTBSY
                )
            ) {
                return Err(e);
            }
        }
        // Zero is the end of the file, or a kernel file that only plain reading can read.
        let left = from.metadata()?.len().saturating_sub(at);
        buffer.resize(left.clamp(4096, 1 << 20) as usize, 0);
    }
    let want = want.min(buffer.len());
    let n = loop {
        match from.read_at(&mut buffer[..want], at) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            other => break other?,
        }
    };
    to.write_all_at(&buffer[..n], at)?;
    Ok(n as u64)
}

fn times(m: &Metadata) -> [libc::timespec; 2] {
    [
        libc::timespec {
            tv_sec: m.atime(),
            tv_nsec: m.atime_nsec(),
        },
        libc::timespec {
            tv_sec: m.mtime(),
            tv_nsec: m.mtime_nsec(),
        },
    ]
}

/// Owner, attributes, permissions and dates, each as far as the filesystem and the user's rights
/// allow: a FAT stick keeps none of them, and that is no reason to fail the copy.
fn set_meta(to: &File, m: &Metadata, from: Option<&File>) {
    let fd = to.as_raw_fd();
    let mut mode = m.mode() & 0o7777;
    let owned = std::os::unix::fs::fchown(to, Some(m.uid()), Some(m.gid())).is_ok();
    if !owned {
        let _ = std::os::unix::fs::fchown(to, None, Some(m.gid()));
        // Running as its owner must not turn into running as whoever copied it.
        mode &= 0o1777;
    }
    if let Some(from) = from {
        copy_attributes(from, to);
    }
    // SAFETY: the descriptor and the times live across the calls.
    unsafe {
        libc::fchmod(fd, mode);
        libc::futimens(fd, times(m).as_ptr());
    }
}

/// Extended attributes, which include access lists. Ones the target can't hold are left out.
fn copy_attributes(from: &File, to: &File) {
    let (a, b) = (from.as_raw_fd(), to.as_raw_fd());
    // SAFETY: every pointer is to a live buffer of the length passed beside it, and names are
    // NUL-terminated.
    unsafe {
        // The new file may have inherited the folder's access list; the original's counts.
        for name in [c"system.posix_acl_access", c"system.posix_acl_default"] {
            libc::fremovexattr(b, name.as_ptr());
        }
        let size = libc::flistxattr(a, std::ptr::null_mut(), 0);
        if size <= 0 {
            return;
        }
        let mut names = vec![0u8; size as usize];
        let size = libc::flistxattr(a, names.as_mut_ptr().cast(), names.len());
        names.truncate(size.max(0) as usize);
        for name in names.split_inclusive(|&c| c == 0) {
            let name = name.as_ptr().cast();
            let size = libc::fgetxattr(a, name, std::ptr::null_mut(), 0);
            let mut value = vec![0u8; size.max(0) as usize];
            let size = libc::fgetxattr(a, name, value.as_mut_ptr().cast(), value.len());
            if size >= 0 {
                libc::fsetxattr(b, name, value.as_ptr().cast(), size as usize, 0);
            }
        }
    }
}

/// The drive a folder is on, as far as copying cares.
#[derive(Debug, Default)]
struct Drive {
    key: String,
    /// Plugged in over USB or otherwise removable.
    external: bool,
    spins: bool,
    /// The filesystem can share blocks between files.
    clones: bool,
    /// Files may take less room than their size, so free space says little.
    compresses: bool,
}

fn drive(path: &Path) -> Drive {
    let real = path.canonicalize().unwrap_or_else(|_| path.into());
    let mounts = fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let Some((source, at, kind)) = mount_of(&mounts, &real) else {
        return Drive::default();
    };
    let mut drive = Drive {
        key: source.clone(),
        clones: matches!(&*kind, "btrfs" | "xfs" | "bcachefs"),
        compresses: matches!(&*kind, "btrfs" | "bcachefs" | "zfs"),
        ..Default::default()
    };
    if !source.starts_with("/dev/") {
        // "tmpfs" names every tmpfs; a share's address names just that share.
        if !source.contains('/') {
            drive.key = at.to_string_lossy().into_owned();
        }
        return drive;
    }
    let sys = |name: &std::ffi::OsStr| Path::new("/sys/class/block").join(name).canonicalize();
    let device = Path::new(&source)
        .canonicalize()
        .unwrap_or_else(|_| source.clone().into());
    let Some(Ok(mut dir)) = device.file_name().map(sys) else {
        return drive;
    };
    // Encrypted and mapped volumes sit on a real device.
    while let Some(Ok(below)) = fs::read_dir(dir.join("slaves"))
        .ok()
        .and_then(|mut d| d.next())
    {
        match sys(&below.file_name()) {
            Ok(d) => dir = d,
            Err(_) => break,
        }
    }
    if dir.join("partition").exists() {
        dir.pop();
    }
    let flag = |file: &str| fs::read_to_string(dir.join(file)).is_ok_and(|s| s.trim() == "1");
    drive.key = name_of(&dir);
    drive.external = flag("removable") || dir.to_string_lossy().contains("/usb");
    drive.spins = flag("queue/rotational");
    drive
}

/// The (source, mount point, type) of the filesystem holding `path`: the deepest mount above it.
fn mount_of(mounts: &str, path: &Path) -> Option<(String, PathBuf, String)> {
    mounts
        .lines()
        .filter_map(|line| {
            let mut f = line.split(' ');
            let source = crate::devices::unescape(f.next()?);
            let at = PathBuf::from(crate::devices::unescape(f.next()?));
            Some((source, at, f.next()?.to_owned()))
        })
        .filter(|(_, at, _)| path.starts_with(at))
        // The last of equals is the one mounted on top.
        .max_by_key(|(_, at, _)| at.components().count())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn temp_in(base: &Path, name: &str) -> PathBuf {
        let dir = base.join(format!("ferry-transfer-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join("dst")).unwrap();
        dir
    }

    fn dir(name: &str) -> PathBuf {
        temp_in(&std::env::temp_dir(), name)
    }

    /// Stands in for the desktop's trash, which a test must not fill.
    fn fake_trash(paths: &[PathBuf]) -> Result<(), String> {
        for p in paths {
            let to = p.parent().unwrap().parent().unwrap().join("trashed");
            fs::create_dir_all(&to).unwrap();
            fs::rename(p, to.join(p.file_name().unwrap())).unwrap();
        }
        Ok(())
    }

    fn no_trash(_: &[PathBuf]) -> Result<(), String> {
        Err("no trash here".into())
    }

    fn into(
        paths: &[PathBuf],
        dir: &Path,
        cut: bool,
        choice: Option<Choice>,
        trash: Trash,
    ) -> Report {
        let plan = Plan::Into {
            paths: paths.to_vec(),
            dir: dir.into(),
        };
        run(
            plan,
            cut,
            &Arc::default(),
            &Line::default(),
            &|c| Some(vec![choice.expect("no clash was expected"); c.len()]),
            trash,
        )
    }

    fn hidden(dir: &Path) -> usize {
        fs::read_dir(dir)
            .unwrap()
            .filter(|e| {
                let name = e.as_ref().unwrap().file_name();
                name.to_string_lossy().starts_with(".ferry-")
            })
            .count()
    }

    #[test]
    fn a_folder_is_copied_with_everything_about_it() {
        let d = dir("whole");
        let src = d.join("src/tree");
        fs::create_dir_all(src.join("empty")).unwrap();
        fs::create_dir_all(src.join("locked")).unwrap();
        fs::write(src.join("run.sh"), "#!/bin/sh").unwrap();
        fs::set_permissions(src.join("run.sh"), fs::Permissions::from_mode(0o751)).unwrap();
        fs::hard_link(src.join("run.sh"), src.join("same.sh")).unwrap();
        symlink("run.sh", src.join("link")).unwrap();
        symlink("nowhere", src.join("broken")).unwrap();
        fs::write(src.join("locked/in"), "in").unwrap();
        // Data after a large hole.
        let sparse = File::create(src.join("sparse")).unwrap();
        sparse.write_all_at(b"end", 50 << 20).unwrap();
        let big: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(src.join("big"), &big).unwrap();
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        File::open(src.join("big"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        fs::set_permissions(src.join("locked"), fs::Permissions::from_mode(0o555)).unwrap();
        File::open(&src).unwrap().set_modified(old).unwrap();

        let r = into(
            std::slice::from_ref(&src),
            &d.join("dst"),
            false,
            None,
            no_trash,
        );
        let to = d.join("dst/tree");
        assert_eq!(r.errors, [] as [String; 0]);
        assert_eq!(r.copied, [(src.clone(), to.clone())]);
        let meta = |p: &str| to.join(p).symlink_metadata().unwrap();
        assert!(meta("empty").is_dir());
        assert_eq!(meta("run.sh").mode() & 0o777, 0o751);
        assert_eq!(
            meta("run.sh").ino(),
            meta("same.sh").ino(),
            "still one file"
        );
        assert_eq!(fs::read_link(to.join("link")).unwrap(), Path::new("run.sh"));
        assert_eq!(
            fs::read_link(to.join("broken")).unwrap(),
            Path::new("nowhere")
        );
        assert_eq!(meta("locked").mode() & 0o777, 0o555);
        assert_eq!(fs::read(to.join("locked/in")).unwrap(), b"in");
        assert_eq!(fs::read(to.join("big")).unwrap(), big);
        assert_eq!(meta("big").modified().unwrap(), old);
        assert_eq!(to.metadata().unwrap().modified().unwrap(), old);
        assert_eq!(meta("sparse").len(), (50 << 20) + 3);
        assert!(
            meta("sparse").blocks() * 512 < 10 << 20,
            "the hole stays one"
        );
        assert_eq!(
            fs::read(to.join("sparse")).unwrap(),
            fs::read(src.join("sparse")).unwrap()
        );
        assert_eq!(hidden(&d.join("dst")), 0);
        for t in [&src, &to] {
            fs::set_permissions(t.join("locked"), fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn many_loose_files_all_arrive() {
        let d = dir("loose");
        let paths: Vec<PathBuf> = (0..500)
            .map(|i| {
                let p = d.join(format!("src/{i}"));
                fs::write(&p, i.to_string()).unwrap();
                p
            })
            .collect();
        let p = Arc::new(Progress::default());
        let plan = Plan::Into {
            paths,
            dir: d.join("dst"),
        };
        let r = run(plan, false, &p, &Line::default(), &|_| None, no_trash);
        assert_eq!((r.copied.len(), r.errors.len()), (500, 0));
        for i in 0..500 {
            let text = fs::read_to_string(d.join(format!("dst/{i}"))).unwrap();
            assert_eq!(text, i.to_string());
        }
        assert_eq!(p.fraction(), 1.0);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_taken_name_is_kept_replaced_or_skipped() {
        let d = dir("clash");
        let (src, dst) = (d.join("src/a.txt"), d.join("dst"));
        let read = |p: &str| fs::read_to_string(d.join(p)).ok();
        fs::write(&src, "new").unwrap();
        fs::write(dst.join("a.txt"), "old").unwrap();
        let paste =
            |choice, trash| into(std::slice::from_ref(&src), &dst, false, Some(choice), trash);

        assert!(paste(Choice::Skip, no_trash).copied.is_empty());
        assert_eq!(read("dst/a.txt").as_deref(), Some("old"));

        let r = paste(Choice::KeepBoth, no_trash);
        assert_eq!(r.copied[0].1, dst.join("a (1).txt"));
        assert_eq!(read("dst/a.txt").as_deref(), Some("old"));

        // No trash on that drive: the old file must survive, so both stay.
        let r = paste(Choice::Replace, no_trash);
        assert_eq!(r.copied[0].1, dst.join("a (2).txt"));
        assert_eq!((r.errors.len(), r.replaced.len()), (1, 0));
        assert_eq!(read("dst/a.txt").as_deref(), Some("old"));

        let r = paste(Choice::Replace, fake_trash);
        assert_eq!(r.copied[0].1, dst.join("a.txt"));
        assert_eq!(r.replaced, [dst.join("a.txt")]);
        assert_eq!(read("dst/a.txt").as_deref(), Some("new"));
        assert_eq!(read("trashed/a.txt").as_deref(), Some("old"));

        // A move replaces the same way.
        fs::write(&src, "newer").unwrap();
        let r = into(
            std::slice::from_ref(&src),
            &dst,
            true,
            Some(Choice::Replace),
            fake_trash,
        );
        assert_eq!(r.moved, [(src.clone(), dst.join("a.txt"))]);
        assert_eq!(read("dst/a.txt").as_deref(), Some("newer"));
        assert!(!src.exists());
        assert_eq!(hidden(&dst), 0);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn two_items_of_one_name_never_replace_each_other() {
        let d = dir("twins");
        fs::create_dir(d.join("src/b")).unwrap();
        let (one, two) = (d.join("src/x"), d.join("src/b/x"));
        fs::write(&one, "one").unwrap();
        fs::write(&two, "two").unwrap();
        fs::write(d.join("dst/x"), "old").unwrap();
        let r = into(
            &[one, two],
            &d.join("dst"),
            false,
            Some(Choice::Replace),
            fake_trash,
        );
        assert_eq!((r.copied.len(), r.replaced.len()), (2, 1));
        let mut got: Vec<String> = ["dst/x", "dst/x (1)", "trashed/x"]
            .iter()
            .map(|p| fs::read_to_string(d.join(p)).unwrap())
            .collect();
        got.sort();
        assert_eq!(got, ["old", "one", "two"]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn the_same_place_duplicates_and_a_folder_never_enters_itself() {
        let d = dir("same");
        let a = d.join("src/a.txt");
        fs::write(&a, "a").unwrap();
        symlink(d.join("src"), d.join("alias")).unwrap();
        // Also when the folder is reached through a link: replacing would trash the original.
        for (to, want) in [("src", "a (1).txt"), ("alias", "a (2).txt")] {
            let r = into(std::slice::from_ref(&a), &d.join(to), false, None, no_trash);
            assert_eq!(r.copied[0].1, d.join(to).join(want));
            let r = into(std::slice::from_ref(&a), &d.join(to), true, None, no_trash);
            assert!(r.moved.is_empty() && r.errors.is_empty() && a.exists());
        }
        fs::create_dir(d.join("src/sub")).unwrap();
        for to in ["src/sub", "alias/sub"] {
            let r = into(&[d.join("src")], &d.join(to), false, None, no_trash);
            assert_eq!((r.errors.len(), r.copied.len()), (1, 0));
        }
        // dst/box/box onto dst: what holds the name contains the source, so it can't be replaced.
        fs::create_dir_all(d.join("dst/box/box")).unwrap();
        let r = into(
            &[d.join("dst/box/box")],
            &d.join("dst"),
            true,
            Some(Choice::Replace),
            fake_trash,
        );
        assert_eq!(r.moved[0].1, d.join("dst/box (1)"));
        assert!(d.join("dst/box").exists() && r.replaced.is_empty());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn cancelling_leaves_no_trace_of_the_unfinished_item() {
        let d = dir("cancel");
        fs::write(d.join("src/a"), "a").unwrap();
        let p = Arc::new(Progress::default());
        p.toggle_pause();
        assert!(p.paused());
        let (q, from, to) = (p.clone(), d.join("src"), d.join("dst"));
        let worker = std::thread::spawn(move || {
            let plan = Plan::Into {
                paths: vec![from],
                dir: to,
            };
            run(plan, false, &q, &Line::default(), &|_| None, no_trash)
        });
        std::thread::sleep(Duration::from_millis(100));
        assert!(!worker.is_finished(), "a paused transfer waits");
        p.cancel();
        let r = worker.join().unwrap();
        assert!(r.copied.is_empty() && r.errors.is_empty());
        assert_eq!(fs::read_dir(d.join("dst")).unwrap().count(), 0);
        // Giving up on the question cancels too, before anything is touched.
        fs::write(d.join("dst/src"), "in the way").unwrap();
        let p = Arc::new(Progress::default());
        let plan = Plan::Into {
            paths: vec![d.join("src")],
            dir: d.join("dst"),
        };
        run(plan, true, &p, &Line::default(), &|_| None, no_trash);
        assert!(p.cancelled() && d.join("src/a").exists());
        fs::remove_dir_all(&d).unwrap();
    }

    /// A second filesystem to move to; None where the machine has only one.
    fn other_filesystem(d: &Path, name: &str) -> Option<PathBuf> {
        let shm = Path::new("/dev/shm");
        let differs = shm.metadata().ok()?.dev() != d.metadata().unwrap().dev();
        differs.then(|| temp_in(shm, name))
    }

    #[test]
    fn a_move_between_filesystems_removes_only_what_it_copied() {
        let d = dir("across");
        let Some(other) = other_filesystem(&d, "across") else {
            return;
        };
        fs::create_dir_all(d.join("src/t/deep")).unwrap();
        fs::write(d.join("src/t/deep/f"), "f").unwrap();
        let r = into(&[d.join("src/t")], &other.join("dst"), true, None, no_trash);
        assert_eq!(r.moved, [(d.join("src/t"), other.join("dst/t"))]);
        assert_eq!(fs::read(other.join("dst/t/deep/f")).unwrap(), b"f");
        assert!(!d.join("src/t").exists());

        // One file can't be read: the rest arrives, and the original stays whole.
        fs::create_dir_all(d.join("src/u")).unwrap();
        fs::write(d.join("src/u/ok"), "ok").unwrap();
        fs::write(d.join("src/u/secret"), "s").unwrap();
        fs::set_permissions(d.join("src/u/secret"), fs::Permissions::from_mode(0o000)).unwrap();
        if File::open(d.join("src/u/secret")).is_err() {
            let r = into(&[d.join("src/u")], &other.join("dst"), true, None, no_trash);
            assert_eq!(
                (r.moved.len(), r.copied.len(), r.errors.len()),
                (0, 1, 1),
                "{r:?}"
            );
            assert!(other.join("dst/u/ok").exists());
            assert!(d.join("src/u/ok").exists() && d.join("src/u/secret").exists());
        }
        fs::remove_dir_all(&d).unwrap();
        fs::remove_dir_all(&other).unwrap();
    }

    #[test]
    fn an_original_that_changed_is_not_deleted() {
        let d = dir("changed");
        let f = d.join("src/f");
        fs::write(&f, "one").unwrap();
        let p = Progress::default();
        let run = Run {
            p: &p,
            cut: true,
            trash: no_trash,
            report: Mutex::default(),
            placed: Mutex::default(),
            leaving: Mutex::default(),
            workers: 1,
            flush: false,
            unflushed: AtomicU64::new(0),
            flush_every: AtomicU64::new(1),
            stop: AtomicBool::new(false),
        };
        let item = Item {
            src: f.clone(),
            dest: d.join("dst/f"),
            replace: false,
        };
        let tree = run.count(item, 0).unwrap();
        fs::write(&f, "longer now").unwrap();
        assert!(matches!(remove_original(&tree), Left::Kept(Some(_))));
        assert_eq!(fs::read_to_string(&f).unwrap(), "longer now");
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn transfers_on_one_drive_take_turns() {
        let line = Line::default();
        let (a, b, c) = (Arc::default(), Arc::default(), Arc::default());
        let drives = |d: &str| vec![d.to_owned()];
        let first = line.wait(&a, drives("sda")).unwrap();
        // Another drive doesn't wait.
        let _other = line.wait(&c, drives("sdb")).unwrap();
        std::thread::scope(|s| {
            let second = s.spawn(|| line.wait(&b, drives("sda")).is_ok());
            std::thread::sleep(Duration::from_millis(150));
            assert!(!second.is_finished());
            assert_eq!(b.stage(), Stage::Waiting);
            drop(first);
            assert!(second.join().unwrap());
        });
    }

    #[test]
    fn finds_the_mount_a_path_is_on() {
        let mounts = "/dev/mapper/root / btrfs rw 0 0\n\
                      /dev/sdb1 /run/media/me/My\\040Stick exfat rw 0 0\n";
        let at = |p: &str| mount_of(mounts, Path::new(p)).unwrap().0;
        assert_eq!(at("/home/me"), "/dev/mapper/root");
        assert_eq!(at("/run/media/me/My Stick/a"), "/dev/sdb1");
    }
}
