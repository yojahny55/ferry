// The window: places on the left, the folder in the middle, a path bar on top and a status bar below.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Event, FontId, Galley, Key, Layout, Margin,
    Modifiers, Panel, Rect, RichText, ScrollArea, Sense, Stroke, TextEdit, Ui, Vec2,
    text::LayoutJob, vec2,
};

use crate::actions;
use crate::devices::{self, Device};
use crate::files::{self, Entry, Kind, SortKey};
use crate::gvfs;
use crate::i18n::{self, tr, trn};
use crate::keys;
use crate::search;
use crate::theme::{Palette, Theme};
use crate::transfer::{self, Choice, Clash, Plan, Stage};

const ROW: f32 = 28.0;
/// Sidebar rows are a little taller than file rows: fewer, and aimed at more often.
const PLACE_ROW: f32 = 32.0;
/// Icon-view tile width at 100% zoom; the height follows from the icon and two lines of name.
const TILE_WIDTH: f32 = 112.0;

enum Dialog {
    Rename {
        path: PathBuf,
        text: String,
        error: Option<String>,
    },
    /// Renaming many files at once: find/replace on their names, with a live preview.
    BulkRename {
        targets: Vec<PathBuf>,
        pattern: String,
        replacement: String,
        regex: bool,
        /// The plan for the current fields, computed on every change: shown as a preview.
        plan: Result<Vec<(PathBuf, PathBuf)>, String>,
    },
    NewFolder {
        text: String,
        error: Option<String>,
    },
    NewFile {
        text: String,
        error: Option<String>,
        /// What the new file is filled with, when a drop brought the text instead of a name:
        /// the dialog then asks for the name and writes this into the file.
        content: Option<String>,
    },
    Delete {
        paths: Vec<PathBuf>,
    },
    Help,
    /// Erasing a drive: which filesystem (an index into `devices::formats()`) and its name.
    Format {
        device: Device,
        fs: usize,
        label: String,
    },
    /// Unlocking a LUKS drive: its passphrase, typed here because udisksctl only reads it
    /// from a keyfile or terminal, never stdin.
    Unlock {
        device: Device,
        pass: String,
    },
    /// Opening an archive: what's inside (read in the background), and where to put it.
    Extract {
        path: PathBuf,
        listing: Option<Result<Vec<String>, String>>,
    },
    /// Properties of one or more files: facts, permissions and checksums.
    Properties(Box<Props>),
    /// Compressing: the archive's name and format (an index into `archive::formats()`).
    Compress {
        paths: Vec<PathBuf>,
        name: String,
        fs: usize,
        error: Option<String>,
    },
    /// Closing the editor (or quitting, when `quit`) with unsaved changes.
    Unsaved {
        quit: bool,
    },
    /// The file changed on disk after it was opened in the editor.
    ChangedOnDisk,
    /// Which installed app opens a file; `result` is (mime, apps) once the read finishes.
    OpenWith {
        path: PathBuf,
        result: Option<Result<(String, Vec<crate::openwith::App>), String>>,
        cursor: usize,
        always: bool,
    },
    /// Writing a disk image to a whole disk: the candidate disks with their refusal reasons,
    /// the highlighted one, and the disk's name the user types to confirm.
    AskWrite {
        image: PathBuf,
        disks: Vec<(Device, Option<String>)>,
        cursor: usize,
        typed: String,
    },
    /// Names a paste or drop found taken, asked about one at a time; `choices` holds the answers
    /// so far. Closing it without an answer cancels the transfer.
    Clash {
        question: Question,
        choices: Vec<Choice>,
        all: bool,
    },
    /// Quitting while files are being copied.
    StopTransfers,
}

/// A transfer waiting to hear what to do about names that are taken.
struct Question {
    id: u64,
    clashes: Vec<Clash>,
    reply: Sender<Vec<Choice>>,
}

/// A copy or move under way, as the panel above the status bar shows it.
struct Transfer {
    id: u64,
    title: String,
    progress: Arc<transfer::Progress>,
    started: Instant,
    /// Its name-clash question is still open, so it isn't doing anything yet.
    asking: bool,
    /// When the speed was last measured, the bytes done then, and the speed.
    sample: (Instant, u64, f64),
    /// The operation this takes back (true) or does again (false); None for a new one.
    reverses: Option<(bool, Op)>,
}

/// What to do once the editor's save finishes.
#[derive(Clone, Copy, PartialEq)]
enum AfterSave {
    Close,
    Quit,
}

enum Action {
    Go(PathBuf),
    Back,
    Forward,
    Up,
    Open,
    Trash,
    AskDelete,
    AskRename,
    /// Rename many files at once with find/replace; carries the selected paths.
    AskBulkRename(Vec<PathBuf>),
    AskNewFolder,
    AskNewFile,
    /// Search below the shown folder.
    Search,
    CloseSearch,
    /// Open a search result; `line` opens a contents match in the editor at that line.
    OpenFound {
        path: PathBuf,
        is_dir: bool,
        line: Option<u64>,
    },
    /// Show a file in its folder, selected.
    Reveal(PathBuf),
    /// Open a drive, mounting it first if it isn't.
    OpenDevice(Device),
    /// Ask for a locked LUKS drive's passphrase, then unlock it.
    AskUnlock(Device),
    Unmount(Device),
    Eject(Device),
    AskFormat(Device),
    /// Extract archives into `dest`, or beside themselves when it's None.
    Extract {
        paths: Vec<PathBuf>,
        dest: Option<PathBuf>,
    },
    /// Ask the desktop's folder picker where to extract archives.
    ExtractTo(Vec<PathBuf>),
    AskCompress,
    /// Show Properties for these paths.
    Properties(Vec<PathBuf>),
    /// Allow or stop running a file as a program.
    SetExecutable(PathBuf, u32, bool),
    Copy,
    Cut,
    Paste,
    Undo,
    Redo,
    PasteText(String),
    CopyPath,
    Terminal,
    /// Show or hide the split view's right pane.
    ToggleSplit,
    /// Move activity between the left (tab) and right (split) panes.
    SwitchPane,
    /// Open a new tab in the active pane's folder.
    NewTab,
    /// Close the tab at this index (quitting when it is the last one).
    CloseTab(usize),
    /// Move to the next or previous tab.
    NextTab,
    PrevTab,
    Refresh,
    ToggleHidden,
    SelectAll,
    AddPlaces(Vec<PathBuf>),
    /// Files dragged onto a folder inside the window: moved there, or copied with Ctrl held.
    DropInto {
        paths: Vec<PathBuf>,
        dir: PathBuf,
        copy: bool,
    },
    RemovePlace(PathBuf),
    /// Open in the built-in editor even if the file's type says otherwise.
    EditText(PathBuf),
    OpenExternal(PathBuf),
    /// Pick which installed app opens a file.
    OpenWith(PathBuf),
    /// Write a disk image (ISO, IMG) to a whole disk; carries the image's path.
    AskWrite(PathBuf),
    CloseEditor,
    /// Save the editor; `true` overwrites changes made on disk since it was opened.
    SaveEditor(bool),
    /// Run a user-defined action (an index into the scanned action list) on these paths.
    RunCustom {
        index: usize,
        paths: Vec<PathBuf>,
    },
}

/// Actions that read or write through the filesystem itself. On a GVfs location they get
/// one clear refusal up front; left alone, the syscalls behind them would each answer
/// "No such file or directory" for a URI. Navigation, selection, clipboard and opening
/// through `xdg-open` are deliberately not here — those work on URIs already.
fn disk_action(action: &Action) -> bool {
    matches!(
        action,
        Action::Trash
            | Action::AskDelete
            | Action::AskRename
            | Action::AskBulkRename(_)
            | Action::AskNewFolder
            | Action::AskNewFile
            | Action::Search
            | Action::Extract { .. }
            | Action::ExtractTo(_)
            | Action::AskCompress
            | Action::Properties(_)
            | Action::SetExecutable(..)
            | Action::Paste
            | Action::PasteText(_)
            | Action::Terminal
            | Action::Reveal(_)
            | Action::EditText(_)
            | Action::AskWrite(_)
            | Action::AddPlaces(_)
            | Action::RunCustom { .. }
    )
}

/// What is being dragged out of the folder view; `folders` is known from the listing, so the
/// sidebar never has to touch the disk to tell.
struct Dragged {
    paths: Vec<PathBuf>,
    folders: Vec<PathBuf>,
}

/// What a column's background read brings back per item: name, whether it is a folder, and
/// when it last changed and its size.
type ColumnEntry = (String, bool, Option<SystemTime>, u64);

/// A columns-view column's width before zoom, until it is dragged wider or narrower.
const COLUMN_WIDTH: f32 = 220.0;
/// The space between two columns, which is also what is dragged to resize the left one.
const COLUMN_GAP: f32 = 6.0;

/// What a text preview was made from; any difference means making it again.
#[derive(Clone, PartialEq)]
struct PreviewKey {
    path: PathBuf,
    modified: Option<SystemTime>,
    palette: Palette,
    size: f32,
}

/// `job` is `None` while the file is being read, and `Some(None)` when it isn't text.
struct TextPreview {
    key: PreviewKey,
    job: Option<Option<Arc<LayoutJob>>>,
}

/// Which pane a folder read belongs to: a tab by index, or the split's right pane.
#[derive(Clone, Copy, PartialEq)]
enum PaneId {
    Tab(usize),
    Split,
}

/// A folder read on a background thread.
struct Load {
    pane: PaneId,
    generation: u64,
    path: PathBuf,
    /// Set when the read went through `gio` for a GVfs location; the pane keeps it after.
    uri: Option<String>,
    select: Option<PathBuf>,
    history: bool,
    fresh: bool,
    result: std::io::Result<Vec<Entry>>,
    mtime: Option<SystemTime>,
    free: Option<u64>,
}

/// A GIF or animated WebP playing in the preview: the decoded frames as textures, one shown
/// at a time, advancing on its own delays.
struct AnimPlay {
    path: PathBuf,
    anim: crate::anim::Anim,
    colors: Vec<egui::ColorImage>,
    handle: egui::TextureHandle,
    start: Instant,
    shown: usize,
    /// Whether a preview drew it since the last poll; one that went unseen is dropped, so a
    /// file scrolled away or a zoom change frees the frames and stops the repaints.
    seen: bool,
}

enum Loaded {
    Dir(Load),
    /// A decoded GIF/WebP animation for the preview; `None` when the file is not animated
    /// or over the decoding caps, and the static thumbnail stays.
    Anim {
        path: PathBuf,
        anim: Option<(crate::anim::Anim, Vec<egui::ColorImage>)>,
    },
    /// The start of a text file, highlighted for its preview; `None` when it isn't text.
    Preview {
        key: PreviewKey,
        job: Option<LayoutJob>,
    },
    /// A columns-view column's folder arrived: the folder's names, sorted folders-first.
    Column {
        pane: PaneId,
        k: usize,
        path: PathBuf,
        /// Each name, and whether it is a folder.
        result: std::io::Result<Vec<ColumnEntry>>,
    },
    /// The once-a-second look at whether the shown folder changed. `sig` is the same cheap
    /// fingerprint `Pane::sig` keeps, read in the same breath as the mtime; `None` when the
    /// folder could not be listed.
    Check {
        path: PathBuf,
        mtime: Option<SystemTime>,
        free: Option<u64>,
        sig: Option<(u64, u64)>,
    },
    /// A file read for the editor; `forced` when asked for with "Open in Text Editor".
    Text {
        path: PathBuf,
        forced: bool,
        result: std::io::Result<(crate::editor::Opened, Option<SystemTime>)>,
    },
    /// A fresh look at the drives and shares.
    Devices(Vec<Device>),
    /// A file's facts, for Properties.
    Info {
        path: PathBuf,
        result: Result<crate::props::Info, String>,
    },
    /// What's inside the paths Properties shows.
    Usage {
        paths: Vec<PathBuf>,
        counts: (u64, u64, u64),
    },
    /// A checksum Properties asked for; `which` indexes SUMS.
    Sum {
        path: PathBuf,
        which: usize,
        result: Result<String, String>,
    },
    /// The folder picker's answer for Extract To.
    Picked {
        paths: Vec<PathBuf>,
        result: Result<Option<PathBuf>, String>,
    },
    /// The apps that claim a file's type, for Open With.
    Apps {
        path: PathBuf,
        result: Result<(String, Vec<crate::openwith::App>), String>,
    },
    /// The candidate disks for writing an image, each with its refusal reason, for AskWrite.
    WriteDisks {
        path: PathBuf,
        disks: Vec<(Device, Option<String>)>,
    },
    /// Extraction finished, with what it made.
    Extracted(Result<Vec<PathBuf>, String>),
    /// What's inside an archive, for the Extract dialog.
    Listing {
        path: PathBuf,
        result: Result<Vec<String>, String>,
    },
    /// A transfer found names that are taken.
    Clashes(Question),
    /// A transfer ended, finished or not.
    Transferred {
        id: u64,
        report: transfer::Report,
    },
    /// A drive finished mounting; open it.
    Mounted(Result<PathBuf, String>),
    /// The editor's save finished; `text` is what was saved.
    Saved {
        path: PathBuf,
        text: String,
        result: Result<Option<SystemTime>, crate::editor::SaveError>,
    },
}

/// One view of a folder: its own place, history, selection and scroll position. A tab is a
/// Pane; the split's second pane is another one that dies with the split. `pub` because App
/// derefs to it, which puts it in a public interface even though nothing names it outside.
pub struct Pane {
    cwd: PathBuf,
    /// Set when `cwd` is a GVfs location (`smb://…`) read through `gio` instead of the disk.
    uri: Option<String>,
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    entries: Vec<Entry>,
    view: Vec<usize>,
    dir_mtime: Option<SystemTime>,
    free: Option<u64>,
    show_hidden: bool,
    sort: SortKey,
    ascending: bool,
    /// How the folder is shown: rows, icons, or Miller columns.
    mode: ViewMode,
    zoom_list: f32,
    zoom_grid: f32,
    filter: String,
    focus_filter: bool,
    /// Set when the bulk-rename dialog opens, so its first field takes focus next frame.
    focus_bulk: bool,
    path_edit: Option<String>,
    selected: HashSet<PathBuf>,
    cursor: Option<usize>,
    anchor: Option<usize>,
    scroll_to_cursor: bool,
    viewport: (f32, f32),
    jump: (String, f64),
    /// Bumped on every load of this pane; a result carrying an older number is stale.
    load_gen: u64,
    /// The path being read for this pane right now, shown in the status bar.
    loading: Option<PathBuf>,
    /// Miller columns beyond the first: the folder each deeper column shows and its names,
    /// sorted folders-first, read in the background. Dropped when the folder itself changes.
    columns_cache: HashMap<usize, (PathBuf, Vec<String>)>,
    /// Which of those columns' rows are folders, as their reads found them: the rows and
    /// `is_folder` look here rather than asking the disk every frame.
    column_dirs: HashSet<PathBuf>,
    /// When those columns' files last changed and how big they are, for their previews.
    column_files: HashMap<PathBuf, (Option<SystemTime>, u64)>,
    /// The start of the selected file, when it is text, for the preview beside the columns.
    text_preview: Option<TextPreview>,
    /// How many columns and which preview the strip last showed; it scrolls to its end when
    /// either changes.
    strip_end: (usize, Option<PathBuf>),
    /// The folder a once-a-second look is already running on. A path, not a flag: the answer
    /// clears it even when the pane has moved to another folder in the meantime.
    checking: Option<PathBuf>,
    /// What the folder looked like at the last load, as a cheap fingerprint of its names;
    /// the once-a-second look compares against it to notice changes the mtime missed.
    sig: Option<(u64, u64)>,
    /// When monitoring last reloaded this pane, so a folder changing in a loop reloads
    /// at most once every two seconds.
    monitor_at: f64,
}

impl Pane {
    fn new(start: PathBuf) -> Self {
        Pane {
            cwd: start,
            uri: None,
            back: Vec::new(),
            forward: Vec::new(),
            entries: Vec::new(),
            view: Vec::new(),
            dir_mtime: None,
            free: None,
            show_hidden: false,
            sort: SortKey::Name,
            ascending: true,
            mode: ViewMode::Details,
            zoom_list: 1.0,
            zoom_grid: 1.0,
            filter: String::new(),
            focus_filter: false,
            focus_bulk: false,
            path_edit: None,
            selected: HashSet::new(),
            cursor: None,
            anchor: None,
            scroll_to_cursor: false,
            viewport: (0.0, 0.0),
            jump: (String::new(), 0.0),
            load_gen: 0,
            loading: None,
            checking: None,
            columns_cache: HashMap::new(),
            column_dirs: HashSet::new(),
            column_files: HashMap::new(),
            text_preview: None,
            strip_end: (0, None),
            sig: None,
            monitor_at: 0.0,
        }
    }
}

/// How a folder is shown: rows, icons, or Miller columns.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum ViewMode {
    #[default]
    Details,
    Grid,
    Columns,
}

impl ViewMode {
    /// The name settings keep it under.
    fn name(&self) -> &'static str {
        match self {
            ViewMode::Details => "details",
            ViewMode::Grid => "grid",
            ViewMode::Columns => "columns",
        }
    }

    fn parse_name(name: &str) -> Option<ViewMode> {
        match name {
            "details" => Some(ViewMode::Details),
            "grid" => Some(ViewMode::Grid),
            "columns" => Some(ViewMode::Columns),
            _ => None,
        }
    }
}

/// The Properties dialog's state. Its background work stops when it closes (see `Stop`).
struct Props {
    paths: Vec<PathBuf>,
    /// 0 General, 1 Permissions, 2 Checksums.
    tab: u8,
    info: Option<Result<crate::props::Info, String>>,
    /// (files, folders, bytes) inside, counted in the background.
    usage: Option<(u64, u64, u64)>,
    /// SHA-256 and MD5: None until asked for, then Some(None) while computing.
    sums: [Option<Option<Result<String, String>>>; 2],
    verify: String,
    error: Option<String>,
    _stop: Stop,
}

/// Sets a flag when dropped, so a closed dialog's background count stops.
struct Stop(Arc<std::sync::atomic::AtomicBool>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

const SUMS: [(&str, &str); 2] = [("SHA-256", "sha256sum"), ("MD5", "md5sum")];

/// A search below a folder, shown in place of the folder.
struct SearchView {
    root: PathBuf,
    text: String,
    mode: search::Mode,
    everything: bool,
    hits: Vec<search::Hit>,
    sorted: bool,
    done: bool,
    /// When the text last changed: the search runs once typing pauses.
    typed: Option<f64>,
    /// Row under the keyboard cursor, in the list of results and their lines.
    cursor: usize,
    scroll: bool,
    focus: bool,
    /// Scroll offset and height of the results, for keeping the cursor in view.
    viewport: (f32, f32),
}

/// A row of search results: a file or folder, or one matching line of a file.
#[derive(Clone, Copy)]
enum Row {
    Hit(usize),
    Line(usize, usize),
}

struct Clip {
    paths: Vec<PathBuf>,
    cut: bool,
    text: String,
}

/// A finished background job; `job` is false for fire-and-forget launches that only report failures.
struct Done {
    job: bool,
    // The pane the work was aimed at; a finished job refreshes that one.
    pane: PaneId,
    result: Result<String, String>,
    /// What to record for undo once the job has succeeded; a failed job records nothing.
    op: Option<Op>,
}

/// One user operation, recorded so it can be reversed. Paths are the ACTUAL ones on disk.
enum Op {
    Move {
        from: Vec<PathBuf>,
        to: Vec<PathBuf>,
        /// Destinations whose old file went to the trash; undo brings it back.
        replaced: Vec<PathBuf>,
    },
    Copy {
        from: Vec<PathBuf>,
        to: Vec<PathBuf>,
        replaced: Vec<PathBuf>,
    },
    Rename {
        from: Vec<PathBuf>,
        to: Vec<PathBuf>,
    },
    CreateFolder(PathBuf),
    CreateFile(PathBuf),
    Trash(Vec<PathBuf>),
}

pub struct App {
    ctx: egui::Context,
    theme: Theme,
    language: String,
    last_poll: f64,

    tabs: Vec<Pane>,
    active_tab: usize,
    /// The split view's right pane; it dies with the split.
    split: Option<Pane>,
    /// Which pane gets keys and clicks: false is the left (tab) pane, true the right one.
    active_pane: bool,
    places: Vec<(String, PathBuf, char)>,
    bookmarks: Vec<(String, PathBuf)>,
    bookmarks_file: PathBuf,
    devices: Vec<Device>,
    scanning_devices: bool,

    zoom_editor: f32,
    /// Overall size; None follows the desktop's text scaling.
    ui_scale: Option<f32>,
    /// Background opacity; None follows Omarchy's window opacity setting.
    opacity: Option<f32>,
    /// Whether folders reload themselves when another app changes them.
    monitor: bool,
    /// The size slider's value while it's being dragged.
    scale_edit: Option<f32>,
    /// The format last used to compress, offered first next time.
    compress_format: usize,

    dialog: Option<Dialog>,
    status: Option<(String, bool)>,
    /// Operations that can be reversed; the newest is last. Redo holds what an undo took back.
    undo: Vec<Op>,
    redo: Vec<Op>,
    /// The paths of a trash job still running, so its Op is recorded when it finishes.
    trash_pending: Option<Vec<PathBuf>>,
    clip: Option<Clip>,
    transfers: Vec<Transfer>,
    transfer_id: u64,
    /// Where transfers on the same drive wait for each other.
    line: Arc<transfer::Line>,
    questions: VecDeque<Question>,
    /// Quit once the cancelled transfers have cleaned up after themselves.
    quit_after_transfers: bool,
    busy: usize,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    pending: Vec<Action>,
    load_tx: Sender<Loaded>,
    load_rx: Receiver<Loaded>,
    dnd: Option<crate::dnd::Dnd>,
    /// Drops and hover events other apps sent to the window (Wayland), drained in `poll`.
    drop_rx: Option<Receiver<crate::dnd::DropEvent>>,
    /// A drag from another app is over the file list: the list is tinted with the accent.
    drag_hover: bool,
    /// The columns view's widths by depth, before zoom; those never resized are missing.
    column_widths: Vec<f32>,
    /// The folder that would take Ferry's own drag if it were released now, found anew while
    /// each frame is drawn.
    drop_to: Option<PathBuf>,
    /// Set when a drag left for another app: egui never sees that button release.
    release_pointer: bool,
    thumbs: crate::thumbs::Thumbs,
    /// The animated GIF/WebP playing in the preview; only one plays at a time.
    anim: Option<AnimPlay>,
    /// The file whose animation is being decoded right now, so previews don't stack decodes.
    anim_loading: Option<PathBuf>,
    /// When an animation was last asked for, so two panes showing different animations
    /// can't trade decodes back and forth.
    anim_switched: Option<Instant>,
    /// Where settings are kept, and what was last written there; tests run without one.
    settings_file: Option<PathBuf>,
    saved_settings: String,
    /// The rebindable actions after `~/.config/ferry/keys.toml` was applied.
    keys: keys::KeyMap,
    editor: Option<crate::editor::Editor>,
    /// Which pane the open editor came from, so closing it refreshes that one.
    editor_pane: PaneId,
    /// Which pane opened the current dialog, so confirming it lands there.
    dialog_pane: PaneId,
    focus_editor: bool,
    /// The syntax colors made from the palette they were made from.
    code_theme: Option<(Palette, syntect::highlighting::Theme)>,
    /// The editor's last highlighted text, by a hash of what went into it.
    editor_layout: Option<(u64, egui::text::LayoutJob)>,
    search: Option<SearchView>,
    search_id: u64,
    search_progress: Arc<search::Progress>,
    search_tx: Sender<search::Update>,
    search_rx: Receiver<search::Update>,
    after_save: Option<AfterSave>,
    /// User-defined context-menu actions, rescanned each time a menu opens.
    actions: Vec<actions::ActionDef>,
    /// Where the `*.action` files live; tests point it at a temp directory.
    actions_dir: PathBuf,
    /// When the action files were last rescanned, rate-limited like the folder monitor.
    actions_scanned_at: f64,
    /// Whether the skipped-action-files warning has already been shown.
    actions_warned: bool,
    /// The `gio` binary that lists GVfs locations; tests point it at a stub script.
    gio_bin: String,
    /// Set once quitting has been confirmed, so the close request goes through.
    allow_close: bool,
}

// The window is its active pane: existing code reads and writes the view's fields straight off
// the App, and only looks up App-level fields when a name isn't found on the Pane. With the
// split open, "active" can mean either half.
impl std::ops::Deref for App {
    type Target = Pane;
    fn deref(&self) -> &Pane {
        if self.active_pane
            && let Some(pane) = self.split.as_ref()
        {
            pane
        } else {
            &self.tabs[self.active_tab]
        }
    }
}
impl std::ops::DerefMut for App {
    fn deref_mut(&mut self) -> &mut Pane {
        if self.active_pane
            && let Some(pane) = self.split.as_mut()
        {
            pane
        } else {
            &mut self.tabs[self.active_tab]
        }
    }
}

impl App {
    pub fn new(ctx: &egui::Context, start: PathBuf, select: Option<PathBuf>) -> Self {
        let language = i18n::read_language(&language_file());
        i18n::set(&language);
        let (tx, rx) = channel();
        let (load_tx, load_rx) = channel();
        let (search_tx, search_rx) = channel();
        let mut app = App {
            ctx: ctx.clone(),
            theme: Theme::new(ctx),
            language,
            last_poll: 0.0,
            tabs: vec![Pane::new(start.clone())],
            active_tab: 0,
            split: None,
            active_pane: false,
            places: files::places(),
            bookmarks: files::bookmarks(&files::bookmarks_file()),
            bookmarks_file: files::bookmarks_file(),
            devices: Vec::new(),
            scanning_devices: false,
            zoom_editor: 1.0,
            ui_scale: None,
            opacity: None,
            monitor: true,
            scale_edit: None,
            compress_format: 0,

            dialog: None,
            status: None,
            undo: Vec::new(),
            redo: Vec::new(),
            trash_pending: None,
            clip: None,
            transfers: Vec::new(),
            transfer_id: 0,
            line: Arc::default(),
            questions: VecDeque::new(),
            quit_after_transfers: false,
            busy: 0,
            tx,
            rx,
            pending: Vec::new(),
            load_tx,
            load_rx,
            dnd: None,
            drop_rx: None,
            drag_hover: false,
            column_widths: Vec::new(),
            drop_to: None,
            release_pointer: false,
            thumbs: crate::thumbs::Thumbs::new(ctx),
            anim: None,
            anim_loading: None,
            anim_switched: None,
            settings_file: None,
            saved_settings: String::new(),
            keys: keys::KeyMap::new(),
            editor: None,
            editor_pane: PaneId::Tab(0),
            dialog_pane: PaneId::Tab(0),
            focus_editor: false,
            code_theme: None,
            editor_layout: None,
            search: None,
            search_id: 0,
            search_progress: Arc::default(),
            search_tx,
            search_rx,
            after_save: None,
            actions: Vec::new(),
            actions_dir: actions::dir(),
            gio_bin: "gio".to_owned(),
            actions_scanned_at: f64::MIN,
            actions_warned: false,
            allow_close: false,
        };
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        app.go(start, select, false);
        app
    }

    /// Restores the view, zoom, sorting and hidden-files choice from the last run, and keeps
    /// saving them as they change.
    pub fn with_settings(mut self, file: PathBuf) -> Self {
        let saved = std::fs::read_to_string(&file).unwrap_or_default();
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&saved) {
            let zoom = |key: &str, max: f64| v[key].as_f64().map(|z| z.clamp(0.6, max) as f32);
            // The saved view belongs to the first tab; the others start at the defaults.
            // A file from before the columns view has only the "grid" bool; "view" wins when both
            // are there.
            self.tabs[0].mode = v["view"]
                .as_str()
                .and_then(ViewMode::parse_name)
                .or(Some(if v["grid"].as_bool().unwrap_or(false) {
                    ViewMode::Grid
                } else {
                    ViewMode::Details
                }))
                .unwrap_or(self.tabs[0].mode);
            self.tabs[0].show_hidden = v["show_hidden"]
                .as_bool()
                .unwrap_or(self.tabs[0].show_hidden);
            self.tabs[0].zoom_list = zoom("zoom_list", 2.5).unwrap_or(self.tabs[0].zoom_list);
            self.tabs[0].zoom_grid = zoom("zoom_grid", 4.0).unwrap_or(self.tabs[0].zoom_grid);
            self.zoom_editor = zoom("zoom_editor", 3.0).unwrap_or(self.zoom_editor);
            self.ui_scale = v["ui_scale"].as_f64().map(|z| z.clamp(0.75, 3.0) as f32);
            self.opacity = v["opacity"].as_f64().map(|o| o.clamp(0.3, 1.0) as f32);
            self.monitor = v["monitor"].as_bool().unwrap_or(self.monitor);
            self.column_widths = v["column_widths"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|w| clamp_column(w.as_f64().map_or(COLUMN_WIDTH, |w| w as f32)))
                .collect();
            self.tabs[0].ascending = v["ascending"].as_bool().unwrap_or(self.tabs[0].ascending);
            self.tabs[0].sort = match v["sort"].as_str() {
                Some("size") => SortKey::Size,
                Some("modified") => SortKey::Modified,
                Some("name") => SortKey::Name,
                _ => self.tabs[0].sort,
            };
            // The first folder was asked for with the old sort order; ask again with this one.
            self.go(self.cwd.clone(), None, false);
        }
        self.saved_settings = self.settings_json();
        // Keybindings sit beside the settings they belong to.
        self.settings_file = Some(file.clone());
        let keys_file = file.with_file_name("keys.toml");
        self.apply_keymap(&keys_file);
        self
    }

    fn apply_keymap(&mut self, file: &Path) {
        let mut keys = keys::KeyMap::new();
        if let Ok(text) = std::fs::read_to_string(file) {
            keys.apply_toml(&text);
        }
        self.apply_keys(keys)
    }

    fn apply_keys(&mut self, keys: keys::KeyMap) {
        let count = keys.warnings.len();
        if count > 0 {
            let message = trn("%n line of your keybindings file was ignored", count);
            self.error(format!("{message}: {}", keys.warnings.join("; ")));
        }
        self.keys = keys;
    }

    // Saved through f64, so 0.65 is written as 0.65 rather than as f32 noise.
    fn settings_json(&self) -> String {
        let sort = match self.sort {
            SortKey::Name => "name",
            SortKey::Size => "size",
            SortKey::Modified => "modified",
        };
        let settings = serde_json::json!({
            "grid": self.mode == ViewMode::Grid,
            "view": self.mode.name(),
            "show_hidden": self.show_hidden,
            "zoom_list": (self.zoom_list as f64 * 100.0).round() / 100.0,
            "zoom_grid": (self.zoom_grid as f64 * 100.0).round() / 100.0,
            "zoom_editor": (self.zoom_editor as f64 * 100.0).round() / 100.0,
            "ui_scale": self.ui_scale.map(|z| (z as f64 * 100.0).round() / 100.0),
            "opacity": self.opacity.map(|o| (o as f64 * 100.0).round() / 100.0),
            "monitor": self.monitor,
            "column_widths": self.column_widths.iter().map(|w| w.round()).collect::<Vec<_>>(),
            "sort": sort,
            "ascending": self.ascending,
        });
        serde_json::to_string_pretty(&settings).unwrap_or_default()
    }

    /// Writes settings when they changed, beside the file and renamed over it.
    fn save_settings(&mut self) {
        let Some(file) = &self.settings_file else {
            return;
        };
        let json = self.settings_json();
        if json == self.saved_settings {
            return;
        }
        let temp = file.with_extension("json.tmp");
        let written = file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|_| std::fs::write(&temp, format!("{json}\n")))
            .and_then(|_| std::fs::rename(&temp, file));
        match written {
            Ok(()) => {
                debug(&format!("settings saved to {}", file.display()));
                self.saved_settings = json;
            }
            Err(e) => {
                debug(&format!("saving settings: {e}"));
                // Don't retry every second; the next change tries again.
                self.saved_settings = json;
            }
        }
    }

    pub fn with_dnd(mut self, dnd: Option<crate::dnd::Dnd>) -> Self {
        debug(&format!(
            "drag to other apps: {}",
            if dnd.is_some() {
                "ready"
            } else {
                "unavailable"
            }
        ));
        // The pump thread reports drops back over this receiver; it also wakes the UI when
        // one arrives, so the tint and the status show without waiting for input.
        self.dnd = dnd;
        self.drop_rx = self.dnd.as_mut().and_then(|d| d.attach(&self.ctx));
        self
    }

    /// A drag that leaves the window becomes a desktop drag, so files can be dropped into a
    /// browser, a chat or another file manager. Inside the window it stays Ferry's own.
    fn drag_out(&mut self, ctx: &egui::Context) {
        let Some(dragged) = egui::DragAndDrop::payload::<Dragged>(ctx) else {
            return;
        };
        let window = ctx.content_rect().shrink(2.0);
        if ctx.pointer_latest_pos().is_some_and(|p| window.contains(p)) {
            return;
        }
        let Some(dnd) = &self.dnd else { return };
        match dnd.start(&dragged.paths) {
            Ok(()) => {
                debug(&format!(
                    "drag handed to the desktop: {} items",
                    dragged.paths.len()
                ));
                egui::DragAndDrop::clear_payload(ctx);
                self.release_pointer = true;
            }
            Err(e) => debug(&format!("desktop drag failed: {e}")),
        }
    }

    fn p(&self) -> Palette {
        self.theme.palette
    }

    /// How opaque the window's background is. Glassy Omarchy windows are see-through like its
    /// terminals (0.65, over Hyprland's blur); text and icons always stay solid.
    fn opacity(&self) -> f32 {
        self.opacity
            .unwrap_or(if self.theme.glassy() { 0.65 } else { 1.0 })
    }

    /// A background color at the window's opacity.
    fn glass(&self, c: Color32) -> Color32 {
        c.gamma_multiply(self.opacity())
    }

    /// Overall size: the desktop's text scaling, as GTK apps use, unless set in Appearance.
    fn scale(&self) -> f32 {
        self.ui_scale.unwrap_or(self.theme.text_scale())
    }

    /// The button that opens Appearance. Unlike a menu of commands, it holds settings, so it
    /// stays open while they're changed and closes on a click outside it (or Esc).
    fn appearance_button(&mut self, ui: &mut Ui) {
        let config = egui::containers::menu::MenuConfig::new()
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let (button, _) =
            egui::containers::menu::MenuButton::from_button(icon_base().frame_when_inactive(false))
                .config(config)
                .ui(ui, |ui| self.appearance(ui));
        paint_icon(ui, &button, '\u{f1de}', false, &tr("Appearance"));
        button.on_hover_text(tr("Appearance"));
    }

    /// The Appearance menu: size and transparency, following the desktop by default.
    fn appearance(&mut self, ui: &mut Ui) {
        let p = self.p();
        ui.set_min_width(260.0);
        let heading = ui.label(RichText::new(tr("Size")).color(p.dim).size(12.0));
        let mut follow = self.ui_scale.is_none();
        if ui
            .checkbox(&mut follow, tr("Follow the desktop's text size"))
            .changed()
        {
            self.ui_scale = (!follow).then(|| self.theme.text_scale());
        }
        // Resizing while dragging would move the slider out from under the pointer, so the
        // dragged value is held here and lands on release.
        let scale = self.scale_edit.get_or_insert(self.scale() * 100.0);
        let slider = egui::Slider::new(scale, 75.0..=250.0)
            .suffix("%")
            .step_by(5.0);
        let resp = ui.add_enabled(!follow, slider).labelled_by(heading.id);
        // Shown, the slider snaps the desktop's 163.64% to a 5% step. That isn't a choice, so
        // only a change while it's enabled (not following) counts.
        if !follow && (resp.drag_stopped() || (resp.changed() && !resp.dragged())) {
            self.ui_scale = self.scale_edit.map(|s| s / 100.0);
        }
        if !resp.dragged() {
            self.scale_edit = None;
        }
        ui.add_space(8.0);
        let heading = ui.label(RichText::new(tr("Transparency")).color(p.dim).size(12.0));
        let mut follow = self.opacity.is_none();
        if ui
            .checkbox(&mut follow, tr("Follow Omarchy's window opacity"))
            .changed()
        {
            self.opacity = (!follow).then(|| self.opacity());
        }
        let mut opacity = self.opacity() * 100.0;
        if ui
            .add_enabled(
                !follow,
                egui::Slider::new(&mut opacity, 30.0..=100.0)
                    .suffix("%")
                    .step_by(5.0),
            )
            .labelled_by(heading.id)
            .changed()
            && !follow
        {
            self.opacity = Some(opacity / 100.0);
        }
        ui.label(
            RichText::new(if self.theme.glassy() {
                tr("Omarchy's windows are glassy now.")
            } else {
                tr("Make Omarchy's windows glassy to see the desktop through Ferry.")
            })
            .color(p.dim)
            .size(12.0),
        );
    }

    // ----- Folders -------------------------------------------------------------------------

    fn go(&mut self, path: PathBuf, select: Option<PathBuf>, history: bool) {
        self.close_search();
        self.load(path, select, history, true);
    }

    /// Re-reads the folder, keeping the selection and cursor, or moving it to `select`.
    fn refresh(&mut self) {
        self.reload(None);
    }

    fn reload(&mut self, select: Option<PathBuf>) {
        self.load(self.cwd.clone(), select, false, false);
    }

    /// Reads a folder on its own thread. Anything on disk can hang (an unreachable NAS behind
    /// autofs blocks until it answers), and the window must keep drawing meanwhile. Only the
    /// newest request is applied, so clicking on while a slow folder loads just moves on.
    fn load(&mut self, path: PathBuf, select: Option<PathBuf>, history: bool, fresh: bool) {
        let pane = if self.active_pane && self.split.is_some() {
            PaneId::Split
        } else {
            PaneId::Tab(self.active_tab)
        };
        self.load_into(pane, path, select, history, fresh);
    }

    /// `load`, aimed at a pane that isn't necessarily the active one: opening the split must
    /// read its right pane while the left keeps activity.
    fn load_into(
        &mut self,
        pane: PaneId,
        path: PathBuf,
        select: Option<PathBuf>,
        history: bool,
        fresh: bool,
    ) {
        let (tx, ctx) = (self.load_tx.clone(), self.ctx.clone());
        let target = match pane {
            PaneId::Tab(i) => &mut self.tabs[i],
            PaneId::Split => self.split.as_mut().expect("the split pane exists"),
        };
        // A new folder replaces the old one's chain and the columns view starts over; a reload
        // of the same folder (a refresh, a change seen by the monitor) keeps the open columns.
        if target.cwd != path {
            target.columns_cache.clear();
            target.column_dirs.clear();
            target.column_files.clear();
        }
        // Kept columns are read again too, or a file moved out of one would still show there.
        let columns: Vec<(usize, PathBuf)> = target
            .columns_cache
            .iter()
            .map(|(&k, (dir, _))| (k, dir.clone()))
            .collect();
        let (sort, ascending) = (target.sort, target.ascending);
        for (k, dir) in columns {
            self.read_column(pane, k, dir);
        }
        // The borrow ends here: the pane is stamped through a fresh lookup.
        match pane {
            PaneId::Tab(i) => {
                self.tabs[i].load_gen += 1;
                if fresh {
                    self.tabs[i].loading = Some(path.clone());
                }
            }
            PaneId::Split => {
                let slot = self.split.as_mut().expect("the split pane exists");
                slot.load_gen += 1;
                if fresh {
                    slot.loading = Some(path.clone());
                }
            }
        }
        let generation = match pane {
            PaneId::Tab(i) => self.tabs[i].load_gen,
            PaneId::Split => self.split.as_ref().expect("the split pane exists").load_gen,
        };
        // A GVfs location goes through `gio`, which does the share's own authentication;
        // the entries carry their URIs as paths and the pane stays read-only.
        if gvfs::classify_uri(&path.to_string_lossy()).is_some() {
            let uri = path.to_string_lossy().into_owned();
            let gio_bin = self.gio_bin.clone();
            std::thread::spawn(move || {
                let result = gvfs::list(&gio_bin, &uri)
                    .map(|listings| {
                        let mut entries: Vec<Entry> = listings.iter().map(gvfs::entry_of).collect();
                        files::sort(&mut entries, sort, ascending);
                        entries
                    })
                    .map_err(std::io::Error::other);
                let _ = tx.send(Loaded::Dir(Load {
                    pane,
                    generation,
                    path,
                    uri: Some(uri),
                    select,
                    history,
                    fresh,
                    result,
                    mtime: None,
                    free: None,
                }));
                ctx.request_repaint();
            });
            return;
        }
        std::thread::spawn(move || {
            let result = files::list(&path).map(|mut entries| {
                files::sort(&mut entries, sort, ascending);
                entries
            });
            let (mtime, free) = (mtime(&path), files::free_space(&path));
            let _ = tx.send(Loaded::Dir(Load {
                pane,
                generation,
                path,
                uri: None,
                select,
                history,
                fresh,
                result,
                mtime,
                free,
            }));
            ctx.request_repaint();
        });
    }

    /// The pane, or the active one if its tab or split has been closed since.
    fn pane_or_active(&self, pane: PaneId) -> PaneId {
        match pane {
            PaneId::Tab(i) if i < self.tabs.len() => pane,
            PaneId::Split if self.split.is_some() => pane,
            _ if self.active_pane && self.split.is_some() => PaneId::Split,
            _ => PaneId::Tab(self.active_tab),
        }
    }

    /// Makes a pane the active one for a moment, so the helpers that work on the active pane work
    /// on it. Returns what `active_tab` and `active_pane` were, to be put back afterwards.
    fn borrow_pane(&mut self, pane: PaneId) -> (usize, bool) {
        let was = (self.active_tab, self.active_pane);
        match pane {
            PaneId::Tab(i) => (self.active_tab, self.active_pane) = (i, false),
            PaneId::Split => self.active_pane = true,
        }
        was
    }

    fn loaded(&mut self, load: Load) {
        // Route by the pane that started the load. A closed pane is dropped; a generation
        // mismatch means a newer load of that same pane superseded this one — both silently.
        let target = match load.pane {
            PaneId::Tab(i) => self.tabs.get_mut(i),
            PaneId::Split => self.split.as_mut(),
        };
        let Some(target) = target else { return };
        if target.load_gen != load.generation {
            return;
        }
        target.loading = None;
        let entries = match load.result {
            Ok(entries) => entries,
            // Asked to open a file: show its folder with the file selected. The fallback goes
            // through Deref, so stash the routing pane first: a background pane's failed load
            // must recover its own pane, not whichever is active now.
            Err(e) if e.kind() == std::io::ErrorKind::NotADirectory && load.fresh => {
                let (was_tab, was_pane) = self.borrow_pane(load.pane);
                match load.path.parent() {
                    Some(parent) => {
                        self.go(parent.to_path_buf(), Some(load.path.clone()), load.history);
                    }
                    None => self.error(format!("{}: {e}", load.path.display())),
                }
                self.active_tab = was_tab;
                self.active_pane = was_pane;
                return;
            }
            // The folder went away (unmounted, deleted elsewhere): fall back to its parent.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !load.history => {
                let (was_tab, was_pane) = self.borrow_pane(load.pane);
                match load.path.parent() {
                    Some(parent) => self.go(parent.to_path_buf(), None, false),
                    None => self.error(format!("{}: {e}", load.path.display())),
                }
                self.active_tab = was_tab;
                self.active_pane = was_pane;
                return;
            }
            // A GVfs read failed: gio's own words are the whole message, URI and all.
            Err(e) if load.uri.is_some() => return self.error(e.to_string()),
            Err(e) => return self.error(format!("{}: {e}", load.path.display())),
        };
        target.uri = load.uri;
        target.dir_mtime = load.mtime;
        target.free = load.free;
        target.sig = Some(fold(entries.iter().map(|e| e.name.as_str())));
        if load.fresh {
            self.thumbs.clear();
        }
        // The helpers below take `&mut App` and reach the active pane through Deref, so they are
        // called on `self` with the routing index stashed in the active slots for their duration.
        let (was_tab, was_pane) = self.borrow_pane(load.pane);
        if !load.fresh {
            let cursor = self.cursor_entry().map(|e| e.path.clone());
            self.entries = entries;
            self.rebuild_view();
            self.cursor = cursor
                .and_then(|c| self.index_of(&c))
                .or(self.cursor.filter(|&c| c < self.view.len()));
            if let Some(path) = load.select {
                self.select_path(&path);
            }
        } else {
            let path = load.path;
            let select = load.select;
            if load.history && path != self.cwd {
                // Both fields live on the Pane; one borrow of it keeps them apart.
                let from = std::mem::replace(&mut self.cwd, path);
                self.back.push(from);
                self.forward.clear();
            } else {
                self.cwd = path;
            }
            self.entries = entries;
            self.selected.clear();
            self.filter.clear();
            self.path_edit = None;
            self.status = None;
            self.rebuild_view();
            self.cursor = None;
            match select {
                Some(p) => self.select_path(&p),
                None => self.cursor = (!self.view.is_empty()).then_some(0),
            }
            self.viewport.0 = 0.0;
            self.scroll_to_cursor = true;
        }
        self.active_tab = was_tab;
        self.active_pane = was_pane;
        // The title names what is on screen: a background pane's load must not overwrite it.
        let visible = match load.pane {
            PaneId::Tab(i) => i == self.active_tab && !self.active_pane,
            PaneId::Split => self.active_pane,
        };
        if visible {
            self.folder_title();
        }
    }

    fn folder_title(&self) {
        let name = match &self.uri {
            // The last segment of the URI; "smb://server/share" is titled "share".
            Some(uri) => uri
                .rsplit('/')
                .find(|s| !s.is_empty())
                .unwrap_or(uri.as_str())
                .to_owned(),
            None => self
                .cwd
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "/".into()),
        };
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::Title(format!("{name} — Ferry")));
    }

    fn rebuild_view(&mut self) {
        let needle = self.filter.to_lowercase();
        self.view = (0..self.entries.len())
            .filter(|&i| {
                let e = &self.entries[i];
                (self.show_hidden || !e.hidden())
                    && (needle.is_empty() || e.name.to_lowercase().contains(&needle))
            })
            .collect();
        // Both fields live on the Pane; one borrow of it keeps them apart.
        let visible: HashSet<PathBuf> = self
            .view
            .iter()
            .map(|&i| self.entries[i].path.clone())
            .collect();
        // A selection in a deeper column isn't among these rows; that column's own read drops it.
        let deeper: HashSet<PathBuf> = match self.mode {
            ViewMode::Columns => self.columns_cache.values().map(|c| c.0.clone()).collect(),
            _ => HashSet::new(),
        };
        self.selected
            .retain(|p| visible.contains(p) || p.parent().is_some_and(|d| deeper.contains(d)));
        if self.cursor.is_some_and(|c| c >= self.view.len()) {
            self.cursor = self.view.len().checked_sub(1);
        }
    }

    fn resort(&mut self, key: SortKey) {
        self.ascending = if self.sort == key {
            !self.ascending
        } else {
            true
        };
        self.sort = key;
        self.refresh();
    }

    // ----- Selection -----------------------------------------------------------------------

    fn entry(&self, i: usize) -> &Entry {
        &self.entries[self.view[i]]
    }

    fn cursor_entry(&self) -> Option<&Entry> {
        self.cursor
            .filter(|&c| c < self.view.len())
            .map(|c| self.entry(c))
    }

    fn index_of(&self, path: &Path) -> Option<usize> {
        self.view.iter().position(|&i| self.entries[i].path == path)
    }

    fn select_path(&mut self, path: &Path) {
        if let Some(i) = self.index_of(path) {
            self.click(i, Modifiers::NONE);
            self.scroll_to_cursor = true;
        }
    }

    fn click(&mut self, i: usize, mods: Modifiers) {
        let path = self.entry(i).path.clone();
        if mods.shift {
            let a = self.anchor.unwrap_or(i);
            if !mods.command {
                self.selected.clear();
            }
            // Both fields live on the Pane; one borrow of it keeps them apart.
            let paths: Vec<PathBuf> = (a.min(i)..=a.max(i))
                .map(|j| self.entries[self.view[j]].path.clone())
                .collect();
            for p in paths {
                self.selected.insert(p);
            }
        } else if mods.command {
            if !self.selected.remove(&path) {
                self.selected.insert(path);
            }
            self.anchor = Some(i);
        } else {
            self.selected = HashSet::from([path]);
            self.anchor = Some(i);
        }
        self.cursor = Some(i);
        // In the columns view, selecting a folder in the first column opens its contents
        // beside it, like Dolphin; selecting anything else closes the columns that hung off
        // the old selection.
        if self.mode == ViewMode::Columns {
            let dir = self
                .cursor_entry()
                .filter(|e| e.is_dir)
                .map(|e| e.path.clone());
            self.columns_cache
                .retain(|c, (p, _)| *c == 1 && dir.as_ref() == Some(p));
            if let Some(path) = dir {
                self.load_column(1, &path);
            }
        }
    }

    /// The selection in view order, or the file under the cursor when nothing is selected.
    fn targets(&self) -> Vec<PathBuf> {
        // A selection in a deeper column isn't in the first column's rows, and the cursor
        // still points at its parent folder there: act on the selection itself.
        if self.mode == ViewMode::Columns {
            let mut deeper: Vec<PathBuf> = self
                .selected
                .iter()
                .filter(|p| self.index_of(p).is_none())
                .cloned()
                .collect();
            if !deeper.is_empty() {
                deeper.sort();
                return deeper;
            }
        }
        let chosen: Vec<PathBuf> = self
            .view
            .iter()
            .map(|&i| &self.entries[i].path)
            .filter(|p| self.selected.contains(*p))
            .cloned()
            .collect();
        if chosen.is_empty() {
            self.cursor_entry()
                .map(|e| vec![e.path.clone()])
                .unwrap_or_default()
        } else {
            chosen
        }
    }

    fn move_cursor(&mut self, delta: isize, mods: Modifiers) {
        if self.view.is_empty() {
            return;
        }
        let last = self.view.len() as isize - 1;
        let next = match self.cursor {
            Some(c) => (c as isize + delta).clamp(0, last),
            None => 0,
        } as usize;
        self.click(
            next,
            Modifiers {
                command: false,
                ..mods
            },
        );
        self.scroll_to_cursor = true;
    }

    // ----- Miller columns --------------------------------------------------------------------

    /// The visible rows of a columns-view column: 0 is the cwd, deeper ones live in
    /// `columns_cache`, read in the background. Column 0 returns the pane's own display
    /// indices (the `view` contract `click` reads); deeper ones index their column's entries.
    /// The hidden-file rule applies to every column; the filter only to the first, where it is
    /// typed.
    fn col_view(&self, k: usize) -> Vec<usize> {
        if k == 0 {
            return self.view.clone();
        }
        let Some((_, names)) = self.columns_cache.get(&k) else {
            return Vec::new();
        };
        (0..names.len())
            .filter(|&i| self.show_hidden || !names[i].starts_with('.'))
            .collect()
    }

    /// The folder column `k` shows, once its read has landed.
    fn col_path(&self, k: usize) -> Option<&PathBuf> {
        match k {
            0 => Some(&self.cwd),
            k => self.columns_cache.get(&k).map(|(path, _)| path),
        }
    }

    /// The deepest column whose folder has loaded — where Ctrl+L and friends land.
    fn deepest_col(&self, depth: usize) -> Option<&PathBuf> {
        (0..depth).rev().find_map(|k| self.col_path(k))
    }

    /// The folder Ctrl+L starts from: the cwd, or the deepest loaded column in the columns view.
    fn path_start(&self) -> PathBuf {
        match self.mode {
            ViewMode::Columns => {
                let depth = self.columns_cache.keys().max().copied().unwrap_or(0) + 1;
                self.deepest_col(depth)
                    .cloned()
                    .unwrap_or_else(|| self.cwd.clone())
            }
            _ => self.cwd.clone(),
        }
    }

    fn select_col(&mut self, k: usize, i: usize, mods: Modifiers) {
        match k {
            0 => self.click(i, mods),
            _ => self.click_col(k, i, mods),
        }
    }

    /// Selects a row of a columns-view column and starts the next one's read. `k` 0 is the cwd,
    /// whose selection is the pane's own; deeper columns live in `columns_cache`. `i` indexes the
    /// column's visible rows, as drawn.
    fn click_col(&mut self, k: usize, i: usize, mods: Modifiers) {
        if k == 0 {
            // Column 0's visible rows are the pane's own display slots; `click` starts the
            // next column's read in the columns view.
            if i < self.view.len() {
                self.click(i, mods);
            }
            return;
        }
        let Some((path, names)) = self.columns_cache.get(&k) else {
            return;
        };
        let Some(&i) = self.col_view(k).get(i) else {
            return;
        };
        let dir = path.join(&names[i]);
        // Each pane keeps its own selection; clicking a column moves it there and drops the
        // columns that hung off the old one (the next one stays when it already shows this).
        self.columns_cache
            .retain(|c, (p, _)| *c <= k || (*c == k + 1 && *p == dir));
        self.selected = HashSet::from([dir.clone()]);
        if self.column_dirs.contains(&dir) {
            self.load_column(k + 1, &dir);
        }
    }

    /// Reads the folder column `k` shows, on its own thread like every folder read.
    fn load_column(&mut self, k: usize, path: &Path) {
        if self.columns_cache.get(&k).is_some_and(|(p, _)| p == path) {
            return;
        }
        // Columns over a network share stay empty: every column would be its own `gio`
        // round trip, and the cursor moves faster than that.
        if gvfs::is_uri(path) {
            return;
        }
        // Aimed at the pane that asked, like every folder read, so a tab or split switched
        // away meanwhile never receives the answer.
        let pane = if self.active_pane && self.split.is_some() {
            PaneId::Split
        } else {
            PaneId::Tab(self.active_tab)
        };
        self.read_column(pane, k, path.to_path_buf());
    }

    fn read_column(&self, pane: PaneId, k: usize, path: PathBuf) {
        let (tx, ctx) = (self.load_tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            // Names only, sorted folders-first like the pane's own view; the rows draw from
            // these, so the background read never has to hand full entries across threads.
            let result = files::list(&path).map(|mut entries| {
                files::sort(&mut entries, SortKey::Name, true);
                entries
                    .iter()
                    .map(|e| (e.name.clone(), e.is_dir, e.modified, e.size))
                    .collect::<Vec<ColumnEntry>>()
            });
            let _ = tx.send(Loaded::Column {
                pane,
                k,
                path,
                result,
            });
            ctx.request_repaint();
        });
    }

    /// A columns-view read landed: fills the target pane's cache. A closed pane drops it.
    fn column_loaded(
        &mut self,
        id: PaneId,
        k: usize,
        path: PathBuf,
        result: std::io::Result<Vec<ColumnEntry>>,
    ) {
        let alive = match id {
            PaneId::Tab(i) => i < self.tabs.len(),
            PaneId::Split => self.split.is_some(),
        };
        if !alive {
            return;
        }
        // The helpers reach the pane through Deref, so the routing slots point there for the
        // duration; activity stays where it was.
        let (was_tab, was_pane) = self.borrow_pane(id);
        let shown = self.columns_cache.get(&k).is_some_and(|(p, _)| *p == path);
        match result {
            // An answer for a folder the pane has since moved off must not bring it back.
            Ok(entries) if shown || self.selected.contains(&path) => {
                self.column_dirs.retain(|d| d.parent() != Some(&path));
                self.column_dirs
                    .extend(entries.iter().filter(|e| e.1).map(|e| path.join(&e.0)));
                self.column_files.retain(|f, _| f.parent() != Some(&path));
                self.column_files.extend(
                    entries
                        .iter()
                        .filter(|e| !e.1)
                        .map(|e| (path.join(&e.0), (e.2, e.3))),
                );
                let names: Vec<String> = entries.into_iter().map(|e| e.0).collect();
                // What left the folder can't stay selected.
                let present: HashSet<PathBuf> = names.iter().map(|n| path.join(n)).collect();
                self.selected
                    .retain(|p| p.parent() != Some(&path) || present.contains(p));
                self.columns_cache.insert(k, (path, names));
            }
            // The folder is gone (moved, deleted): its column and those after it close.
            Err(_) if shown => {
                self.columns_cache.retain(|&c, _| c < k);
                self.selected
                    .retain(|p| *p == path || !p.starts_with(&path));
            }
            _ => {}
        }
        self.active_tab = was_tab;
        self.active_pane = was_pane;
    }

    /// Where the selection sits in the columns view: the deepest column showing a selected
    /// item, and that item's visible row there.
    fn col_selection(&self) -> Option<(usize, usize)> {
        let deepest = self.columns_cache.keys().max().copied().unwrap_or(0);
        (0..=deepest).rev().find_map(|k| {
            let base = self.col_path(k)?;
            let row = self
                .col_view(k)
                .iter()
                .enumerate()
                .map(|(row, _)| row)
                .find(|&row| {
                    self.col_name(k, row)
                        .is_some_and(|name| self.selected.contains(&base.join(name)))
                })?;
            Some((k, row))
        })
    }

    /// ↓/↑ in the columns view: the next or previous row in the selection's own column.
    fn step_column(&mut self, delta: isize, mods: Modifiers) {
        // Nothing selected yet (fresh Ctrl+3, or a Ctrl+click that deselected the last row):
        // start from the first row of the first column, like ↓ does in the list views.
        let Some((k, row)) = self.col_selection() else {
            if !self.col_view(0).is_empty() {
                self.select_col(0, 0, mods);
            }
            return;
        };
        let last = self.col_view(k).len().saturating_sub(1) as isize;
        let to = (row as isize + delta).clamp(0, last) as usize;
        if to != row {
            self.select_col(k, to, mods);
        }
        self.scroll_to_cursor = true;
    }

    /// The name a columns-view column shows at visible row `i`.
    fn col_name(&self, k: usize, i: usize) -> Option<&str> {
        match k {
            0 => self.view.get(i).map(|&d| self.entries[d].name.as_str()),
            _ => {
                let names = &self.columns_cache.get(&k)?.1;
                self.col_view(k)
                    .get(i)
                    .and_then(|&i| names.get(i))
                    .map(|s| s.as_str())
            }
        }
    }

    /// → in the columns view: steps into the selected folder's column, onto its first row,
    /// as in Dolphin. A file, or a folder whose column hasn't loaded yet, stays put.
    fn enter_column(&mut self) {
        let Some((k, row)) = self.col_selection() else {
            return;
        };
        let Some(path) = self
            .col_path(k)
            .zip(self.col_name(k, row))
            .map(|(base, name)| base.join(name))
        else {
            return;
        };
        if self.col_path(k + 1) == Some(&path) && !self.col_view(k + 1).is_empty() {
            self.select_col(k + 1, 0, Modifiers::NONE);
        }
    }

    /// ← in the columns view: back to the folder whose column holds the selection, in the
    /// column before; that column stays open, as in Dolphin.
    fn leave_column(&mut self) {
        let Some((k, _)) = self.col_selection().filter(|(k, _)| *k > 0) else {
            return;
        };
        let Some(name) = self
            .col_path(k)
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
        else {
            return;
        };
        if let Some(row) = (0..self.col_view(k - 1).len())
            .find(|&row| self.col_name(k - 1, row) == Some(name.as_str()))
        {
            self.select_col(k - 1, row, Modifiers::NONE);
        }
    }

    /// Typing a name jumps to it, as in Dolphin; a pause of a second starts a new name.
    fn jump_to(&mut self, text: &str, now: f64) {
        if now - self.jump.1 > 1.0 {
            self.jump.0.clear();
        }
        self.jump.0.push_str(&text.to_lowercase());
        self.jump.1 = now;
        if let Some(i) = (0..self.view.len())
            .find(|&i| self.entry(i).name.to_lowercase().starts_with(&self.jump.0))
        {
            self.click(i, Modifiers::NONE);
            self.scroll_to_cursor = true;
        }
    }

    // ----- Actions -------------------------------------------------------------------------

    fn error(&mut self, message: String) {
        self.status = Some((message, true));
    }

    /// Records an operation; a new one clears the redo stack, and the oldest falls off at 20.
    fn record(&mut self, op: Op) {
        self.redo.clear();
        self.undo.push(op);
        if self.undo.len() > 20 {
            self.undo.remove(0);
        }
    }

    /// What the menu shows for the top operation.
    fn undo_label(&self) -> String {
        match self.undo.last() {
            Some(Op::Move { .. }) => tr("Undo Move"),
            Some(Op::Copy { .. }) => tr("Undo Copy"),
            Some(Op::Rename { .. }) => tr("Undo Rename"),
            Some(Op::CreateFolder(_)) => tr("Undo New Folder"),
            Some(Op::CreateFile(_)) => tr("Undo New File"),
            Some(Op::Trash(_)) => tr("Undo Delete"),
            None => tr("Undo"),
        }
    }

    /// The pane an operation touched: the one showing any of its paths, else the active one.
    fn pane_of(&self, paths: &[PathBuf]) -> PaneId {
        let mut id = None;
        for (i, t) in self.tabs.iter().enumerate() {
            if paths.iter().any(|p| p.starts_with(&t.cwd)) {
                id = Some(PaneId::Tab(i));
                break;
            }
        }
        if id.is_none()
            && let Some(s) = self.split.as_ref()
            && paths.iter().any(|p| p.starts_with(&s.cwd))
        {
            id = Some(PaneId::Split);
        }
        id.unwrap_or_else(|| {
            if self.active_pane && self.split.is_some() {
                PaneId::Split
            } else {
                PaneId::Tab(self.active_tab)
            }
        })
    }

    /// Undoes (or redoes) the top operation, refusing if the disk no longer allows it.
    fn reverse(&mut self, undo: bool) {
        let Some(op) = (if undo {
            self.undo.pop()
        } else {
            self.redo.pop()
        }) else {
            return;
        };
        // Verify everything before touching anything; refuse rather than overwrite.
        let (ok, message) = match &op {
            // A move's undo moves the items back, so both ends matter: the new spots must still
            // hold them and the old spots must be free. A copy's undo only deletes the copies —
            // the originals were never touched, so they are not checked.
            Op::Move { from, to, .. } => {
                let (present, free) = if undo { (to, from) } else { (from, to) };
                let gone = present.iter().find(|p| !p.exists());
                let taken = free.iter().find(|p| p.symlink_metadata().is_ok());
                match (gone, taken) {
                    (Some(p), _) => (
                        false,
                        tr("Cannot undo: %1 is gone").replace("%1", &p.display().to_string()),
                    ),
                    (_, Some(p)) => (
                        false,
                        tr("Cannot undo: %1 already exists")
                            .replace("%1", &p.display().to_string()),
                    ),
                    _ => (true, String::new()),
                }
            }
            Op::Copy { from, to, .. } => {
                if undo {
                    // The copies must still be there to delete them.
                    let gone = to.iter().find(|p| !p.exists());
                    match gone {
                        Some(p) => (
                            false,
                            tr("Cannot undo: %1 is gone").replace("%1", &p.display().to_string()),
                        ),
                        None => (true, String::new()),
                    }
                } else {
                    // Re-copying needs the originals present and the destinations free.
                    let gone = from.iter().find(|p| !p.exists());
                    let taken = to.iter().find(|p| p.symlink_metadata().is_ok());
                    match (gone, taken) {
                        (Some(p), _) => (
                            false,
                            tr("Cannot undo: %1 is gone").replace("%1", &p.display().to_string()),
                        ),
                        (_, Some(p)) => (
                            false,
                            tr("Cannot undo: %1 already exists")
                                .replace("%1", &p.display().to_string()),
                        ),
                        _ => (true, String::new()),
                    }
                }
            }
            Op::Rename { from, to } => {
                // One undo covers the whole batch: every pair must still hold.
                let mut why = String::new();
                let (presents, _) = if undo { (to, from) } else { (from, to) };
                for (f, t) in from.iter().zip(to) {
                    let (present, free) = if undo { (t, f) } else { (f, t) };
                    if !present.exists() {
                        why = tr("Cannot undo: %1 is gone")
                            .replace("%1", &present.display().to_string());
                        break;
                    }
                    // A spot held by another item of the batch frees up as that one moves on
                    // (a swap, a chain); bulk_apply orders the moves and never replaces.
                    if free.symlink_metadata().is_ok() && !presents.contains(free) {
                        why = tr("Cannot undo: %1 already exists")
                            .replace("%1", &free.display().to_string());
                        break;
                    }
                }
                (why.is_empty(), why)
            }
            Op::CreateFolder(p) | Op::CreateFile(p) => {
                if undo {
                    // The thing must still be there; a folder only goes when it is empty, so the
                    // reversal never deletes what the user put in since.
                    match p.symlink_metadata() {
                        Ok(m)
                            if m.is_dir()
                                && !p.read_dir().is_ok_and(|mut d| d.next().is_none()) =>
                        {
                            (
                                false,
                                tr("Cannot undo: %1 already exists")
                                    .replace("%1", &p.display().to_string()),
                            )
                        }
                        Ok(_) => (true, String::new()),
                        Err(_) => (
                            false,
                            tr("Cannot undo: %1 is gone").replace("%1", &p.display().to_string()),
                        ),
                    }
                } else {
                    if p.symlink_metadata().is_ok() {
                        (
                            false,
                            tr("Cannot undo: %1 already exists")
                                .replace("%1", &p.display().to_string()),
                        )
                    } else {
                        (true, String::new())
                    }
                }
            }
            Op::Trash(paths) => {
                if undo {
                    // The original spots must be free; the items themselves are in the trash.
                    let taken = paths.iter().find(|p| p.symlink_metadata().is_ok());
                    match taken {
                        Some(p) => (
                            false,
                            tr("Cannot undo: %1 already exists")
                                .replace("%1", &p.display().to_string()),
                        ),
                        None => (true, String::new()),
                    }
                } else {
                    // Trashing again needs the items back where they were.
                    let gone = paths.iter().find(|p| !p.exists());
                    match gone {
                        Some(p) => (
                            false,
                            tr("Cannot undo: %1 is gone").replace("%1", &p.display().to_string()),
                        ),
                        None => (true, String::new()),
                    }
                }
            }
        };
        if !ok {
            // Put the op back so it isn't lost, and tell the user.
            if undo {
                self.undo.push(op);
            } else {
                self.redo.push(op);
            }
            return self.error(message);
        }
        // Moving back and copying again can take as long as the first time, so they are transfers
        // too, and the op changes stacks as far as they get.
        if let Some((from, to, cut)) = match (&op, undo) {
            (Op::Move { from, to, .. }, true) => Some((to, from, true)),
            (Op::Move { from, to, .. }, false) => Some((from, to, true)),
            (Op::Copy { from, to, .. }, false) => Some((from, to, false)),
            _ => None,
        } {
            let pairs = from.iter().cloned().zip(to.iter().cloned()).collect();
            return self.start_transfer(Plan::Exact(pairs), cut, Some((undo, op)));
        }
        let work: Box<dyn FnOnce() -> Result<(), String> + Send> = match &op {
            Op::Move { .. } => unreachable!("a move was handed to a transfer above"),
            Op::Copy { to, replaced, .. } => {
                // The copies are deleted; the originals were never touched.
                let (targets, replaced) = (to.clone(), replaced.clone());
                Box::new(move || {
                    files::delete(&targets)?;
                    replaced.iter().try_for_each(|p| files::restore(p))
                })
            }
            Op::Rename { from, to } => {
                let pairs: Vec<(PathBuf, PathBuf)> = if undo {
                    to.iter()
                        .zip(from)
                        .map(|(t, f)| (t.clone(), f.clone()))
                        .collect()
                } else {
                    from.iter()
                        .zip(to)
                        .map(|(f, t)| (f.clone(), t.clone()))
                        .collect()
                };
                Box::new(move || {
                    // bulk_apply orders chains and reverts on failure, so the batch never
                    // stays half-renamed even if undo or redo hits a problem mid-way.
                    files::bulk_apply(pairs).map(|_| ())
                })
            }
            Op::CreateFolder(p) => {
                let p = p.clone();
                if undo {
                    Box::new(move || files::delete(std::slice::from_ref(&p)).map(|_| ()))
                } else {
                    Box::new(move || {
                        std::fs::create_dir(&p)
                            .map(|_| ())
                            .map_err(|e| e.to_string())
                    })
                }
            }
            Op::CreateFile(p) => {
                let p = p.clone();
                if undo {
                    Box::new(move || files::delete(std::slice::from_ref(&p)).map(|_| ()))
                } else {
                    Box::new(move || {
                        std::fs::OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .open(&p)
                            .map(|_| ())
                            .map_err(|e| e.to_string())
                    })
                }
            }
            Op::Trash(paths) => {
                let paths = paths.clone();
                if undo {
                    Box::new(move || {
                        for p in &paths {
                            files::restore(p)?;
                        }
                        Ok(())
                    })
                } else {
                    Box::new(move || files::trash(&paths).map(|_| ()))
                }
            }
        };
        let paths: Vec<PathBuf> = match &op {
            Op::Move { from, to, .. } | Op::Copy { from, to, .. } => {
                from.iter().chain(to.iter()).cloned().collect()
            }
            Op::Rename { from, to } => from.iter().chain(to.iter()).cloned().collect(),
            Op::CreateFolder(p) | Op::CreateFile(p) => vec![p.clone()],
            Op::Trash(paths) => paths.clone(),
        };
        let pane = self.pane_of(&paths);
        // A successful reversal moves the op to the other stack so it can be re-applied.
        if undo {
            self.redo.push(op);
        } else {
            self.undo.push(op);
        }
        self.busy += 1;
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            // A finished reversal refreshes its pane and clears the "Undo…" status.
            let _ = tx.send(Done {
                job: true,
                pane,
                result: work().map(|_| String::new()),
                op: None,
            });
            ctx.request_repaint();
        });
    }

    fn job(
        &mut self,
        label: String,
        work: impl FnOnce() -> Result<String, String> + Send + 'static,
    ) {
        self.job_recording(label, None, work);
    }

    /// A job whose undo entry `op` is recorded only once it has succeeded.
    fn job_recording(
        &mut self,
        label: String,
        op: Option<Op>,
        work: impl FnOnce() -> Result<String, String> + Send + 'static,
    ) {
        self.busy += 1;
        self.status = Some((label, false));
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        let pane = if self.active_pane && self.split.is_some() {
            PaneId::Split
        } else {
            PaneId::Tab(self.active_tab)
        };
        std::thread::spawn(move || {
            let _ = tx.send(Done {
                job: true,
                pane,
                result: work(),
                op,
            });
            ctx.request_repaint();
        });
    }

    /// Every paste, drop and move lands here, whichever pane or route it came from.
    fn paste_into(&mut self, paths: Vec<PathBuf>, dir: PathBuf, cut: bool) {
        // A network folder (as source or destination) is read-only until Ferry writes via GVfs.
        if gvfs::is_uri(&dir) || paths.iter().any(|p| gvfs::is_uri(p)) {
            return self.error(tr("Read-only network view"));
        }
        if !paths.is_empty() {
            self.start_transfer(Plan::Into { paths, dir }, cut, None);
        }
    }

    fn start_transfer(&mut self, plan: Plan, cut: bool, reverses: Option<(bool, Op)>) {
        let (first, n, dir) = match &plan {
            Plan::Into { paths, dir } => (paths.first(), paths.len(), Some(dir.as_path())),
            Plan::Exact(pairs) => (
                pairs.first().map(|(from, _)| from),
                pairs.len(),
                pairs.first().and_then(|(_, to)| to.parent()),
            ),
        };
        let name = |p: &Path| {
            p.file_name()
                .unwrap_or(p.as_os_str())
                .to_string_lossy()
                .into_owned()
        };
        let what = match first {
            Some(one) if n == 1 => name(one),
            _ => trn("%n items", n),
        };
        let title = if cut {
            tr("Moving %1 to %2")
        } else {
            tr("Copying %1 to %2")
        };
        // The folder first: a file's name may itself contain "%2".
        let title = title
            .replace("%2", &dir.map(name).unwrap_or_default())
            .replace("%1", &what);
        // An undone move gives back what it had replaced.
        let restore = match &reverses {
            Some((true, Op::Move { replaced, .. })) => replaced.clone(),
            _ => Vec::new(),
        };
        self.transfer_id += 1;
        let id = self.transfer_id;
        let progress = Arc::new(transfer::Progress::default());
        self.transfers.push(Transfer {
            id,
            title,
            progress: progress.clone(),
            started: Instant::now(),
            asking: false,
            sample: (Instant::now(), 0, 0.0),
            reverses,
        });
        self.status = None;
        let (tx, ctx, line) = (self.load_tx.clone(), self.ctx.clone(), self.line.clone());
        std::thread::spawn(move || {
            let ask = |clashes| {
                let (reply, answer) = channel();
                let _ = tx.send(Loaded::Clashes(Question { id, clashes, reply }));
                ctx.request_repaint();
                // Closing the dialog drops the other end, which gives up.
                answer.recv().ok()
            };
            let mut report = transfer::run(plan, cut, &progress, &line, &ask, files::trash);
            if report.errors.is_empty() && !progress.cancelled() {
                for path in &restore {
                    if let Err(e) = files::restore(path) {
                        report.errors.push(e);
                    }
                }
            }
            let _ = tx.send(Loaded::Transferred { id, report });
            ctx.request_repaint();
        });
    }

    /// A transfer ended: shows its result where it can be seen, and records it for undo.
    fn transferred(&mut self, id: u64, report: transfer::Report) {
        let Some(at) = self.transfers.iter().position(|t| t.id == id) else {
            return;
        };
        let t = self.transfers.remove(at);
        let folders: HashSet<PathBuf> = report
            .moved
            .iter()
            .chain(&report.copied)
            .flat_map(|(from, to)| [from.parent(), to.parent()])
            .flatten()
            .map(PathBuf::from)
            .collect();
        let shown: Vec<(PaneId, PathBuf)> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(i, pane)| (PaneId::Tab(i), pane.cwd.clone()))
            .chain(
                self.split
                    .iter()
                    .map(|pane| (PaneId::Split, pane.cwd.clone())),
            )
            // Below the folder counts too: the columns view shows its subfolders.
            .filter(|(_, cwd)| folders.iter().any(|f| f.starts_with(cwd)))
            .collect();
        for (pane, cwd) in shown {
            self.load_into(pane, cwd, None, false, false);
        }

        let n = report.moved.len() + report.copied.len();
        let new = t.reverses.is_none();
        if let Some((undo, op)) = t.reverses {
            self.reversed(undo, op, &report);
        } else {
            let of = |pairs: Vec<(PathBuf, PathBuf)>| {
                let replaced: HashSet<&PathBuf> = report.replaced.iter().collect();
                let (from, to): (Vec<_>, Vec<_>) = pairs.into_iter().unzip();
                let replaced = to
                    .iter()
                    .filter(|p| replaced.contains(p))
                    .cloned()
                    .collect();
                (from, to, replaced)
            };
            if !report.moved.is_empty() {
                let (from, to, replaced) = of(report.moved);
                self.record(Op::Move { from, to, replaced });
            }
            if !report.copied.is_empty() {
                let (from, to, replaced) = of(report.copied);
                self.record(Op::Copy { from, to, replaced });
            }
        }
        match report.errors.as_slice() {
            [] if t.progress.cancelled() => self.status = Some((tr("Cancelled"), false)),
            [] if new && n > 0 => self.status = Some((trn("Pasted %n items", n), false)),
            [] => {}
            [one] => self.error(one.clone()),
            [first, more @ ..] => {
                self.error(trn("%1 (and %n more problems)", more.len()).replace("%1", first))
            }
        }
    }

    /// Moves an undone or redone op to the other stack, as far as it really got; what is left
    /// stays where it was, to try again.
    fn reversed(&mut self, undo: bool, op: Op, report: &transfer::Report) {
        let (is_move, from, to, replaced) = match op {
            Op::Move { from, to, replaced } => (true, from, to, replaced),
            Op::Copy { from, to, replaced } => (false, from, to, replaced),
            _ => return,
        };
        let made = if is_move {
            &report.moved
        } else {
            &report.copied
        };
        let made: HashMap<&PathBuf, &PathBuf> = made.iter().map(|(from, to)| (from, to)).collect();
        let (mut done, mut left) = ((vec![], vec![]), (vec![], vec![]));
        for (f, t) in from.into_iter().zip(to) {
            let (pairs, pair) = match made.get(if undo { &t } else { &f }) {
                Some(&at) if undo => (&mut done, (at.clone(), t)),
                Some(&at) => (&mut done, (f, at.clone())),
                None => (&mut left, (f, t)),
            };
            pairs.0.push(pair.0);
            pairs.1.push(pair.1);
        }
        let make = |(from, to): (Vec<PathBuf>, Vec<PathBuf>), replaced| {
            if is_move {
                Op::Move { from, to, replaced }
            } else {
                Op::Copy { from, to, replaced }
            }
        };
        let (here, there) = if undo {
            (&mut self.undo, &mut self.redo)
        } else {
            (&mut self.redo, &mut self.undo)
        };
        if !left.0.is_empty() {
            here.push(make(left, replaced));
        }
        if !done.0.is_empty() {
            there.push(make(done, Vec::new()));
        }
    }

    /// Answers the open name-clash question, for this item or for all that are left.
    fn answer_clash(&mut self, choice: Choice) {
        let Some(Dialog::Clash {
            question,
            mut choices,
            all,
        }) = self.dialog.take()
        else {
            return;
        };
        let n = question.clashes.len();
        choices.resize(if all { n } else { choices.len() + 1 }, choice);
        if choices.len() < n {
            self.dialog = Some(Dialog::Clash {
                question,
                choices,
                all,
            });
            return;
        }
        if let Some(t) = self.transfers.iter_mut().find(|t| t.id == question.id) {
            t.asking = false;
            t.started = Instant::now();
        }
        let _ = question.reply.send(choices);
    }

    /// Starts a program without blocking, and reports in the window if it fails.
    fn launch(&mut self, mut command: Command, what: String) {
        match command.spawn() {
            Err(e) => self.error(format!("{what}: {e}")),
            Ok(mut child) => {
                let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
                std::thread::spawn(move || {
                    if child.wait().is_ok_and(|s| !s.success()) {
                        let message = tr("Couldn't open %1").replace("%1", &what);
                        let _ = tx.send(Done {
                            job: false,
                            pane: PaneId::Tab(0),
                            result: Err(message),
                            op: None,
                        });
                        ctx.request_repaint();
                    }
                });
            }
        }
    }

    /// Whether a path in the shown folder is a folder, from the listing rather than the disk.
    fn is_folder(&self, path: &Path) -> bool {
        self.entries.iter().any(|e| e.is_dir && e.path == path) || self.column_dirs.contains(path)
    }

    fn open(&mut self, path: PathBuf) {
        if self.is_folder(&path) {
            self.go(path, None, true);
        } else {
            self.open_file(path);
        }
    }

    /// Archives offer to extract, text opens in the built-in editor, everything else in its
    /// default app.
    fn open_file(&mut self, path: PathBuf) {
        // A GVfs entry has no local bytes: the editor and the extractor would both read a
        // path that is not on disk. The default app takes the URI itself.
        if gvfs::is_uri(&path) {
            return self.open_external(path);
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if crate::archive::kind(&name).is_some() {
            self.ask_extract(path);
        } else if crate::editor::wants(self.thumbs.mime_for(&path)) {
            self.open_editor(path, false);
        } else {
            self.open_external(path);
        }
    }

    /// Opens Properties, reading facts and counting contents in the background.
    fn open_properties(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let stop = crate::props::stop_flag();
        if let [path] = &paths[..] {
            let (tx, ctx, path) = (self.load_tx.clone(), self.ctx.clone(), path.clone());
            std::thread::spawn(move || {
                let result = crate::props::info(&path);
                let _ = tx.send(Loaded::Info { path, result });
                ctx.request_repaint();
            });
        }
        let (tx, ctx, list, flag) = (
            self.load_tx.clone(),
            self.ctx.clone(),
            paths.clone(),
            stop.clone(),
        );
        std::thread::spawn(move || {
            let counts = crate::props::usage(&list, &flag);
            if !flag.load(std::sync::atomic::Ordering::Relaxed) {
                let _ = tx.send(Loaded::Usage {
                    paths: list,
                    counts,
                });
                ctx.request_repaint();
            }
        });
        self.open_dialog(Dialog::Properties(Box::new(Props {
            paths,
            tab: 0,
            info: None,
            usage: None,
            sums: [None, None],
            verify: String::new(),
            error: None,
            _stop: Stop(stop),
        })));
    }

    /// The Properties dialog's body; returns a permission change to apply, if one was made.
    fn properties_ui(
        ui: &mut Ui,
        props: &mut Props,
        p: &Palette,
        tx: &Sender<Loaded>,
        ctx: &egui::Context,
        mime: Option<String>,
    ) -> Option<u32> {
        let mut new_mode = None;
        let single = props.paths.len() == 1;
        let first = &props.paths[0];
        let name = first
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "/".into());
        let is_dir = props
            .info
            .as_ref()
            .and_then(|i| i.as_ref().ok())
            .is_some_and(|i| i.is_dir);
        ui.label(
            RichText::new(if single {
                name.clone()
            } else {
                trn("%n items", props.paths.len())
            })
            .size(16.0)
            .color(p.bright),
        );
        ui.add_space(6.0);
        if single {
            ui.horizontal(|ui| {
                let tabs = if is_dir {
                    vec![tr("General"), tr("Permissions")]
                } else {
                    vec![tr("General"), tr("Permissions"), tr("Checksums")]
                };
                for (i, t) in tabs.into_iter().enumerate() {
                    if ui.selectable_label(props.tab == i as u8, t).clicked() {
                        props.tab = i as u8;
                    }
                }
            });
            ui.separator();
        }
        let row = |ui: &mut Ui, key: String, value: String| {
            ui.label(RichText::new(key).color(p.dim));
            ui.add(egui::Label::new(RichText::new(value).color(p.fg)).wrap());
            ui.end_row();
        };
        let contents = |usage: Option<(u64, u64, u64)>| match usage {
            None => tr("Counting…"),
            Some((files, dirs, bytes)) => format!(
                "{}, {} · {}",
                trn("%n files", files as usize),
                trn("%n folders", dirs as usize),
                crate::files::human_size(bytes)
            ),
        };
        let info = match &props.info {
            Some(Ok(i)) => Some(i.clone()),
            Some(Err(e)) => {
                ui.label(RichText::new(e.as_str()).color(p.red));
                None
            }
            None if single => {
                ui.spinner();
                None
            }
            None => None,
        };
        match (props.tab, info) {
            (0, _) if !single => {
                egui::Grid::new("props-many")
                    .num_columns(2)
                    .spacing([16.0, 6.0])
                    .show(ui, |ui| {
                        row(ui, tr("Contents"), contents(props.usage));
                        row(
                            ui,
                            tr("Location"),
                            first.parent().unwrap_or(first).display().to_string(),
                        );
                    });
            }
            (0, Some(i)) => {
                egui::Grid::new("props-general")
                    .num_columns(2)
                    .spacing([16.0, 6.0])
                    .show(ui, |ui| {
                        let kind = if i.is_dir {
                            tr("Folder")
                        } else {
                            mime.clone().unwrap_or_else(|| tr("File"))
                        };
                        row(ui, tr("Type"), kind);
                        row(
                            ui,
                            tr("Location"),
                            first.parent().unwrap_or(first).display().to_string(),
                        );
                        if let Some(target) = &i.link {
                            row(ui, tr("Link to"), target.display().to_string());
                        }
                        if i.is_dir {
                            row(ui, tr("Contents"), contents(props.usage));
                        } else {
                            row(
                                ui,
                                tr("Size"),
                                format!(
                                    "{} ({} {})",
                                    crate::files::human_size(i.size),
                                    i.size,
                                    tr("bytes")
                                ),
                            );
                            row(ui, tr("On disk"), crate::files::human_size(i.on_disk));
                        }
                        for (key, time) in [
                            (tr("Modified"), i.modified),
                            (tr("Accessed"), i.accessed),
                            (tr("Created"), i.created),
                        ] {
                            if let Some(t) = time {
                                row(ui, key, crate::files::format_time(t));
                            }
                        }
                        if let Some(free) = i.free {
                            row(ui, tr("Free space"), crate::files::human_size(free));
                        }
                    });
            }
            (1, Some(i)) => {
                egui::Grid::new("props-owner")
                    .num_columns(2)
                    .spacing([16.0, 6.0])
                    .show(ui, |ui| {
                        row(ui, tr("Owner"), i.owner.clone());
                        row(ui, tr("Group"), i.group.clone());
                    });
                ui.add_space(8.0);
                let mut mode = i.mode;
                egui::Grid::new("props-mode")
                    .num_columns(4)
                    .spacing([18.0, 6.0])
                    .show(ui, |ui| {
                        ui.label("");
                        for h in [
                            tr("Read"),
                            tr("Write"),
                            if i.is_dir { tr("Enter") } else { tr("Run") },
                        ] {
                            ui.label(RichText::new(h).color(p.dim));
                        }
                        ui.end_row();
                        for (who, shift) in [(tr("Owner"), 6), (tr("Group"), 3), (tr("Others"), 0)]
                        {
                            ui.label(RichText::new(who).color(p.dim));
                            for bit in [4u32, 2, 1] {
                                let mask = bit << shift;
                                let mut on = mode & mask != 0;
                                if ui
                                    .add_enabled(i.mine, egui::Checkbox::without_text(&mut on))
                                    .changed()
                                {
                                    mode = if on { mode | mask } else { mode & !mask };
                                }
                            }
                            ui.end_row();
                        }
                    });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "{}   {:03o}",
                        crate::props::mode_string(mode),
                        mode & 0o777
                    ))
                    .monospace()
                    .color(p.fg),
                );
                if !i.is_dir {
                    ui.add_space(6.0);
                    let mut exec = mode & 0o100 != 0;
                    if ui
                        .add_enabled(
                            i.mine,
                            egui::Checkbox::new(&mut exec, tr("Allow running as a program")),
                        )
                        .changed()
                    {
                        mode = crate::props::executable(mode, exec);
                    }
                }
                if !i.mine {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(tr("Only %1 can change these.").replace("%1", &i.owner))
                            .color(p.dim)
                            .size(12.0),
                    );
                }
                if mode != i.mode {
                    new_mode = Some(mode);
                }
            }
            (2, Some(_)) => {
                for (which, (label, tool)) in SUMS.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(*label).color(p.dim));
                        match &props.sums[which] {
                            None => {
                                if ui.button(tr("Calculate")).clicked() {
                                    props.sums[which] = Some(None);
                                    let (tx, ctx, path, tool) =
                                        (tx.clone(), ctx.clone(), first.clone(), tool.to_string());
                                    std::thread::spawn(move || {
                                        let result = crate::props::checksum(&path, &tool);
                                        let _ = tx.send(Loaded::Sum {
                                            path,
                                            which,
                                            result,
                                        });
                                        ctx.request_repaint();
                                    });
                                }
                            }
                            Some(None) => {
                                ui.spinner();
                            }
                            Some(Some(Ok(sum))) => {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(sum.as_str())
                                            .monospace()
                                            .size(12.0)
                                            .color(p.fg),
                                    )
                                    .wrap(),
                                );
                            }
                            Some(Some(Err(e))) => {
                                ui.label(RichText::new(e.as_str()).color(p.red));
                            }
                        }
                    });
                }
                ui.add_space(8.0);
                ui.add(
                    TextEdit::singleline(&mut props.verify)
                        .hint_text(tr("Paste a checksum to compare"))
                        .desired_width(f32::INFINITY)
                        .margin(Margin::symmetric(8, 5)),
                );
                let wanted = props.verify.trim().to_lowercase();
                if !wanted.is_empty() {
                    let matched = SUMS.iter().enumerate().find(
                        |(w, _)| matches!(&props.sums[*w], Some(Some(Ok(sum))) if *sum == wanted),
                    );
                    let computed = props.sums.iter().any(|s| matches!(s, Some(Some(Ok(_)))));
                    match matched {
                        Some((_, (label, _))) => {
                            ui.label(
                                RichText::new(tr("Matches the %1 checksum").replace("%1", label))
                                    .color(p.green),
                            );
                        }
                        None if computed => {
                            ui.label(RichText::new(tr("Doesn't match")).color(p.red));
                        }
                        None => {
                            ui.label(
                                RichText::new(tr("Calculate a checksum to compare")).color(p.dim),
                            );
                        }
                    }
                }
            }
            _ => {}
        }
        if let Some(e) = &props.error {
            ui.add_space(4.0);
            ui.label(RichText::new(e.as_str()).color(p.red));
        }
        new_mode
    }

    fn ask_extract(&mut self, path: PathBuf) {
        self.open_dialog(Dialog::Extract {
            path: path.clone(),
            listing: None,
        });
        let (tx, ctx) = (self.load_tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let result = crate::archive::list(&path);
            let _ = tx.send(Loaded::Listing { path, result });
            ctx.request_repaint();
        });
    }

    fn open_external(&mut self, path: PathBuf) {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut command = Command::new("xdg-open");
        command.arg(&path);
        self.launch(command, name);
    }

    /// Opens a file in the built-in editor, reading it on a background thread.
    fn open_editor(&mut self, path: PathBuf, forced: bool) {
        if self.editor.as_ref().is_some_and(|e| e.dirty()) {
            return self.error(tr("Save or close the file being edited first"));
        }
        // The editor covers the whole window; remember which pane it came from so closing it
        // refreshes that one.
        self.editor_pane = if self.active_pane && self.split.is_some() {
            PaneId::Split
        } else {
            PaneId::Tab(self.active_tab)
        };
        self.editor = Some(crate::editor::Editor::loading(path.clone()));
        let (tx, ctx) = (self.load_tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let result = crate::editor::read(&path);
            let _ = tx.send(Loaded::Text {
                path,
                forced,
                result,
            });
            ctx.request_repaint();
        });
    }

    fn text_loaded(
        &mut self,
        path: PathBuf,
        forced: bool,
        result: std::io::Result<(crate::editor::Opened, Option<SystemTime>)>,
    ) {
        use crate::editor::Opened;
        let Some(editor) = self.editor.as_mut().filter(|e| e.path == path && e.loading) else {
            return;
        };
        match result {
            Ok((Opened::Text(text), mtime)) => {
                editor.loaded(text, mtime, false);
                self.focus_editor = true;
                self.status = None;
            }
            Ok((Opened::ReadOnly(text), mtime)) => {
                editor.loaded(text, mtime, true);
                self.status = Some((tr("Not UTF-8 text, so it opens read-only"), false));
            }
            Ok((opened, _)) => {
                let message = crate::editor::refusal(&opened).unwrap_or_default();
                self.editor = None;
                if forced {
                    self.error(tr("Can't open this file as text"));
                } else {
                    self.status = Some((message, false));
                    self.open_external(path);
                }
                return;
            }
            Err(e) => {
                self.editor = None;
                return self.error(format!("{}: {e}", path.display()));
            }
        }
        let title = format!(
            "{} — Ferry",
            self.editor.as_ref().map(|e| e.name()).unwrap_or_default()
        );
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::Title(title));
    }

    fn save_editor(&mut self, force: bool) {
        let Some(editor) = self
            .editor
            .as_mut()
            .filter(|e| !e.read_only && !e.loading && !e.saving)
        else {
            return;
        };
        editor.saving = true;
        let (path, text, opened_at) = (editor.path.clone(), editor.text.clone(), editor.mtime);
        let (tx, ctx) = (self.load_tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let result = crate::editor::save(&path, &text, opened_at, force);
            let _ = tx.send(Loaded::Saved { path, text, result });
            ctx.request_repaint();
        });
    }

    fn text_saved(
        &mut self,
        path: PathBuf,
        text: String,
        result: Result<Option<SystemTime>, crate::editor::SaveError>,
    ) {
        let Some(editor) = self.editor.as_mut().filter(|e| e.path == path) else {
            return;
        };
        match result {
            Ok(mtime) => {
                editor.saved(text, mtime);
                self.status = Some((tr("Saved %1").replace("%1", &editor.name()), false));
                match self.after_save.take() {
                    Some(AfterSave::Close) => self.close_editor(),
                    Some(AfterSave::Quit) => self.quit(),
                    None => {}
                }
            }
            Err(crate::editor::SaveError::ChangedOnDisk) => {
                editor.saving = false;
                self.dialog = Some(Dialog::ChangedOnDisk);
            }
            Err(crate::editor::SaveError::Failed(message)) => {
                editor.saving = false;
                self.after_save = None;
                self.error(message);
            }
        }
    }

    /// Back to the folder; asks first when there are unsaved changes.
    fn request_close_editor(&mut self) {
        match &self.editor {
            Some(e) if e.dirty() => self.dialog = Some(Dialog::Unsaved { quit: false }),
            Some(_) => self.close_editor(),
            None => {}
        }
    }

    fn close_editor(&mut self) {
        if let Some(editor) = self.editor.take() {
            self.folder_title();
            // Select the file just edited, with its new size and date — in the pane it came
            // from; a closed tab or split falls back to the active pane.
            let pane = self.pane_or_active(self.editor_pane);
            let (was_tab, was_pane) = self.borrow_pane(pane);
            self.reload(Some(editor.path));
            self.active_tab = was_tab;
            self.active_pane = was_pane;
        }
    }

    fn quit(&mut self) {
        if !self.transfers.is_empty() {
            self.dialog = Some(Dialog::StopTransfers);
            return;
        }
        self.allow_close = true;
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// The editor in place of the folder: a header with the file's name and actions, a find
    /// bar, and the text with line numbers, highlighted, or Markdown rendered.
    fn editor_view(&mut self, ui: &mut Ui) {
        let p = self.p();
        let z = self.zoom_editor;
        if self
            .code_theme
            .as_ref()
            .is_none_or(|(made_from, _)| *made_from != p)
        {
            self.code_theme = Some((p, crate::highlight::theme(&p)));
        }
        let radius = self.theme.radius().min(6);
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let Some((_, code_theme)) = self.code_theme.as_ref() else {
            return;
        };
        let (dirty, read_only, saving, loading) = (
            editor.dirty(),
            editor.read_only,
            editor.saving,
            editor.loading,
        );
        let markdown = crate::markdown::is_markdown(&editor.path);
        let path = editor.path.clone();
        let mut action = None;
        ui.horizontal(|ui| {
            if ui
                .add(egui::Button::new(RichText::new("\u{f053}").size(14.0)).frame(false))
                .on_hover_text(tr("Back to the folder (Esc)"))
                .clicked()
            {
                action = Some(Action::CloseEditor);
            }
            ui.label(RichText::new(editor.name()).size(15.0).color(p.bright));
            if dirty {
                ui.label(RichText::new("\u{25cf}").color(p.accent))
                    .on_hover_text(tr("Unsaved changes"));
            }
            if read_only && !loading {
                ui.label(RichText::new(tr("Read-only")).size(12.0).color(p.yellow));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let fill = if dirty { p.accent } else { p.surface };
                let save =
                    egui::Button::new(RichText::new(tr("Save")).color(crate::theme::on(fill)))
                        .fill(fill);
                if ui
                    .add_enabled(dirty && !saving, save)
                    .on_hover_text("Ctrl+S")
                    .clicked()
                {
                    action = Some(Action::SaveEditor(false));
                }
                if saving {
                    ui.spinner();
                }
                if ui.button(tr("Open With Default App")).clicked() {
                    action = Some(Action::OpenExternal(path.clone()));
                }
                if markdown && !loading {
                    let label = if editor.preview {
                        tr("Edit")
                    } else {
                        tr("Preview")
                    };
                    if ui.button(label).on_hover_text("Ctrl+E").clicked() {
                        editor.preview = !editor.preview;
                    }
                }
                if !editor.preview
                    && !loading
                    && icon_button(ui, '\u{f002}', true, &tr("Find (Ctrl+F)")).clicked()
                {
                    editor.find.get_or_insert_with(String::new);
                    editor.focus_find = true;
                }
            });
        });
        ui.add_space(4.0);
        if loading {
            ui.centered_and_justified(|ui| ui.spinner());
            self.pending.extend(action);
            return;
        }
        if editor.preview {
            egui::Frame::new()
                .fill(p.sidebar)
                .corner_radius(CornerRadius::same(radius))
                .inner_margin(Margin::symmetric(20, 14))
                .show(ui, |ui| {
                    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                        // A readable line length, like a page.
                        ui.set_max_width(ui.available_width().min(860.0 * z));
                        crate::markdown::show(ui, &editor.text, &p, code_theme, (15.0 * z).round());
                    });
                });
            self.pending.extend(action);
            return;
        }

        // The find bar.
        if editor.find.is_some() {
            let (mut changed, mut step, mut close) = (false, None, false);
            let (count, current) = (editor.found.len(), editor.current);
            let focus_find = std::mem::take(&mut editor.focus_find);
            if let Some(find) = editor.find.as_mut() {
                ui.horizontal(|ui| {
                    let edit = ui.add(
                        TextEdit::singleline(find)
                            .id(egui::Id::unique("ferry-find"))
                            .hint_text(format!("\u{f002}  {}", tr("Find in this file")))
                            .desired_width(280.0)
                            .margin(Margin::symmetric(8, 4)),
                    );
                    if focus_find {
                        edit.request_focus();
                        // Select what's there, so typing starts a new search.
                        let mut state = TextEdit::load_state(ui.ctx(), edit.id).unwrap_or_default();
                        state
                            .cursor
                            .set_char_range(Some(egui::text::CCursorRange::two(
                                egui::text::CCursor::new(0),
                                egui::text::CCursor::new(find.chars().count()),
                            )));
                        state.store(ui.ctx(), edit.id);
                    }
                    changed = edit.changed();
                    if edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        step = Some(!ui.input(|i| i.modifiers.shift));
                        edit.request_focus();
                    }
                    let summary = match (count, current) {
                        (0, _) if find.is_empty() => String::new(),
                        (0, _) => tr("No matches"),
                        (n, Some(c)) => tr("%1 of %2")
                            .replace("%1", &(c + 1).to_string())
                            .replace("%2", &n.to_string()),
                        (n, None) => trn("%n matches", n),
                    };
                    let color = if count == 0 && !find.is_empty() {
                        p.red
                    } else {
                        p.dim
                    };
                    ui.label(RichText::new(summary).color(color));
                    if icon_button(ui, '\u{f077}', count > 0, &tr("Previous (Shift+Enter)"))
                        .clicked()
                    {
                        step = Some(false);
                    }
                    if icon_button(ui, '\u{f078}', count > 0, &tr("Next (Enter)")).clicked() {
                        step = Some(true);
                    }
                    if icon_button(ui, '\u{f00d}', true, &tr("Close (Esc)")).clicked() {
                        close = true;
                    }
                });
            }
            if changed {
                editor.refind();
                editor.current = None;
                editor.step(true);
            }
            if let Some(forward) = step {
                editor.step(forward);
            }
            if close {
                editor.find = None;
                editor.refind();
            }
            ui.add_space(4.0);
        }

        let size = (14.0 * z).round();
        let font = FontId::monospace(size);
        let numbers = editor.line_numbers();
        let focus = std::mem::take(&mut self.focus_editor);
        let (found, current) = (editor.found.clone(), editor.current);
        let select = editor.select.take();
        let id = egui::Id::unique(("ferry-editor", &path));
        // Highlighting runs only when the text, the matches or the look changed.
        let mut cache = self.editor_layout.take();
        let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, _wrap: f32| {
            use std::hash::{Hash, Hasher};
            let text = buf.as_str();
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (text, &path, &found, current, size.to_bits(), p.fg, p.accent).hash(&mut h);
            let key = h.finish();
            let job = match &cache {
                Some((k, job)) if *k == key => job.clone(),
                _ => {
                    let job = crate::highlight::layout(
                        text, &path, code_theme, &p, &font, &found, current,
                    );
                    cache = Some((key, job.clone()));
                    job
                }
            };
            ui.ctx().fonts_mut(|f| f.layout_job(job))
        };
        egui::Frame::new()
            .fill(p.sidebar)
            .corner_radius(CornerRadius::same(radius))
            .inner_margin(Margin::symmetric(6, 6))
            .show(ui, |ui| {
                ScrollArea::both().auto_shrink(false).show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.label(RichText::new(numbers).font(font.clone()).color(p.dim));
                        ui.add_space(6.0);
                        let size = ui.available_size();
                        let output = if read_only {
                            // A &str buffer: selectable and copyable, but not editable.
                            let mut text: &str = &editor.text;
                            TextEdit::multiline(&mut text)
                                .id(id)
                                .frame(egui::Frame::NONE)
                                .margin(Margin::ZERO)
                                .desired_width(f32::INFINITY)
                                .min_size(size)
                                .layouter(&mut layouter)
                                .show(ui)
                        } else {
                            TextEdit::multiline(&mut editor.text)
                                .id(id)
                                .code_editor()
                                .frame(egui::Frame::NONE)
                                .margin(Margin::ZERO)
                                .lock_focus(true)
                                .desired_width(f32::INFINITY)
                                .min_size(size)
                                .layouter(&mut layouter)
                                .show(ui)
                        };
                        if focus {
                            output.response.request_focus();
                        }
                        if output.response.changed() && editor.find.is_some() {
                            editor.refind();
                        }
                        // Select a match (or a line) and bring it into view.
                        if let Some(range) = select {
                            let chars = |b: usize| {
                                egui::text::CCursor::new(
                                    editor.text.get(..b).map_or(0, |t| t.chars().count()),
                                )
                            };
                            let (a, b) = (chars(range.start), chars(range.end));
                            let mut state = output.state;
                            // The cursor goes to the match without selecting it: a selection would paint over the highlight.
                            state
                                .cursor
                                .set_char_range(Some(egui::text::CCursorRange::one(a)));
                            state.store(ui.ctx(), output.response.id);
                            let rect = output
                                .galley
                                .pos_from_cursor(b)
                                .translate(output.galley_pos.to_vec2());
                            ui.scroll_to_rect(rect.expand2(vec2(60.0, 0.0)), Some(Align::Center));
                        }
                    });
                });
            });
        self.editor_layout = cache;
        self.pending.extend(action);
    }

    /// Keys while the editor is open: everything else belongs to the text.
    fn editor_key(&mut self, key: Key, m: Modifiers, ctx: &egui::Context) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        match key {
            Key::S if m.command => self.pending.push(Action::SaveEditor(false)),
            Key::W if m.command => self.pending.push(Action::CloseEditor),
            Key::Escape if editor.find.is_some() => {
                editor.find = None;
                editor.refind();
                self.focus_editor = true;
            }
            Key::Escape => self.pending.push(Action::CloseEditor),
            Key::F if m.command && !editor.preview && !editor.loading => {
                editor.find.get_or_insert_with(String::new);
                editor.focus_find = true;
            }
            Key::F3 => editor.step(!m.shift),
            Key::E if m.command && crate::markdown::is_markdown(&editor.path) => {
                editor.preview = !editor.preview;
            }
            Key::Q if m.command => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Key::Plus | Key::Equals if m.command => self.zoom_by(1.25),
            Key::Minus if m.command => self.zoom_by(0.8),
            Key::Num0 if m.command => self.zoom_by(0.0),
            _ => {}
        }
    }

    fn apply(&mut self, action: Action) {
        // A GVfs location is read-only until Ferry can write through GVfs too.
        if self.uri.is_some() && disk_action(&action) {
            return self.error(tr("Read-only network view"));
        }
        match action {
            Action::ToggleSplit => {
                if self.split.is_some() {
                    // Closing: the right pane's place is gone with it.
                    self.split = None;
                    self.active_pane = false;
                } else {
                    // Store the pane first so `load_into` bumps its generation from 0 to 1;
                    // a load started before the pane exists would race a later one at gen 1.
                    let cwd = self.cwd.clone();
                    self.split = Some(Pane::new(cwd.clone()));
                    self.load_into(PaneId::Split, cwd, None, false, true);
                }
            }
            Action::SwitchPane => {
                if self.split.is_some() {
                    self.active_pane = !self.active_pane;
                }
            }
            Action::NewTab => {
                let cwd = self.cwd.clone();
                let i = self.active_tab + 1;
                self.tabs.insert(i, Pane::new(cwd.clone()));
                // Re-read the folder so the new tab shows its contents.
                self.load_into(PaneId::Tab(i), cwd, None, false, true);
                self.active_tab = i;
            }
            Action::CloseTab(i) => {
                if self.tabs.len() == 1 {
                    return self.quit();
                }
                self.tabs.remove(i);
                if i == self.active_tab {
                    // The neighbour that takes its place is the next tab, or the previous one
                    // when the last was closed.
                    self.active_tab = (i + 1).min(self.tabs.len() - 1);
                } else if i < self.active_tab {
                    // Closing a tab before it shifts the active one down by one.
                    self.active_tab -= 1;
                }
                let cwd = self.cwd.clone();
                self.load_into(PaneId::Tab(self.active_tab), cwd, None, false, true);
            }
            Action::NextTab => {
                if self.tabs.len() > 1 {
                    let cwd = self.cwd.clone();
                    self.active_tab = (self.active_tab + 1) % self.tabs.len();
                    self.load_into(PaneId::Tab(self.active_tab), cwd, None, false, true);
                }
            }
            Action::PrevTab => {
                if self.tabs.len() > 1 {
                    let cwd = self.cwd.clone();
                    self.active_tab = (self.active_tab + self.tabs.len() - 1) % self.tabs.len();
                    self.load_into(PaneId::Tab(self.active_tab), cwd, None, false, true);
                }
            }
            Action::Go(p) => self.go(p, None, true),
            Action::Back => {
                if let Some(p) = self.back.pop() {
                    let from = self.cwd.clone();
                    self.forward.push(from.clone());
                    self.go(p, Some(from), false);
                }
            }
            Action::Forward => {
                if let Some(p) = self.forward.pop() {
                    // Both fields live on the Pane; one borrow of it keeps them apart.
                    let from = self.cwd.clone();
                    self.back.push(from);
                    self.go(p, None, false);
                }
            }
            Action::Up => {
                let from = self.cwd.clone();
                if let Some(uri) = self.uri.clone() {
                    // Up from a share root has nowhere to go, like Up from "/".
                    if let Some(parent) = gvfs::uri_parent(&uri) {
                        self.go(PathBuf::from(parent), Some(from), true);
                    }
                } else if let Some(parent) = from.parent().map(PathBuf::from) {
                    self.go(parent, Some(from), true);
                }
            }
            Action::Open => {
                let targets = self.targets();
                // Several folders can't all be shown at once, so open the first; files all open.
                if let Some(dir) = targets.iter().find(|p| self.is_folder(p)) {
                    self.open(dir.clone());
                } else {
                    for p in targets {
                        self.open(p);
                    }
                }
            }
            Action::Trash => {
                let paths = self.targets();
                if paths.is_empty() {
                    return;
                }
                let n = paths.len();
                // The paths are known up front, so they travel with the job and its Op is
                // recorded in poll() once it succeeds.
                let pending = paths.clone();
                self.job(tr("Moving to the trash…"), move || {
                    files::trash(&paths).map(|_| trn("Moved %n items to the trash", n))
                });
                self.trash_pending = Some(pending);
            }
            Action::AskDelete => {
                let paths = self.targets();
                if !paths.is_empty() {
                    self.open_dialog(Dialog::Delete { paths });
                }
            }
            Action::AskRename => {
                if let [path] = self.targets().as_slice() {
                    let path = path.clone();
                    let text = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    self.open_dialog(Dialog::Rename {
                        path,
                        text,
                        error: None,
                    });
                }
            }
            Action::AskBulkRename(targets) => {
                if !targets.is_empty() {
                    self.open_dialog(Dialog::BulkRename {
                        targets,
                        pattern: String::new(),
                        replacement: String::new(),
                        regex: false,
                        plan: Err(tr("Enter something to find")),
                    });
                    self.focus_bulk = true;
                }
            }
            Action::AskNewFolder => self.open_dialog(Dialog::NewFolder {
                text: tr("New Folder"),
                error: None,
            }),
            Action::Copy | Action::Cut => {
                let cut = matches!(action, Action::Cut);
                let paths = self.targets();
                if paths.is_empty() {
                    return;
                }
                // The paths also go on the system clipboard as text, so they paste into a terminal too.
                let text = paths
                    .iter()
                    .map(|p| p.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("\n");
                self.ctx.copy_text(text.clone());
                let n = paths.len();
                self.status = Some((
                    if cut {
                        trn("Cut %n items", n)
                    } else {
                        trn("Copied %n items", n)
                    },
                    false,
                ));
                self.clip = Some(Clip { paths, cut, text });
            }
            Action::Paste => {
                if let Some(clip) = &self.clip {
                    let (paths, cut) = (clip.paths.clone(), clip.cut);
                    // Copied out of a network view: URIs the disk paste could only fail on.
                    if paths.iter().any(|p| gvfs::is_uri(p)) {
                        return self.error(tr("Read-only network view"));
                    }
                    self.paste(paths, cut);
                }
            }
            Action::Undo => self.reverse(true),
            Action::Redo => self.reverse(false),
            Action::PasteText(text) => {
                // shortcut: file:// URIs are taken literally, without percent-decoding; decode them if
                // pasting from browsers or other file managers turns out to matter.
                let paths: Vec<PathBuf> = text
                    .lines()
                    .map(|l| PathBuf::from(l.trim().strip_prefix("file://").unwrap_or(l.trim())))
                    .filter(|p| p.is_absolute() && p.symlink_metadata().is_ok())
                    .collect();
                if paths.is_empty() {
                    return self.error(tr("The clipboard holds no files"));
                }
                let cut = self.clip.as_ref().is_some_and(|c| c.cut && c.text == text);
                self.paste(paths, cut);
            }
            Action::CopyPath => {
                let text = self
                    .targets()
                    .iter()
                    .map(|p| p.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("\n");
                self.ctx.copy_text(if text.is_empty() {
                    self.cwd.to_string_lossy().into_owned()
                } else {
                    text
                });
            }
            Action::Terminal => {
                let mut command = Command::new("xdg-terminal-exec");
                command.arg(format!("--dir={}", self.cwd.display()));
                self.launch(command, tr("Terminal"));
            }
            Action::Refresh => {
                self.places = files::places();
                self.refresh();
            }
            Action::ToggleHidden => {
                self.show_hidden = !self.show_hidden;
                self.rebuild_view();
            }
            Action::SelectAll => {
                self.selected = self
                    .view
                    .iter()
                    .map(|&i| self.entries[i].path.clone())
                    .collect();
            }
            Action::DropInto { paths, dir, copy } => self.paste_into(paths, dir, !copy),
            Action::AddPlaces(paths) => {
                let folders: Vec<PathBuf> =
                    paths.into_iter().filter(|p| !self.in_places(p)).collect();
                if folders.is_empty() {
                    return self.status = Some((tr("Already in Bookmarks"), false));
                }
                match files::update_bookmarks(&self.bookmarks_file, &folders, None) {
                    Ok(n) => self.status = Some((trn("Added %n folders to Bookmarks", n), false)),
                    Err(e) => self.error(format!("{}: {e}", self.bookmarks_file.display())),
                }
                self.bookmarks = files::bookmarks(&self.bookmarks_file);
            }
            Action::EditText(path) => self.open_editor(path, true),
            Action::AskNewFile => self.open_dialog(Dialog::NewFile {
                text: tr("untitled.txt"),
                error: None,
                content: None,
            }),
            Action::Search => self.open_search(),
            Action::CloseSearch => self.close_search(),
            Action::OpenFound { path, is_dir, line } => {
                if is_dir {
                    self.go(path, None, true);
                } else if let Some(line) = line {
                    let query = self.search.as_ref().map(|s| s.text.trim().to_string());
                    self.open_editor(path.clone(), true);
                    if let Some(editor) =
                        self.editor.as_mut().filter(|e| e.loading && e.path == path)
                    {
                        editor.line = Some(line);
                        editor.find = query;
                    }
                } else {
                    // The results stay, so closing the file comes back to them.
                    self.open_file(path);
                }
            }
            Action::OpenDevice(d) => {
                if d.kind == devices::Kind::Encrypted {
                    // A locked container has nothing to mount; ask for its passphrase.
                    self.pending.push(Action::AskUnlock(d));
                    return;
                }
                match (&d.mount, &d.block) {
                    (Some(path), _) => self.go(path.clone(), None, true),
                    (None, Some(block)) if !d.fstype.is_empty() => {
                        self.busy += 1;
                        self.status = Some((tr("Mounting %1…").replace("%1", &d.name), false));
                        let (tx, ctx, block) =
                            (self.load_tx.clone(), self.ctx.clone(), block.clone());
                        std::thread::spawn(move || {
                            let _ = tx.send(Loaded::Mounted(devices::mount(&block)));
                            ctx.request_repaint();
                        });
                    }
                    _ => self.error(
                        tr("%1 has no filesystem yet. Format it to use it.").replace("%1", &d.name),
                    ),
                }
            }
            Action::AskUnlock(d) => {
                self.open_dialog(Dialog::Unlock {
                    device: d,
                    pass: String::new(),
                });
            }
            Action::Unmount(d) => {
                self.leave(&d);
                let (name, block) = (d.name.clone(), d.block.clone().unwrap_or_default());
                self.job(tr("Unmounting %1…").replace("%1", &name), move || {
                    devices::unmount(&block).map(|_| tr("Unmounted %1").replace("%1", &name))
                });
            }
            Action::Eject(d) => {
                self.leave(&d);
                let name = d.name.clone();
                self.job(tr("Ejecting %1…").replace("%1", &name), move || {
                    devices::eject(&d).map(|_| tr("You can unplug %1 now").replace("%1", &name))
                });
            }
            Action::Extract { paths, dest } => {
                let Some(first) = paths.first() else { return };
                let name = first
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.busy += 1;
                self.status = Some((tr("Extracting %1…").replace("%1", &name), false));
                let (tx, ctx) = (self.load_tx.clone(), self.ctx.clone());
                std::thread::spawn(move || {
                    let result = paths
                        .iter()
                        .map(|path| {
                            let beside = path.parent().map(PathBuf::from).unwrap_or_default();
                            crate::archive::extract(path, dest.as_deref().unwrap_or(&beside), false)
                        })
                        .collect();
                    let _ = tx.send(Loaded::Extracted(result));
                    ctx.request_repaint();
                });
            }
            Action::ExtractTo(paths) => {
                let (tx, ctx, start) = (self.load_tx.clone(), self.ctx.clone(), self.cwd.clone());
                std::thread::spawn(move || {
                    let result = crate::portal::pick_folder(&tr("Extract To"), &start);
                    let _ = tx.send(Loaded::Picked { paths, result });
                    ctx.request_repaint();
                });
            }
            Action::Properties(paths) => self.open_properties(paths),
            Action::SetExecutable(path, mode, on) => {
                match crate::props::set_mode(&path, crate::props::executable(mode, on)) {
                    Ok(()) => {
                        self.status = Some((
                            if on {
                                tr("%1 can run as a program")
                            } else {
                                tr("%1 no longer runs as a program")
                            }
                            .replace(
                                "%1",
                                &path.file_name().unwrap_or_default().to_string_lossy(),
                            ),
                            false,
                        ));
                        self.reload(Some(path));
                    }
                    Err(message) => self.error(message),
                }
            }
            Action::RunCustom { index, paths } => {
                let Some(def) = self.actions.get(index) else {
                    return;
                };
                let name = def.name.clone();
                let mut command = actions::command(def, &paths);
                self.job(name.clone(), move || {
                    let out = command.output().map_err(|e| format!("{name}: {e}"))?;
                    if out.status.success() {
                        return Ok(tr("Action '%1' finished").replace("%1", &name));
                    }
                    // The last thing the action printed is usually the useful part; keep it short.
                    let detail = String::from_utf8_lossy(&out.stderr)
                        .lines()
                        .rev()
                        .find(|l| !l.trim().is_empty())
                        .map(|l| l.trim().chars().take(160).collect::<String>())
                        .unwrap_or_else(|| out.status.to_string());
                    Err(format!("{name}: {detail}"))
                });
            }
            Action::AskCompress => {
                let paths = self.targets();
                if !paths.is_empty() {
                    let name = crate::archive::suggested_name(&paths, &self.cwd);
                    self.open_dialog(Dialog::Compress {
                        paths,
                        name,
                        fs: self.compress_format,
                        error: None,
                    });
                }
            }
            Action::AskFormat(d) => {
                if devices::formats().is_empty() {
                    self.error(tr(
                        "No formatting tools are installed (exfatprogs, dosfstools or e2fsprogs).",
                    ));
                } else {
                    let label = if d.name.contains(' ') {
                        String::new()
                    } else {
                        d.name.clone()
                    };
                    self.open_dialog(Dialog::Format {
                        device: d,
                        fs: 0,
                        label,
                    });
                }
            }
            Action::Reveal(path) => {
                if let Some(parent) = path.parent().map(PathBuf::from) {
                    self.go(parent, Some(path), true);
                }
            }
            Action::OpenExternal(path) => self.open_external(path),
            Action::OpenWith(path) => {
                self.open_dialog(Dialog::OpenWith {
                    path: path.clone(),
                    result: None,
                    cursor: 0,
                    always: false,
                });
                // The dialog asks gio for the apps that claim the type, off the UI thread.
                let (tx, ctx) = (self.load_tx.clone(), self.ctx.clone());
                std::thread::spawn(move || {
                    let result = crate::openwith::apps(&path);
                    let _ = tx.send(Loaded::Apps { path, result });
                    ctx.request_repaint();
                });
            }
            Action::AskWrite(path) => {
                self.open_dialog(Dialog::AskWrite {
                    image: path.clone(),
                    disks: Vec::new(),
                    cursor: 0,
                    typed: String::new(),
                });
                // The candidates come from lsblk, findmnt and the drive scan — all processes,
                // so they're gathered off the UI thread.
                let (tx, ctx) = (self.load_tx.clone(), self.ctx.clone());
                std::thread::spawn(move || {
                    let disks = crate::imager::candidates(
                        &devices::scan(),
                        &crate::imager::blocks(),
                        crate::imager::stable_path,
                    );
                    let _ = tx.send(Loaded::WriteDisks { path, disks });
                    ctx.request_repaint();
                });
            }
            Action::CloseEditor => self.request_close_editor(),
            Action::SaveEditor(force) => self.save_editor(force),
            Action::RemovePlace(path) => {
                if let Err(e) = files::update_bookmarks(&self.bookmarks_file, &[], Some(&path)) {
                    self.error(format!("{}: {e}", self.bookmarks_file.display()));
                }
                self.bookmarks = files::bookmarks(&self.bookmarks_file);
            }
        }
    }

    /// The selected folders, or the folder being shown when none is selected.
    fn place_targets(&self) -> Vec<PathBuf> {
        // Only an explicit selection counts: the cursor alone means "this folder".
        let folders: Vec<PathBuf> = self
            .view
            .iter()
            .map(|&i| &self.entries[i])
            .filter(|e| e.is_dir && self.selected.contains(&e.path))
            .map(|e| e.path.clone())
            .collect();
        if folders.is_empty() {
            vec![self.cwd.clone()]
        } else {
            folders
        }
    }

    /// Offers `dir`, drawn at `rect`, as the target of Ferry's own drag and highlights it when
    /// the pointer is there. The first to claim the pointer wins, so a row is offered before
    /// the list around it.
    fn offer_drop(&mut self, ui: &Ui, rect: Rect, dir: &Path, p: &Palette) {
        if self.drop_to.is_some() || !ui.rect_contains_pointer(rect) {
            return;
        }
        let Some(dragged) = egui::DragAndDrop::payload::<Dragged>(ui.ctx()) else {
            return;
        };
        // Not into itself, not where it already is, and network views are read-only.
        if gvfs::is_uri(dir)
            || dragged
                .paths
                .iter()
                .any(|f| dir.starts_with(f) || gvfs::is_uri(f))
            || dragged.paths.iter().all(|f| f.parent() == Some(dir))
        {
            return;
        }
        let r = CornerRadius::same(self.theme.radius().min(4));
        ui.painter()
            .rect_filled(rect, r, p.accent.gamma_multiply(0.18));
        ui.painter().rect_stroke(
            rect,
            r,
            Stroke::new(2.0, p.accent),
            egui::StrokeKind::Inside,
        );
        self.drop_to = Some(dir.to_path_buf());
    }

    /// Letting go over a folder moves the dragged files there; Ctrl copies them instead.
    fn finish_drop(&mut self, ctx: &egui::Context) {
        let Some(dir) = self.drop_to.take() else {
            return;
        };
        if ctx.input(|i| i.pointer.any_released())
            && let Some(dragged) = egui::DragAndDrop::take_payload::<Dragged>(ctx)
        {
            self.pending.push(Action::DropInto {
                paths: dragged.paths.clone(),
                dir,
                copy: ctx.input(|i| i.modifiers.ctrl),
            });
        }
    }

    /// A label under the pointer naming what is being dragged, and what letting go would do.
    fn drag_preview(&self, ctx: &egui::Context, p: &Palette) {
        let Some(dragged) = egui::DragAndDrop::payload::<Dragged>(ctx) else {
            return;
        };
        let Some(pointer) = ctx.pointer_latest_pos() else {
            return;
        };
        let text = match dragged.paths.as_slice() {
            [one] => one
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            many => trn("%n items", many.len()),
        };
        let text = match &self.drop_to {
            Some(dir) => {
                let folder = dir.file_name().unwrap_or(dir.as_os_str()).to_string_lossy();
                let what = if ctx.input(|i| i.modifiers.ctrl) {
                    tr("Copy %1 to %2")
                } else {
                    tr("Move %1 to %2")
                };
                // The folder first: a dragged name may itself contain "%2".
                what.replace("%2", &folder).replace("%1", &text)
            }
            None => text,
        };
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Tooltip,
            egui::Id::unique("ferry-drag"),
        ));
        let galley = painter.layout_no_wrap(text, FontId::proportional(13.0), p.on_accent);
        let rect = Rect::from_min_size(pointer + vec2(14.0, 10.0), galley.size() + vec2(16.0, 8.0));
        painter.rect_filled(
            rect,
            CornerRadius::same(self.theme.radius().min(4)),
            p.accent,
        );
        painter.galley(rect.min + vec2(8.0, 4.0), galley, p.on_accent);
    }

    fn in_places(&self, path: &Path) -> bool {
        self.places.iter().any(|(_, p, _)| p == path)
            || self.bookmarks.iter().any(|(_, p)| p == path)
    }

    fn paste(&mut self, paths: Vec<PathBuf>, cut: bool) {
        // With the split on and no explicit destination, the active pane is the source and the
        // other one the destination; otherwise it lands in the active pane's own folder.
        let dir = match (self.split.as_ref(), self.active_pane) {
            (Some(split), false) => split.cwd.clone(),
            _ => self.cwd.clone(),
        };
        if cut {
            self.clip = None;
        }
        self.paste_into(paths, dir, cut);
    }

    /// What a drop from another app turned out to be. Files go through the same paste
    /// machinery as a clipboard paste, so a taken name is asked about and undo records the
    /// copy; text opens the New Text File dialog filled with it; links are saved
    /// as shortcut files — the address is written down, never fetched.
    fn accept_drop(&mut self, dropped: crate::dnd::Dropped) {
        if self.uri.is_some() {
            return self.error(tr("Read-only network view"));
        }
        match crate::dnd::classify(&dropped) {
            crate::dnd::DropKind::Paths => self.paste(dropped.paths, false),
            crate::dnd::DropKind::Text if dropped.text.len() > crate::dnd::MAX_DROP => {
                self.error(tr("The dropped text is too large to save as a file"));
            }
            crate::dnd::DropKind::Text => {
                self.open_dialog(Dialog::NewFile {
                    text: tr("untitled.txt"),
                    error: None,
                    content: Some(dropped.text),
                });
            }
            crate::dnd::DropKind::Links => {
                let dir = self.cwd.clone();
                let links = dropped.links;
                self.job(tr("Saving links…"), move || {
                    let mut n = 0;
                    for link in &links {
                        let target = files::unique_name(&dir, &crate::dnd::shortcut_name(link));
                        // create_new: a file that took the name since unique_name looked is
                        // never replaced.
                        let mut file = std::fs::OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .open(&target)
                            .map_err(|e| e.to_string())?;
                        std::io::Write::write_all(
                            &mut file,
                            format!("[InternetShortcut]\nURL={link}\n").as_bytes(),
                        )
                        .map_err(|e| e.to_string())?;
                        n += 1;
                    }
                    Ok(trn("Saved %n links", n))
                });
            }
        }
    }

    // ----- Input ---------------------------------------------------------------------------

    fn keys(&mut self, ui: &Ui) {
        let ctx = ui.ctx().clone();
        let (events, now) = ctx.input(|i| (i.events.clone(), i.time));
        let typing = ctx.egui_wants_keyboard_input();
        let zoom = ctx.input(|i| i.zoom_delta());
        if zoom != 1.0 {
            self.zoom_by(zoom);
        }
        for event in events {
            match event {
                Event::Key {
                    key,
                    pressed: true,
                    modifiers: m,
                    ..
                } => {
                    if self.editor.is_some() {
                        self.editor_key(key, m, &ctx);
                        continue;
                    }
                    if self.search.is_some() {
                        self.search_key(key, m, &ctx);
                        continue;
                    }
                    // These work even while a text field has focus.
                    match key {
                        Key::Q if m.command => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                        Key::L if m.command => {
                            self.path_edit = Some(self.path_start().to_string_lossy().into_owned())
                        }
                        Key::F if m.command && m.shift => self.pending.push(Action::Search),
                        Key::F | Key::I if m.command => self.focus_filter = true,
                        Key::T if m.ctrl => self.pending.push(Action::NewTab),
                        Key::W if m.ctrl => self.pending.push(Action::CloseTab(self.active_tab)),
                        Key::Tab if m.ctrl && !m.shift => self.pending.push(Action::NextTab),
                        Key::Tab if m.ctrl && m.shift => self.pending.push(Action::PrevTab),
                        Key::Z if m.ctrl && !m.shift => self.pending.push(Action::Undo),
                        Key::Z if m.ctrl && m.shift => self.pending.push(Action::Redo),
                        _ => {}
                    }
                    if !typing {
                        self.key(key, m, now);
                    }
                }
                _ if self.editor.is_some() || self.search.is_some() => {}
                Event::Text(t) if !typing => {
                    let fresh = self.jump.0.is_empty() || now - self.jump.1 > 1.0;
                    match t.as_str() {
                        "?" if fresh => self.open_dialog(Dialog::Help),
                        " " if fresh => {} // the Space key itself opens
                        _ => self.jump_to(&t, now),
                    }
                }
                Event::Copy if !typing => self.pending.push(Action::Copy),
                Event::Cut if !typing => self.pending.push(Action::Cut),
                Event::Paste(text) if !typing => self.pending.push(Action::PasteText(text)),
                _ => {}
            }
        }
    }

    fn key(&mut self, key: Key, m: Modifiers, now: f64) {
        // Rebindable chords are looked up in the key map first: keys.toml decides them,
        // so no arm below may shadow one. A chord with no binding — a plain arrow, a
        // letter — falls through to the structural keys.
        if let Some(key_id) = keys::from_egui(key) {
            let bound = self
                .keys
                .bindings
                .iter()
                .find(|b| b.chord.matches(key_id, m.command, m.shift, m.alt))
                .map(|b| b.id);
            if let Some(id) = bound {
                let action = self.binding_action(id);
                self.pending.extend(action);
                return;
            }
        }
        let cols = self.columns() as isize;
        let vertical = if self.mode == ViewMode::Grid { cols } else { 1 };
        let page = ((self.viewport.1
            / if self.mode == ViewMode::Grid {
                self.tile_size().y
            } else {
                self.row_height()
            }) as isize)
            .max(1)
            * vertical;
        let action = match key {
            // In the columns view the arrows walk along the chain, not down a column.
            Key::ArrowDown if self.mode == ViewMode::Columns => return self.step_column(1, m),
            Key::ArrowDown => return self.move_cursor(vertical, m),
            Key::ArrowUp if self.mode == ViewMode::Columns => return self.step_column(-1, m),
            Key::ArrowUp => return self.move_cursor(-vertical, m),
            Key::ArrowRight if self.mode == ViewMode::Grid => return self.move_cursor(1, m),
            Key::ArrowLeft if self.mode == ViewMode::Grid => return self.move_cursor(-1, m),
            Key::ArrowRight if self.mode == ViewMode::Columns => {
                self.enter_column();
                return;
            }
            Key::ArrowLeft if self.mode == ViewMode::Columns => {
                self.leave_column();
                return;
            }
            Key::PageDown => return self.move_cursor(page, m),
            Key::PageUp => return self.move_cursor(-page, m),
            Key::Home => return self.move_cursor(isize::MIN / 2, m),
            Key::End => return self.move_cursor(isize::MAX / 2, m),
            // Space opens, unless it is part of a name being typed to jump to it.
            Key::Space if self.jump.0.is_empty() || now - self.jump.1 > 1.0 => Some(Action::Open),
            Key::Escape => {
                if !self.filter.is_empty() {
                    self.filter.clear();
                    self.rebuild_view();
                } else {
                    self.selected.clear();
                }
                self.jump.0.clear();
                None
            }
            _ => None,
        };
        self.pending.extend(action);
    }

    /// The action a rebindable chord stands for. None when the binding only mutates
    /// state (zoom, view mode, the help overlay).
    fn binding_action(&mut self, id: &str) -> Option<Action> {
        match id {
            "up" => Some(Action::Up),
            "back" | "back_alt" => Some(Action::Back),
            "forward" => Some(Action::Forward),
            "home" => Some(Action::Go(files::home())),
            "open" => Some(Action::Open),
            "properties" => {
                let targets = self.targets();
                Some(Action::Properties(if targets.is_empty() {
                    vec![self.cwd.clone()]
                } else {
                    targets
                }))
            }
            // F2 renames one file directly; with several selected it opens the bulk dialog.
            "rename" => {
                let targets = self.targets();
                match targets.as_slice() {
                    [_one] => Some(Action::AskRename),
                    many if !many.is_empty() => Some(Action::AskBulkRename(targets)),
                    _ => None,
                }
            }
            "trash" => Some(Action::Trash),
            "delete" => Some(Action::AskDelete),
            "terminal" | "terminal_alt" => Some(Action::Terminal),
            "split" => Some(Action::ToggleSplit),
            "switch_pane" => Some(Action::SwitchPane),
            "refresh" => Some(Action::Refresh),
            "select_all" => Some(Action::SelectAll),
            "hidden" => Some(Action::ToggleHidden),
            "bookmark" => Some(Action::AddPlaces(self.place_targets())),
            "new_file" => Some(Action::AskNewFile),
            "new_folder" => Some(Action::AskNewFolder),
            "copy_path" => Some(Action::CopyPath),
            "zoom_in" => {
                self.zoom_by(1.25);
                None
            }
            "zoom_out" => {
                self.zoom_by(0.8);
                None
            }
            "zoom_reset" => {
                self.zoom_by(0.0);
                None
            }
            "view_details" => {
                self.mode = ViewMode::Details;
                None
            }
            "view_grid" => {
                self.mode = ViewMode::Grid;
                None
            }
            "view_columns" => {
                self.mode = ViewMode::Columns;
                None
            }
            "help" => {
                self.open_dialog(Dialog::Help);
                None
            }
            _ => None,
        }
    }

    fn columns(&self) -> usize {
        ((self.viewport_width() / self.tile_size().x) as usize).max(1)
    }

    fn zoom(&self) -> f32 {
        if self.editor.is_some() {
            self.zoom_editor
        } else if self.mode == ViewMode::Grid {
            self.zoom_grid
        } else {
            self.zoom_list
        }
    }

    /// Multiplies the current view's zoom, keeping the cursor in sight.
    fn zoom_by(&mut self, factor: f32) {
        let (zoom, max) = if self.editor.is_some() {
            (&mut self.zoom_editor, 3.0)
        } else if self.mode == ViewMode::Grid {
            // Icons go to 4x, where they read like Dolphin's largest; details rows stop at 2.5x.
            (&mut self.zoom_grid, 4.0)
        } else {
            (&mut self.zoom_list, 2.5)
        };
        *zoom = if factor == 0.0 {
            1.0
        } else {
            (*zoom * factor).clamp(0.6, max)
        };
        self.scroll_to_cursor = true;
    }

    fn row_height(&self) -> f32 {
        (ROW * self.zoom_list).round()
    }

    /// Icons grow with the zoom; their names grow more slowly, so big icons don't get huge text.
    fn name_size(&self) -> f32 {
        13.0 * (1.0 + (self.zoom_grid - 1.0) * 0.35)
    }

    fn tile_size(&self) -> Vec2 {
        let z = self.zoom_grid;
        vec2(
            (TILE_WIDTH * z).round(),
            (56.0 * z + 2.6 * self.name_size() + 10.0).round(),
        )
    }

    fn viewport_width(&self) -> f32 {
        // In the split view each half keeps its own width; see `folder`.
        let key = if self.active_pane && self.split.is_some() {
            "ferry-width-right"
        } else {
            "ferry-width-left"
        };
        self.ctx
            .memory(|m| m.data.get_temp::<f32>(egui::Id::unique(key)))
            .unwrap_or(800.0)
    }

    // ----- Drawing -------------------------------------------------------------------------

    fn toolbar(&mut self, ui: &mut Ui) {
        let p = self.p();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if icon_button(
                ui,
                '\u{f053}',
                !self.back.is_empty(),
                &tr("Back (Alt+Left)"),
            )
            .clicked()
            {
                self.pending.push(Action::Back);
            }
            if icon_button(
                ui,
                '\u{f054}',
                !self.forward.is_empty(),
                &tr("Forward (Alt+Right)"),
            )
            .clicked()
            {
                self.pending.push(Action::Forward);
            }
            if icon_button(
                ui,
                '\u{f062}',
                self.cwd.parent().is_some(),
                &tr("Up (Alt+Up)"),
            )
            .clicked()
            {
                self.pending.push(Action::Up);
            }
            ui.add_space(8.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                self.appearance_button(ui);
                if icon_toggle(
                    ui,
                    '\u{f00a}',
                    self.mode == ViewMode::Grid,
                    &tr("Icons (Ctrl+2)"),
                )
                .clicked()
                {
                    self.mode = ViewMode::Grid;
                }
                if icon_toggle(
                    ui,
                    '\u{f0e8}',
                    self.mode == ViewMode::Columns,
                    &tr("Columns (Ctrl+3)"),
                )
                .clicked()
                {
                    self.mode = ViewMode::Columns;
                }
                if icon_toggle(
                    ui,
                    '\u{f03a}',
                    self.mode == ViewMode::Details,
                    &tr("Details (Ctrl+1)"),
                )
                .clicked()
                {
                    self.mode = ViewMode::Details;
                }
                let eye = if self.show_hidden {
                    '\u{f06e}'
                } else {
                    '\u{f070}'
                };
                if icon_toggle(ui, eye, self.show_hidden, &tr("Hidden files (Ctrl+H)")).clicked() {
                    self.pending.push(Action::ToggleHidden);
                }
                ui.add_space(6.0);
                if icon_toggle(
                    ui,
                    '\u{f002}',
                    self.search.is_some(),
                    &tr("Search in subfolders (Ctrl+Shift+F)"),
                )
                .clicked()
                {
                    self.pending.push(if self.search.is_some() {
                        Action::CloseSearch
                    } else {
                        Action::Search
                    });
                }
                let filter = ui.add(
                    TextEdit::singleline(&mut self.filter)
                        .hint_text(format!("\u{f0b0}  {}", tr("Filter")))
                        .desired_width(190.0)
                        .margin(Margin::symmetric(8, 5)),
                );
                if std::mem::take(&mut self.focus_filter) {
                    filter.request_focus();
                }
                if filter.changed() {
                    self.rebuild_view();
                    self.cursor = (!self.view.is_empty()).then_some(0);
                }
                if filter.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                    self.filter.clear();
                    self.rebuild_view();
                    filter.surrender_focus();
                }
                if filter.lost_focus()
                    && ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::ArrowDown))
                {
                    filter.surrender_focus();
                    // Nothing here matches: look in the subfolders instead.
                    if self.view.is_empty() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        self.pending.push(Action::Search);
                    }
                }
                ui.add_space(8.0);
                self.path_bar(ui, &p);
            });
        });
    }

    /// The row of open tabs, shown only once there is more than one. Clicking a tab switches to
    /// it; its × closes the active tab.
    fn tab_strip(&mut self, ui: &mut Ui) {
        let p = self.p();
        // Decide what was clicked first: drawing borrows `self.tabs`, so acting has to wait.
        let mut switch_to: Option<usize> = None;
        let mut close_at: Option<usize> = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for (i, pane) in self.tabs.iter().enumerate() {
                let active = i == self.active_tab;
                let name = pane
                    .cwd
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| pane.cwd.to_string_lossy().into_owned());
                // A finite width: an infinite one makes the row's size NaN in a headless frame.
                let galley = ui
                    .painter()
                    .layout_no_wrap(name.clone(), FontId::default(), p.fg);
                let width = galley.size().x.max(24.0);
                // The tab is a raised card: the active one sits on the accent, the others on a
                // lighter surface that lifts off the strip's background.
                let fill = if active {
                    p.accent
                } else {
                    Color32::from_rgb(
                        p.surface.r().max(40),
                        p.surface.g().max(40),
                        p.surface.b().max(40),
                    )
                };
                // Name, a gap, then the × in its own square, centered on the row.
                let (rect, resp) = ui.allocate_exact_size(vec2(width + 40.0, 30.0), Sense::click());
                let radius = self.theme.radius().min(6);
                ui.painter().rect_filled(rect.shrink(1.0), radius, fill);
                let text_color = if active { p.on_accent } else { p.fg };
                let close = Rect::from_center_size(
                    egui::pos2(rect.right() - 15.0, rect.center().y),
                    vec2(18.0, 18.0),
                );
                ui.painter()
                    .with_clip_rect(rect.with_max_x(close.left() - 2.0))
                    .text(
                        rect.left_center() + vec2(10.0, 0.0),
                        Align2::LEFT_CENTER,
                        &name,
                        FontId::default(),
                        text_color,
                    );
                // The × gets a soft backdrop on hover, so it reads as its own button.
                let over_close = resp.hover_pos().is_some_and(|pos| close.contains(pos));
                if over_close {
                    ui.painter()
                        .rect_filled(close, radius.min(4), text_color.gamma_multiply(0.2));
                }
                ui.painter().text(
                    close.center(),
                    Align2::CENTER_CENTER,
                    "\u{2715}",
                    FontId::proportional(11.0),
                    if active || over_close {
                        text_color
                    } else {
                        p.dim
                    },
                );
                if resp.clicked() {
                    let pos = ui.input(|i| i.pointer.interact_pos()).unwrap_or_default();
                    if close.contains(pos) {
                        close_at = Some(i);
                    } else {
                        switch_to = Some(i);
                    }
                }
            }
        });
        if let Some(i) = close_at {
            self.pending.push(Action::CloseTab(i));
        } else if let Some(i) = switch_to.filter(|&i| i != self.active_tab) {
            // Switching tabs means the left pane: the right one keeps its own activity.
            self.active_pane = false;
            self.active_tab = i;
            self.load_into(PaneId::Tab(i), self.cwd.clone(), None, false, true);
        }
    }

    fn path_bar(&mut self, ui: &mut Ui, p: &Palette) {
        let r = self.theme.radius();
        let frame = egui::Frame::new()
            .fill(self.glass(p.sidebar))
            .corner_radius(CornerRadius::same(r.min(6)))
            .inner_margin(Margin::symmetric(6, 2));
        let width = ui.available_width();
        ui.allocate_ui_with_layout(
            vec2(width, 30.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                frame.show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.set_height(26.0);
                    if let Some(text) = &mut self.path_edit {
                        let edit = ui.add(
                            TextEdit::singleline(text)
                                .frame(egui::Frame::NONE)
                                .desired_width(f32::INFINITY),
                        );
                        if !edit.has_focus() && !edit.lost_focus() {
                            edit.request_focus();
                        }
                        if edit.lost_focus() {
                            let entered = ui.input(|i| i.key_pressed(Key::Enter));
                            let text = text.trim().to_owned();
                            self.path_edit = None;
                            // The loader reports a missing folder, and opens a file's folder with it selected.
                            if entered {
                                // A typed GVfs location travels as itself; a disk path is expanded.
                                let target = if gvfs::classify_uri(&text).is_some() {
                                    PathBuf::from(&text)
                                } else {
                                    PathBuf::from(shellexpand_home(&text))
                                };
                                self.pending.push(Action::Go(target));
                            }
                        }
                        return;
                    }
                    ui.spacing_mut().item_spacing.x = 0.0;
                    if self.uri.is_some() {
                        // A network location is one unbroken URI; breaking it into crumbs
                        // would invent folders that do not exist.
                        ui.label(
                            RichText::new(self.cwd.to_string_lossy().as_ref()).color(p.bright),
                        );
                    } else {
                        for (i, (label, path)) in crumbs(&self.cwd).into_iter().enumerate() {
                            if i > 0 {
                                ui.label(RichText::new(" \u{f105} ").color(p.dim));
                            }
                            let current = path == self.cwd;
                            let text =
                                RichText::new(label).color(if current { p.bright } else { p.fg });
                            if ui.add(egui::Button::new(text).frame(false)).clicked() && !current {
                                self.pending.push(Action::Go(path));
                            }
                        }
                    }
                    // Clicking the empty part of the bar edits the path, like Dolphin.
                    let rest = ui.allocate_response(ui.available_size(), Sense::click());
                    if rest.clicked() {
                        self.path_edit = Some(self.cwd.to_string_lossy().into_owned());
                    }
                });
            },
        );
    }

    fn sidebar(&mut self, ui: &mut Ui) {
        let p = self.p();
        ui.add_space(10.0);
        section(ui, &tr("Places"), &p);
        for (label, path, icon) in self.places.clone() {
            self.place(ui, &label, &path, icon, &p, false);
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            section(ui, &tr("Bookmarks"), &p);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let add = egui::Button::new(RichText::new("\u{f067}").size(11.0).color(p.dim))
                    .frame(false)
                    .min_size(vec2(22.0, 18.0));
                if ui
                    .add(add)
                    .on_hover_text(tr("Bookmark the selected folders, or this one (Ctrl+D)"))
                    .clicked()
                {
                    self.pending.push(Action::AddPlaces(self.place_targets()));
                }
            });
        });
        // Bookmarks that duplicate a built-in place (GTK often lists Downloads) show once.
        let bookmarks: Vec<_> = self
            .bookmarks
            .iter()
            .filter(|(_, b)| !self.places.iter().any(|(_, p, _)| p == b))
            .cloned()
            .collect();
        for (label, path) in &bookmarks {
            self.place(ui, label, path, '\u{f02e}', &p, true);
        }

        // Dragging folders anywhere over the sidebar offers to bookmark them.
        let dragged = egui::DragAndDrop::payload::<Dragged>(ui.ctx()).map(|d| {
            d.folders
                .iter()
                .filter(|p| !self.in_places(p))
                .cloned()
                .collect::<Vec<_>>()
        });
        if let Some(folders) = &dragged {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
            let text = if folders.is_empty() {
                tr("Only new folders can be added")
            } else {
                tr("Drop to bookmark")
            };
            let r = CornerRadius::same(self.theme.radius().min(4));
            ui.painter().rect_stroke(
                rect.shrink(1.0),
                r,
                Stroke::new(1.0, p.accent.gamma_multiply(0.7)),
                egui::StrokeKind::Inside,
            );
            ui.painter().text(
                rect.left_center() + vec2(14.0, 0.0),
                Align2::LEFT_CENTER,
                format!("\u{f067}  {text}"),
                FontId::proportional(13.0),
                p.accent,
            );
        } else if bookmarks.is_empty() {
            ui.label(
                RichText::new(tr("Drag folders here, or press +"))
                    .size(12.0)
                    .color(p.dim),
            );
        }

        let (network, drives): (Vec<Device>, Vec<Device>) = self
            .devices
            .clone()
            .into_iter()
            .partition(|d| d.kind == devices::Kind::Network);
        for (title, list) in [(tr("Devices"), drives), (tr("Network"), network)] {
            if !list.is_empty() {
                ui.add_space(12.0);
                section(ui, &title, &p);
                for device in list {
                    self.device_row(ui, &device, &p);
                }
            }
        }

        let zone = ui.interact(ui.max_rect(), ui.scope_id().with("drop"), Sense::hover());
        if dragged.is_some() && zone.contains_pointer() {
            ui.painter().rect_stroke(
                ui.max_rect(),
                0,
                Stroke::new(2.0, p.accent),
                egui::StrokeKind::Inside,
            );
        }
        if dragged.is_some() && ui.input(|i| i.pointer.any_released()) {
            debug(&format!(
                "drag released, over sidebar: {}",
                zone.contains_pointer()
            ));
        }
        if let Some(drop) = zone.dnd_release_payload::<Dragged>() {
            self.pending.push(Action::AddPlaces(drop.folders.clone()));
        }
    }

    fn place(
        &mut self,
        ui: &mut Ui,
        label: &str,
        path: &Path,
        icon: char,
        p: &Palette,
        removable: bool,
    ) {
        let (rect, resp) =
            ui.allocate_exact_size(vec2(ui.available_width(), PLACE_ROW), Sense::click());
        let current = self.cwd == path;
        paint_place(ui, rect, current, resp.hovered(), self.theme.radius(), p);
        let color = if current { p.bright } else { p.fg };
        ui.painter().text(
            rect.left_center() + vec2(14.0, 0.0),
            Align2::LEFT_CENTER,
            icon,
            FontId::proportional(15.0),
            if current { p.accent } else { p.dim },
        );
        let galley = text_galley(ui, label, 14.0, color, rect.width() - 48.0, 1, false);
        ui.painter().galley(
            rect.left_center() + vec2(40.0, -galley.size().y / 2.0),
            galley,
            color,
        );
        if resp.clicked() {
            self.pending.push(Action::Go(path.to_path_buf()));
        }
        if removable {
            resp.context_menu(|ui| {
                if ui.button(tr("Remove from Bookmarks")).clicked() {
                    self.pending.push(Action::RemovePlace(path.to_path_buf()));
                }
            });
        }
        resp.on_hover_text(path.display().to_string());
    }

    /// A drive or share: its name, a bar showing how full it is, an eject button for what can
    /// be unplugged, and a menu with the rest.
    fn device_row(&mut self, ui: &mut Ui, d: &Device, p: &Palette) {
        let bar = d.fill();
        let height = if bar.is_some() {
            PLACE_ROW + 6.0
        } else {
            PLACE_ROW
        };
        let (rect, resp) =
            ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
        let current = d.mount.as_ref().is_some_and(|m| self.cwd.starts_with(m));
        paint_place(ui, rect, current, resp.hovered(), self.theme.radius(), p);
        let mounted = d.mount.is_some();
        let color = if current {
            p.bright
        } else if mounted {
            p.fg
        } else {
            p.dim
        };
        let middle = rect.top() + PLACE_ROW / 2.0;
        ui.painter().text(
            egui::pos2(rect.left() + 14.0, middle),
            Align2::LEFT_CENTER,
            d.icon(),
            FontId::proportional(15.0),
            if current { p.accent } else { p.dim },
        );
        let can_eject = d.removable && d.block.is_some() && d.kind != devices::Kind::Encrypted;
        let text_w = rect.width() - if can_eject { 72.0 } else { 48.0 };
        let galley = text_galley(ui, &d.name, 14.0, color, text_w, 1, false);
        ui.painter().galley(
            egui::pos2(rect.left() + 40.0, middle - galley.size().y / 2.0),
            galley,
            color,
        );
        if let Some(fill) = bar {
            let track = Rect::from_min_size(
                egui::pos2(rect.left() + 40.0, rect.bottom() - 7.0),
                vec2(rect.width() - 52.0, 3.0),
            );
            ui.painter().rect_filled(track, 2.0, p.muted);
            let used = if fill >= 0.9 { p.red } else { p.accent };
            ui.painter().rect_filled(
                Rect::from_min_size(track.min, vec2(track.width() * fill, track.height())),
                2.0,
                used,
            );
        }
        // The eject button sits over the row, so it gets the click first.
        let mut ejected = false;
        if can_eject {
            let button =
                Rect::from_center_size(egui::pos2(rect.right() - 16.0, middle), vec2(24.0, 22.0));
            let eject = ui.interact(button, resp.id.with("eject"), Sense::click());
            let tint = if eject.hovered() { p.accent } else { p.dim };
            ui.painter().text(
                button.center(),
                Align2::CENTER_CENTER,
                '\u{f052}',
                FontId::proportional(13.0),
                tint,
            );
            if eject.on_hover_text(tr("Eject")).clicked() {
                self.pending.push(Action::Eject(d.clone()));
                ejected = true;
            }
        }
        if resp.clicked() && !ejected {
            if d.kind == devices::Kind::Encrypted {
                self.pending.push(Action::AskUnlock(d.clone()));
            } else {
                self.pending.push(Action::OpenDevice(d.clone()));
            }
        }
        resp.context_menu(|ui| {
            if d.kind == devices::Kind::Encrypted {
                if ui.button(tr("Unlock…")).clicked() {
                    self.pending.push(Action::AskUnlock(d.clone()));
                }
                return;
            }
            if ui.button(tr("Open")).clicked() {
                self.pending.push(Action::OpenDevice(d.clone()));
            }
            if d.kind == devices::Kind::Network {
                if ui.button(tr("Copy Address")).clicked() {
                    ui.ctx().copy_text(d.detail.clone());
                }
                return;
            }
            if mounted && ui.button(tr("Unmount")).clicked() {
                self.pending.push(Action::Unmount(d.clone()));
            }
            if can_eject && ui.button(tr("Eject")).clicked() {
                self.pending.push(Action::Eject(d.clone()));
            }
            if d.removable {
                ui.separator();
                if ui
                    .button(RichText::new(tr("Format…")).color(p.red))
                    .clicked()
                {
                    self.pending.push(Action::AskFormat(d.clone()));
                }
            }
        });
        resp.on_hover_text(d.summary());
    }

    /// Leaves a drive's folders before it goes away, so nothing of Ferry's keeps it busy.
    fn leave(&mut self, d: &Device) {
        if d.mount.as_ref().is_some_and(|m| self.cwd.starts_with(m)) {
            self.go(files::home(), None, true);
        }
        if self
            .editor
            .as_ref()
            .is_some_and(|e| d.mount.as_ref().is_some_and(|m| e.path.starts_with(m)))
        {
            self.request_close_editor();
        }
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        let p = self.p();
        ui.horizontal(|ui| {
            match &self.status {
                _ if self.loading.is_some() => {
                    let path = self.loading.as_ref().unwrap().display().to_string();
                    ui.spinner();
                    ui.label(RichText::new(tr("Loading %1…").replace("%1", &path)).color(p.fg));
                }
                Some((message, error)) => {
                    if self.busy > 0 {
                        ui.spinner();
                    }
                    ui.label(RichText::new(message).color(if *error { p.red } else { p.fg }));
                }
                None => {
                    // The counts are the active pane's, through Deref.
                    let (view, entries) = (&self.view, &self.entries);
                    let folders = view.iter().filter(|&&i| entries[i].is_dir).count();
                    let files_n = view.len() - folders;
                    let mut text = format!(
                        "{}, {}",
                        trn("%n folders", folders),
                        trn("%n files", files_n)
                    );
                    if !self.selected.is_empty() {
                        let size: u64 = self
                            .entries
                            .iter()
                            .filter(|e| !e.is_dir && self.selected.contains(&e.path))
                            .map(|e| e.size)
                            .chain(
                                self.selected
                                    .iter()
                                    .filter_map(|p| self.column_files.get(p).map(|f| f.1)),
                            )
                            .sum();
                        text = format!(
                            "{} ({})",
                            trn("%n selected", self.selected.len()),
                            files::human_size(size)
                        );
                    }
                    ui.label(RichText::new(text).color(p.dim));
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new("?").color(p.dim))
                    .on_hover_text(tr("Keyboard shortcuts"));
                let zoom = self.zoom();
                if (zoom - 1.0).abs() > 0.01 {
                    let label = egui::Button::new(
                        RichText::new(format!("{:.0}%", zoom * 100.0)).color(p.dim),
                    )
                    .frame(false);
                    if ui
                        .add(label)
                        .on_hover_text(tr("Reset zoom (Ctrl+0)"))
                        .clicked()
                    {
                        self.zoom_by(0.0);
                    }
                }
                if let Some(free) = self.free {
                    ui.label(
                        RichText::new(tr("%1 free").replace("%1", &files::human_size(free)))
                            .color(p.dim),
                    );
                }
            });
        });
    }

    /// One card per copy or move: what, how far, how fast, and buttons to pause or cancel it.
    fn transfer_panel(&mut self, ui: &mut Ui) {
        let p = self.p();
        let (card, radius) = (self.glass(p.surface), self.theme.radius());
        ScrollArea::vertical()
            .max_height(230.0)
            // Its default is lower than one card.
            .min_scrolled_height(230.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                for t in self.transfers.iter_mut().filter(|t| t.shown()) {
                    ui.push_id(t.id, |ui| {
                        egui::Frame::new()
                            .fill(card)
                            .corner_radius(CornerRadius::same(radius.min(8)))
                            .inner_margin(Margin::symmetric(12, 8))
                            .show(ui, |ui| t.card(ui, &p));
                    });
                }
            });
    }

    fn folder(&mut self, ui: &mut Ui) {
        let p = self.p();
        // The width is shared state (grid columns fit it); in the split view each half keeps its
        // own. `split_view` passes the half's rect down; otherwise it is the whole central panel.
        let key = if self.active_pane && self.split.is_some() {
            "ferry-width-right"
        } else {
            "ferry-width-left"
        };
        // The half's rect comes down from `split_view`; without it the whole central panel.
        let half = ui
            .ctx()
            .data_mut(|d| d.get_temp::<Rect>(egui::Id::unique("ferry-half")));
        let width = half.map_or(ui.available_width(), |r| r.width());
        ui.ctx()
            .data_mut(|d| d.insert_temp(egui::Id::unique(key), width));
        // The background sits under the files: clicking it clears the selection, right-clicking
        // it offers what can be done in the folder itself. In the split view a click also makes
        // this half the active pane — the only interaction that reaches it (the halves overlap
        // the parent's, so an earlier interact here would never report a click). The rect is
        // clamped to the half: `available_rect_before_wrap` ignores the scope's max width.
        //
        // The background id is derived from the ui's scope, which is unique per half in split
        // mode (each half gets its own child ui) and stable in single-pane mode. This keeps the
        // two halves' backgrounds as separate widgets and lets the single-pane one be replaced
        // when the view switches.
        let background = ui.interact(
            half.unwrap_or_else(|| {
                Rect::from_min_size(ui.cursor().min, vec2(width, ui.available_height()))
            }),
            ui.scope_id().with("background"),
            Sense::click(),
        );
        if background.clicked() {
            self.selected.clear();
        }
        background.context_menu(|ui| self.folder_menu(ui));

        // A drag from another app is over the window: tint the list so the drop looks aimed.
        // The whole pane is the target — per-row targeting would be a lie, since any row
        // accepts the drop the same way.
        if self.drag_hover {
            let tint =
                egui::Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), 30);
            ui.painter().rect_filled(
                background.rect,
                CornerRadius::same(self.theme.radius().min(4)),
                tint,
            );
        }

        if self.view.is_empty() {
            let message = match (&self.status, self.filter.is_empty()) {
                (_, false) => tr("Nothing here matches. Press Enter to search the subfolders."),
                _ if self.loading.is_some() => tr("Loading…"),
                _ => tr("This folder is empty"),
            };
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new(format!("\u{f07c}\n\n{message}"))
                        .color(p.dim)
                        .size(15.0),
                )
            });
        } else if self.mode == ViewMode::Grid {
            self.grid_view(ui, &p)
        } else if self.mode == ViewMode::Columns {
            // Each column takes its own drops; the space beside them belongs to no folder.
            return self.columns_view(ui, &p);
        } else {
            self.details_view(ui, &p)
        }
        let cwd = self.cwd.clone();
        self.offer_drop(ui, background.rect, &cwd, &p);
    }

    /// The split view: two side-by-side halves, each its own pane and scroll area. The left is
    /// the active tab, the right the split's pane; whichever is active gets an accent border.
    fn split_view(&mut self, ui: &mut Ui) {
        let p = self.p();
        let r = CornerRadius::same(self.theme.radius().min(4));
        let left = ui.available_rect_before_wrap();
        let half = left.width() / 2.0;
        let gap = 6.0;
        let left_rect = Rect::from_min_size(left.min, vec2(half - gap / 2.0, left.height()));
        let right_rect = Rect::from_min_size(
            egui::pos2(left.max.x - half + gap / 2.0, left.min.y),
            vec2(half - gap / 2.0, left.height()),
        );
        // Any press in a half makes it active, whichever widget inside takes the click (a file,
        // the background, a scroll bar). Read from raw input before drawing, so the toolbar and
        // this frame's click already act on it. Presses on menus or dialogs above don't count.
        if let Some(pos) =
            ui.input(|i| i.pointer.press_origin().filter(|_| i.pointer.any_pressed()))
            && ui.ctx().layer_id_at(pos) == Some(ui.layer_id())
        {
            if left_rect.contains(pos) {
                self.active_pane = false;
            } else if right_rect.contains(pos) {
                self.active_pane = true;
            }
        }
        for (rect, is_split) in [(left_rect, false), (right_rect, true)] {
            let active = self.active_pane == is_split;
            // The half gets its own background so a glassy window never shows the wallpaper
            // through it: text and icons stay solid over their pane's surface.
            ui.painter()
                .rect_filled(rect.shrink(1.0), r, self.glass(p.bg));
            ui.painter().rect_stroke(
                rect.shrink(1.0),
                r,
                Stroke::new(1.0, if active { p.accent } else { p.muted }),
                egui::StrokeKind::Inside,
            );
            // `folder` reads through DerefMut, so force the half's own pane for its duration.
            let was = std::mem::replace(&mut self.active_pane, is_split);
            ui.allocate_space(rect.size());
            // The scope only clamps its max rect — it does not move the cursor to the half — so
            // `folder` gets a child ui that starts at the half's own min. The half's rect is
            // passed down for the column math and the background click; each half also pushes
            // its own id salt in `folder`, keeping the two backgrounds (and the single-pane one
            // they replace) as separate widgets so a stale giant one can't steal a press.
            let id_salt = if is_split {
                "split-right"
            } else {
                "split-left"
            };
            let mut inner = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(id_salt)
                    .max_rect(rect)
                    .layout(egui::Layout::top_down(egui::Align::LEFT)),
            );
            inner.ctx().data_mut(|d| {
                d.insert_temp(egui::Id::unique("ferry-half"), rect);
            });
            self.folder(&mut inner);
            self.active_pane = was;
        }
    }

    /// Scroll offset that brings the cursor into view, when the keyboard moved it.
    fn scroll_target(&mut self, row_height: f32, per_row: usize) -> Option<f32> {
        let cursor = self
            .cursor
            .filter(|_| std::mem::take(&mut self.scroll_to_cursor))?;
        let top = (cursor / per_row) as f32 * row_height;
        let (offset, height) = self.viewport;
        if top < offset {
            Some(top)
        } else if top + row_height > offset + height {
            Some(top + row_height - height)
        } else {
            None
        }
    }

    fn details_view(&mut self, ui: &mut Ui, p: &Palette) {
        let width = ui.available_width();
        let z = self.zoom_list;
        let (size_w, date_w) = (100.0 * z, 150.0 * z);
        let name_w = (width - size_w - date_w - 48.0 * z).max(80.0);
        // Column headers sort, and a second click reverses.
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for (key, label, w, align) in [
                (SortKey::Name, tr("Name"), name_w + 40.0 * z, Align::Min),
                (SortKey::Size, tr("Size"), size_w, Align::Max),
                (SortKey::Modified, tr("Modified"), date_w, Align::Max),
            ] {
                let arrow = if self.sort == key {
                    if self.ascending {
                        " \u{f0de}"
                    } else {
                        " \u{f0dd}"
                    }
                } else {
                    ""
                };
                let (rect, resp) = ui.allocate_exact_size(vec2(w, 24.0), Sense::click());
                let color = if self.sort == key {
                    p.accent
                } else if resp.hovered() {
                    p.fg
                } else {
                    p.dim
                };
                let (pos, anchor) = if align == Align::Min {
                    (rect.left_center() + vec2(12.0, 0.0), Align2::LEFT_CENTER)
                } else {
                    (rect.right_center() - vec2(4.0, 0.0), Align2::RIGHT_CENTER)
                };
                ui.painter().text(
                    pos,
                    anchor,
                    format!("{label}{arrow}"),
                    FontId::proportional(12.5),
                    color,
                );
                if resp.clicked() {
                    self.resort(key);
                }
            }
        });
        ui.painter().hline(
            ui.max_rect().x_range(),
            ui.cursor().top(),
            Stroke::new(1.0, p.selection),
        );

        let mut area = ScrollArea::vertical().auto_shrink(false);
        let row = self.row_height();
        if let Some(offset) = self.scroll_target(row, 1) {
            area = area.vertical_scroll_offset(offset);
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        let out = area.show_rows(ui, row, self.view.len(), |ui, rows| {
            for i in rows {
                self.detail_row(ui, i, p, name_w, size_w, date_w);
            }
        });
        self.viewport = (out.state.clamped_offset().y, out.inner_rect.height());
    }

    fn detail_row(
        &mut self,
        ui: &mut Ui,
        i: usize,
        p: &Palette,
        name_w: f32,
        size_w: f32,
        date_w: f32,
    ) {
        let z = self.zoom_list;
        let (rect, resp) = ui.allocate_exact_size(
            vec2(ui.available_width(), self.row_height()),
            Sense::click_and_drag(),
        );
        let (selected, faded) = self.paint_row_state(ui, i, rect, &resp, p);
        // Below 150% a preview would be too small to tell apart from the icon.
        let slot = Rect::from_center_size(
            rect.left_center() + vec2(22.0 * z, 0.0),
            Vec2::splat(rect.height() - 4.0),
        );
        let preview = if z >= 1.5 {
            self.preview(ui, i, slot)
        } else {
            None
        };
        let e = self.entry(i);
        let painter = ui.painter();
        let text_color = (if selected { p.bright } else { p.fg }).gamma_multiply(faded);
        match preview {
            Some((texture, at)) => paint_preview(painter, texture, at, faded),
            None => {
                painter.text(
                    rect.left_center() + vec2(14.0 * z, 0.0),
                    Align2::LEFT_CENTER,
                    files::glyph(e),
                    FontId::proportional(16.0 * z),
                    kind_color(e, p).gamma_multiply(faded),
                );
            }
        }
        let name = text_galley(ui, &e.name, 14.0 * z, text_color, name_w, 1, false);
        painter.galley(
            rect.left_center() + vec2(40.0 * z, -name.size().y / 2.0),
            name,
            text_color,
        );
        let size = if e.is_dir {
            String::new()
        } else {
            files::human_size(e.size)
        };
        let x = rect.left() + 40.0 * z + name_w;
        painter.text(
            egui::pos2(x + size_w, rect.center().y),
            Align2::RIGHT_CENTER,
            size,
            FontId::proportional(13.0 * z),
            p.dim,
        );
        let date = e.modified.map(files::format_time).unwrap_or_default();
        painter.text(
            egui::pos2(x + size_w + date_w, rect.center().y),
            Align2::RIGHT_CENTER,
            date,
            FontId::proportional(13.0 * z),
            p.dim,
        );
        self.offer_entry(ui, i, rect, p);
        self.row_input(i, resp);
    }

    fn grid_view(&mut self, ui: &mut Ui, p: &Palette) {
        let cols = self.columns();
        let rows = self.view.len().div_ceil(cols);
        let mut area = ScrollArea::vertical().auto_shrink(false);
        let tile = self.tile_size();
        if let Some(offset) = self.scroll_target(tile.y, cols) {
            area = area.vertical_scroll_offset(offset);
        }
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let out = area.show_rows(ui, tile.y, rows, |ui, range| {
            for row in range {
                ui.horizontal(|ui| {
                    for i in row * cols..((row + 1) * cols).min(self.view.len()) {
                        self.tile(ui, i, p);
                    }
                });
            }
        });
        self.viewport = (out.state.clamped_offset().y, out.inner_rect.height());
    }

    /// The columns view: a horizontal strip of child panels, one per depth level — the cwd,
    /// then each selected folder's contents, read in the background. The strip scrolls sideways
    /// when it outgrows the width; each column keeps its own vertical scroll.
    fn columns_view(&mut self, ui: &mut Ui, p: &Palette) {
        let depth = (self.columns_cache.keys().max().copied().unwrap_or(0) + 1).max(1);
        let available = ui.available_width();
        let file = self.column_file();
        let columns: f32 = (0..depth).map(|k| self.column_width(k) + COLUMN_GAP).sum();
        // The preview takes the space the columns leave.
        let preview = (available - columns).max(330.0 * self.zoom_list);
        let total = columns + if file.is_some() { preview } else { 0.0 };
        let mut area = egui::ScrollArea::horizontal()
            .id_salt("columns-strip")
            .max_height(ui.available_height());
        if total > available {
            area = area.max_width(available);
        }
        area.show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for k in 0..depth {
                    let width = self.column_width(k);
                    ui.allocate_ui(vec2(width, ui.available_height()), |ui| {
                        self.column_panel(ui, k, p);
                    });
                    self.column_handle(ui, k, p);
                }
                // What a selection opens appears at the right end; bring it into view.
                let end = (depth, file.as_ref().map(|e| e.path.clone()));
                if let Some(e) = &file {
                    self.column_preview(ui, e, preview, p);
                }
                if self.strip_end != end {
                    self.strip_end = end;
                    ui.scroll_to_cursor(Some(Align::Max));
                }
            });
        });
        // The selected row has had its chance to scroll into view.
        self.scroll_to_cursor = false;
    }

    fn column_width(&self, k: usize) -> f32 {
        let width = self.column_widths.get(k).copied().unwrap_or(COLUMN_WIDTH);
        (width * self.zoom_list).round()
    }

    fn set_column_width(&mut self, k: usize, width: f32) {
        if self.column_widths.len() <= k {
            self.column_widths.resize(k + 1, COLUMN_WIDTH);
        }
        self.column_widths[k] = clamp_column(width / self.zoom_list);
    }

    /// The gap right of column `k`: dragging it resizes the column, and a double click fits
    /// the column to its longest name.
    fn column_handle(&mut self, ui: &mut Ui, k: usize, p: &Palette) {
        let (rect, resp) = ui.allocate_exact_size(
            vec2(COLUMN_GAP, ui.available_height()),
            Sense::click_and_drag(),
        );
        let resp = resp.on_hover_and_drag_cursor(egui::CursorIcon::ResizeHorizontal);
        if resp.hovered() || resp.dragged() {
            ui.painter()
                .vline(rect.center().x, rect.y_range(), Stroke::new(2.0, p.accent));
        }
        if resp.double_clicked() {
            let z = self.zoom_list;
            let longest = (0..self.col_view(k).len())
                .filter_map(|row| self.col_name(k, row))
                .max_by_key(|name| name.chars().count())
                .unwrap_or_default();
            let name = text_galley(ui, longest, 13.0 * z, p.fg, f32::INFINITY, 1, false);
            // Room for the icon before the name and the chevron after it.
            self.set_column_width(k, name.size().x + 56.0 * z);
        } else if resp.dragged() {
            // From the unrounded width, or slow drags would be rounded away.
            let width = self.column_widths.get(k).copied().unwrap_or(COLUMN_WIDTH);
            self.set_column_width(k, width * self.zoom_list + resp.drag_delta().x);
        }
    }

    /// The one selected file, in whichever column.
    fn column_file(&self) -> Option<Entry> {
        let path = self.selected.iter().next()?;
        if self.selected.len() != 1 || self.is_folder(path) || gvfs::is_uri(path) {
            return None;
        }
        if let Some(e) = self.entries.iter().find(|e| e.path == *path) {
            return Some(e.clone());
        }
        let (modified, size) = *self.column_files.get(path)?;
        Some(Entry {
            name: path.file_name()?.to_string_lossy().into_owned(),
            path: path.clone(),
            is_dir: false,
            is_link: false,
            size,
            modified,
            mode: 0,
        })
    }

    /// The start of a text file, highlighted, read in the background the first time it is
    /// asked for. `None` while reading; `Some(None)` when the file isn't text.
    fn text_preview(&mut self, e: &Entry) -> Option<Option<Arc<LayoutJob>>> {
        let key = PreviewKey {
            path: e.path.clone(),
            modified: e.modified,
            palette: self.p(),
            size: (12.0 * self.zoom_list).round(),
        };
        if let Some(t) = self.text_preview.as_ref().filter(|t| t.key == key) {
            return t.job.clone();
        }
        self.text_preview = Some(TextPreview {
            key: key.clone(),
            job: None,
        });
        let (tx, ctx) = (self.load_tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let job = crate::editor::head(&key.path).ok().flatten().map(|text| {
                let theme = crate::highlight::theme(&key.palette);
                let font = FontId::monospace(key.size);
                crate::highlight::layout(&text, &key.path, &theme, &key.palette, &font, &[], None)
            });
            let _ = tx.send(Loaded::Preview { key, job });
            ctx.request_repaint();
        });
        None
    }

    /// The selected file beside the last column: its text, its picture, or failing both its
    /// icon, with its name, size and date below.
    fn column_preview(&mut self, ui: &mut Ui, e: &Entry, width: f32, p: &Palette) {
        let (rect, resp) =
            ui.allocate_exact_size(vec2(width, ui.available_height()), Sense::click());
        ui.painter().rect_filled(
            rect.shrink(1.0),
            CornerRadius::same(self.theme.radius().min(4)),
            self.glass(p.bg),
        );
        if resp.double_clicked() {
            self.pending.push(Action::Open);
        }
        let z = self.zoom_list;
        let inner = rect.shrink(16.0);
        let name = text_galley(ui, &e.name, 13.0 * z, p.fg, inner.width(), 2, true);
        let mut facts = files::human_size(e.size);
        if let Some(modified) = e.modified {
            facts = format!("{facts}  ·  {}", files::format_time(modified));
        }
        let is_text = crate::editor::wants(self.thumbs.mime_for(&e.path));
        let text = if is_text {
            self.text_preview(e)
        } else {
            Some(None)
        };
        // Said out loud, or copying everything shown would pass for copying the whole file.
        if matches!(text, Some(Some(_))) && e.size > crate::editor::HEAD_BYTES {
            facts = format!("{facts}  ·  {}", tr("only the start is shown"));
        }
        let facts = text_galley(ui, &facts, 12.0 * z, p.dim, inner.width(), 1, true);
        let caption = 12.0 + name.size().y + 4.0 + facts.size().y;
        let slot = inner.with_max_y(inner.bottom() - caption);

        let bottom = if let Some(Some(job)) = text {
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(slot)
                    .layout(egui::Layout::top_down(egui::Align::LEFT)),
            );
            // Salted with the path, so the next file starts at its top.
            egui::ScrollArea::vertical()
                .id_salt(("column-text", &e.path))
                .auto_shrink(false)
                .show(&mut child, |ui| {
                    // Read-only, but a field: while it has focus Ctrl+C copies the selected
                    // text instead of the file, as in the editor.
                    let mut text: &str = &job.text;
                    let output = TextEdit::multiline(&mut text)
                        .id_salt(("column-text-field", &e.path))
                        .frame(egui::Frame::NONE)
                        .margin(Margin::ZERO)
                        .desired_width(f32::INFINITY)
                        .min_size(ui.available_size())
                        .layouter(&mut |ui: &Ui, _: &dyn egui::TextBuffer, wrap: f32| {
                            let mut job = (*job).clone();
                            job.wrap.max_width = wrap;
                            ui.ctx().fonts_mut(|f| f.layout_job(job))
                        })
                        .show(ui);
                    let selected = output
                        .cursor_range
                        .map(|range| range.slice_str(&job.text).to_owned())
                        .unwrap_or_default();
                    output.response.context_menu(|ui| {
                        let copy = egui::Button::new(tr("Copy")).shortcut_text("Ctrl+C");
                        if ui.add_enabled(!selected.is_empty(), copy).clicked() {
                            ui.ctx().copy_text(selected.clone());
                            ui.close();
                        }
                    });
                });
            slot.bottom()
        } else {
            let ppp = ui.ctx().pixels_per_point();
            let pixels = slot.width().max(slot.height()) * ppp;
            let texture = if is_text {
                None
            } else {
                self.thumbs.get(&e.path, e.modified, pixels)
            };
            if let Some(texture) = texture {
                let size = texture.size_vec2();
                // Thumbnails stop at 1024 pixels; stretched much further they only blur.
                let scale = (slot.width() / size.x)
                    .min(slot.height() / size.y)
                    .min(1.5 / ppp);
                let at = Rect::from_center_size(slot.center(), size * scale);
                paint_preview(ui.painter(), texture.id(), at, 1.0);
                at.bottom()
            } else {
                let at = ui.painter().text(
                    slot.center(),
                    Align2::CENTER_CENTER,
                    files::glyph(e),
                    FontId::proportional(64.0 * z),
                    kind_color(e, p),
                );
                at.bottom()
            }
        };
        let top = egui::pos2(inner.center().x, bottom + 12.0);
        let below = top + vec2(0.0, name.size().y + 4.0);
        ui.painter().galley(top, name, p.fg);
        ui.painter().galley(below, facts, p.dim);
    }

    /// One column of the columns view: its folder's entries as compact rows. Rows carry their
    /// column and visible row so clicks land in the right pane field.
    fn column_panel(&mut self, ui: &mut Ui, k: usize, p: &Palette) {
        if self.col_path(k).is_none() {
            return;
        }
        let r = CornerRadius::same(self.theme.radius().min(4));
        let rect = ui.available_rect_before_wrap();
        ui.painter()
            .rect_filled(rect.shrink(1.0), r, self.glass(p.bg));
        // The accent marks the deepest column whose folder holds the selection.
        let deepest = self.columns_cache.keys().max().copied().unwrap_or(0);
        let active = self.selected.iter().any(|sel| {
            self.col_path(k).is_some_and(|p| sel.starts_with(p))
                && !(k < deepest && self.col_path(k + 1).is_some_and(|p| sel.starts_with(p)))
        });
        ui.painter().rect_stroke(
            rect.shrink(1.0),
            r,
            Stroke::new(1.0, if active { p.accent } else { p.muted }),
            egui::StrokeKind::Inside,
        );
        let mut inner = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect)
                .layout(egui::Layout::top_down(egui::Align::LEFT)),
        );
        egui::ScrollArea::vertical()
            .id_salt(("column", k))
            .auto_shrink(false)
            .show(&mut inner, |ui| {
                let view = self.col_view(k);
                // A column appears only once its folder has been read, so no rows means empty.
                if view.is_empty() {
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            RichText::new(tr("This folder is empty"))
                                .color(p.dim)
                                .size(13.0),
                        )
                    });
                    return;
                }
                for (row, &i) in view.iter().enumerate() {
                    self.column_row(ui, k, i, row, p);
                }
            });
        // Between and below its folders, a column takes drops into the folder it shows.
        if let Some(dir) = self.col_path(k).cloned() {
            self.offer_drop(ui, rect.shrink(1.0), &dir, p);
        }
        // The child ui doesn't move this one's cursor; without this every column has zero
        // width and the next one is drawn on top of it.
        ui.advance_cursor_after_rect(rect);
    }

    /// One compact row of a columns-view column: glyph, name, chevron for folders. Deeper
    /// columns know names only, so the glyph comes from the name's shape.
    fn column_row(&mut self, ui: &mut Ui, k: usize, i: usize, row: usize, p: &Palette) {
        let Some(name) = self.col_name(k, row) else {
            return;
        };
        let Some(base) = self.col_path(k) else {
            return;
        };
        let path = base.join(name);
        // The first column is the pane's own listing, whose folders column reads never record.
        let is_dir = if k == 0 {
            self.entries[i].is_dir
        } else {
            self.column_dirs.contains(&path)
        };
        let e = Entry {
            name: name.to_string(),
            path: path.clone(),
            is_dir,
            is_link: false,
            size: 0,
            modified: None,
            mode: 0,
        };
        let z = self.zoom_list;
        let (rect, resp) = ui.allocate_exact_size(
            vec2(ui.available_width(), self.row_height()),
            Sense::click_and_drag(),
        );
        let selected = self.selected.contains(&path);
        let r = CornerRadius::same(self.theme.radius().min(4));
        if selected {
            ui.painter()
                .rect_filled(rect, r, p.accent.gamma_multiply(0.28));
        } else if self.col_path(k + 1) == Some(&path) {
            // The folder the next column shows, so the path stays visible.
            ui.painter()
                .rect_filled(rect, r, p.accent.gamma_multiply(0.12));
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, r, p.surface);
        }
        let cut = self
            .clip
            .as_ref()
            .is_some_and(|c| c.cut && c.paths.contains(&path));
        let faded = if cut { 0.45 } else { 1.0 };
        let text_color = (if selected { p.bright } else { p.fg }).gamma_multiply(faded);
        ui.painter().text(
            rect.left_center() + vec2(12.0 * z, 0.0),
            Align2::LEFT_CENTER,
            files::glyph(&e),
            FontId::proportional(14.0 * z),
            kind_color(&e, p).gamma_multiply(faded),
        );
        let name_w = rect.width() - 34.0 * z;
        let name = text_galley(ui, &e.name, 13.0 * z, text_color, name_w, 1, false);
        ui.painter().galley(
            rect.left_center() + vec2(32.0 * z, -name.size().y / 2.0),
            name,
            text_color,
        );
        if is_dir {
            ui.painter().text(
                rect.right_center() - vec2(10.0 * z, 0.0),
                Align2::RIGHT_CENTER,
                "\u{f054}",
                FontId::proportional(9.0 * z),
                p.dim,
            );
            self.offer_drop(ui, rect, &path, p);
        }
        if selected && self.scroll_to_cursor {
            ui.scroll_to_rect(rect, None);
        }
        if resp.clicked() {
            let mods = resp.ctx.input(|i| i.modifiers);
            self.select_col(k, row, mods);
        }
        if resp.double_clicked() {
            self.pending.push(Action::Open);
        }
        if resp.secondary_clicked() && !selected {
            self.select_col(k, row, Modifiers::NONE);
        }
        if resp.drag_started() {
            if !selected {
                self.select_col(k, row, Modifiers::NONE);
            }
            let paths = self.targets();
            let folders: Vec<PathBuf> = paths
                .iter()
                .filter(|p| self.is_folder(p))
                .cloned()
                .collect();
            egui::DragAndDrop::set_payload(&resp.ctx, Dragged { paths, folders });
        }
        resp.context_menu(|ui| self.item_menu(ui));
    }

    fn tile(&mut self, ui: &mut Ui, i: usize, p: &Palette) {
        let (z, tile, name_size) = (self.zoom_grid, self.tile_size(), self.name_size());
        let (rect, resp) = ui.allocate_exact_size(tile, Sense::click_and_drag());
        let (selected, faded) = self.paint_row_state(ui, i, rect.shrink(3.0), &resp, p);
        let slot = Rect::from_center_size(
            rect.center_top() + vec2(0.0, 30.0 * z),
            vec2(tile.x - 16.0, 50.0 * z),
        );
        let preview = self.preview(ui, i, slot);
        let e = self.entry(i);
        let painter = ui.painter();
        match preview {
            Some((texture, at)) => paint_preview(painter, texture, at, faded),
            None => {
                painter.text(
                    rect.center_top() + vec2(0.0, 30.0 * z),
                    Align2::CENTER_CENTER,
                    files::glyph(e),
                    FontId::proportional(38.0 * z),
                    kind_color(e, p).gamma_multiply(faded),
                );
            }
        }
        let color = (if selected { p.bright } else { p.fg }).gamma_multiply(faded);
        let name = text_galley(ui, &e.name, name_size, color, tile.x - 12.0, 2, true);
        painter.galley(rect.center_top() + vec2(0.0, 56.0 * z), name, color);
        self.offer_entry(ui, i, rect, p);
        self.row_input(i, resp);
    }

    /// The preview of a file, fitted inside `slot` keeping its proportions, if one is ready.
    fn preview(&mut self, ui: &Ui, i: usize, slot: Rect) -> Option<(egui::TextureId, Rect)> {
        let e = self.entry(i);
        if e.is_dir {
            return None;
        }
        let (path, modified) = (e.path.clone(), e.modified);
        // Details zoomed past 150%: the file under the cursor plays when it is an animated
        // GIF or WebP; every other row, and the whole grid, keeps its static thumbnail.
        if self.mode == ViewMode::Details
            && self.zoom_list >= 1.5
            && self.cursor == Some(i)
            && crate::anim::supports(&path)
        {
            if let Some(play) = self.anim.as_mut().filter(|a| a.path == path) {
                play.seen = true;
                let size = play.handle.size_vec2();
                let scale = (slot.width() / size.x).min(slot.height() / size.y);
                return Some((
                    play.handle.id(),
                    Rect::from_center_size(slot.center(), size * scale),
                ));
            }
            self.anim_request(&path);
        }
        let pixels = slot.width().max(slot.height()) * ui.ctx().pixels_per_point();
        let texture = self.thumbs.get(&path, modified, pixels)?;
        let size = texture.size_vec2();
        let scale = (slot.width() / size.x).min(slot.height() / size.y);
        Some((
            texture.id(),
            Rect::from_center_size(slot.center(), size * scale),
        ))
    }

    /// Start decoding the animation of a previewed file: one decode at a time, and at most
    /// one per second, so rows and panes can't stack or trade decodes while it loads.
    fn anim_request(&mut self, path: &Path) {
        if self.anim_loading.is_some() || self.anim.as_ref().is_some_and(|a| a.path == path) {
            return;
        }
        if let Some(left) = self
            .anim_switched
            .and_then(|t| Duration::from_secs(1).checked_sub(t.elapsed()))
        {
            // Throttled: come back when the second is up, or a still pointer never starts it.
            self.ctx.request_repaint_after(left);
            return;
        }
        self.anim_switched = Some(Instant::now());
        self.anim_loading = Some(path.to_path_buf());
        let (tx, ctx, path) = (self.load_tx.clone(), self.ctx.clone(), path.to_path_buf());
        std::thread::spawn(move || {
            // The textures' pixels are made here too, and the raw frames dropped, so the UI
            // thread neither converts hundreds of frames nor holds two copies of them.
            let anim = crate::anim::load(&path).map(|mut anim| {
                let colors = std::mem::take(&mut anim.frames)
                    .into_iter()
                    .map(|f| {
                        egui::ColorImage::from_rgba_unmultiplied(
                            [f.width() as usize, f.height() as usize],
                            f.as_raw(),
                        )
                    })
                    .collect::<Vec<_>>();
                (anim, colors)
            });
            let _ = tx.send(Loaded::Anim { path, anim });
            ctx.request_repaint();
        });
    }

    /// Paints selection, hover and cursor behind a file; returns (selected, opacity).
    fn paint_row_state(
        &self,
        ui: &Ui,
        i: usize,
        rect: Rect,
        resp: &egui::Response,
        p: &Palette,
    ) -> (bool, f32) {
        let e = self.entry(i);
        let selected = self.selected.contains(&e.path);
        let r = CornerRadius::same(self.theme.radius().min(4));
        if selected {
            ui.painter()
                .rect_filled(rect, r, p.accent.gamma_multiply(0.28));
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, r, p.surface);
        }
        if self.cursor == Some(i) && !self.ctx.egui_wants_keyboard_input() {
            ui.painter().rect_stroke(
                rect.shrink(0.5),
                r,
                Stroke::new(1.0, p.accent.gamma_multiply(0.45)),
                egui::StrokeKind::Inside,
            );
        }
        // Cut files fade until they are pasted, as in Dolphin.
        let cut = self
            .clip
            .as_ref()
            .is_some_and(|c| c.cut && c.paths.contains(&e.path));
        let hidden = e.hidden();
        (
            selected,
            if cut {
                0.45
            } else if hidden {
                0.7
            } else {
                1.0
            },
        )
    }

    /// A folder's row or tile takes what is dropped on it.
    fn offer_entry(&mut self, ui: &Ui, i: usize, rect: Rect, p: &Palette) {
        if self.entry(i).is_dir {
            let dir = self.entry(i).path.clone();
            self.offer_drop(ui, rect, &dir, p);
        }
    }

    fn row_input(&mut self, i: usize, resp: egui::Response) {
        if resp.clicked() {
            let mods = resp.ctx.input(|i| i.modifiers);
            self.click(i, mods);
        }
        if resp.double_clicked() {
            self.pending.push(Action::Open);
        }
        if resp.secondary_clicked() && !self.selected.contains(&self.entry(i).path) {
            self.click(i, Modifiers::NONE);
        }
        // Dragging a file that isn't selected drags just it, as in Dolphin; a selected one drags the selection.
        if resp.drag_started() {
            if !self.selected.contains(&self.entry(i).path) {
                self.click(i, Modifiers::NONE);
            }
            let paths = self.targets();
            let folders: Vec<PathBuf> = self
                .entries
                .iter()
                .filter(|e| e.is_dir && paths.contains(&e.path))
                .map(|e| e.path.clone())
                .collect();
            debug(&format!(
                "drag started: {} items, {} folders",
                paths.len(),
                folders.len()
            ));
            egui::DragAndDrop::set_payload(&resp.ctx, Dragged { paths, folders });
        }
        resp.context_menu(|ui| self.item_menu(ui));
    }

    /// Rescans the action files while a menu is open, at most every two seconds like the
    /// folder monitor, so edits to the definitions show up without a restart. Broken files
    /// are counted and warned about once.
    fn scan_actions(&mut self, now: f64) {
        if now - self.actions_scanned_at < 2.0 {
            return;
        }
        self.actions_scanned_at = now;
        let (skipped, defs) = actions::list(&self.actions_dir);
        self.actions = defs.into_iter().map(|(_, def)| def).collect();
        if skipped > 0 && !self.actions_warned {
            self.actions_warned = true;
            self.error(trn("%n action files skipped", skipped));
        }
    }

    /// The user-defined actions that apply to what was right-clicked, after every built-in
    /// entry: files when at least one target is a file, folders when all targets are folders,
    /// either always. `paths` is the selection in the list, or the folder on empty background.
    fn custom_action_entries(&mut self, ui: &mut Ui, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        let all_folders = paths.iter().all(|p| self.is_folder(p));
        let fits: Vec<usize> = self
            .actions
            .iter()
            .enumerate()
            .filter(|(_, def)| match def.target {
                actions::Target::Any => true,
                actions::Target::File => !all_folders,
                actions::Target::Folder => all_folders,
            })
            .map(|(i, _)| i)
            .collect();
        if fits.is_empty() {
            return;
        }
        ui.separator();
        for index in fits {
            if ui.button(&self.actions[index].name).clicked() {
                self.pending.push(Action::RunCustom {
                    index,
                    paths: paths.to_vec(),
                });
            }
        }
    }

    fn item_menu(&mut self, ui: &mut Ui) {
        self.scan_actions(ui.ctx().input(|i| i.time));
        let single = self.targets().len() == 1;
        let is_dir = single && self.is_folder(&self.targets()[0]);
        for (label, keys, action, enabled) in [
            (tr("Open"), "Enter", Action::Open, true),
            (
                tr("Open in Text Editor"),
                "",
                Action::EditText(self.targets().first().cloned().unwrap_or_default()),
                single && !is_dir,
            ),
            (
                tr("Open With Default App"),
                "",
                Action::OpenExternal(self.targets().first().cloned().unwrap_or_default()),
                single && !is_dir,
            ),
            (
                tr("Open With…"),
                "",
                Action::OpenWith(self.targets().first().cloned().unwrap_or_default()),
                single && !is_dir,
            ),
            (
                tr("Write to device…"),
                "",
                Action::AskWrite(self.targets().first().cloned().unwrap_or_default()),
                single && !is_dir && crate::imager::is_disk_image(&self.targets()[0]),
            ),
            (tr("Cut"), "Ctrl+X", Action::Cut, true),
            (tr("Copy"), "Ctrl+C", Action::Copy, true),
            (tr("Copy Path"), "Ctrl+Alt+C", Action::CopyPath, true),
            (
                self.undo_label(),
                "Ctrl+Z",
                Action::Undo,
                !self.undo.is_empty(),
            ),
            (
                tr("Redo"),
                "Ctrl+Shift+Z",
                Action::Redo,
                !self.redo.is_empty(),
            ),
            (tr("Rename…"), "F2", Action::AskRename, single),
            (
                tr("Bulk rename…"),
                "",
                Action::AskBulkRename(self.targets()),
                self.targets().len() > 1,
            ),
            (tr("Move to Trash"), "Del", Action::Trash, true),
            (tr("Delete…"), "Shift+Del", Action::AskDelete, true),
        ] {
            if ui
                .add_enabled(enabled, egui::Button::new(label).shortcut_text(keys))
                .clicked()
            {
                self.pending.push(action);
            }
        }
        ui.separator();
        let targets = self.targets();
        let archives = !targets.is_empty()
            && targets.iter().all(|p| {
                crate::archive::kind(&p.file_name().unwrap_or_default().to_string_lossy()).is_some()
            });
        if archives {
            if ui.button(tr("Extract Here")).clicked() {
                self.pending.push(Action::Extract {
                    paths: targets.clone(),
                    dest: None,
                });
            }
            if ui.button(tr("Extract To…")).clicked() {
                self.pending.push(Action::ExtractTo(targets.clone()));
            }
        }
        if ui.button(tr("Compress…")).clicked() {
            self.pending.push(Action::AskCompress);
        }
        ui.separator();
        // Scripts and programs: run them, or stop them running, in one click.
        if let [path] = &targets[..]
            && let Some(e) = self.entries.iter().find(|e| &e.path == path && !e.is_dir)
        {
            let on = e.mode & 0o111 == 0;
            let label = if on {
                tr("Make Executable")
            } else {
                tr("Make Not Executable")
            };
            if ui.button(label).clicked() {
                self.pending
                    .push(Action::SetExecutable(path.clone(), e.mode, on));
            }
        }
        if ui
            .add(egui::Button::new(tr("Properties")).shortcut_text("Alt+Enter"))
            .clicked()
        {
            self.pending.push(Action::Properties(targets.clone()));
        }
        let folders: Vec<PathBuf> = self
            .place_targets()
            .into_iter()
            .filter(|p| !self.in_places(p))
            .collect();
        if self.selected.iter().any(|p| self.is_folder(p)) && !folders.is_empty() {
            ui.separator();
            if ui
                .add(egui::Button::new(tr("Add to Bookmarks")).shortcut_text("Ctrl+D"))
                .clicked()
            {
                self.pending.push(Action::AddPlaces(folders));
            }
        }
        if is_dir {
            ui.separator();
            if ui.button(tr("Open Terminal Here")).clicked() {
                let dir = self.targets()[0].clone();
                let mut command = Command::new("xdg-terminal-exec");
                command.arg(format!("--dir={}", dir.display()));
                self.launch(command, tr("Terminal"));
            }
        }
        self.custom_action_entries(ui, &targets);
    }

    fn folder_menu(&mut self, ui: &mut Ui) {
        self.scan_actions(ui.ctx().input(|i| i.time));
        let can_paste = self.clip.is_some();
        for (label, keys, action, enabled) in [
            (
                tr("New Folder…"),
                "Ctrl+Shift+N",
                Action::AskNewFolder,
                true,
            ),
            (tr("New Text File…"), "Ctrl+Alt+N", Action::AskNewFile, true),
            (tr("Paste"), "Ctrl+V", Action::Paste, can_paste),
            (
                self.undo_label(),
                "Ctrl+Z",
                Action::Undo,
                !self.undo.is_empty(),
            ),
            (
                tr("Redo"),
                "Ctrl+Shift+Z",
                Action::Redo,
                !self.redo.is_empty(),
            ),
            (tr("Select All"), "Ctrl+A", Action::SelectAll, true),
            (tr("Open Terminal Here"), "F4", Action::Terminal, true),
            (
                tr("Add to Bookmarks"),
                "Ctrl+D",
                Action::AddPlaces(vec![self.cwd.clone()]),
                !self.in_places(&self.cwd),
            ),
            (
                if self.show_hidden {
                    tr("Hide Hidden Files")
                } else {
                    tr("Show Hidden Files")
                },
                "Ctrl+H",
                Action::ToggleHidden,
                true,
            ),
            (tr("Refresh"), "F5", Action::Refresh, true),
            (
                tr("Properties"),
                "Alt+Enter",
                Action::Properties(vec![self.cwd.clone()]),
                true,
            ),
        ] {
            if ui
                .add_enabled(enabled, egui::Button::new(label).shortcut_text(keys))
                .clicked()
            {
                self.pending.push(action);
            }
        }
        let cwd = self.cwd.clone();
        self.custom_action_entries(ui, std::slice::from_ref(&cwd));
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        // Taken before the dialog borrow: the bulk dialog asks for focus on its first field.
        let focus_bulk = std::mem::take(&mut self.focus_bulk);
        let Some(dialog) = &mut self.dialog else {
            return;
        };

        let p = self.theme.palette;
        let (enter, escape) =
            ctx.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
        let mut close = escape;
        let mut confirm = false;
        // Unsaved-changes answer: Some(Some(then)) saves first, Some(None) discards.
        let mut unsaved: Option<Option<AfterSave>> = None;
        let mut unsaved_quit = false;
        // A permission change made in Properties.
        let mut mode_change: Option<u32> = None;
        let tx = self.load_tx.clone();
        let mime = match &*dialog {
            Dialog::Properties(props) => self.thumbs.mime_for(&props.paths[0]).map(String::from),
            _ => None,
        };
        let mut clash: Option<Choice> = None;
        // Extract answer: Some(false) extracts here, Some(true) asks where.
        let mut extract: Option<bool> = None;
        let frame = egui::Frame::popup(&ctx.global_style())
            .inner_margin(Margin::same(18))
            .fill(p.surface);
        // Each kind of dialog keeps its own id, or the next one opens at the last one's size.
        let kind = std::mem::discriminant(&*dialog);
        egui::Modal::new(egui::Id::unique(("ferry-dialog", kind)))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(380.0);
                let title = match dialog {
                    Dialog::Rename { .. } => Some(tr("Rename")),
                    Dialog::BulkRename { .. } => Some(tr("Bulk rename")),
                    Dialog::NewFolder { .. } => Some(tr("New Folder")),
                    Dialog::NewFile { .. } => Some(tr("New Text File")),
                    Dialog::Compress { .. } => Some(tr("Compress")),
                    Dialog::Unlock { .. } => Some(tr("Unlock")),
                    Dialog::OpenWith { .. } => Some(tr("Open With")),
                    Dialog::AskWrite { .. } => Some(tr("Write to device")),
                    _ => None,
                };
                if let Some(title) = title {
                    ui.label(RichText::new(title).size(16.0).color(p.bright));
                    ui.add_space(6.0);
                }
                // A drop brought the text: show what would be saved, so the name asked for
                // below is given to something the user can see.
                if let Dialog::NewFile {
                    content: Some(content),
                    ..
                } = dialog
                {
                    // Eight lines of at most 120 characters each: one huge line can't
                    // stretch the dialog or cost a frame to lay out.
                    let preview: String = content
                        .lines()
                        .take(8)
                        .map(|line| match line.char_indices().nth(120) {
                            Some((cut, _)) => format!("{}…", &line[..cut]),
                            None => line.to_owned(),
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    ui.label(RichText::new(preview).color(p.dim).monospace().size(12.0));
                    ui.add_space(6.0);
                }
                match dialog {
                    Dialog::Rename { text, error, .. }
                    | Dialog::NewFolder { text, error }
                    | Dialog::NewFile { text, error, .. } => {
                        let edit = ui.add(
                            TextEdit::singleline(text)
                                .desired_width(f32::INFINITY)
                                .margin(Margin::symmetric(8, 6)),
                        );
                        edit.request_focus();
                        if let Some(e) = error {
                            ui.label(RichText::new(e.as_str()).color(p.red));
                        }
                        confirm = enter;
                    }
                    Dialog::BulkRename {
                        targets,
                        pattern,
                        replacement,
                        regex,
                        plan,
                    } => {
                        ui.label(RichText::new(trn("%n items", targets.len())).color(p.dim));
                        ui.add_space(6.0);
                        let find = ui.add(
                            TextEdit::singleline(pattern)
                                .hint_text(tr("Find"))
                                .desired_width(f32::INFINITY)
                                .margin(Margin::symmetric(8, 6)),
                        );
                        if focus_bulk {
                            find.request_focus();
                        }
                        let repl = ui.add(
                            TextEdit::singleline(replacement)
                                .hint_text(tr("Replace with"))
                                .desired_width(f32::INFINITY)
                                .margin(Margin::symmetric(8, 6)),
                        );
                        let rx = ui.checkbox(regex, tr("Regex"));
                        // The preview follows the fields: recomputed on every change, on this
                        // thread — it is a handful of stat calls, not a disk sweep.
                        if find.changed() || repl.changed() || rx.changed() {
                            *plan = if pattern.is_empty() {
                                Err(tr("Enter something to find"))
                            } else {
                                files::bulk_plan(targets, pattern, replacement, *regex)
                            };
                        }
                        ui.add_space(4.0);
                        match plan {
                            Err(e) => {
                                ui.label(RichText::new(e.as_str()).color(p.red));
                            }
                            Ok(pairs) => {
                                for (from, to) in pairs.iter().take(8) {
                                    let before =
                                        from.file_name().unwrap_or_default().to_string_lossy();
                                    if from == to {
                                        // Unchanged: greyed, so the eye skips it.
                                        ui.label(RichText::new(before.as_ref()).color(p.dim));
                                    } else {
                                        let after =
                                            to.file_name().unwrap_or_default().to_string_lossy();
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new(before.as_ref()).color(p.dim));
                                            ui.label(RichText::new("→").color(p.dim));
                                            ui.label(RichText::new(after.as_ref()).color(p.accent));
                                        });
                                    }
                                }
                                if pairs.len() > 8 {
                                    ui.label(
                                        RichText::new(
                                            trn("…and %n more", pairs.len() - 8),
                                        )
                                        .color(p.dim),
                                    );
                                }
                            }
                        }
                        ui.add_space(10.0);
                        // In a row of its own, or right_to_left takes all the height there is.
                        ui.horizontal(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let ready = plan.is_ok();
                                let rename = egui::Button::new(
                                    RichText::new(tr("Rename")).color(crate::theme::on(p.accent)),
                                )
                                .fill(p.accent);
                                if ui.add_enabled(ready, rename).clicked() || (enter && ready) {
                                    confirm = true;
                                }
                                if ui.button(tr("Cancel")).clicked() {
                                    close = true;
                                }
                            });
                        });
                    }
                    Dialog::Properties(props) => {
                        ui.set_width(460.0);
                        mode_change = Self::properties_ui(ui, props, &p, &tx, ctx, mime.clone());
                        ui.add_space(10.0);
                        // In a row of its own, or right_to_left takes all the height there is.
                        ui.horizontal(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.button(tr("Close")).clicked() || enter {
                                    close = true;
                                }
                            });
                        });
                    }
                    Dialog::Extract { path, listing } => {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        ui.label(RichText::new(name.as_ref()).size(16.0).color(p.bright));
                        ui.add_space(4.0);
                        match listing {
                            None => {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label(RichText::new(tr("Reading the archive…")).color(p.dim));
                                });
                            }
                            Some(Err(e)) => {
                                ui.label(RichText::new(e.as_str()).color(p.red));
                            }
                            Some(Ok(names)) => {
                                ui.label(RichText::new(trn("%n items inside", names.len())).color(p.dim));
                                ui.add_space(2.0);
                                for n in names.iter().take(10) {
                                    ui.label(RichText::new(n.as_str()).color(p.fg));
                                }
                                if names.len() > 10 {
                                    ui.label(
                                        RichText::new(
                                            trn("…and %n more", names.len() - 10),
                                        )
                                        .color(p.dim),
                                    );
                                }
                            }
                        }
                        ui.add_space(10.0);
                        let ready = matches!(listing, Some(Ok(_)));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let here = egui::Button::new(
                                RichText::new(tr("Extract Here")).color(crate::theme::on(p.accent)),
                            )
                            .fill(p.accent);
                            if ui.add_enabled(ready, here).clicked() || (enter && ready) {
                                extract = Some(false);
                            }
                            if ui.add_enabled(ready, egui::Button::new(tr("Extract To…"))).clicked() {
                                extract = Some(true);
                            }
                            if ui.button(tr("Cancel")).clicked() {
                                close = true;
                            }
                        });
                    }
                    Dialog::Compress { name, fs, error, paths } => {
                        ui.label(RichText::new(trn("%n items", paths.len())).color(p.dim));
                        ui.add_space(4.0);
                        let edit = ui.add(
                            TextEdit::singleline(name)
                                .desired_width(f32::INFINITY)
                                .margin(Margin::symmetric(8, 6)),
                        );
                        edit.request_focus();
                        ui.add_space(6.0);
                        for (i, (_, what)) in crate::archive::formats().iter().enumerate() {
                            ui.radio_value(fs, i, what.as_str());
                        }
                        if let Some(e) = error {
                            ui.label(RichText::new(e.as_str()).color(p.red));
                        }
                        confirm = enter;
                    }
                    Dialog::Format { device, fs, label } => {
                        ui.label(
                            RichText::new(tr("Format %1?").replace("%1", &device.name))
                                .size(16.0)
                                .color(p.bright),
                        );
                        ui.add_space(2.0);
                        ui.label(RichText::new(device.summary()).color(p.dim).size(12.0));
                        ui.add_space(8.0);
                        for (i, (_, what)) in devices::formats().iter().enumerate() {
                            ui.radio_value(fs, i, what.as_str());
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(tr("Name"));
                            ui.add(
                                TextEdit::singleline(label)
                                    .desired_width(f32::INFINITY)
                                    .margin(Margin::symmetric(8, 5)),
                            );
                        });
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(tr("Everything on it will be erased. This can't be undone."))
                                .color(p.red),
                        );
                    }
                    Dialog::Unlock { device, pass } => {
                        ui.label(
                            RichText::new(tr("Unlock %1").replace("%1", &device.name))
                                .size(16.0)
                                .color(p.bright),
                        );
                        ui.add_space(2.0);
                        ui.label(RichText::new(device.summary()).color(p.dim).size(12.0));
                        ui.add_space(8.0);
                        let edit = ui.add(
                            TextEdit::singleline(pass)
                                .password(true)
                                .desired_width(f32::INFINITY)
                                .margin(Margin::symmetric(8, 6)),
                        );
                        edit.request_focus();
                        confirm = enter;
                    }
                    Dialog::Clash {
                        question,
                        choices,
                        all,
                    } => {
                        let c = &question.clashes[choices.len()];
                        let name = |p: Option<&Path>| {
                            p.and_then(Path::file_name)
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned()
                        };
                        ui.label(
                            RichText::new(
                                tr("%1 already exists").replace("%1", &name(Some(&c.dest))),
                            )
                            .size(16.0)
                            .color(p.bright),
                        );
                        let folder = name(c.dest.parent());
                        ui.label(
                            RichText::new(tr("In the folder %1").replace("%1", &folder))
                                .color(p.dim),
                        );
                        ui.add_space(10.0);
                        egui::Grid::new("clash").spacing([14.0, 6.0]).show(ui, |ui| {
                            let newer = |a: &transfer::Side, b: &transfer::Side| {
                                a.modified > b.modified
                            };
                            for (title, side, newer) in [
                                (tr("New"), &c.new, newer(&c.new, &c.old)),
                                (tr("Existing"), &c.old, newer(&c.old, &c.new)),
                            ] {
                                ui.label(RichText::new(title).color(p.dim));
                                ui.label(if side.is_dir {
                                    tr("Folder")
                                } else {
                                    files::human_size(side.size)
                                });
                                ui.label(side.modified.map(files::format_time).unwrap_or_default());
                                if newer {
                                    ui.label(RichText::new(tr("newer")).color(p.accent));
                                }
                                ui.end_row();
                            }
                        });
                        ui.add_space(8.0);
                        if c.can_replace {
                            ui.label(
                                RichText::new(tr("Replace moves the existing one to the trash."))
                                    .color(p.dim)
                                    .size(12.0),
                            );
                        }
                        let left = question.clashes.len() - choices.len() - 1;
                        if left > 0 {
                            ui.add_space(4.0);
                            ui.checkbox(all, trn("Do the same for %n more", left));
                        }
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let keep = egui::Button::new(
                                    RichText::new(tr("Keep Both")).color(p.on_accent),
                                )
                                .fill(p.accent);
                                if ui.add(keep).clicked() || enter {
                                    clash = Some(Choice::KeepBoth);
                                }
                                if c.can_replace && ui.button(tr("Replace")).clicked() {
                                    clash = Some(Choice::Replace);
                                }
                                if ui.button(tr("Skip")).clicked() {
                                    clash = Some(Choice::Skip);
                                }
                                if ui.button(tr("Cancel")).clicked() {
                                    close = true;
                                }
                            });
                        });
                    }
                    Dialog::StopTransfers => {
                        ui.label(
                            RichText::new(tr("Files are still being copied"))
                                .size(16.0)
                                .color(p.bright),
                        );
                        ui.add_space(4.0);
                        ui.label(tr(
                            "Quitting stops them. Items already finished stay; an unfinished one is removed.",
                        ));
                        confirm = enter;
                    }
                    Dialog::Delete { paths } => {
                        ui.label(
                            RichText::new(trn("Permanently delete %n items?", paths.len()))
                                .size(16.0)
                                .color(p.bright),
                        );
                        ui.add_space(4.0);
                        for path in paths.iter().take(5) {
                            ui.label(
                                RichText::new(
                                    path.file_name().unwrap_or_default().to_string_lossy(),
                                )
                                .color(p.fg),
                            );
                        }
                        if paths.len() > 5 {
                            ui.label(RichText::new("…").color(p.dim));
                        }
                        ui.add_space(4.0);
                        ui.label(RichText::new(tr("This can't be undone.")).color(p.red));
                        confirm = enter;
                    }
                    Dialog::Help => {
                        help(ui, &self.keys, &p);
                        close |= enter;
                    }
                    Dialog::Unsaved { quit } => {
                        let name = self.editor.as_ref().map(|e| e.name()).unwrap_or_default();
                        ui.label(
                            RichText::new(tr("Save changes to %1?").replace("%1", &name))
                                .size(16.0)
                                .color(p.bright),
                        );
                        ui.add_space(4.0);
                        ui.label(RichText::new(tr("Your changes will be lost if you don't save them.")).color(p.fg));
                        ui.add_space(10.0);
                        let then = if *quit { AfterSave::Quit } else { AfterSave::Close };
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let save = egui::Button::new(RichText::new(tr("Save")).color(crate::theme::on(p.accent))).fill(p.accent);
                            if ui.add(save).clicked() || enter {
                                unsaved = Some(Some(then));
                            }
                            if ui.button(tr("Cancel")).clicked() {
                                close = true;
                            }
                            if ui.button(RichText::new(tr("Don't Save")).color(p.red)).clicked() {
                                unsaved = Some(None);
                            }
                        });
                        unsaved_quit = *quit;
                    }
                    Dialog::ChangedOnDisk => {
                        let name = self.editor.as_ref().map(|e| e.name()).unwrap_or_default();
                        ui.label(
                            RichText::new(tr("%1 changed on disk").replace("%1", &name))
                                .size(16.0)
                                .color(p.bright),
                        );
                        ui.add_space(4.0);
                        ui.label(RichText::new(tr("Another program saved it after you opened it here. Overwrite its changes with yours?")).color(p.fg));
                    }
                    Dialog::OpenWith {
                        path,
                        result,
                        cursor,
                        always,
                    } => {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        ui.label(RichText::new(name.as_ref()).size(16.0).color(p.bright));
                        ui.add_space(4.0);
                        let apps: &[crate::openwith::App] = match result {
                            None => {
                                ui.horizontal(|ui| {
                                    ui.spinner();
                                    ui.label(RichText::new(tr("Reading the apps…")).color(p.dim));
                                });
                                &[]
                            }
                            Some(Err(e)) => {
                                ui.label(RichText::new(e.as_str()).color(p.red));
                                &[]
                            }
                            Some(Ok((_, apps))) => {
                                if apps.is_empty() {
                                    ui.label(
                                        RichText::new(tr("No apps are registered for this type."))
                                            .color(p.dim),
                                    );
                                } else {
                                    let (down, up) = ctx.input(|i| (
                                        i.key_pressed(Key::ArrowDown),
                                        i.key_pressed(Key::ArrowUp),
                                    ));
                                    if down {
                                        *cursor = (*cursor + 1).min(apps.len() - 1);
                                    } else if up && *cursor > 0 {
                                        *cursor -= 1;
                                    }
                                    // A few rows at a time, or the list would outgrow the window.
                                    let height = f32::min(apps.len() as f32, 8.0) * 28.0;
                                    egui::ScrollArea::vertical()
                                        .max_height(height)
                                        .show(ui, |ui| {
                                            for (i, app) in apps.iter().enumerate() {
                                                let label = if app.default {
                                                    RichText::new(format!(
                                                        "{}   {}",
                                                        app.name,
                                                        tr("default")
                                                    ))
                                                } else {
                                                    RichText::new(app.name.clone())
                                                };
                                                let selected = i == *cursor;
                                                if ui
                                                    .selectable_label(selected, label)
                                                    .clicked()
                                                {
                                                    *cursor = i;
                                                }
                                            }
                                        });
                                }
                                apps.as_slice()
                            }
                        };
                        ui.add_space(10.0);
                        let ready = !apps.is_empty();
                        ui.add_enabled(
                            ready,
                            egui::Checkbox::new(always, tr("Always use this app")),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let open = egui::Button::new(
                                RichText::new(tr("Open")).color(crate::theme::on(p.accent)),
                            )
                            .fill(p.accent);
                            if ui.add_enabled(ready, open).clicked() || (enter && ready) {
                                confirm = true;
                            }
                            if ui.button(tr("Cancel")).clicked() {
                                close = true;
                            }
                        });
                    }
                    Dialog::AskWrite {
                        image,
                        disks,
                        cursor,
                        typed,
                    } => {
                        let name = image.file_name().unwrap_or_default().to_string_lossy();
                        ui.label(RichText::new(name.as_ref()).size(16.0).color(p.bright));
                        ui.add_space(4.0);
                        // The disk name to type, from the highlighted row; empty while the
                        // scan is still running or nothing can be written to.
                        let mut want = String::new();
                        if disks.is_empty() {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(RichText::new(tr("Looking for devices…")).color(p.dim));
                            });
                        } else {
                            // A few rows at a time, or the list would outgrow the window.
                            let height = f32::min(disks.len() as f32, 6.0) * 28.0;
                            egui::ScrollArea::vertical()
                                .max_height(height)
                                .show(ui, |ui| {
                                    for (i, (device, why)) in disks.iter().enumerate() {
                                        // Refused disks show dim, with the reason under them;
                                        // only the writable ones can be picked.
                                        if let Some(why) = why {
                                            ui.label(
                                                RichText::new(device.summary())
                                                    .color(p.dim)
                                                    .size(14.0),
                                            );
                                            ui.label(
                                                RichText::new(why.as_str())
                                                    .color(p.red)
                                                    .size(12.0),
                                            );
                                        } else if ui
                                            .selectable_label(i == *cursor, device.summary())
                                            .clicked()
                                        {
                                            *cursor = i;
                                        }
                                    }
                                });
                            if let Some((device, None)) = disks.get(*cursor) {
                                want = device
                                    .block
                                    .as_deref()
                                    .map(|b| b.rsplit('/').next().unwrap_or(b).to_string())
                                    .unwrap_or_default();
                            }
                        }
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(tr("Everything on it will be erased. This can't be undone."))
                                .color(p.red),
                        );
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(tr("Type %1 to confirm").replace("%1", &want));
                            let edit = ui.add(
                                TextEdit::singleline(typed)
                                    .desired_width(120.0)
                                    .margin(Margin::symmetric(8, 5)),
                            );
                            edit.request_focus();
                        });
                        // Writing needs the disk's own name typed beside the click: a stray
                        // Enter must never put an image on a disk.
                        let ready = !want.is_empty() && typed.trim() == want;
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let write = egui::Button::new(
                                RichText::new(tr("Write")).color(crate::theme::on(p.red)),
                            )
                            .fill(p.red);
                            if ui.add_enabled(ready, write).clicked() || (enter && ready) {
                                confirm = true;
                            }
                            if ui.button(tr("Cancel")).clicked() {
                                close = true;
                            }
                        });
                    }
                }
                if !matches!(
                    dialog,
                    Dialog::Help
                        | Dialog::Unsaved { .. }
                        | Dialog::Extract { .. }
                        | Dialog::Properties(_)
                        | Dialog::OpenWith { .. }
                        | Dialog::AskWrite { .. }
                        | Dialog::BulkRename { .. }
                        | Dialog::Clash { .. }
                ) {
                    ui.add_space(10.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let label = match dialog {
                            Dialog::Rename { .. } => tr("Rename"),
                            Dialog::NewFolder { .. } | Dialog::NewFile { .. } => tr("Create"),
                            Dialog::ChangedOnDisk => tr("Overwrite"),
                            Dialog::Format { .. } => tr("Format"),
                            Dialog::Compress { .. } => tr("Compress"),
                            Dialog::Unlock { .. } => tr("Unlock"),
                            Dialog::StopTransfers => tr("Stop and Quit"),
                            _ => tr("Delete"),
                        };
                        let fill = if matches!(
                            dialog,
                            Dialog::Delete { .. }
                                | Dialog::ChangedOnDisk
                                | Dialog::Format { .. }
                                | Dialog::StopTransfers
                        ) {
                            p.red
                        } else {
                            p.accent
                        };
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(label).color(crate::theme::on(fill)),
                                )
                                .fill(fill),
                            )
                            .clicked()
                        {
                            confirm = true;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            close = true;
                        }
                    });
                }
            });
        if let Some(mode) = mode_change
            && let Some(Dialog::Properties(props)) = &mut self.dialog
            && let Some(Ok(info)) = &mut props.info
        {
            match crate::props::set_mode(&info.path, mode) {
                Ok(()) => {
                    info.mode = mode;
                    props.error = None;
                    let path = info.path.clone();
                    if path.parent() == Some(self.cwd.as_path()) {
                        self.reload(Some(path));
                    }
                }
                Err(message) => props.error = Some(message),
            }
        }
        if let Some(choose) = extract
            && let Some(Dialog::Extract { path, .. }) = self.dialog.take()
        {
            self.pending.push(if choose {
                Action::ExtractTo(vec![path])
            } else {
                Action::Extract {
                    paths: vec![path],
                    dest: None,
                }
            });
            return;
        }
        if close {
            if matches!(self.dialog, Some(Dialog::ChangedOnDisk)) {
                self.after_save = None;
            }
            self.dialog = None;
        } else if let Some(choice) = clash {
            self.answer_clash(choice);
        } else if let Some(answer) = unsaved {
            self.dialog = None;
            match answer {
                Some(then) => {
                    self.after_save = Some(then);
                    self.save_editor(false);
                }
                None if unsaved_quit => self.quit(),
                None => {
                    // Discard: forget the edits, then leave.
                    if let Some(editor) = &mut self.editor {
                        editor.read_only = true;
                    }
                    self.close_editor();
                }
            }
        } else if confirm {
            // The dialog was opened from the active pane; its result lands there, not in
            // whichever pane happens to be active when Enter is pressed.
            let (was_tab, was_pane) = self.borrow_pane(self.dialog_pane);
            self.confirm();
            self.active_tab = was_tab;
            self.active_pane = was_pane;
        }
    }

    /// Opens a dialog from the active pane, remembering it so confirming lands there.
    fn open_dialog(&mut self, dialog: Dialog) {
        self.dialog_pane = if self.active_pane && self.split.is_some() {
            PaneId::Split
        } else {
            PaneId::Tab(self.active_tab)
        };
        self.dialog = Some(dialog);
    }

    fn confirm(&mut self) {
        match self.dialog.take() {
            Some(Dialog::Rename { path, text, .. }) => {
                let dir = path.parent().map(PathBuf::from).unwrap_or_default();
                let result = files::check_name(&dir, &text, Some(&path)).and_then(|target| {
                    std::fs::rename(&path, &target)
                        .map(|_| target)
                        .map_err(|e| e.to_string())
                });
                match result {
                    Ok(target) => {
                        self.record(Op::Rename {
                            from: vec![path],
                            to: vec![target.clone()],
                        });
                        self.reload(Some(target));
                    }
                    Err(error) => {
                        self.dialog = Some(Dialog::Rename {
                            path,
                            text,
                            error: Some(error),
                        })
                    }
                }
            }
            Some(Dialog::BulkRename {
                targets,
                pattern,
                replacement,
                regex,
                plan,
            }) => {
                match plan {
                    Ok(pairs) => {
                        // Pairs that keep their name are skipped by bulk_apply and must not
                        // enter the Op: an undo of a no-op pair would find its spot taken.
                        let changed: Vec<(PathBuf, PathBuf)> =
                            pairs.into_iter().filter(|(a, b)| a != b).collect();
                        if !changed.is_empty() {
                            let (from, to): (Vec<_>, Vec<_>) = changed.iter().cloned().unzip();
                            let n = changed.len();
                            // One undo entry for the whole batch, recorded once it worked: a
                            // failed batch is rolled back by bulk_apply and leaves nothing to undo.
                            self.job_recording(
                                tr("Renaming…"),
                                Some(Op::Rename { from, to }),
                                move || {
                                    files::bulk_apply(changed).map(|_| trn("Renamed %n items", n))
                                },
                            );
                        }
                    }
                    Err(error) => {
                        // Enter on a preview that already shows why it can't go ahead: keep
                        // the dialog open with its message. (A file that appears after the
                        // preview is caught by bulk_apply, which never replaces anything.)
                        self.dialog = Some(Dialog::BulkRename {
                            targets,
                            pattern,
                            replacement,
                            regex,
                            plan: Err(error),
                        });
                    }
                }
            }
            Some(Dialog::NewFile { text, content, .. }) => {
                let result = files::check_name(&self.cwd, &text, None).and_then(|target| {
                    std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&target)
                        .map_err(|e| e.to_string())
                        .and_then(|mut file| {
                            if let Some(content) = &content {
                                std::io::Write::write_all(&mut file, content.as_bytes())
                                    .map_err(|e| e.to_string())
                            } else {
                                Ok(())
                            }
                        })
                        .map(|_| target)
                });
                match result {
                    Ok(target) => {
                        self.record(Op::CreateFile(target.clone()));
                        self.reload(Some(target.clone()));
                        self.open_editor(target, true);
                    }
                    Err(error) => {
                        self.dialog = Some(Dialog::NewFile {
                            text,
                            error: Some(error),
                            content,
                        })
                    }
                }
            }
            Some(Dialog::NewFolder { text, .. }) => {
                let result = files::check_name(&self.cwd, &text, None).and_then(|target| {
                    std::fs::create_dir(&target)
                        .map(|_| target)
                        .map_err(|e| e.to_string())
                });
                match result {
                    Ok(target) => {
                        self.record(Op::CreateFolder(target.clone()));
                        self.reload(Some(target));
                    }
                    Err(error) => {
                        self.dialog = Some(Dialog::NewFolder {
                            text,
                            error: Some(error),
                        })
                    }
                }
            }
            Some(Dialog::Delete { paths }) => {
                let n = paths.len();
                self.job(tr("Deleting…"), move || {
                    files::delete(&paths).map(|_| trn("Deleted %n items", n))
                });
            }
            Some(Dialog::ChangedOnDisk) => self.save_editor(true),
            Some(Dialog::Compress {
                paths, name, fs, ..
            }) => {
                let name = name.trim().to_string();
                if name.is_empty() || name.contains('/') || name == "." || name == ".." {
                    self.dialog = Some(Dialog::Compress {
                        paths,
                        name,
                        fs,
                        error: Some(tr("Give the archive a name, without /")),
                    });
                    return;
                }
                let Some((ext, _)) = crate::archive::formats().get(fs).cloned() else {
                    return;
                };
                self.compress_format = fs;
                let dir = self.cwd.clone();
                self.job(
                    tr("Compressing into %1…").replace("%1", &format!("{name}.{ext}")),
                    move || {
                        crate::archive::compress(&paths, &dir, &name, ext).map(|made| {
                            tr("Created %1").replace(
                                "%1",
                                &made.file_name().unwrap_or_default().to_string_lossy(),
                            )
                        })
                    },
                );
            }
            Some(Dialog::Format { device, fs, label }) => {
                let Some((fstype, _)) = devices::formats().get(fs).cloned() else {
                    return;
                };
                self.leave(&device);
                let (name, block) = (
                    device.name.clone(),
                    device.block.clone().unwrap_or_default(),
                );
                self.job(tr("Formatting %1…").replace("%1", &name), move || {
                    if device.mount.is_some() {
                        devices::unmount(&block)?;
                    }
                    devices::format(&block, fstype, &label)
                        .map(|_| tr("Formatted %1").replace("%1", &name))
                });
            }
            Some(Dialog::Unlock { device, pass }) => {
                let Some(block) = device.block.clone() else {
                    return;
                };
                let name = device.name.clone();
                self.job(tr("Unlocking %1…").replace("%1", &name), move || {
                    devices::unlock(&block, pass).map(|_| tr("Unlocked %1").replace("%1", &name))
                });
            }
            Some(Dialog::AskWrite {
                image,
                disks,
                cursor,
                typed,
            }) => {
                // The body only offers confirm on an unrefused disk whose name was typed,
                // but the checks stand here too: Enter reaches this without the button.
                let Some((device, None)) = disks.get(cursor) else {
                    return;
                };
                let (Some(block), Some(stable)) = (device.block.clone(), device.disk.clone())
                else {
                    return;
                };
                let want = block.rsplit('/').next().unwrap_or(&block);
                if want.is_empty() || typed.trim() != want {
                    return;
                }
                self.job(
                    tr("Writing %1 to %2…")
                        .replace(
                            "%1",
                            &image.file_name().unwrap_or_default().to_string_lossy(),
                        )
                        .replace("%2", &block),
                    move || crate::imager::write(&image, &stable),
                );
            }
            Some(Dialog::OpenWith {
                path,
                result: Some(Ok((mime, apps))),
                cursor,
                always,
            }) => {
                let Some(app) = apps.get(cursor) else {
                    return;
                };
                // Launch what was picked first; a failed default change must not keep it
                // from opening, so the default is a separate background job.
                let mut command = Command::new("gio");
                command.arg("launch").arg(&app.file).arg(&path);
                self.launch(
                    command,
                    path.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                );
                if always {
                    let (mime, id) = (mime.clone(), app.id.clone());
                    self.job(tr("Setting the default…"), move || {
                        crate::openwith::set_default(&mime, &id)
                            .map(|_| tr("Default updated for %1").replace("%1", &mime))
                    });
                }
            }
            Some(Dialog::StopTransfers) => {
                for t in &self.transfers {
                    t.progress.cancel();
                }
                self.quit_after_transfers = true;
            }
            // Its buttons answer it.
            Some(Dialog::Clash { .. }) => {}
            // Open With still loading, or with no apps: nothing to do.
            Some(Dialog::OpenWith { .. })
            | Some(Dialog::Help)
            | Some(Dialog::Unsaved { .. })
            | Some(Dialog::Extract { .. })
            | Some(Dialog::Properties(_))
            | None => {}
        }
    }

    /// Whether the once-a-second look should reload this pane because its names changed.
    /// Quiet hours apply: monitoring waits while a dialog is open, the editor has the folder,
    /// search results are on screen, or a job is still running — the check still lands, so the
    /// next comparison simply uses fresher data.
    fn monitor_hit(&mut self, id: PaneId, sig: Option<(u64, u64)>, now: f64) -> bool {
        let quiet = self.dialog.is_none()
            && self.editor.is_none()
            && self.search.is_none()
            && self.busy == 0;
        let Some(sig) = sig.filter(|_| self.monitor && quiet) else {
            return false;
        };
        let pane = match id {
            PaneId::Tab(i) => &mut self.tabs[i],
            PaneId::Split => self.split.as_mut().expect("the split pane exists"),
        };
        if pane.sig.is_some_and(|stored| stored != sig) && now - pane.monitor_at >= 2.0 {
            pane.monitor_at = now;
            true
        } else {
            false
        }
    }

    /// Theme, language and folder changes are polled once a second; all three are tiny reads.
    fn poll(&mut self, ctx: &egui::Context) {
        if self.dialog.is_none()
            && let Some(question) = self.questions.pop_front()
        {
            self.dialog = Some(Dialog::Clash {
                question,
                choices: Vec::new(),
                all: false,
            });
        }
        if !self.transfers.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(100));
        } else if std::mem::take(&mut self.quit_after_transfers) {
            self.quit();
        }
        while let Ok(done) = self.rx.try_recv() {
            if done.job {
                self.busy = self.busy.saturating_sub(1);
                // Refresh the pane the work was aimed at, not whichever is active now. A closed
                // tab (or a split that died meanwhile) falls back to the active pane.
                let target = self.pane_or_active(done.pane);
                let (was_tab, was_pane) = self.borrow_pane(target);
                self.refresh();
                // A move between the halves changes both.
                if self.split.is_some() {
                    let other = match target {
                        PaneId::Split => PaneId::Tab(was_tab),
                        PaneId::Tab(_) => PaneId::Split,
                    };
                    let cwd = match other {
                        PaneId::Tab(i) => self.tabs[i].cwd.clone(),
                        PaneId::Split => self.split.as_ref().expect("split is on").cwd.clone(),
                    };
                    self.load_into(other, cwd, None, false, false);
                }
                // The refresh only borrows the target pane: activity stays where it was.
                self.active_tab = was_tab;
                self.active_pane = was_pane;
                if let Some(op) = done.op
                    && done.result.is_ok()
                {
                    self.record(op);
                }
                if let Some(paths) = self.trash_pending.take()
                    && done.result.is_ok()
                {
                    self.record(Op::Trash(paths));
                }
            }
            self.status = Some(match done.result {
                Ok(message) => (message, false),
                Err(message) => (message, true),
            });
        }
        // Drops from other apps: collected first, because handling them needs &mut self while
        // the receiver is borrowed from it.
        let drop_events: Vec<_> = self
            .drop_rx
            .iter()
            .flat_map(|rx| rx.try_recv().ok())
            .collect();
        for event in drop_events {
            match event {
                crate::dnd::DropEvent::Enter => self.drag_hover = true,
                crate::dnd::DropEvent::Leave => self.drag_hover = false,
                crate::dnd::DropEvent::Dropped(dropped) => {
                    self.drag_hover = false;
                    self.accept_drop(dropped);
                }
            }
        }
        while let Ok(loaded) = self.load_rx.try_recv() {
            match loaded {
                Loaded::Dir(load) => self.loaded(load),
                Loaded::Anim { path, anim } => {
                    // Only the decode still awaited counts; a stale one is dropped.
                    if self.anim_loading.as_deref() == Some(path.as_path()) {
                        self.anim_loading = None;
                        if let Some((anim, colors)) = anim.filter(|(_, c)| !c.is_empty()) {
                            let handle = ctx.load_texture(
                                "ferry-anim",
                                colors[0].clone(),
                                egui::TextureOptions::LINEAR,
                            );
                            self.anim = Some(AnimPlay {
                                path,
                                anim,
                                colors,
                                handle,
                                start: Instant::now(),
                                shown: 0,
                                // It was asked for by a preview; the next draw confirms it.
                                seen: true,
                            });
                            ctx.request_repaint();
                        }
                    }
                }
                Loaded::Preview { key, job } => {
                    // Only panes still waiting for exactly this take it.
                    let job = job.map(Arc::new);
                    for pane in self.tabs.iter_mut().chain(self.split.as_mut()) {
                        if let Some(t) = pane.text_preview.as_mut().filter(|t| t.key == key) {
                            t.job = Some(job.clone());
                        }
                    }
                }
                Loaded::Column {
                    pane,
                    k,
                    path,
                    result,
                } => self.column_loaded(pane, k, path, result),
                Loaded::Info { path, result } => {
                    if let Some(Dialog::Properties(p)) = &mut self.dialog
                        && p.paths == [path]
                    {
                        p.info = Some(result);
                    }
                }
                Loaded::Usage { paths, counts } => {
                    if let Some(Dialog::Properties(p)) = &mut self.dialog
                        && p.paths == paths
                    {
                        p.usage = Some(counts);
                    }
                }
                Loaded::Sum {
                    path,
                    which,
                    result,
                } => {
                    if let Some(Dialog::Properties(p)) = &mut self.dialog
                        && p.paths == [path]
                    {
                        p.sums[which] = Some(Some(result));
                    }
                }
                Loaded::Picked { paths, result } => match result {
                    Ok(Some(dest)) => self.apply(Action::Extract {
                        paths,
                        dest: Some(dest),
                    }),
                    Ok(None) => {}
                    Err(message) => self.error(message),
                },
                Loaded::Extracted(result) => {
                    self.busy = self.busy.saturating_sub(1);
                    match result {
                        Ok(made) => {
                            self.status = Some((
                                match &made[..] {
                                    [one] => tr("Extracted to %1").replace(
                                        "%1",
                                        &one.file_name().unwrap_or_default().to_string_lossy(),
                                    ),
                                    _ => trn("Extracted %n archives", made.len()),
                                },
                                false,
                            ));
                            // Show what came out, selected: here, or in the folder it went to.
                            if let Some(first) = made.first().cloned()
                                && let Some(dir) = first.parent().map(PathBuf::from)
                            {
                                if dir == self.cwd {
                                    self.reload(Some(first));
                                } else {
                                    self.go(dir, Some(first), true);
                                }
                            }
                        }
                        Err(message) => self.error(message),
                    }
                }
                Loaded::Listing { path, result } => {
                    if let Some(Dialog::Extract {
                        path: shown,
                        listing,
                    }) = &mut self.dialog
                        && *shown == path
                    {
                        *listing = Some(result);
                    }
                }
                // Only while still waiting: a late answer must not clobber a newer result.
                Loaded::Apps { path, result } => {
                    if let Some(Dialog::OpenWith {
                        path: shown,
                        result: waiting,
                        ..
                    }) = &mut self.dialog
                        && *shown == path
                        && waiting.is_none()
                    {
                        *waiting = Some(result);
                    }
                }
                Loaded::WriteDisks { path, disks } => {
                    if let Some(Dialog::AskWrite {
                        image: shown,
                        disks: waiting,
                        ..
                    }) = &mut self.dialog
                        && *shown == path
                        && waiting.is_empty()
                    {
                        *waiting = disks;
                    }
                }
                Loaded::Devices(list) => {
                    self.scanning_devices = false;
                    self.devices = list;
                }
                Loaded::Clashes(question) => {
                    if let Some(t) = self.transfers.iter_mut().find(|t| t.id == question.id) {
                        t.asking = true;
                    }
                    self.questions.push_back(question);
                }
                Loaded::Transferred { id, report } => self.transferred(id, report),
                Loaded::Mounted(Ok(path)) => {
                    self.busy = self.busy.saturating_sub(1);
                    self.status = None;
                    self.go(path, None, true);
                }
                Loaded::Mounted(Err(message)) => {
                    self.busy = self.busy.saturating_sub(1);
                    self.error(message);
                }
                Loaded::Text {
                    path,
                    forced,
                    result,
                } => self.text_loaded(path, forced, result),
                Loaded::Saved { path, text, result } => self.text_saved(path, text, result),
                Loaded::Check {
                    path,
                    mtime,
                    free,
                    sig,
                } => {
                    for pane in self.tabs.iter_mut().chain(self.split.as_mut()) {
                        if pane.checking.as_ref() == Some(&path) {
                            pane.checking = None;
                        }
                    }
                    // Route by path, like a finished load: the check belongs to the pane
                    // showing that folder, and only if it is not loading one right now.
                    let mut id = None;
                    for (i, t) in self.tabs.iter().enumerate() {
                        if t.cwd == path && t.loading.is_none() {
                            id = Some(PaneId::Tab(i));
                            break;
                        }
                    }
                    if id.is_none()
                        && let Some(s) = self.split.as_ref()
                        && s.cwd == path
                        && s.loading.is_none()
                    {
                        id = Some(PaneId::Split);
                    }
                    if let Some(id) = id {
                        let changed = match id {
                            PaneId::Tab(i) => {
                                let pane = &mut self.tabs[i];
                                pane.free = free;
                                mtime != pane.dir_mtime
                            }
                            PaneId::Split => {
                                let pane = self.split.as_mut().expect("the split pane exists");
                                pane.free = free;
                                mtime != pane.dir_mtime
                            }
                        };
                        // "monitor": false turns off every automatic reload, the mtime one too.
                        let changed = changed && self.monitor;
                        // The mtime missed it but the names did not: reload anyway, keeping
                        // the selection like any other refresh.
                        let monitor = !changed && self.monitor_hit(id, sig, ctx.input(|i| i.time));
                        if changed || monitor {
                            // `reload` takes `&mut App` and reaches the active pane through Deref,
                            // so it is called on `self` with the routing index stashed in the
                            // active slots for its duration.
                            let (was_tab, was_pane) = self.borrow_pane(id);
                            self.reload(None);
                            self.active_tab = was_tab;
                            self.active_pane = was_pane;
                        }
                    }
                }
            }
        }
        let now = ctx.input(|i| i.time);
        // Advance the playing animation and schedule its next frame; a one-shot animation
        // stops asking once its last frame is up.
        if self.anim.as_ref().is_some_and(|play| !play.seen) {
            self.anim = None;
        }
        if let Some(play) = self.anim.as_mut() {
            play.seen = false;
            let idx = crate::anim::frame_index(&play.anim, play.start.elapsed());
            if idx != play.shown {
                play.handle
                    .set(play.colors[idx].clone(), egui::TextureOptions::LINEAR);
                play.shown = idx;
            }
            let last = play.anim.delays.len() - 1;
            if play.anim.loop_ || idx < last {
                // The moment the next frame comes due: this frame's delays add up to it.
                let due: Duration = play.anim.delays[..=idx].iter().sum();
                if let Some(left) = (play.start + due).checked_duration_since(Instant::now()) {
                    ctx.request_repaint_after(left);
                }
            }
        }
        let opacity = self.opacity();
        self.theme.set_opacity(ctx, opacity);
        let scale = self.scale();
        if (ctx.zoom_factor() - scale).abs() > 0.001 {
            ctx.set_zoom_factor(scale);
        }
        self.poll_search(ctx, now);
        if now - self.last_poll >= 1.0 {
            self.last_poll = now;
            self.theme.poll(ctx);
            let language = i18n::read_language(&language_file());
            if language != self.language {
                i18n::set(&language);
                self.places = files::places();
                self.language = language;
            }
            // Off the UI thread too: the shown folder may sit on a mount that stops answering.
            // Every pane is watched, not just the active one; each skips while it checks or loads.
            let monitor = self.monitor;
            let watch = |pane: &mut Pane| {
                // A GVfs pane is not watched: the mtime and getdents fingerprint mean
                // nothing for a URI, and `gio` would be asked every second.
                if pane.uri.is_none() && pane.checking.is_none() && pane.loading.is_none() {
                    pane.checking = Some(pane.cwd.clone());
                    let (tx, ctx, path) = (self.load_tx.clone(), ctx.clone(), pane.cwd.clone());
                    std::thread::spawn(move || {
                        let (mtime, free) = (mtime(&path), files::free_space(&path));
                        // The names fold runs here too, not just the mtime: some mounts do not
                        // bump a folder's mtime, and a rename can leave the count untouched.
                        // One getdents pass, no stat per entry — this runs every second.
                        // With monitoring off only the free space is wanted; skip the listing.
                        // A network mount is left to the mtime: listing it every second
                        // would cost a round trip each time.
                        let read = (monitor && !files::is_network(&path))
                            .then(|| std::fs::read_dir(&path).ok())
                            .flatten();
                        let sig = read.map(|read| {
                            fold(
                                read.filter_map(Result::ok)
                                    .map(|e| e.file_name().to_string_lossy().into_owned()),
                            )
                        });
                        let _ = tx.send(Loaded::Check {
                            path,
                            mtime,
                            free,
                            sig,
                        });
                        ctx.request_repaint();
                    });
                }
            };
            for pane in self.tabs.iter_mut() {
                watch(pane);
            }
            if let Some(pane) = self.split.as_mut() {
                watch(pane);
            }
            // lsblk is quick, but it's a program: off the UI thread like everything else.
            if !self.scanning_devices {
                self.scanning_devices = true;
                let (tx, ctx) = (self.load_tx.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let _ = tx.send(Loaded::Devices(devices::scan()));
                    ctx.request_repaint();
                });
            }
            // Other apps edit the same bookmarks file, so it is re-read like the folder.
            self.bookmarks = files::bookmarks(&self.bookmarks_file);
            self.save_settings();
        }
        self.thumbs.collect(ctx);
        ctx.request_repaint_after(Duration::from_secs(1));
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll(ctx);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // The window, and the Wayland connection the drag code shares, still exist here.
        if let Some(dnd) = &mut self.dnd {
            dnd.shutdown();
        }
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        // The compositor owns the pointer during a desktop drag and keeps the release, so tell
        // egui the button came up, or it would think a drag is still going when we're back.
        if std::mem::take(&mut self.release_pointer) {
            raw_input.events.push(Event::PointerButton {
                pos: egui::Pos2::ZERO,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            });
            raw_input.events.push(Event::PointerGone);
        }
    }
}

impl Transfer {
    fn shown(&self) -> bool {
        !self.asking && self.started.elapsed() > Duration::from_millis(500)
    }

    fn card(&mut self, ui: &mut Ui, p: &Palette) {
        let progress = self.progress.clone();
        let (paused, cancelled, stage) =
            (progress.paused(), progress.cancelled(), progress.stage());
        let bytes = progress.bytes.load(std::sync::atomic::Ordering::Relaxed);
        let total = progress
            .total_bytes
            .load(std::sync::atomic::Ordering::Relaxed);
        // Measured twice a second and smoothed, or the numbers would be a blur.
        let (at, before, speed) = self.sample;
        let gap = at.elapsed().as_secs_f64();
        if paused || stage != Stage::Copying {
            self.sample = (Instant::now(), bytes, speed);
        } else if gap > 0.5 {
            let now = bytes.saturating_sub(before) as f64 / gap;
            let speed = if speed == 0.0 {
                now
            } else {
                speed * 0.7 + now * 0.3
            };
            self.sample = (Instant::now(), bytes, speed);
        }
        let speed = self.sample.2;
        let counted = stage != Stage::Counting;
        let fraction = if counted { progress.fraction() } else { 0.0 };

        ui.spacing_mut().item_spacing.y = 5.0;
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if icon_button(ui, '\u{f00d}', !cancelled, &tr("Cancel")).clicked() {
                    progress.cancel();
                }
                let (icon, tip) = if paused {
                    ('\u{f04b}', tr("Resume"))
                } else {
                    ('\u{f04c}', tr("Pause"))
                };
                let can = !cancelled && stage != Stage::Finishing;
                if icon_button(ui, icon, can, &tip).clicked() {
                    progress.toggle_pause();
                }
                if counted {
                    let percent = format!("{:.0}%", (fraction * 100.0).floor());
                    ui.label(RichText::new(percent).color(p.bright));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(&self.title).color(p.bright)).truncate());
                });
            });
        });

        let (bar, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
        resp.widget_info(|| {
            let mut info = egui::WidgetInfo::new(egui::Role::ProgressIndicator);
            info.label = Some(self.title.clone());
            info.value = Some(f64::from(fraction));
            info
        });
        let shown = ui
            .ctx()
            .animate_value_with_time(resp.id, fraction, 0.2)
            .clamp(0.0, 1.0);
        let round = CornerRadius::same(3);
        ui.painter()
            .rect_filled(bar, round, p.muted.gamma_multiply(0.45));
        let mut done = bar;
        done.set_width(bar.width() * shown);
        let color = if paused || cancelled { p.dim } else { p.accent };
        ui.painter().rect_filled(done, round, color);

        let amount = tr("%1 of %2")
            .replace("%2", &files::human_size(total))
            .replace("%1", &files::human_size(bytes.min(total)));
        let (left, right) = if cancelled {
            (tr("Cancelling…"), String::new())
        } else if paused {
            (tr("Paused"), if counted { amount } else { String::new() })
        } else {
            match stage {
                Stage::Counting => (tr("Counting files…"), String::new()),
                Stage::Waiting => (tr("Waiting for the drive to be free…"), amount),
                Stage::Finishing => (tr("Finishing writing to the drive…"), amount),
                Stage::Copying => {
                    let mut facts = amount;
                    if speed >= 1.0 {
                        let rate = tr("%1/s").replace("%1", &files::human_size(speed as u64));
                        let rest = total.saturating_sub(bytes) as f64 / speed;
                        let rest = tr("%1 left").replace("%1", &duration(rest as u64));
                        facts = format!("{facts} · {rate} · {rest}");
                    }
                    (progress.current(), facts)
                }
            }
        };
        let small = |text: String| RichText::new(text).size(12.0).color(p.dim);
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(small(right));
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(small(left)).truncate());
                });
            });
        });
    }
}

/// A rough time to go; the units read the same in every language Ferry has.
fn duration(secs: u64) -> String {
    match secs {
        // In steps of five, so it counts down instead of flickering.
        0..60 => format!("{} s", (secs / 5 + 1) * 5),
        60..3600 => format!("{} min", secs.div_ceil(60)),
        _ => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
    }
}

impl App {
    fn draw(&mut self, ui: &mut Ui) {
        let p = self.p();
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.viewport().close_requested())
            && !self.allow_close
            && self.editor.as_ref().is_some_and(|e| e.dirty())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.dialog = Some(Dialog::Unsaved { quit: true });
        } else if ctx.input(|i| i.viewport().close_requested())
            && !self.allow_close
            && !self.transfers.is_empty()
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.dialog = Some(Dialog::StopTransfers);
        }
        if self.dialog.is_none() {
            self.keys(ui);
        }

        Panel::top("toolbar")
            .frame(
                egui::Frame::new()
                    .fill(self.glass(p.bg))
                    .inner_margin(Margin::symmetric(10, 8)),
            )
            .show_separator_line(false)
            .show(ui, |ui| self.toolbar(ui));
        if self.tabs.len() > 1 {
            Panel::top("tabs")
                .frame(
                    egui::Frame::new()
                        .fill(self.glass(p.bg))
                        .inner_margin(Margin::symmetric(8, 4)),
                )
                .show_separator_line(false)
                .show(ui, |ui| self.tab_strip(ui));
        }
        Panel::bottom("status")
            .frame(
                egui::Frame::new()
                    .fill(self.glass(p.sidebar))
                    .inner_margin(Margin::symmetric(12, 5)),
            )
            .show_separator_line(false)
            .show(ui, |ui| self.status_bar(ui));
        // A quick copy is over before a panel would be worth looking at.
        if self.transfers.iter().any(Transfer::shown) {
            Panel::bottom("transfers")
                .frame(
                    egui::Frame::new()
                        .fill(self.glass(p.sidebar))
                        .inner_margin(Margin::symmetric(10, 6)),
                )
                .show_separator_line(false)
                .show(ui, |ui| self.transfer_panel(ui));
        }
        Panel::left("places")
            .frame(
                egui::Frame::new()
                    .fill(self.glass(p.sidebar))
                    .inner_margin(Margin::symmetric(10, 6)),
            )
            .resizable(true)
            .default_size(210.0)
            .size_range(150.0..=360.0)
            .show_separator_line(false)
            .show(ui, |ui| self.sidebar(ui));
        egui::CentralPanel::no_frame()
            .frame(
                egui::Frame::new()
                    .fill(self.glass(p.bg))
                    .inner_margin(Margin {
                        left: 6,
                        right: 6,
                        top: 2,
                        bottom: 0,
                    }),
            )
            .show(ui, |ui| {
                if self.editor.is_some() {
                    self.editor_view(ui);
                } else if self.search.is_some() {
                    self.search_view(ui);
                } else if self.split.is_some() {
                    self.split_view(ui);
                } else {
                    self.folder(ui);
                }
            });

        self.drag_out(&ctx);
        self.drag_preview(&ctx, &p);
        self.finish_drop(&ctx);
        self.dialogs(&ctx);
        for action in std::mem::take(&mut self.pending) {
            self.apply(action);
        }
    }
}

impl App {
    /// Starts a search below the shown folder, taking over what the filter had typed.
    fn open_search(&mut self) {
        // The split's pane keeps its own filter: the search only takes the active pane's.
        if let Some(pane) = self.split.as_mut() {
            pane.filter.clear();
            let was = std::mem::replace(&mut self.active_pane, true);
            self.rebuild_view();
            self.active_pane = was;
        }
        // The search view takes over the active pane's filter.
        let text = std::mem::take(&mut self.filter);
        self.rebuild_view();
        let typed = (!text.trim().is_empty()).then_some(0.0);
        self.search = Some(SearchView {
            root: self.cwd.clone(),
            text,
            mode: search::Mode::Names,
            everything: self.show_hidden,
            hits: Vec::new(),
            sorted: true,
            done: true,
            typed,
            cursor: 0,
            scroll: false,
            focus: true,
            viewport: (0.0, 0.0),
        });
    }

    fn close_search(&mut self) {
        if self.search.take().is_some() {
            // Any search still walking stops at its next file.
            self.search_id += 1;
            self.search_progress
                .current
                .store(self.search_id, std::sync::atomic::Ordering::SeqCst);
        }
        if let Some(pane) = self.split.as_mut() {
            // The split's pane keeps its own filter: closing the search must not touch it.
            pane.filter.clear();
            // `rebuild_view` reaches the active pane through Deref, so force it for a moment.
            let was = std::mem::replace(&mut self.active_pane, true);
            self.rebuild_view();
            self.active_pane = was;
        }
    }

    fn run_search(&mut self) {
        let Some(s) = self.search.as_mut() else {
            return;
        };
        self.search_id += 1;
        s.hits.clear();
        s.cursor = 0;
        s.sorted = true;
        let query = search::Query {
            text: s.text.clone(),
            mode: s.mode,
            root: s.root.clone(),
            everything: s.everything,
        };
        if query.text.trim().is_empty() {
            s.done = true;
            self.search_progress
                .current
                .store(self.search_id, std::sync::atomic::Ordering::SeqCst);
            return;
        }
        s.done = false;
        let ctx = self.ctx.clone();
        search::start(
            query,
            self.search_id,
            self.search_progress.clone(),
            self.search_tx.clone(),
            move || ctx.request_repaint(),
        );
    }

    fn poll_search(&mut self, ctx: &egui::Context, now: f64) {
        while let Ok(update) = self.search_rx.try_recv() {
            let current = self.search_id;
            let Some(s) = self.search.as_mut() else {
                continue;
            };
            match update {
                search::Update::Hit(id, hit)
                    if id == current && s.hits.len() < search::MAX_HITS =>
                {
                    s.hits.push(hit);
                    s.sorted = false;
                }
                search::Update::Done(id) if id == current => s.done = true,
                _ => {}
            }
        }
        let due = self
            .search
            .as_ref()
            .and_then(|s| s.typed)
            .map(|t| now - t >= 0.15);
        match due {
            Some(true) => {
                if let Some(s) = self.search.as_mut() {
                    s.typed = None;
                }
                self.run_search();
            }
            Some(false) => ctx.request_repaint_after(Duration::from_millis(150)),
            None => {}
        }
    }

    /// The results as rows: each hit, followed by its matching lines in a contents search.
    fn search_rows(s: &SearchView) -> Vec<Row> {
        let mut rows = Vec::with_capacity(s.hits.len());
        for (i, hit) in s.hits.iter().enumerate() {
            rows.push(Row::Hit(i));
            rows.extend((0..hit.lines.len()).map(|l| Row::Line(i, l)));
        }
        rows
    }

    fn search_action(s: &SearchView, row: Row) -> Action {
        match row {
            Row::Hit(i) => Action::OpenFound {
                path: s.hits[i].path.clone(),
                is_dir: s.hits[i].is_dir,
                line: None,
            },
            Row::Line(i, l) => Action::OpenFound {
                path: s.hits[i].path.clone(),
                is_dir: false,
                line: Some(s.hits[i].lines[l].number),
            },
        }
    }

    fn search_key(&mut self, key: Key, m: Modifiers, ctx: &egui::Context) {
        // The pane's zoom, read before `search` borrows the App for its whole body.
        let zoom_list = self.zoom_list;
        let Some(s) = self.search.as_mut() else {
            return;
        };
        let rows = Self::search_rows(s);
        let last = rows.len().saturating_sub(1);
        let page = ((s.viewport.1 / (26.0 * zoom_list)) as usize).max(1);
        let mut moved = true;
        match key {
            Key::Escape => self.pending.push(Action::CloseSearch),
            Key::ArrowDown => s.cursor = (s.cursor + 1).min(last),
            Key::ArrowUp => s.cursor = s.cursor.saturating_sub(1),
            Key::PageDown => s.cursor = (s.cursor + page).min(last),
            Key::PageUp => s.cursor = s.cursor.saturating_sub(page),
            Key::Enter if !rows.is_empty() => {
                let row = rows[s.cursor.min(last)];
                self.pending.push(match row {
                    // Alt+Enter shows a result in its folder instead of opening it.
                    Row::Hit(i) if m.alt => Action::Reveal(s.hits[i].path.clone()),
                    _ => Self::search_action(s, row),
                });
                moved = false;
            }
            Key::F if m.command => s.focus = true,
            Key::Tab => {
                s.mode = match s.mode {
                    search::Mode::Names => search::Mode::Contents,
                    search::Mode::Contents => search::Mode::Names,
                };
                s.typed = Some(0.0);
                s.focus = true;
                moved = false;
            }
            Key::Q if m.command => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Key::L if m.command => {
                self.pending.push(Action::CloseSearch);
                self.path_edit = Some(self.path_start().to_string_lossy().into_owned());
                moved = false;
            }
            _ => moved = false,
        }
        if moved && let Some(s) = self.search.as_mut() {
            s.scroll = true;
        }
    }

    fn search_view(&mut self, ui: &mut Ui) {
        let p = self.p();
        let z = self.zoom_list;
        let now = ui.input(|i| i.time);
        let scanned = self
            .search_progress
            .scanned
            .load(std::sync::atomic::Ordering::Relaxed);
        let Some(s) = self.search.as_mut() else {
            return;
        };
        let mut rerun = false;
        let mut action = None;

        // The query, what to search, and how it's going.
        ui.horizontal(|ui| {
            if ui
                .add(egui::Button::new(RichText::new("\u{f053}").size(14.0)).frame(false))
                .on_hover_text(tr("Back to the folder (Esc)"))
                .clicked()
            {
                action = Some(Action::CloseSearch);
            }
            let edit = ui.add(
                TextEdit::singleline(&mut s.text)
                    .hint_text(format!(
                        "\u{f002}  {}",
                        tr("Search in %1").replace("%1", &folder_name(&s.root))
                    ))
                    .desired_width(300.0)
                    .margin(Margin::symmetric(8, 5)),
            );
            // The query keeps the keyboard, the way a picker does; arrows move through results.
            if std::mem::take(&mut s.focus) || edit.lost_focus() {
                edit.request_focus();
            }
            if edit.changed() {
                s.typed = Some(now);
            }
            ui.add_space(6.0);
            for (mode, label, tip) in [
                (
                    search::Mode::Names,
                    tr("Names"),
                    tr("Match file and folder names, fuzzily (Tab)"),
                ),
                (
                    search::Mode::Contents,
                    tr("Contents"),
                    tr("Look for the text inside files (Tab)"),
                ),
            ] {
                if ui
                    .selectable_label(s.mode == mode, label)
                    .on_hover_text(tip)
                    .clicked()
                    && s.mode != mode
                {
                    s.mode = mode;
                    rerun = true;
                }
            }
            let eye = if s.everything { '\u{f06e}' } else { '\u{f070}' };
            if icon_toggle(
                ui,
                eye,
                s.everything,
                &tr("Include hidden files and what .gitignore skips"),
            )
            .clicked()
            {
                s.everything = !s.everything;
                rerun = true;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let n = s.hits.len();
                let status = if !s.done {
                    tr("Searching… %1 items looked at").replace("%1", &scanned.to_string())
                } else if s.text.trim().is_empty() {
                    String::new()
                } else if n >= search::MAX_HITS {
                    tr("Showing the first %1 results").replace("%1", &n.to_string())
                } else {
                    trn("%n results", n)
                };
                ui.label(RichText::new(status).color(p.dim));
                if !s.done {
                    ui.spinner();
                }
            });
        });
        ui.add_space(4.0);
        if rerun {
            s.typed = Some(0.0);
        }

        if !s.sorted {
            match s.mode {
                // Best match first; between equals, the shorter (closer) path.
                search::Mode::Names => s.hits.sort_by(|a, b| {
                    b.score
                        .cmp(&a.score)
                        .then(a.path.as_os_str().len().cmp(&b.path.as_os_str().len()))
                        .then(a.path.cmp(&b.path))
                }),
                search::Mode::Contents => s.hits.sort_by(|a, b| a.path.cmp(&b.path)),
            }
            s.sorted = true;
        }
        let rows = Self::search_rows(s);
        if rows.is_empty() {
            let message = if s.text.trim().is_empty() {
                tr("Type to search in %1 and its subfolders").replace("%1", &folder_name(&s.root))
            } else if !s.done || s.typed.is_some() {
                tr("Searching…")
            } else {
                tr("Nothing found")
            };
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new(message).color(p.dim).size(15.0))
            });
            self.pending.extend(action);
            return;
        }
        s.cursor = s.cursor.min(rows.len() - 1);

        let row_h = (26.0 * z).round();
        let mut area = ScrollArea::vertical().auto_shrink(false);
        if std::mem::take(&mut s.scroll) {
            let (offset, height) = s.viewport;
            let top = s.cursor as f32 * row_h;
            if top < offset {
                area = area.vertical_scroll_offset(top);
            } else if top + row_h > offset + height {
                area = area.vertical_scroll_offset(top + row_h - height);
            }
        }
        let root = s.root.clone();
        let output = area.show_rows(ui, row_h, rows.len(), |ui, range| {
            for r in range {
                let row = rows[r];
                let width = ui.available_width();
                let (rect, resp) = ui.allocate_exact_size(vec2(width, row_h), Sense::click());
                if r == s.cursor {
                    ui.painter().rect_filled(rect, 4.0, p.selection);
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, 4.0, p.surface);
                }
                let font = FontId::proportional((14.0 * z).round());
                let mono = FontId::monospace((13.0 * z).round());
                let job = match row {
                    Row::Hit(i) => {
                        let hit = &s.hits[i];
                        let relative = hit
                            .path
                            .strip_prefix(&root)
                            .unwrap_or(&hit.path)
                            .to_string_lossy()
                            .into_owned();
                        let entry = Entry {
                            name: hit
                                .path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                            path: hit.path.clone(),
                            is_dir: hit.is_dir,
                            is_link: false,
                            size: 0,
                            modified: None,
                            mode: 0,
                        };
                        let icon = egui::text::LayoutJob::simple_singleline(
                            files::glyph(&entry).to_string(),
                            FontId::proportional((16.0 * z).round()),
                            kind_color(&entry, &p),
                        );
                        let galley = ui.painter().layout_job(icon);
                        ui.painter().galley(
                            rect.left_center() + vec2(8.0 * z, -galley.size().y / 2.0),
                            galley,
                            p.fg,
                        );
                        path_job(&relative, &hit.indices, &font, &p)
                    }
                    Row::Line(i, l) => line_job(&s.hits[i].lines[l], &mono, &p),
                };
                let indent = if matches!(row, Row::Line(..)) {
                    40.0
                } else {
                    34.0
                } * z;
                let mut job = job;
                job.wrap = egui::text::TextWrapping::truncate_at_width(width - indent - 8.0);
                let galley = ui.painter().layout_job(job);
                ui.painter().galley(
                    rect.left_center() + vec2(indent, -galley.size().y / 2.0),
                    galley,
                    p.fg,
                );

                if resp.clicked() {
                    s.cursor = r;
                }
                if resp.double_clicked() {
                    action = Some(Self::search_action(s, row));
                }
                let path = match row {
                    Row::Hit(i) | Row::Line(i, _) => s.hits[i].path.clone(),
                };
                resp.on_hover_text(path.display().to_string())
                    .context_menu(|ui| {
                        if ui.button(tr("Open")).clicked() {
                            action = Some(Self::search_action(s, row));
                        }
                        if ui
                            .add(egui::Button::new(tr("Show in Folder")).shortcut_text("Alt+Enter"))
                            .clicked()
                        {
                            action = Some(Action::Reveal(path.clone()));
                        }
                        if ui.button(tr("Copy Path")).clicked() {
                            ui.ctx().copy_text(path.display().to_string());
                        }
                    });
            }
        });
        s.viewport = (output.state.clamped_offset().y, output.inner_rect.height());
        self.pending.extend(action);
    }
}

fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// A result's path, folders dimmed, with the characters the search matched in the accent.
fn path_job(relative: &str, indices: &[u32], font: &FontId, p: &Palette) -> egui::text::LayoutJob {
    let name_start = relative.rfind('/').map_or(0, |i| i + 1);
    let mut job = egui::text::LayoutJob::default();
    for (n, (b, c)) in relative.char_indices().enumerate() {
        let color = if indices.contains(&(n as u32)) {
            p.accent
        } else if b < name_start {
            p.dim
        } else {
            p.fg
        };
        let format = egui::TextFormat {
            font_id: font.clone(),
            color,
            ..Default::default()
        };
        job.append(c.encode_utf8(&mut [0; 4]), 0.0, format);
    }
    job
}

/// A matching line: its number, then the text with the matches marked.
fn line_job(line: &search::Line, font: &FontId, p: &Palette) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let plain = |color| egui::TextFormat {
        font_id: font.clone(),
        color,
        ..Default::default()
    };
    job.append(&format!("{:>5}  ", line.number), 0.0, plain(p.dim));
    // Leading indentation only pushes the match out of sight.
    let trimmed = line.text.len() - line.text.trim_start().len();
    let mut at = trimmed;
    for &(start, end) in &line.matches {
        if start < at || end > line.text.len() {
            continue;
        }
        job.append(&line.text[at..start], 0.0, plain(p.fg));
        let mut format = plain(crate::theme::on(p.accent));
        format.background = p.accent;
        job.append(&line.text[start..end], 0.0, format);
        at = end;
    }
    job.append(&line.text[at..], 0.0, plain(p.fg));
    job
}

/// FERRY_DEBUG=1 prints what the app is doing to stderr, for chasing bugs on real hardware.
pub(crate) fn debug(message: &str) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("FERRY_DEBUG").is_some()) {
        eprintln!("ferry: {message}");
    }
}

fn language_file() -> PathBuf {
    files::home().join(".config/omarchy/language")
}

fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// A cheap fingerprint of a folder's contents: the entry count and a sum of per-name FNV-1a
/// hashes. Names only, because the once-a-second look lists the folder without stat-ing each
/// entry, and the two sides must agree on what a fingerprint is. Summing makes it independent
/// of order, so the sorted listing and a raw `read_dir` give the same answer.
fn fold(names: impl Iterator<Item = impl AsRef<str>>) -> (u64, u64) {
    let (mut sum, mut count) = (0u64, 0u64);
    for name in names {
        count += 1;
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for b in name.as_ref().as_bytes() {
            h = (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3);
        }
        sum = sum.wrapping_add(h);
    }
    (sum, count)
}

fn shellexpand_home(text: &str) -> String {
    match text.strip_prefix('~') {
        Some(rest) => format!("{}{rest}", files::home().display()),
        None => text.to_owned(),
    }
}

/// The path bar's segments: home and below reads "Home › Work", anything else starts at the root.
fn crumbs(path: &Path) -> Vec<(String, PathBuf)> {
    let home = files::home();
    let (mut acc, mut out, rest) = match path.strip_prefix(&home) {
        Ok(rest) => (
            home.clone(),
            vec![(format!("\u{f015}  {}", tr("Home")), home.clone())],
            rest.to_path_buf(),
        ),
        Err(_) => (
            PathBuf::from("/"),
            vec![("\u{f0a0} ".to_owned(), PathBuf::from("/"))],
            path.strip_prefix("/").unwrap_or(path).to_path_buf(),
        ),
    };
    for part in rest.components() {
        acc.push(part);
        out.push((part.as_os_str().to_string_lossy().into_owned(), acc.clone()));
    }
    out
}

fn paint_preview(painter: &egui::Painter, texture: egui::TextureId, at: Rect, opacity: f32) {
    let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    painter.image(texture, at, uv, Color32::WHITE.gamma_multiply(opacity));
}

/// Where settings live: ~/.config/ferry/settings.json.
pub fn settings_file() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| files::home().join(".config"))
        .join("ferry/settings.json")
}

fn clamp_column(width: f32) -> f32 {
    width.clamp(100.0, 1200.0)
}

fn kind_color(e: &Entry, p: &Palette) -> Color32 {
    match files::kind(e) {
        Kind::Folder => p.accent,
        Kind::Image => p.magenta,
        Kind::Audio => p.cyan,
        Kind::Video => p.red,
        Kind::Archive => p.yellow,
        Kind::Code => p.green,
        Kind::Document => p.fg,
        Kind::Other => p.dim,
    }
}

/// Text cut to `rows` lines with an ellipsis, so long names never push the layout around.
fn text_galley(
    ui: &Ui,
    text: &str,
    size: f32,
    color: Color32,
    width: f32,
    rows: usize,
    center: bool,
) -> Arc<Galley> {
    let mut job = LayoutJob::simple(
        text.to_owned(),
        FontId::proportional(size),
        color,
        width.max(10.0),
    );
    job.wrap.max_rows = rows;
    // One line cuts anywhere so it can end in an ellipsis; two lines wrap at words, like Dolphin.
    job.wrap.break_anywhere = rows == 1;
    job.wrap.overflow_character = Some('…');
    if center {
        job.halign = Align::Center;
    }
    ui.painter().layout_job(job)
}

fn section(ui: &mut Ui, title: &str, p: &Palette) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add_space(6.0);
        ui.label(RichText::new(title.to_uppercase()).size(11.0).color(p.dim));
    });
    ui.add_space(2.0);
}

/// Sidebar rows: hover lightens; the current place is a soft accent pill, as in libadwaita's
/// navigation sidebars, rather than a hard bar.
fn paint_place(ui: &Ui, rect: Rect, current: bool, hovered: bool, radius: u8, p: &Palette) {
    let r = CornerRadius::same(radius.min(6));
    if current {
        ui.painter()
            .rect_filled(rect, r, p.accent.gamma_multiply(0.18));
    } else if hovered {
        ui.painter()
            .rect_filled(rect, r, p.surface.gamma_multiply(0.8));
    }
}

fn icon_button(ui: &mut Ui, icon: char, enabled: bool, tip: &str) -> egui::Response {
    let resp = ui.add_enabled(enabled, icon_base().frame(false));
    paint_icon(ui, &resp, icon, false, tip);
    resp.on_hover_text(tip)
}

fn icon_toggle(ui: &mut Ui, icon: char, on: bool, tip: &str) -> egui::Response {
    let resp = ui.add(icon_base().selected(on).frame_when_inactive(on));
    paint_icon(ui, &resp, icon, on, tip);
    resp.on_hover_text(tip)
}

/// A toolbar button without its icon, which `paint_icon` adds.
fn icon_base() -> egui::Button<'static> {
    egui::Button::new("").min_size(vec2(30.0, 28.0))
}

/// Centers an icon on its button by the shape it draws. Icons in a monospace Nerd Font are
/// wider than the cell they claim, so centering them as text leaves them off to the right.
fn paint_icon(ui: &Ui, resp: &egui::Response, icon: char, on: bool, name: &str) {
    // The button has no text of its own, so screen readers get its name here.
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, resp.enabled(), on, name));
    let mut color = ui.style().interact_selectable(resp, on).text_color();
    if !resp.enabled() {
        color = color.gamma_multiply(ui.visuals().disabled_alpha());
    }
    let galley = ui
        .painter()
        .layout_no_wrap(icon.to_string(), FontId::proportional(15.0), color);
    let at = resp.rect.center() - galley.mesh_bounds.center().to_vec2();
    ui.painter().galley(at, galley, color);
}

fn help(ui: &mut Ui, keys: &keys::KeyMap, p: &Palette) {
    ui.label(
        RichText::new(tr("Keyboard shortcuts"))
            .size(16.0)
            .color(p.bright),
    );
    ui.add_space(6.0);
    egui::Grid::new("help")
        .num_columns(2)
        .spacing(vec2(24.0, 5.0))
        .show(ui, |ui| {
            // The rebindable rows come from the key map itself, so help never drifts from
            // keys.toml; then the chords that always work and the editor's own keys.
            for (chord, what) in keys.help_rows() {
                ui.label(RichText::new(chord).color(p.accent));
                ui.label(RichText::new(tr(&what)).color(p.fg));
                ui.end_row();
            }
            for (chords, what) in [
                ("Ctrl+L", "Edit the path"),
                ("Ctrl+F", "Filter"),
                ("Ctrl+Shift+F", "Search in subfolders"),
                ("a–z", "Jump to a name"),
                ("Ctrl+C / Ctrl+X / Ctrl+V", "Copy, cut, paste"),
                ("Ctrl+Z / Ctrl+Shift+Z", "Undo / Redo"),
                ("Ctrl+T", &tr("New Tab")),
                ("Ctrl+W", &tr("Close Tab")),
                ("Ctrl+Tab", &tr("Next Tab")),
                ("Ctrl+Shift+Tab", &tr("Previous Tab")),
                ("Ctrl+Wheel / Ctrl+± / Ctrl+0", "Zoom"),
                ("Ctrl+S", "Save (in the text editor)"),
                ("Esc / Ctrl+W", "Close the text editor"),
                ("Ctrl+F / F3", "Find in the text editor"),
                ("Ctrl+E", "Markdown preview"),
                ("?", "Keyboard shortcuts"),
                ("Ctrl+Q", "Quit"),
            ] {
                ui.label(RichText::new(chords).color(p.accent));
                ui.label(RichText::new(tr(what)).color(p.fg));
                ui.end_row();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{PointerButton, Pos2, RawInput};

    fn frame(ctx: &egui::Context, app: &mut App, events: Vec<Event>) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 600.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            app.poll(ui.ctx());
            app.draw(ui);
        });
        // There is no GPU here to hand font textures to.
        out.textures_delta.clear();
    }

    fn pointer(pos: Pos2, pressed: Option<bool>) -> Vec<Event> {
        let mut events = vec![Event::PointerMoved(pos)];
        if let Some(pressed) = pressed {
            events.push(Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        events
    }

    /// Runs frames long enough for background folder loads (and any fallback they trigger) to land.
    fn settle(ctx: &egui::Context, app: &mut App) {
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(10));
            frame(ctx, app, vec![]);
        }
    }

    #[test]
    fn a_folder_that_vanishes_falls_back_to_its_parent() {
        let dir = std::env::temp_dir().join(format!("ferry-vanish-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::write(dir.join("a/b/file"), "x").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.join("a/b"), None);
        settle(&ctx, &mut app);
        assert_eq!(app.cwd, dir.join("a/b"));

        std::fs::remove_dir_all(dir.join("a/b")).unwrap();
        app.refresh();
        settle(&ctx, &mut app);
        assert_eq!(app.cwd, dir.join("a"));
        assert_eq!(app.entries.len(), 0);
    }

    #[test]
    fn dragging_a_folder_onto_the_sidebar_adds_it_to_places() {
        let dir = std::env::temp_dir().join(format!("ferry-dnd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("folder/Invoices")).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.join("folder"), None);
        app.bookmarks_file = dir.join("bookmarks");
        app.bookmarks.clear();
        frame(&ctx, &mut app, vec![]);

        // Press on the only row, drag it over the sidebar, and let go there.
        let row = (0..600)
            .step_by(4)
            .map(|y| Pos2::new(600.0, y as f32))
            .find(|&pos| {
                frame(&ctx, &mut app, pointer(pos, Some(true)));
                frame(&ctx, &mut app, pointer(pos, Some(false)));
                !app.selected.is_empty()
            });
        let row = row.expect("found the row");
        frame(&ctx, &mut app, pointer(row, Some(true)));
        for x in (100..600).rev().step_by(50) {
            frame(&ctx, &mut app, pointer(Pos2::new(x as f32, row.y), None));
        }
        assert!(
            egui::DragAndDrop::payload::<Dragged>(&ctx).is_some(),
            "drag started"
        );
        frame(&ctx, &mut app, pointer(Pos2::new(80.0, 500.0), None));
        frame(&ctx, &mut app, pointer(Pos2::new(80.0, 500.0), Some(false)));
        frame(&ctx, &mut app, vec![]);

        assert_eq!(
            app.bookmarks,
            vec![("Invoices".to_owned(), dir.join("folder/Invoices"))]
        );
        assert!(
            std::fs::read_to_string(dir.join("bookmarks"))
                .unwrap()
                .ends_with("/folder/Invoices\n")
        );
    }
}

#[cfg(test)]
mod zoom_tests {
    use super::*;

    #[test]
    fn zoom_is_per_view_clamped_and_resets() {
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir();
        let mut app = App::new(&ctx, dir, None);
        app.zoom_by(2.0);
        assert_eq!(app.zoom_list, 2.0);
        assert_eq!(app.zoom_grid, 1.0);
        app.zoom_by(10.0);
        assert_eq!(app.zoom_list, 2.5);
        app.mode = ViewMode::Grid;
        let small = app.tile_size();
        app.zoom_by(10.0);
        assert_eq!(app.zoom_grid, 4.0);
        assert!(app.tile_size().x > small.x * 3.0 && app.tile_size().y > small.y * 2.0);
        app.zoom_by(0.0);
        assert_eq!(app.zoom_grid, 1.0);
        assert_eq!(app.tile_size(), small);
    }
}

#[cfg(test)]
mod columns_tests {
    use super::*;
    use egui::{PointerButton, Pos2, RawInput};

    fn frame(ctx: &egui::Context, app: &mut App, events: Vec<Event>) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 600.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            app.poll(ui.ctx());
            app.draw(ui);
        });
        out.textures_delta.clear();
    }

    fn pointer(pos: Pos2, pressed: Option<bool>) -> Vec<Event> {
        let mut events = vec![Event::PointerMoved(pos)];
        if let Some(pressed) = pressed {
            events.push(Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        events
    }

    /// Runs frames long enough for background folder loads to land.
    fn settle(ctx: &egui::Context, app: &mut App) {
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(10));
            frame(ctx, app, vec![]);
        }
    }

    #[test]
    fn the_view_mode_names_round_trip() {
        for mode in [ViewMode::Details, ViewMode::Grid, ViewMode::Columns] {
            assert_eq!(ViewMode::parse_name(mode.name()), Some(mode));
        }
        assert_eq!(ViewMode::parse_name("bogus"), None);
        assert_eq!(ViewMode::default(), ViewMode::Details);
    }

    fn tree(dir: &std::path::Path) {
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::write(dir.join("a/one"), "1").unwrap();
        std::fs::write(dir.join("file"), "x").unwrap();
    }

    #[test]
    fn actions_in_a_deeper_column_hit_its_item_not_the_parent() {
        let dir = std::env::temp_dir().join(format!("ferry-cols-target-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        tree(&dir);
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);
        app.mode = ViewMode::Columns;
        settle(&ctx, &mut app);
        app.click(app.col_view(0)[0], Modifiers::NONE);
        settle(&ctx, &mut app);

        // Clicking "one" inside "a" makes it the target: Delete or Rename must not reach "a".
        let one = app
            .col_view(1)
            .iter()
            .position(|&i| app.columns_cache[&1].1[i] == "one")
            .unwrap();
        app.click_col(1, one, Modifiers::NONE);
        assert_eq!(app.targets(), vec![dir.join("a/one")]);

        // A folder there is known as one, so opening it browses into it inside Ferry
        // rather than handing it to the desktop's default app.
        let b = app
            .col_view(1)
            .iter()
            .position(|&i| app.columns_cache[&1].1[i] == "b")
            .unwrap();
        app.click_col(1, b, Modifiers::NONE);
        assert!(app.is_folder(&dir.join("a/b")) && !app.is_folder(&dir.join("a/one")));
        app.apply(Action::Open);
        settle(&ctx, &mut app);
        assert_eq!(app.cwd, dir.join("a/b"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn selecting_a_folder_loads_the_next_column() {
        let dir = std::env::temp_dir().join(format!("ferry-cols-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        tree(&dir);
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);
        app.mode = ViewMode::Columns;
        settle(&ctx, &mut app);

        // The first column shows the cwd, filter rules included.
        let first: Vec<String> = app
            .col_view(0)
            .iter()
            .map(|&i| app.entries[i].name.clone())
            .collect();
        assert_eq!(first, vec!["a".to_owned(), "file".to_owned()]);

        // Selecting a folder starts the next column's load; waiting, it shows its contents.
        let i = app.col_view(0)[0];
        app.click(i, Modifiers::NONE);
        assert!(
            !app.columns_cache.contains_key(&1),
            "the load runs in the background"
        );
        settle(&ctx, &mut app);
        let second: Vec<String> = app
            .col_view(1)
            .iter()
            .map(|&i| app.columns_cache[&1].1[i].clone())
            .collect();
        assert_eq!(second, vec!["b".to_owned(), "one".to_owned()]);

        // The deepest column follows the selected folders.
        app.click_col(1, 0, Modifiers::NONE);
        settle(&ctx, &mut app);
        assert_eq!(
            app.col_path(2).map(|p| p.as_path()),
            Some(dir.join("a/b").as_path())
        );
        assert!(app.deepest_col(3) == Some(&dir.join("a/b")));
    }

    #[test]
    fn arrows_move_within_a_column_and_between_columns() {
        let dir = std::env::temp_dir().join(format!("ferry-cols-keys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        tree(&dir);
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);
        app.mode = ViewMode::Columns;
        settle(&ctx, &mut app);
        assert!(
            app.selected.is_empty(),
            "a fresh columns view selects nothing"
        );
        let press = |app: &mut App, key: Key| {
            app.key(key, Modifiers::NONE, 0.0);
            settle(&ctx, app);
            app.selected
                .iter()
                .map(|p| p.strip_prefix(&dir).unwrap().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };

        // ↓ starts at the first row ("a", a folder), which opens its column beside it.
        assert_eq!(press(&mut app, Key::ArrowDown), ["a"]);
        assert_eq!(app.col_path(1), Some(&dir.join("a")));
        // ↓ again stays in the first column: the next row is "file", and a's column closes.
        assert_eq!(press(&mut app, Key::ArrowDown), ["file"]);
        assert_eq!(app.col_path(1), None);
        // ↓ at the last row stays there; ↑ goes back up.
        assert_eq!(press(&mut app, Key::ArrowDown), ["file"]);
        assert_eq!(press(&mut app, Key::ArrowUp), ["a"]);
        // → on a file does nothing; → on a folder steps into its column's first row.
        assert_eq!(press(&mut app, Key::ArrowRight), ["a/b"]);
        assert_eq!(
            app.cwd, dir,
            "→ moves between columns, it doesn't leave the view"
        );
        // ↓ moves within the second column.
        assert_eq!(press(&mut app, Key::ArrowDown), ["a/one"]);
        // ← goes back to the folder in the column before, keeping its column open.
        assert_eq!(press(&mut app, Key::ArrowLeft), ["a"]);
        assert_eq!(app.col_path(1), Some(&dir.join("a")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn columns_survive_a_refresh_but_not_a_new_folder() {
        let dir = std::env::temp_dir().join(format!("ferry-cols2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        tree(&dir);
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);
        app.mode = ViewMode::Columns;
        settle(&ctx, &mut app);
        app.click(app.col_view(0)[0], Modifiers::NONE);
        settle(&ctx, &mut app);
        assert!(app.columns_cache.contains_key(&1));

        // A refresh (or the monitor seeing a new file) keeps the open columns...
        app.refresh();
        settle(&ctx, &mut app);
        assert_eq!(app.col_path(1), Some(&dir.join("a")));

        // ...while going to another folder starts the chain over.
        app.go(dir.join("a"), None, true);
        settle(&ctx, &mut app);
        assert!(app.columns_cache.is_empty());
        assert_eq!(app.col_path(1), None);
    }

    /// Where a click selects `want`, probing down from the toolbar at `x`.
    fn find(ctx: &egui::Context, app: &mut App, x: f32, want: &Path) -> Pos2 {
        (60..560)
            .step_by(4)
            .map(|y| Pos2::new(x, y as f32))
            .find(|&pos| {
                // Idle frames keep two probes of one row from being a double click.
                for _ in 0..30 {
                    frame(ctx, app, vec![]);
                }
                frame(ctx, app, pointer(pos, Some(true)));
                frame(ctx, app, pointer(pos, Some(false)));
                app.selected.contains(want)
            })
            .unwrap_or_else(|| panic!("no row for {}", want.display()))
    }

    fn drag(ctx: &egui::Context, app: &mut App, from: Pos2, to: Pos2) {
        // Long enough after the last click not to count as a double click.
        settle(ctx, app);
        frame(ctx, app, pointer(from, Some(true)));
        for step in 1..=5 {
            frame(
                ctx,
                app,
                pointer(from + (to - from) * (step as f32 / 5.0), None),
            );
        }
        frame(ctx, app, pointer(to, Some(false)));
        settle(ctx, app);
    }

    #[test]
    fn dragging_onto_a_folder_moves_there_in_every_view() {
        for mode in [ViewMode::Details, ViewMode::Grid, ViewMode::Columns] {
            let dir = std::env::temp_dir().join(format!(
                "ferry-dropinto-{}-{}",
                mode.name(),
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("a")).unwrap();
            std::fs::write(dir.join("file"), "x").unwrap();
            std::fs::write(dir.join("a/file"), "kept").unwrap();
            let ctx = egui::Context::default();
            let mut app = App::new(&ctx, dir.clone(), None);
            app.mode = mode;
            settle(&ctx, &mut app);

            let folder = find(&ctx, &mut app, 280.0, &dir.join("a"));
            let x = if mode == ViewMode::Grid { 390.0 } else { 280.0 };
            let file = find(&ctx, &mut app, x, &dir.join("file"));
            drag(&ctx, &mut app, file, folder);
            app.answer_clash(Choice::KeepBoth);
            settle(&ctx, &mut app);

            assert!(!dir.join("file").exists(), "{} moved it", mode.name());
            assert_eq!(std::fs::read_to_string(dir.join("a/file")).unwrap(), "kept");
            assert_eq!(
                std::fs::read_to_string(dir.join("a/file (1)")).unwrap(),
                "x"
            );
            assert!(app.drop_to.is_none());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn dragging_between_columns_moves_and_both_columns_follow() {
        let dir = std::env::temp_dir().join(format!("ferry-dropcol-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        tree(&dir);
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        app.mode = ViewMode::Columns;
        settle(&ctx, &mut app);
        find(&ctx, &mut app, 280.0, &dir.join("a"));
        settle(&ctx, &mut app);
        let one = find(&ctx, &mut app, 500.0, &dir.join("a/one"));

        // Letting go where it already is does nothing; below the first column's rows it moves
        // out into the folder that column shows.
        drag(&ctx, &mut app, one, Pos2::new(500.0, 450.0));
        assert!(dir.join("a/one").exists());
        drag(&ctx, &mut app, one, Pos2::new(280.0, 450.0));
        assert!(dir.join("one").exists() && !dir.join("a/one").exists());
        assert_eq!(app.columns_cache[&1].1, vec!["b".to_owned()]);
        assert!(app.entries.iter().any(|e| e.name == "one"));
        assert!(app.selected.is_empty(), "{:?}", app.selected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_refresh_keeps_a_deeper_selection_and_closes_a_vanished_column() {
        let dir = std::env::temp_dir().join(format!("ferry-cols4-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        tree(&dir);
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        app.mode = ViewMode::Columns;
        settle(&ctx, &mut app);
        app.click(0, Modifiers::NONE);
        settle(&ctx, &mut app);
        app.click_col(1, 1, Modifiers::NONE);
        app.refresh();
        settle(&ctx, &mut app);
        assert_eq!(app.targets(), vec![dir.join("a/one")]);

        std::fs::remove_dir_all(dir.join("a")).unwrap();
        app.refresh();
        settle(&ctx, &mut app);
        assert!(app.columns_cache.is_empty() && app.selected.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_preview_follows_the_one_selected_file() {
        let dir = std::env::temp_dir().join(format!("ferry-colprev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        tree(&dir);
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        app.mode = ViewMode::Columns;
        settle(&ctx, &mut app);
        app.click(0, Modifiers::NONE);
        settle(&ctx, &mut app);
        assert!(app.column_file().is_none(), "a folder has no preview");
        // The time must be the file's own: the shared thumbnail cache is keyed by it.
        let time = |f: &str| std::fs::metadata(dir.join(f)).unwrap().modified().ok();
        let shown = |app: &App| app.column_file().map(|e| (e.path, e.modified, e.size));
        app.click_col(1, 1, Modifiers::NONE);
        assert_eq!(shown(&app), Some((dir.join("a/one"), time("a/one"), 1)));
        app.click(1, Modifiers::NONE);
        assert_eq!(shown(&app), Some((dir.join("file"), time("file"), 1)));
        app.apply(Action::SelectAll);
        assert!(app.column_file().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn text_is_previewed_and_binary_is_not() {
        let dir = std::env::temp_dir().join(format!("ferry-coltext-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.json"), "{\"key\": 1}\n").unwrap();
        std::fs::write(dir.join("b.unknown"), b"\0\x01").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        app.mode = ViewMode::Columns;
        settle(&ctx, &mut app);
        let preview = |app: &App| app.text_preview.as_ref().unwrap().job.clone();
        app.click(0, Modifiers::NONE);
        settle(&ctx, &mut app);
        assert_eq!(preview(&app).unwrap().unwrap().text, "{\"key\": 1}\n");

        // Dragging across the text selects it, and Ctrl+C then copies it, not the file.
        let copied = |app: &mut App, events: Vec<Event>| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 600.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                app.poll(ui.ctx());
                app.draw(ui);
            });
            out.textures_delta.clear();
            out.platform_output.commands.iter().find_map(|c| match c {
                egui::OutputCommand::CopyText(text) => Some(text.clone()),
                _ => None,
            })
        };
        frame(&ctx, &mut app, pointer(Pos2::new(700.0, 300.0), Some(true)));
        frame(&ctx, &mut app, pointer(Pos2::new(600.0, 200.0), None));
        frame(&ctx, &mut app, pointer(Pos2::new(480.0, 50.0), None));
        frame(&ctx, &mut app, pointer(Pos2::new(480.0, 50.0), Some(false)));
        assert_eq!(
            copied(&mut app, vec![Event::Copy]).as_deref(),
            Some("{\"key\": 1}\n")
        );
        assert!(app.clip.is_none());
        // Back on the file, Ctrl+C copies the file again.
        find(&ctx, &mut app, 280.0, &dir.join("a.json"));
        copied(&mut app, vec![Event::Copy]);
        assert!(app.clip.is_some());
        app.click(1, Modifiers::NONE);
        settle(&ctx, &mut app);
        assert!(preview(&app).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dragging_the_gap_resizes_a_column_and_it_is_remembered() {
        let dir = std::env::temp_dir().join(format!("ferry-colsize-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        tree(&dir);
        let ctx = egui::Context::default();
        let settings = dir.join("settings.json");
        let mut app = App::new(&ctx, dir.clone(), None).with_settings(settings.clone());
        app.mode = ViewMode::Columns;
        settle(&ctx, &mut app);
        // Probe across the empty lower part of the view for the gap after the first column.
        for x in (300..600).step_by(3) {
            let from = Pos2::new(x as f32, 450.0);
            frame(&ctx, &mut app, pointer(from, None));
            frame(&ctx, &mut app, pointer(from, Some(true)));
            frame(&ctx, &mut app, pointer(from + vec2(40.0, 0.0), None));
            frame(&ctx, &mut app, pointer(from + vec2(80.0, 0.0), None));
            frame(&ctx, &mut app, pointer(from + vec2(80.0, 0.0), Some(false)));
            if !app.column_widths.is_empty() {
                break;
            }
        }
        assert_eq!(app.column_widths, vec![COLUMN_WIDTH + 80.0]);
        app.save_settings();
        let again = App::new(&ctx, dir.clone(), None).with_settings(settings);
        assert_eq!(again.column_widths, app.column_widths);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn double_clicking_a_file_in_a_column_opens_it() {
        let dir = std::env::temp_dir().join(format!("ferry-colopen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Text opens in Ferry itself, so nothing is launched.
        std::fs::write(dir.join("note.txt"), "hello").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        app.mode = ViewMode::Columns;
        settle(&ctx, &mut app);
        let pos = find(&ctx, &mut app, 280.0, &dir.join("note.txt"));
        settle(&ctx, &mut app);
        for pressed in [true, false, true, false] {
            frame(&ctx, &mut app, pointer(pos, Some(pressed)));
        }
        settle(&ctx, &mut app);
        assert!(app.editor.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_columns_view_draws_and_a_click_loads_the_next_column() {
        let dir = std::env::temp_dir().join(format!("ferry-cols3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        tree(&dir);
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        app.mode = ViewMode::Columns;
        settle(&ctx, &mut app);

        // Rows start below the toolbar and the path bar, so probe down the first column
        // until a click selects the folder "a"; anything above it is a text field.
        (60..600)
            .step_by(2)
            .map(|y| Pos2::new(340.0, y as f32))
            .find(|&pos| {
                frame(&ctx, &mut app, pointer(pos, Some(true)));
                frame(&ctx, &mut app, pointer(pos, Some(false)));
                app.selected.contains(&dir.join("a"))
            })
            .expect("a row got selected");
        settle(&ctx, &mut app);
        assert!(
            app.selected.contains(&dir.join("a")),
            "the folder got selected: {:?}",
            app.selected
        );
        settle(&ctx, &mut app);
        assert!(app.columns_cache.contains_key(&1));
    }
}

#[cfg(test)]
mod settings_tests {
    use super::*;

    #[test]
    fn settings_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("ferry-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("ferry/settings.json");
        let ctx = egui::Context::default();

        let mut app = App::new(&ctx, std::env::temp_dir(), None).with_settings(file.clone());
        assert!(!file.exists(), "nothing written until something changes");
        app.mode = ViewMode::Grid;
        app.zoom_grid = 2.5;
        app.show_hidden = true;
        app.sort = SortKey::Modified;
        app.ascending = false;
        app.save_settings();

        let again = App::new(&ctx, std::env::temp_dir(), None).with_settings(file.clone());
        assert!(again.mode == ViewMode::Grid && again.show_hidden && !again.ascending);
        assert_eq!(
            (again.zoom_grid, again.zoom_list, again.sort),
            (2.5, 1.0, SortKey::Modified)
        );

        // A broken or hand-edited file falls back to defaults rather than failing.
        std::fs::write(&file, "{\"zoom_grid\": 99, \"sort\": \"bogus\"").unwrap();
        let broken = App::new(&ctx, std::env::temp_dir(), None).with_settings(file);
        assert_eq!((broken.zoom_grid, broken.sort), (1.0, SortKey::Name));
    }

    #[test]
    fn the_view_mode_survives_a_restart() {
        let dir = std::env::temp_dir().join(format!("ferry-view-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("settings.json");
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, std::env::temp_dir(), None).with_settings(file.clone());
        app.mode = ViewMode::Columns;
        app.save_settings();
        let again = App::new(&ctx, std::env::temp_dir(), None).with_settings(file.clone());
        assert_eq!(again.mode, ViewMode::Columns);
        // The bool stays written for an old build coming back.
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("\"grid\": false")
        );

        // A settings file from before the columns view keeps working.
        std::fs::write(&file, "{\"grid\": true}").unwrap();
        let legacy = App::new(&ctx, std::env::temp_dir(), None).with_settings(file);
        assert_eq!(legacy.mode, ViewMode::Grid);
    }
}

#[cfg(test)]
mod editor_tests {
    use super::*;

    fn settle(ctx: &egui::Context, app: &mut App) {
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(10));
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                app.poll(ui.ctx());
                app.draw(ui);
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn text_files_open_edit_and_save_in_ferry() {
        let dir = std::env::temp_dir().join(format!("ferry-edit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("notes.md"), "# Notes\n").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        app.open(dir.join("notes.md"));
        settle(&ctx, &mut app);
        let editor = app.editor.as_mut().expect("opened in the editor");
        assert_eq!(editor.text, "# Notes\n");
        editor.text.push_str("- milk\n");

        // Leaving with unsaved changes asks instead of closing.
        app.request_close_editor();
        assert!(matches!(app.dialog, Some(Dialog::Unsaved { quit: false })));
        app.dialog = None;

        app.after_save = Some(AfterSave::Close);
        app.save_editor(false);
        settle(&ctx, &mut app);
        assert_eq!(
            std::fs::read_to_string(dir.join("notes.md")).unwrap(),
            "# Notes\n- milk\n"
        );
        assert!(app.editor.is_none(), "closed after saving");
    }
}

#[cfg(test)]
mod search_tests {
    use super::*;

    fn settle(ctx: &egui::Context, app: &mut App) {
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(10));
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                app.poll(ui.ctx());
                app.draw(ui);
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn search_finds_names_and_contents_and_opens_a_line() {
        let dir = std::env::temp_dir().join(format!("ferry-find-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("trips/lisbon")).unwrap();
        std::fs::write(
            dir.join("trips/lisbon/plan.md"),
            "# Plan\n\nVisit Belem\nEat pasteis\n",
        )
        .unwrap();
        std::fs::write(dir.join("todo.txt"), "call mum\n").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        // The filter's text carries over into the search.
        app.filter = "plan".into();
        app.apply(Action::Search);
        settle(&ctx, &mut app);
        let s = app.search.as_ref().unwrap();
        assert_eq!(
            s.hits.first().map(|h| h.path.clone()),
            Some(dir.join("trips/lisbon/plan.md"))
        );

        let s = app.search.as_mut().unwrap();
        s.text = "pasteis".into();
        s.mode = search::Mode::Contents;
        s.typed = Some(0.0);
        settle(&ctx, &mut app);
        let s = app.search.as_ref().unwrap();
        assert_eq!(s.hits.len(), 1);
        assert_eq!(s.hits[0].lines[0].number, 4);

        // Opening the line shows the file at that line, with the word found.
        let row = App::search_rows(s)[1];
        let action = App::search_action(s, row);
        app.apply(action);
        settle(&ctx, &mut app);
        let editor = app.editor.as_ref().expect("opened in the editor");
        assert_eq!(editor.found.first(), Some(&(24..31)));
        assert_eq!(editor.current, Some(0));
        assert!(!editor.preview, "opened at a line, so it shows the source");

        // Closing the file returns to the results; navigating away ends the search.
        app.apply(Action::CloseEditor);
        assert!(app.search.is_some());
        app.apply(Action::Up);
        assert!(app.search.is_none());
    }
}

#[cfg(test)]
mod appearance_tests {
    use super::*;
    use egui::accesskit::Toggled;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};

    #[test]
    fn appearance_stays_open_while_its_checkboxes_change() {
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir();
        let mut app = App::new(&ctx, dir, None);
        // A desktop text scale that isn't on the slider's 5% steps, as on Omarchy's 4K setup.
        app.theme.set_text_scale(1.6364);
        // Icons come from the desktop's Nerd Font, which a test machine may lack.
        let mut harness = Harness::builder()
            .allow_missing_glyphs()
            .build_ui(move |ui| {
                app.appearance_button(ui);
                ui.label(format!("scale set: {}", app.ui_scale.is_some()));
            });
        harness.get_by_label("scale set: false");
        harness.get_by_label(&tr("Appearance")).click();
        harness.run();
        harness.get_by_label("scale set: false");
        let follow = harness.get_by_label("Follow the desktop\x27s text size");
        assert_eq!(follow.accesskit_node().toggled(), Some(Toggled::True));
        follow.click();
        harness.run();
        // The menu is still open, the box is unticked, and the size is now set by hand.
        let follow = harness.get_by_label("Follow the desktop\x27s text size");
        assert_eq!(follow.accesskit_node().toggled(), Some(Toggled::False));
        harness.get_by_label("scale set: true");
        follow.click();
        harness.run();
        harness.get_by_label("scale set: false");
    }
}

#[cfg(test)]
mod archive_tests {
    use super::*;

    fn settle(ctx: &egui::Context, app: &mut App) {
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(10));
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                app.poll(ui.ctx());
                app.draw(ui);
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn compress_then_open_and_extract() {
        let dir = std::env::temp_dir().join(format!("ferry-arc-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("trip")).unwrap();
        std::fs::write(dir.join("trip/plan.md"), "# plan").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        // Compress the folder, as the dialog would with its suggested name and zip.
        app.selected = [dir.join("trip")].into_iter().collect();
        app.apply(Action::AskCompress);
        assert!(matches!(&app.dialog, Some(Dialog::Compress { name, .. }) if name == "trip"));
        app.confirm();
        settle(&ctx, &mut app);
        assert!(dir.join("trip.zip").exists());
        assert!(
            app.entries.iter().any(|e| e.name == "trip.zip"),
            "the folder refreshed"
        );

        // Opening it shows what's inside before anything is written.
        app.open_file(dir.join("trip.zip"));
        settle(&ctx, &mut app);
        let Some(Dialog::Extract {
            listing: Some(Ok(names)),
            ..
        }) = &app.dialog
        else {
            panic!("no listing")
        };
        assert!(names.contains(&"trip/plan.md".to_string()));

        // "trip" exists, so extracting makes "trip (1)" beside it.
        app.dialog = None;
        app.apply(Action::Extract {
            paths: vec![dir.join("trip.zip")],
            dest: None,
        });
        settle(&ctx, &mut app);
        assert_eq!(
            std::fs::read_to_string(dir.join("trip (1)/plan.md")).unwrap(),
            "# plan"
        );
        assert!(
            app.selected.contains(&dir.join("trip (1)")),
            "what came out is selected"
        );

        // Extracting somewhere else (as Extract To does once a folder is picked) goes there.
        let elsewhere = dir.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        app.apply(Action::Extract {
            paths: vec![dir.join("trip.zip")],
            dest: Some(elsewhere.clone()),
        });
        settle(&ctx, &mut app);
        assert!(elsewhere.join("trip/plan.md").exists());
        assert_eq!(app.cwd, elsewhere);
        assert!(app.selected.contains(&elsewhere.join("trip")));
    }
}

#[cfg(test)]
mod props_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn settle(ctx: &egui::Context, app: &mut App) {
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(10));
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                app.poll(ui.ctx());
                app.draw(ui);
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn properties_show_facts_and_make_scripts_executable() {
        let dir = std::env::temp_dir().join(format!("ferry-props-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("box")).unwrap();
        std::fs::write(dir.join("box/a.txt"), "12345").unwrap();
        std::fs::write(dir.join("run.sh"), "echo hi\n").unwrap();
        std::fs::set_permissions(dir.join("run.sh"), std::fs::Permissions::from_mode(0o644))
            .unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        // The listing knows the mode, so the menu can offer Make Executable.
        let entry = app.entries.iter().find(|e| e.name == "run.sh").unwrap();
        assert_eq!(entry.mode, 0o644);
        app.apply(Action::SetExecutable(dir.join("run.sh"), entry.mode, true));
        settle(&ctx, &mut app);
        assert_eq!(
            std::fs::metadata(dir.join("run.sh"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
        assert_eq!(
            app.entries
                .iter()
                .find(|e| e.name == "run.sh")
                .unwrap()
                .mode,
            0o755
        );

        // Properties of a folder count what's inside in the background.
        app.apply(Action::Properties(vec![dir.join("box")]));
        settle(&ctx, &mut app);
        let Some(Dialog::Properties(props)) = &app.dialog else {
            panic!("no dialog")
        };
        assert!(matches!(&props.info, Some(Ok(i)) if i.is_dir));
        assert_eq!(props.usage, Some((1, 0, 5)));

        // Closing it stops its work; a new one starts fresh.
        app.dialog = None;
        app.apply(Action::Properties(vec![
            dir.join("run.sh"),
            dir.join("box"),
        ]));
        settle(&ctx, &mut app);
        let Some(Dialog::Properties(props)) = &app.dialog else {
            panic!("no dialog")
        };
        assert_eq!(props.usage, Some((2, 0, 13)));
    }
}

#[cfg(test)]
mod pane_tests {
    use super::*;

    #[test]
    fn app_derefs_to_the_active_pane() {
        let dir = std::env::temp_dir().join(format!("ferry-pane-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        let app = App::new(&ctx, dir.clone(), None);
        // Deref: reading a pane field through the App works.
        assert_eq!(app.cwd, dir);
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.active_tab, 0);
    }
}

#[cfg(test)]
mod tabs_tests {
    use super::*;

    fn settle(ctx: &egui::Context, app: &mut App) {
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(10));
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                app.poll(ui.ctx());
                app.draw(ui);
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn tabs_open_switch_and_close() {
        let dir = std::env::temp_dir().join(format!("ferry-tabs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for name in ["a", "b"] {
            std::fs::create_dir_all(dir.join(name)).unwrap();
        }
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        // A new tab opens in the same folder and takes over.
        app.apply(Action::NewTab);
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.active_tab, 1);
        assert_eq!(app.cwd, dir);

        // The first tab kept its own state.
        app.apply(Action::PrevTab);
        assert_eq!(app.active_tab, 0);
        app.apply(Action::Go(dir.join("a")));
        settle(&ctx, &mut app);
        assert_eq!(app.cwd, dir.join("a"));

        // Back to the second tab: it is still where it was.
        app.apply(Action::NextTab);
        assert_eq!(app.active_tab, 1);
        assert_eq!(app.cwd, dir);

        // Closing a tab switches to its neighbour; closing the last one quits.
        app.apply(Action::CloseTab(app.active_tab));
        assert_eq!(app.tabs.len(), 1);
        assert!(!app.allow_close);
        app.apply(Action::Go(dir.join("b")));
        settle(&ctx, &mut app);
        app.apply(Action::CloseTab(app.active_tab));
        assert!(app.allow_close);
    }

    #[test]
    fn panes_load_independently() {
        let dir = std::env::temp_dir().join(format!("ferry-tabload-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        std::fs::write(dir.join("a/x.txt"), "x").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        app.apply(Action::NewTab);
        // Tab 1 goes to b while tab 0 stays in the root.
        app.apply(Action::Go(dir.join("b")));
        settle(&ctx, &mut app);
        assert_eq!(app.tabs[1].cwd, dir.join("b"));
        assert!(!app.tabs[1].entries.iter().any(|e| e.name == "x.txt"));
        assert_eq!(app.tabs[0].cwd, dir);

        // Both panes show their own listing at the same time.
        app.apply(Action::PrevTab);
        let names: Vec<String> = app
            .view
            .iter()
            .map(|&i| app.entries[i].name.clone())
            .collect();
        assert!(names.contains(&"a".to_string()) && names.contains(&"b".to_string()));
    }
}

#[cfg(test)]
mod split_tests {
    use super::*;

    #[test]
    fn a_background_reload_leaves_the_active_pane_and_tab_alone() {
        let dir = std::env::temp_dir().join(format!("ferry-split-reload-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for name in ["a/left", "b/right"] {
            std::fs::create_dir_all(dir.join(name)).unwrap();
        }
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.join("a"), None);
        app.apply(Action::NewTab);
        settle(&ctx, &mut app);
        app.apply(Action::ToggleSplit);
        app.active_pane = true;
        app.apply(Action::Go(dir.join("b")));
        settle(&ctx, &mut app);
        for (pane, cwd) in [(PaneId::Tab(1), "a"), (PaneId::Split, "b")] {
            app.load_into(pane, dir.join(cwd), None, false, false);
            settle(&ctx, &mut app);
            assert!(app.active_pane && app.active_tab == 1);
            assert_eq!(app.entries[0].name, "right");
            assert_eq!(app.tabs[1].entries[0].name, "left");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
    use egui::{PointerButton, Pos2, RawInput};

    fn settle(ctx: &egui::Context, app: &mut App) {
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(10));
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 600.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                app.poll(ui.ctx());
                app.draw(ui);
            });
            out.textures_delta.clear();
        }
    }

    fn frame(ctx: &egui::Context, app: &mut App, events: Vec<Event>) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 600.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            app.poll(ui.ctx());
            app.draw(ui);
        });
        out.textures_delta.clear();
    }

    fn pointer(pos: Pos2, pressed: Option<bool>) -> Vec<Event> {
        let mut events = vec![Event::PointerMoved(pos)];
        if let Some(pressed) = pressed {
            events.push(Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        events
    }

    #[test]
    fn split_toggles_and_switches() {
        let dir = std::env::temp_dir().join(format!("ferry-split-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        // F3 opens the split; the right pane starts on the same folder.
        app.apply(Action::ToggleSplit);
        assert!(app.split.is_some());
        assert_eq!(app.split.as_ref().unwrap().cwd, dir);
        assert!(!app.active_pane, "the left (tab) pane stays active");

        // F6 moves activity to the right pane; navigating it leaves the tab alone.
        app.apply(Action::SwitchPane);
        assert!(app.active_pane);
        app.apply(Action::Go(dir.join("b")));
        settle(&ctx, &mut app);
        assert_eq!(app.split.as_ref().unwrap().cwd, dir.join("b"));
        assert_eq!(
            app.tabs[app.active_tab].cwd, dir,
            "the tab pane never moved"
        );

        // F3 again closes the split and drops the right pane.
        app.apply(Action::SwitchPane);
        app.apply(Action::ToggleSplit);
        assert!(app.split.is_none());
        assert!(!app.active_pane);
        assert_eq!(app.cwd, dir);
    }

    #[test]
    fn clicking_a_split_pane_makes_it_active() {
        let dir = std::env::temp_dir().join(format!("ferry-split-click-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::write(dir.join("a/f.txt"), "f").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        // F3 opens the split; both halves start on the same folder, left active.
        app.apply(Action::ToggleSplit);
        assert!(!app.active_pane);
        // Let the new half widgets settle into egui's previous pass so clicks hit them.
        settle(&ctx, &mut app);

        // A click in the right half's empty space makes it the active pane.
        let events = pointer(egui::Pos2::new(750.0, 300.0), Some(true));
        frame(&ctx, &mut app, events);
        let events = pointer(egui::Pos2::new(750.0, 300.0), Some(false));
        frame(&ctx, &mut app, events);
        assert!(app.active_pane, "clicking the right half activates it");

        // And a click in the left half's empty space takes activity back.
        let events = pointer(egui::Pos2::new(350.0, 300.0), Some(true));
        frame(&ctx, &mut app, events);
        let events = pointer(egui::Pos2::new(350.0, 300.0), Some(false));
        frame(&ctx, &mut app, events);
        assert!(!app.active_pane, "clicking the left half activates it");
    }

    #[test]
    fn dragging_across_the_split_moves_and_refreshes_both_halves() {
        let dir = std::env::temp_dir().join(format!("ferry-split-drag-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        std::fs::write(dir.join("a/f.txt"), "f").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        // Without the folder monitor, only the move itself can refresh the halves.
        app.monitor = false;
        settle(&ctx, &mut app);
        app.apply(Action::ToggleSplit);
        app.apply(Action::Go(dir.join("a")));
        settle(&ctx, &mut app);
        app.apply(Action::SwitchPane);
        app.apply(Action::Go(dir.join("b")));
        settle(&ctx, &mut app);

        let row = (60..560)
            .step_by(8)
            .map(|y| Pos2::new(300.0, y as f32))
            .find(|&pos| {
                for _ in 0..30 {
                    frame(&ctx, &mut app, vec![]);
                }
                frame(&ctx, &mut app, pointer(pos, Some(true)));
                frame(&ctx, &mut app, pointer(pos, Some(false)));
                app.tabs[0].selected.contains(&dir.join("a/f.txt"))
            })
            .expect("found the row");
        settle(&ctx, &mut app);
        frame(&ctx, &mut app, pointer(row, Some(true)));
        for x in [400.0, 600.0, 850.0] {
            frame(&ctx, &mut app, pointer(Pos2::new(x, 400.0), None));
        }
        frame(
            &ctx,
            &mut app,
            pointer(Pos2::new(850.0, 400.0), Some(false)),
        );
        settle(&ctx, &mut app);
        assert!(dir.join("b/f.txt").exists() && !dir.join("a/f.txt").exists());
        assert!(app.tabs[0].entries.is_empty());
        assert_eq!(app.split.as_ref().unwrap().entries.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn paste_goes_to_the_other_pane() {
        let dir = std::env::temp_dir().join(format!("ferry-split-paste-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        std::fs::write(dir.join("a/f.txt"), "f").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        // Split; the left pane shows a/, the right b/.
        app.apply(Action::ToggleSplit);
        app.apply(Action::Go(dir.join("a")));
        settle(&ctx, &mut app);
        app.apply(Action::SwitchPane);
        app.apply(Action::Go(dir.join("b")));
        settle(&ctx, &mut app);

        // Copy in the left pane…
        app.apply(Action::SwitchPane);
        app.apply(Action::SelectAll);
        app.apply(Action::Copy);

        // …and paste with the right pane active: it lands in b/, not a/.
        app.apply(Action::SwitchPane);
        app.apply(Action::Paste);
        settle(&ctx, &mut app);
        assert!(
            dir.join("b/f.txt").exists(),
            "the copy landed in the other pane"
        );
        assert!(
            dir.join("a/f.txt").exists(),
            "a copy leaves its source behind"
        );

        // A cut pasted from the left lands in the right too.
        app.apply(Action::SwitchPane);
        app.apply(Action::SelectAll);
        app.apply(Action::Cut);
        app.apply(Action::SwitchPane);
        app.apply(Action::Paste);
        settle(&ctx, &mut app);
        app.answer_clash(Choice::KeepBoth);
        settle(&ctx, &mut app);
        assert!(
            dir.join("b/f (1).txt").exists(),
            "the move landed in the other pane"
        );
        assert!(!dir.join("a/f.txt").exists());
    }
}

#[cfg(test)]
mod undo_tests {
    use super::*;

    fn settle(ctx: &egui::Context, app: &mut App) {
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(10));
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                app.poll(ui.ctx());
                app.draw(ui);
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn undo_and_redo_a_move() {
        let dir = std::env::temp_dir().join(format!("ferry-undo-move-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("dst")).unwrap();
        std::fs::write(dir.join("src/f.txt"), "f").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        // Move src/f.txt into dst/: select it, cut, go to dst, paste.
        app.apply(Action::Go(dir.join("src")));
        settle(&ctx, &mut app);
        app.apply(Action::SelectAll);
        app.apply(Action::Cut);
        app.apply(Action::Go(dir.join("dst")));
        settle(&ctx, &mut app);
        app.apply(Action::Paste);
        settle(&ctx, &mut app);
        assert!(dir.join("dst/f.txt").exists());
        assert!(!dir.join("src/f.txt").exists());

        // Undo puts it back; redo moves it again.
        app.apply(Action::Undo);
        settle(&ctx, &mut app);
        assert!(dir.join("src/f.txt").exists());
        assert!(!dir.join("dst/f.txt").exists());
        app.apply(Action::Redo);
        settle(&ctx, &mut app);
        assert!(dir.join("dst/f.txt").exists());
        assert!(!dir.join("src/f.txt").exists());
    }

    #[test]
    fn undo_refuses_when_the_destination_is_taken() {
        let dir = std::env::temp_dir().join(format!("ferry-undo-refuse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("dst")).unwrap();
        std::fs::write(dir.join("src/f.txt"), "f").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        // The same move as above…
        app.apply(Action::Go(dir.join("src")));
        settle(&ctx, &mut app);
        app.apply(Action::SelectAll);
        app.apply(Action::Cut);
        app.apply(Action::Go(dir.join("dst")));
        settle(&ctx, &mut app);
        app.apply(Action::Paste);
        settle(&ctx, &mut app);
        assert!(dir.join("dst/f.txt").exists());

        // …then occupy the original spot before undoing.
        std::fs::write(dir.join("src/f.txt"), "someone else").unwrap();
        app.apply(Action::Undo);
        settle(&ctx, &mut app);
        // Refused: the file stays where it is, and a status message was set.
        assert!(dir.join("dst/f.txt").exists());
        assert_eq!(
            std::fs::read_to_string(dir.join("src/f.txt")).unwrap(),
            "someone else"
        );
        assert!(app.status.is_some());
        // The op is still on the stack, waiting for a free spot.
        assert!(!app.undo.is_empty());
    }

    #[test]
    fn undo_depth_is_capped_at_twenty() {
        let dir = std::env::temp_dir().join(format!("ferry-undo-depth-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..21 {
            std::fs::write(dir.join(format!("n{i}.txt")), "x").unwrap();
        }
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        // Twenty-one renames through the dialog: each one records an Op.
        for i in 0..21 {
            let path = dir.join(format!("n{i}.txt"));
            app.dialog = Some(Dialog::Rename {
                path: path.clone(),
                text: format!("m{i}"),
                error: None,
            });
            app.confirm();
            assert!(!path.exists(), "the rename landed");
        }
        assert_eq!(app.undo.len(), 20, "oldest entries fall off");
    }

    #[test]
    fn undo_and_redo_a_rename() {
        let dir = std::env::temp_dir().join(format!("ferry-undo-rename-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        app.dialog = Some(Dialog::Rename {
            path: dir.join("a.txt"),
            // A real user edits the pre-filled name and keeps the extension.
            text: "b.txt".into(),
            error: None,
        });
        app.confirm();
        assert!(dir.join("b.txt").exists());

        app.apply(Action::Undo);
        settle(&ctx, &mut app);
        assert!(dir.join("a.txt").exists());
        assert!(!dir.join("b.txt").exists());

        app.apply(Action::Redo);
        settle(&ctx, &mut app);
        assert!(dir.join("b.txt").exists());
        assert!(!dir.join("a.txt").exists());
    }

    #[test]
    fn undo_and_redo_a_new_folder() {
        let dir = std::env::temp_dir().join(format!("ferry-undo-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        app.dialog = Some(Dialog::NewFolder {
            text: "fresh".into(),
            error: None,
        });
        app.confirm();
        assert!(dir.join("fresh").is_dir());

        // Undo removes it; redo makes it again.
        app.apply(Action::Undo);
        settle(&ctx, &mut app);
        assert!(!dir.join("fresh").exists());
        app.apply(Action::Redo);
        settle(&ctx, &mut app);
        assert!(dir.join("fresh").is_dir());

        // A folder that is no longer empty refuses the undo and keeps its contents.
        std::fs::write(dir.join("fresh/kept.txt"), "k").unwrap();
        app.apply(Action::Undo);
        settle(&ctx, &mut app);
        assert!(dir.join("fresh/kept.txt").exists());
        assert!(app.status.is_some());
    }

    #[test]
    fn undo_and_redo_a_new_file() {
        let dir = std::env::temp_dir().join(format!("ferry-undo-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        app.dialog = Some(Dialog::NewFile {
            text: "note.txt".into(),
            error: None,
            content: None,
        });
        app.confirm();
        assert!(dir.join("note.txt").exists());
        // The editor the New File opened is still there; close it before going on.
        assert!(app.editor.is_some());
        app.close_editor();

        app.apply(Action::Undo);
        settle(&ctx, &mut app);
        assert!(!dir.join("note.txt").exists());
        app.apply(Action::Redo);
        settle(&ctx, &mut app);
        assert!(dir.join("note.txt").exists());
    }

    #[test]
    fn undo_and_redo_a_copy() {
        let dir = std::env::temp_dir().join(format!("ferry-undo-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("dst")).unwrap();
        std::fs::write(dir.join("src/f.txt"), "f").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        // Copy src/f.txt into dst/: the original stays.
        app.apply(Action::Go(dir.join("src")));
        settle(&ctx, &mut app);
        app.apply(Action::SelectAll);
        app.apply(Action::Copy);
        app.apply(Action::Go(dir.join("dst")));
        settle(&ctx, &mut app);
        app.apply(Action::Paste);
        settle(&ctx, &mut app);
        assert!(dir.join("src/f.txt").exists());
        assert!(dir.join("dst/f.txt").exists());

        // Undo deletes the copy; redo re-copies it.
        app.apply(Action::Undo);
        settle(&ctx, &mut app);
        assert!(dir.join("src/f.txt").exists());
        assert!(!dir.join("dst/f.txt").exists());
        app.apply(Action::Redo);
        settle(&ctx, &mut app);
        assert!(dir.join("dst/f.txt").exists());
    }

    #[test]
    fn a_new_operation_clears_redo() {
        let dir = std::env::temp_dir().join(format!("ferry-undo-redo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..2 {
            std::fs::write(dir.join(format!("n{i}.txt")), "x").unwrap();
        }
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        for i in 0..2 {
            app.dialog = Some(Dialog::Rename {
                path: dir.join(format!("n{i}.txt")),
                text: format!("m{i}"),
                error: None,
            });
            app.confirm();
        }
        app.apply(Action::Undo);
        settle(&ctx, &mut app);
        assert!(!app.redo.is_empty());

        // A fresh operation clears the redo stack.
        app.dialog = Some(Dialog::NewFolder {
            text: "fresh".into(),
            error: None,
        });
        app.confirm();
        assert!(app.redo.is_empty());
    }
}

#[cfg(test)]
mod openwith_tests {
    use super::*;

    fn settle(ctx: &egui::Context, app: &mut App) {
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(10));
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                app.poll(ui.ctx());
                app.draw(ui);
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn open_with_dialog_renders_its_states() {
        let dir = std::env::temp_dir().join(format!("ferry-ow-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("note.txt");
        std::fs::write(&path, "hi").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        app.apply(Action::OpenWith(path.clone()));
        settle(&ctx, &mut app);
        assert!(
            matches!(&app.dialog, Some(Dialog::OpenWith { path: p, .. }) if p == &path),
            "the dialog opened for the file"
        );

        // Inject the results: which apps the box has installed is not under test, and the
        // real gio thread may not have answered by now (the guard keeps its answer from
        // clobbering these).
        fn inject(app: &mut App, result: Result<(String, Vec<crate::openwith::App>), String>) {
            if let Some(Dialog::OpenWith { result: slot, .. }) = &mut app.dialog {
                *slot = Some(result);
            }
        }
        inject(&mut app, Ok(("text/plain".into(), vec![])));
        settle(&ctx, &mut app);
        let shown = match &app.dialog {
            Some(Dialog::OpenWith {
                result: Some(Ok((_, apps))),
                ..
            }) => apps.is_empty(),
            _ => false,
        };
        assert!(shown, "the empty state is shown");

        // A late answer for another file must not clobber the one shown.
        app.load_tx
            .send(Loaded::Apps {
                path: dir.join("other.txt"),
                result: Err("stale".into()),
            })
            .unwrap();
        settle(&ctx, &mut app);
        let kept = match &app.dialog {
            Some(Dialog::OpenWith {
                result: Some(Ok((_, apps))),
                ..
            }) => apps.is_empty(),
            _ => false,
        };
        assert!(kept, "the injected result survived the stale answer");
        inject(&mut app, Err("no gio here".into()));
        settle(&ctx, &mut app);
        assert!(matches!(
            &app.dialog,
            Some(Dialog::OpenWith {
                result: Some(Err(_)),
                ..
            })
        ));

        app.dialog = None;
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn write_dialog_lists_disks_and_refuses_the_system_disk() {
        let dir = std::env::temp_dir().join(format!("ferry-write-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let image = dir.join("arch.iso");
        std::fs::write(&image, "x").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        app.apply(Action::AskWrite(image.clone()));
        settle(&ctx, &mut app);
        assert!(
            matches!(&app.dialog, Some(Dialog::AskWrite { image: p, .. }) if p == &image),
            "the dialog opened for the image"
        );

        // Inject the candidates: which disks the machine has isn't under test. Assigned
        // directly, so the real scan's answer — whenever it lands — can't clobber them:
        // the guard only fills a dialog that is still waiting.
        let stick = Device {
            name: "TEST".into(),
            kind: devices::Kind::Usb,
            mount: None,
            block: Some("/dev/sdb".into()),
            disk: None,
            fstype: String::new(),
            size: 16_000_000_000,
            used: None,
            detail: String::new(),
            removable: true,
        };
        let system = Device {
            name: "SYSTEM".into(),
            kind: devices::Kind::Drive,
            mount: None,
            block: Some("/dev/sda".into()),
            disk: None,
            fstype: String::new(),
            size: 500_000_000_000,
            used: None,
            detail: String::new(),
            removable: false,
        };
        if let Some(Dialog::AskWrite { disks, .. }) = &mut app.dialog {
            *disks = vec![
                (stick.clone(), None),
                (system, Some("This disk runs the system.".into())),
            ];
        }
        settle(&ctx, &mut app);

        // Confirming on a refused disk starts nothing: the dialog is consumed, no job runs.
        if let Some(Dialog::AskWrite { cursor, .. }) = &mut app.dialog {
            *cursor = 1;
        }
        app.confirm();
        assert!(app.dialog.is_none(), "the refused confirm took the dialog");
        assert_eq!(app.busy, 0, "and started no job");

        // A late answer for another image must not fill this dialog's slot.
        app.dialog = Some(Dialog::AskWrite {
            image: image.clone(),
            disks: vec![(stick, None)],
            cursor: 0,
            typed: String::new(),
        });
        app.load_tx
            .send(Loaded::WriteDisks {
                path: dir.join("other.iso"),
                disks: vec![],
            })
            .unwrap();
        settle(&ctx, &mut app);
        assert!(matches!(
            &app.dialog,
            Some(Dialog::AskWrite { disks, .. }) if disks.len() == 1
        ));

        app.dialog = None;
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod monitor_tests {
    use super::*;
    use egui::{Pos2, RawInput};

    /// A frame at a known time: the once-a-second poll and the monitor's rate limit both run
    /// on the clock egui is given, and tests drive it by hand.
    fn timed_frame(ctx: &egui::Context, app: &mut App, time: f64) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 600.0))),
            time: Some(time),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            app.poll(ui.ctx());
            app.draw(ui);
        });
        // There is no GPU here to hand font textures to.
        out.textures_delta.clear();
    }

    /// Frames, advancing the clock, until `done` holds; false when it never does.
    fn until(
        ctx: &egui::Context,
        app: &mut App,
        mut time: f64,
        done: impl Fn(&App) -> bool,
    ) -> bool {
        for _ in 0..400 {
            time += 0.05;
            timed_frame(ctx, app, time);
            if done(app) {
                return true;
            }
            // The check and the reload both run on background threads.
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn fold_counts_and_follows_the_names() {
        let a = fold(["a", "bb", "c"].into_iter());
        assert_eq!(a.1, 3);
        // Order-free: the sorted listing and a raw read_dir must agree.
        assert_eq!(a, fold(["c", "bb", "a"].into_iter()));
        // One name changed, or one more entry: the fingerprint moves.
        assert_ne!(a, fold(["a", "bb", "d"].into_iter()));
        assert_ne!(a, fold(["a", "bb", "c", "c"].into_iter()));
    }

    #[test]
    fn a_folder_changed_elsewhere_reloads_and_keeps_the_selection() {
        let dir = std::env::temp_dir().join(format!("ferry-monitor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("gone"), "x").unwrap();
        std::fs::write(dir.join("keep"), "y").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        assert!(until(&ctx, &mut app, 0.0, |app| app.entries.len() == 2));
        app.select_path(&dir.join("keep"));

        // Another app deletes a file. The mtime check is told it already saw the change, so
        // only the names fold can catch it.
        std::fs::remove_file(dir.join("gone")).unwrap();
        app.tabs[0].dir_mtime = mtime(&dir);

        assert!(
            until(&ctx, &mut app, 2.5, |app| app.entries.len() == 1),
            "the folder reloaded itself"
        );
        assert!(app.selected.contains(&dir.join("keep")));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_check_that_answers_after_the_pane_moved_on_still_clears() {
        let dir = std::env::temp_dir().join(format!("ferry-monitor-moved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("inner")).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.join("inner"), None);
        assert!(until(&ctx, &mut app, 0.0, |app| app.loading.is_none()));
        // A look at the old folder is in flight while the pane already shows another one.
        app.tabs[0].cwd = dir.clone();
        app.tabs[0].checking = Some(dir.join("inner"));
        app.load_tx
            .send(Loaded::Check {
                path: dir.join("inner"),
                mtime: None,
                free: None,
                sig: None,
            })
            .unwrap();
        timed_frame(&ctx, &mut app, 0.5);
        assert_eq!(app.tabs[0].checking, None, "the pane gets watched again");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn monitoring_stays_off_when_the_setting_says_so() {
        let dir = std::env::temp_dir().join(format!("ferry-monitor-off-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("gone"), "x").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        app.monitor = false;
        assert!(until(&ctx, &mut app, 0.0, |app| app.entries.len() == 1));

        // The folder's mtime moves too: that alone used to reload it even with monitoring off.
        std::fs::remove_file(dir.join("gone")).unwrap();

        // Well past when monitoring would have reloaded: the folder stays as it was.
        assert!(until(&ctx, &mut app, 5.0, |app| app.entries.len() == 1));
        for _ in 0..40 {
            timed_frame(&ctx, &mut app, 7.0);
        }
        assert_eq!(app.entries.len(), 1, "monitoring is off");

        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod bulk_tests {
    use super::*;

    fn settle(ctx: &egui::Context, app: &mut App) {
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(10));
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                app.poll(ui.ctx());
                app.draw(ui);
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn bulk_rename_dialog_confirms_and_undoes_as_one() {
        let dir = std::env::temp_dir().join(format!("ferry-bulk-dialog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let names: Vec<PathBuf> = ["IMG_1.jpg", "IMG_2.jpg", "IMG_3.jpg"]
            .iter()
            .map(|n| dir.join(n))
            .collect();
        for name in &names {
            std::fs::write(name, "x").unwrap();
        }
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        // Open the dialog the way F2 does on a selection, then fill the fields as the
        // dialog itself would while the user types.
        app.apply(Action::AskBulkRename(names.clone()));
        let Some(Dialog::BulkRename { pattern, plan, .. }) = &mut app.dialog else {
            panic!("the dialog opened");
        };
        *pattern = "IMG".into();
        *plan = files::bulk_plan(&names, "IMG", "photo", false);
        assert_eq!(plan.as_ref().unwrap().len(), 3);

        // Confirm: the job renames on a background thread, so frames settle it.
        app.confirm();
        settle(&ctx, &mut app);
        for name in ["photo_1.jpg", "photo_2.jpg", "photo_3.jpg"] {
            assert!(dir.join(name).exists(), "{name} landed");
        }
        // The batch is one undo entry covering all three.
        assert_eq!(app.undo.len(), 1);
        assert!(matches!(
            &app.undo[0],
            Op::Rename { from, to } if from.len() == 3 && to.len() == 3
        ));

        // Undo puts every name back; redo takes them forward again.
        app.apply(Action::Undo);
        settle(&ctx, &mut app);
        for name in ["IMG_1.jpg", "IMG_2.jpg", "IMG_3.jpg"] {
            assert!(dir.join(name).exists(), "{name} restored");
        }
        app.apply(Action::Redo);
        settle(&ctx, &mut app);
        for name in ["photo_1.jpg", "photo_2.jpg", "photo_3.jpg"] {
            assert!(dir.join(name).exists(), "{name} re-applied");
        }

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_failed_batch_leaves_nothing_to_undo() {
        let dir = std::env::temp_dir().join(format!("ferry-bulk-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a"), "A").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);
        app.apply(Action::AskBulkRename(vec![dir.join("a")]));
        let Some(Dialog::BulkRename { plan, .. }) = &mut app.dialog else {
            panic!("the dialog opened");
        };
        *plan = Ok(vec![(dir.join("a"), dir.join("b"))]);
        // "b" appears after the preview: the batch refuses to replace it and rolls back.
        std::fs::write(dir.join("b"), "B").unwrap();
        app.confirm();
        settle(&ctx, &mut app);
        assert!(app.status.as_ref().is_some_and(|(_, bad)| *bad));
        assert!(app.undo.is_empty(), "nothing happened, so nothing to undo");
        assert_eq!(std::fs::read_to_string(dir.join("b")).unwrap(), "B");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_swap_undoes_and_redoes() {
        let dir = std::env::temp_dir().join(format!("ferry-bulk-swap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a"), "A").unwrap();
        std::fs::write(dir.join("b"), "B").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        // A regex swap: a → b and b → a in one batch.
        let names = vec![dir.join("a"), dir.join("b")];
        app.apply(Action::AskBulkRename(names.clone()));
        let Some(Dialog::BulkRename { plan, .. }) = &mut app.dialog else {
            panic!("the dialog opened");
        };
        *plan = Ok(vec![
            (dir.join("a"), dir.join("b")),
            (dir.join("b"), dir.join("a")),
        ]);
        app.confirm();
        settle(&ctx, &mut app);
        let read = |n: &str| std::fs::read_to_string(dir.join(n)).unwrap();
        assert_eq!((read("a"), read("b")), ("B".into(), "A".into()));

        // Each spot is taken, but by the other half of the swap: undo must still go ahead.
        app.apply(Action::Undo);
        settle(&ctx, &mut app);
        assert_eq!((read("a"), read("b")), ("A".into(), "B".into()));
        app.apply(Action::Redo);
        settle(&ctx, &mut app);
        assert_eq!((read("a"), read("b")), ("B".into(), "A".into()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod custom_action_tests {
    use super::*;

    fn settle(ctx: &egui::Context, app: &mut App) {
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(10));
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                app.poll(ui.ctx());
                app.draw(ui);
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn custom_actions_run_and_report_success_and_failure() {
        let root = std::env::temp_dir().join(format!("ferry-actions-run-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let work = root.join("work");
        let acts = root.join("actions");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&acts).unwrap();
        let file = work.join("report.txt");
        std::fs::write(&file, "hi").unwrap();
        std::fs::write(
            acts.join("stamp.action"),
            r#"{"name": "Stamp", "target": "file", "command": "touch %f.stamp"}"#,
        )
        .unwrap();
        std::fs::write(
            acts.join("fail.action"),
            r#"{"name": "Fail", "target": "any", "command": "echo oops >&2; exit 3"}"#,
        )
        .unwrap();

        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, work.clone(), None);
        // The injected actions dir is the whole test seam: nothing touches the real config.
        app.actions_dir = acts.clone();
        settle(&ctx, &mut app);
        app.scan_actions(0.0);
        assert_eq!(app.actions.len(), 2);
        // Definitions are sorted by name, so find the indices rather than assume them.
        let stamp = app.actions.iter().position(|d| d.name == "Stamp").unwrap();
        let fail = app.actions.iter().position(|d| d.name == "Fail").unwrap();

        app.apply(Action::RunCustom {
            index: stamp,
            paths: vec![file.clone()],
        });
        settle(&ctx, &mut app);
        assert!(work.join("report.txt.stamp").exists());
        assert!(
            app.status
                .as_ref()
                .is_some_and(|(msg, bad)| !*bad && msg.contains("Stamp")),
            "{:?}",
            app.status
        );

        // A failing command reports its last stderr line, flagged as an error.
        app.apply(Action::RunCustom {
            index: fail,
            paths: vec![file.clone()],
        });
        settle(&ctx, &mut app);
        assert!(
            app.status
                .as_ref()
                .is_some_and(|(msg, bad)| *bad && msg.contains("oops")),
            "{:?}",
            app.status
        );

        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(test)]
mod unlock_tests {
    use super::*;

    fn settle(ctx: &egui::Context, app: &mut App) {
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(10));
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                app.poll(ui.ctx());
                app.draw(ui);
            });
            out.textures_delta.clear();
        }
    }

    #[test]
    fn ask_unlock_opens_the_passphrase_dialog() {
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("ferry-unlock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);
        let device = devices::Device {
            name: "DATA".into(),
            kind: devices::Kind::Encrypted,
            mount: None,
            block: Some("/dev/sdb2".into()),
            disk: Some("/dev/sdb".into()),
            fstype: "crypto_LUKS".into(),
            size: 16_000_000_000,
            used: None,
            detail: tr("Encrypted"),
            removable: true,
        };
        app.apply(Action::AskUnlock(device));
        settle(&ctx, &mut app);
        match &app.dialog {
            Some(Dialog::Unlock { device, pass }) => {
                assert_eq!(device.name, "DATA");
                assert_eq!(device.block.as_deref(), Some("/dev/sdb2"));
                assert!(pass.is_empty(), "the field starts empty");
            }
            _ => panic!("expected the unlock dialog"),
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod anim_tests {
    use super::*;
    use egui::{Pos2, RawInput};

    fn timed_frame(ctx: &egui::Context, app: &mut App, time: f64) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 600.0))),
            time: Some(time),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            app.poll(ui.ctx());
            app.draw(ui);
        });
        out.textures_delta.clear();
    }

    /// A two-frame GIF, 150 ms per frame, looping: a 300 ms cycle, shorter than the window
    /// the test watches, so the frame change is bound to be seen.
    fn write_gif(path: &Path) {
        use image::RgbaImage;
        let frames: Vec<RgbaImage> = (0..2u8)
            .map(|i| RgbaImage::from_pixel(4, 3, image::Rgba([i * 60, 0, 0, 255])))
            .collect();
        let file = std::fs::File::create(path).unwrap();
        let mut encoder = image::codecs::gif::GifEncoder::new(file);
        encoder
            .encode_frames(frames.iter().map(|f| {
                image::Frame::from_parts(f.clone(), 0, 0, image::Delay::from_numer_denom_ms(150, 1))
            }))
            .unwrap();
        drop(encoder); // flush before the app reads the file back
    }

    #[test]
    fn the_previewed_animation_loads_and_advances() {
        let dir = std::env::temp_dir().join(format!(
            "ferry-anim-{:?}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let gif = dir.join("clip.gif");
        write_gif(&gif);

        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        let mut time = 0.0;
        // The listing loads on a background thread.
        for _ in 0..400 {
            time += 0.05;
            timed_frame(&ctx, &mut app, time);
            if app.entries.len() == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(app.entries.len(), 1);
        // Details zoomed past 150% is what turns playback on; the cursor picks the file.
        app.zoom_list = 2.0;
        app.cursor = Some(0);

        // The decode runs on its own thread: keep drawing until the frames land.
        let mut loaded = false;
        for _ in 0..400 {
            time += 0.05;
            timed_frame(&ctx, &mut app, time);
            if app.anim.as_ref().is_some_and(|a| a.path == gif) {
                loaded = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(loaded, "the GIF decode reached the app");
        let play = app.anim.as_ref().unwrap();
        assert_eq!(play.colors.len(), 2);
        let shown = play.shown;

        // Playback runs on the wall clock: the 300 ms cycle is shorter than the window, so a
        // working animation must show its other frame at some sample.
        let mut moved = false;
        for _ in 0..100 {
            time += 0.05;
            timed_frame(&ctx, &mut app, time);
            std::thread::sleep(Duration::from_millis(10));
            if app.anim.as_ref().is_some_and(|a| a.shown != shown) {
                moved = true;
                break;
            }
        }
        assert!(moved, "the animation advanced on its own");

        // Once no preview shows it, the frames are freed and the repaints stop.
        app.cursor = None;
        for _ in 0..3 {
            time += 0.05;
            timed_frame(&ctx, &mut app, time);
        }
        assert!(app.anim.is_none(), "an unseen animation is dropped");

        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod drop_tests {
    use super::*;
    use egui::{Pos2, RawInput, Rect, vec2};

    fn frame(ctx: &egui::Context, app: &mut App, events: Vec<Event>) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 600.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            app.poll(ui.ctx());
            app.draw(ui);
        });
        // There is no GPU here to hand font textures to.
        out.textures_delta.clear();
    }

    fn settle(ctx: &egui::Context, app: &mut App) {
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(10));
            frame(ctx, app, vec![]);
        }
    }

    /// Hands the app a drop as if another app had sent it over Wayland.
    fn drop_event(app: &mut App, dropped: crate::dnd::Dropped) {
        let (tx, rx) = std::sync::mpsc::channel();
        app.drop_rx = Some(rx);
        tx.send(crate::dnd::DropEvent::Dropped(dropped)).unwrap();
    }

    #[test]
    fn a_drop_of_paths_copies_them_in_without_overwriting() {
        let dir = std::env::temp_dir().join(format!("ferry-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join("src/a.txt"), "new").unwrap();
        std::fs::create_dir_all(dir.join("dst")).unwrap();
        std::fs::write(dir.join("dst/a.txt"), "old").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.join("dst"), None);
        settle(&ctx, &mut app);

        drop_event(
            &mut app,
            crate::dnd::Dropped {
                paths: vec![dir.join("src/a.txt")],
                links: vec![],
                text: String::new(),
            },
        );
        settle(&ctx, &mut app);
        app.answer_clash(Choice::KeepBoth);
        settle(&ctx, &mut app);
        assert_eq!(
            std::fs::read_to_string(dir.join("dst/a.txt")).unwrap(),
            "old",
            "the drop never overwrites"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("dst/a (1).txt")).unwrap(),
            "new"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_drop_of_text_asks_for_a_name_then_saves_it() {
        let dir = std::env::temp_dir().join(format!("ferry-drop-text-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        drop_event(
            &mut app,
            crate::dnd::Dropped {
                paths: vec![],
                links: vec![],
                text: "dropped text".into(),
            },
        );
        settle(&ctx, &mut app);
        assert!(
            matches!(&app.dialog, Some(Dialog::NewFile { content: Some(c), .. }) if c == "dropped text"),
            "the dialog opened with the dropped text as its content"
        );

        if let Some(Dialog::NewFile { text, .. }) = &mut app.dialog {
            *text = "note.txt".into();
        }
        app.confirm();
        assert_eq!(
            std::fs::read_to_string(dir.join("note.txt")).unwrap(),
            "dropped text"
        );
        app.close_editor();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn text_over_the_cap_is_refused() {
        let dir = std::env::temp_dir().join(format!("ferry-drop-big-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);
        drop_event(
            &mut app,
            crate::dnd::Dropped {
                paths: vec![],
                links: vec![],
                text: "x".repeat(crate::dnd::MAX_DROP + 1),
            },
        );
        settle(&ctx, &mut app);
        assert!(app.dialog.is_none());
        assert!(app.status.as_ref().is_some_and(|(_, bad)| *bad));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_drop_of_links_saves_shortcut_files() {
        let dir = std::env::temp_dir().join(format!("ferry-drop-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);

        drop_event(
            &mut app,
            crate::dnd::Dropped {
                paths: vec![],
                links: vec!["https://example.org/page".into()],
                text: String::new(),
            },
        );
        settle(&ctx, &mut app);
        assert_eq!(
            std::fs::read_to_string(dir.join("page.url")).unwrap(),
            "[InternetShortcut]\nURL=https://example.org/page\n"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod keymap_tests {
    use super::*;
    use crate::keys::KeyId;
    use egui::{Key, Modifiers, Pos2, RawInput, Rect, vec2};

    fn frame(ctx: &egui::Context, app: &mut App, events: Vec<Event>) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 600.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            app.poll(ui.ctx());
            app.draw(ui);
        });
        out.textures_delta.clear();
    }

    fn settle(ctx: &egui::Context, app: &mut App) {
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(10));
            frame(ctx, app, vec![]);
        }
    }

    fn chord(key: Key, m: Modifiers) -> Vec<Event> {
        vec![Event::Key {
            key,
            pressed: true,
            modifiers: m,
            physical_key: Some(key),
            repeat: false,
        }]
    }

    #[test]
    fn backspace_goes_back() {
        let dir = std::env::temp_dir().join(format!("ferry-keys-back-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("inner")).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None);
        settle(&ctx, &mut app);
        app.go(dir.join("inner"), None, true);
        settle(&ctx, &mut app);
        assert_eq!(app.cwd, dir.join("inner"));
        frame(&ctx, &mut app, chord(Key::Backspace, Modifiers::NONE));
        settle(&ctx, &mut app);
        assert_eq!(app.cwd, dir, "Backspace went back");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rebound_chord_navigates() {
        let dir = std::env::temp_dir().join(format!("ferry-keys-app-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("inner")).unwrap();
        // keys.toml is read from beside the settings file.
        let settings = dir.join("settings.json");
        std::fs::write(&settings, "{}").unwrap();
        let keys_file = dir.join("keys.toml");
        std::fs::write(&keys_file, "[keys]\n\"up\" = \"ctrl+u\"\n").unwrap();

        let ctx = egui::Context::default();
        // The app opens inside "inner", so going "up" lands in dir.
        let mut app = App::new(&ctx, dir.join("inner"), None).with_settings(settings.clone());
        settle(&ctx, &mut app);
        assert!(
            app.keys
                .chord("up")
                .is_some_and(|c| c.ctrl && c.key == KeyId::U),
            "keys.toml was applied"
        );

        // Ctrl+U is now "parent folder"; before the rebind Alt+Up was.
        frame(
            &ctx,
            &mut app,
            chord(
                Key::U,
                Modifiers {
                    command: true,
                    ..Modifiers::default()
                },
            ),
        );
        settle(&ctx, &mut app);
        assert_eq!(app.cwd, dir, "Ctrl+U went up to the parent");

        // Alt+Up no longer navigates.
        frame(
            &ctx,
            &mut app,
            chord(
                Key::ArrowUp,
                Modifiers {
                    alt: true,
                    ..Modifiers::default()
                },
            ),
        );
        settle(&ctx, &mut app);
        assert_eq!(app.cwd, dir, "Alt+Up is no longer bound");

        std::fs::remove_dir_all(&dir).unwrap();
        let _ = std::fs::remove_file(&keys_file);
    }

    #[test]
    fn a_bad_keys_file_warns_but_keeps_working() {
        let dir = std::env::temp_dir().join(format!("ferry-keys-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let keys_file = dir.join("keys.toml");
        std::fs::write(&keys_file, "\"nope\" = \"f9\"\n").unwrap();
        let settings = dir.join("settings.json");
        std::fs::write(
            &settings,
            serde_json::to_string(&serde_json::json!({})).unwrap(),
        )
        .unwrap();

        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.clone(), None).with_settings(settings);
        settle(&ctx, &mut app);
        assert!(
            app.keys
                .warnings
                .iter()
                .any(|w| w.contains("unknown action")),
            "the bad line warned: {:?}",
            app.keys.warnings
        );
        assert!(
            app.keys.chord("open").is_some(),
            "the defaults still answer"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// Browsing GVfs locations through a stubbed `gio`: the listing arrives, the pane turns
/// read-only, and disk operations refuse the URIs.
#[cfg(test)]
mod gvfs_tests {
    use super::*;
    use egui::{Pos2, RawInput};

    fn frame(ctx: &egui::Context, app: &mut App) {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 600.0))),
            events: vec![],
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            app.poll(ui.ctx());
            app.draw(ui);
        });
        out.textures_delta.clear();
    }

    fn settle(ctx: &egui::Context, app: &mut App) {
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(10));
            frame(ctx, app);
        }
    }

    /// A stub `gio` that answers one fixed listing and refuses everything else, so the test
    /// never touches a network share.
    fn stub(root: &Path) -> PathBuf {
        let script = root.join("gio-stub.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\nif [ \"$5\" = \"smb://server/share\" ]; then\n  printf 'smb://server/share/documents\\t-\\t(directory)\\nsmb://server/share/notes.txt\\t4096\\t(regular)\\n'\nelse\n  echo \"gio: $5: not handled by the stub\" >&2\n  exit 1\nfi\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        script
    }

    #[test]
    fn lists_a_share_and_refuses_writes() {
        let root = std::env::temp_dir().join(format!("ferry-gvfs-app-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let gio = stub(&root);

        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, root.clone(), None);
        app.gio_bin = gio.to_string_lossy().into_owned();
        settle(&ctx, &mut app);

        app.apply(Action::Go(PathBuf::from("smb://server/share")));
        settle(&ctx, &mut app);
        assert_eq!(app.uri.as_deref(), Some("smb://server/share"));
        assert_eq!(app.cwd.to_string_lossy(), "smb://server/share");
        assert_eq!(app.entries.len(), 2);
        assert_eq!(
            app.entries[0].path,
            PathBuf::from("smb://server/share/documents")
        );
        assert!(app.entries[0].is_dir);
        assert_eq!(app.entries[1].size, 4096);

        // Writes refuse up front, with the read-only message and no dialog.
        app.apply(Action::AskNewFolder);
        settle(&ctx, &mut app);
        assert!(app.dialog.is_none());
        assert!(
            app.status
                .as_ref()
                .is_some_and(|(msg, bad)| *bad && msg == "Read-only network view"),
            "{:?}",
            app.status
        );

        // Routes that skip `apply`: a drop from another app into the network view, and a
        // paste whose destination is a network folder (the other split pane's).
        let file = root.join("local.txt");
        std::fs::write(&file, "x").unwrap();
        let read_only = |app: &App| {
            app.status
                .as_ref()
                .is_some_and(|(msg, bad)| *bad && msg == "Read-only network view")
        };
        app.status = None;
        app.accept_drop(crate::dnd::Dropped {
            paths: vec![],
            links: vec!["https://example.org/x".into()],
            text: String::new(),
        });
        assert!(read_only(&app) && app.busy == 0);
        app.status = None;
        app.paste_into(
            vec![file.clone()],
            PathBuf::from("smb://server/share"),
            false,
        );
        assert!(
            read_only(&app) && app.transfers.is_empty(),
            "{:?}",
            app.status
        );

        // Opening a folder inside the share asks gio again; the stub refuses it and the
        // pane keeps showing the share.
        app.apply(Action::Go(PathBuf::from("smb://server/share/documents")));
        settle(&ctx, &mut app);
        assert_eq!(app.cwd.to_string_lossy(), "smb://server/share");
        assert!(
            app.status
                .as_ref()
                .is_some_and(|(msg, bad)| *bad && msg.contains("not handled by the stub")),
            "{:?}",
            app.status
        );

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_pasted_uri_is_refused_even_on_disk() {
        let root = std::env::temp_dir().join(format!("ferry-gvfs-paste-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, root.clone(), None);
        settle(&ctx, &mut app);
        app.clip = Some(Clip {
            paths: vec![PathBuf::from("smb://server/share/notes.txt")],
            cut: false,
            text: String::new(),
        });
        app.apply(Action::Paste);
        settle(&ctx, &mut app);
        assert!(
            app.status
                .as_ref()
                .is_some_and(|(msg, bad)| *bad && msg == "Read-only network view"),
            "{:?}",
            app.status
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(test)]
mod transfer_tests {
    use super::*;
    use egui_kittest::kittest::Queryable;

    fn settle(ctx: &egui::Context, app: &mut App) {
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(10));
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                app.poll(ui.ctx());
                app.draw(ui);
            });
            out.textures_delta.clear();
        }
    }

    /// src/ and dst/ both holding 0.txt to 3.txt, with dst/ on screen.
    fn clashing(name: &str) -> (egui::Context, App, PathBuf, Vec<PathBuf>) {
        let dir = std::env::temp_dir().join(format!("ferry-app-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["src", "dst"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
            for i in 0..4 {
                std::fs::write(dir.join(format!("{sub}/{i}.txt")), sub).unwrap();
            }
        }
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, dir.join("dst"), None);
        settle(&ctx, &mut app);
        let paths = (0..4).map(|i| dir.join(format!("src/{i}.txt"))).collect();
        (ctx, app, dir, paths)
    }

    #[test]
    fn taken_names_are_asked_about_one_by_one_or_all_at_once() {
        let (ctx, mut app, dir, paths) = clashing("clash");
        app.paste(paths.clone(), false);
        settle(&ctx, &mut app);
        assert!(matches!(&app.dialog, Some(Dialog::Clash { question, .. })
            if question.clashes.len() == 4));
        app.answer_clash(Choice::Skip);
        if let Some(Dialog::Clash { choices, all, .. }) = &mut app.dialog {
            assert_eq!(choices.len(), 1, "the next one is asked about");
            *all = true;
        }
        app.answer_clash(Choice::KeepBoth);
        settle(&ctx, &mut app);
        assert!(app.dialog.is_none() && app.transfers.is_empty());
        assert!(!dir.join("dst/0 (1).txt").exists());
        for i in 1..4 {
            assert!(dir.join(format!("dst/{i} (1).txt")).exists());
        }
        assert_eq!(app.entries.len(), 7, "the folder shows them");

        // Closing the question cancels, and there is nothing new to undo.
        let undo = app.undo.len();
        app.paste(paths, true);
        settle(&ctx, &mut app);
        app.dialog = None;
        settle(&ctx, &mut app);
        assert!(app.transfers.is_empty() && app.undo.len() == undo);
        assert!(dir.join("src/0.txt").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn quitting_during_a_transfer_asks_and_cleans_up() {
        let (ctx, mut app, dir, _) = clashing("quit");
        std::fs::create_dir(dir.join("new")).unwrap();
        std::fs::write(dir.join("new/f"), "f").unwrap();
        app.paste_into(vec![dir.join("new")], dir.join("dst"), true);
        app.transfers[0].progress.toggle_pause();
        // The pause may land after so small a move is done; only a waiting one is of interest.
        settle(&ctx, &mut app);
        if !app.transfers.is_empty() {
            app.quit();
            assert!(!app.allow_close && matches!(app.dialog, Some(Dialog::StopTransfers)));
            app.confirm();
            settle(&ctx, &mut app);
            assert!(app.allow_close && app.transfers.is_empty());
            assert!(dir.join("new/f").exists());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_half_undone_move_keeps_the_rest_to_undo() {
        let (_, mut app, dir, _) = clashing("half");
        let p = |s: &str| PathBuf::from(s);
        let op = Op::Move {
            from: vec![p("/a/1"), p("/a/2")],
            to: vec![p("/b/1"), p("/b/2")],
            replaced: vec![],
        };
        let report = transfer::Report {
            moved: vec![(p("/b/2"), p("/a/2"))],
            ..Default::default()
        };
        app.reversed(true, op, &report);
        assert!(matches!(&app.undo[..], [Op::Move { from, to, .. }]
            if from == &[p("/a/1")] && to == &[p("/b/1")]));
        assert!(matches!(&app.redo[..], [Op::Move { from, to, .. }]
            if from == &[p("/a/2")] && to == &[p("/b/2")]));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_transfer_card_pauses_and_cancels() {
        let progress = Arc::new(transfer::Progress::default());
        let mut t = Transfer {
            id: 1,
            title: "Copying a to b".into(),
            progress: progress.clone(),
            started: Instant::now(),
            asking: false,
            sample: (Instant::now(), 0, 0.0),
            reverses: None,
        };
        assert!(!t.shown(), "a quick copy shows no panel");
        t.started -= Duration::from_secs(1);
        assert!(t.shown());
        let mut harness = egui_kittest::Harness::builder()
            .with_size(vec2(500.0, 120.0))
            .allow_missing_glyphs()
            .build_ui(move |ui| {
                let p = Theme::new(ui.ctx()).palette;
                t.card(ui, &p);
            });
        harness.get_by_label("Pause").click();
        harness.run();
        assert!(progress.paused());
        harness.get_by_label("Resume").click();
        harness.run();
        assert!(!progress.paused());
        harness.get_by_label("Cancel").click();
        harness.run();
        assert!(progress.cancelled());
    }

    #[test]
    fn times_to_go_read_naturally() {
        assert_eq!(duration(3), "5 s");
        assert_eq!(duration(61), "2 min");
        assert_eq!(duration(3 * 3600 + 120), "3 h 2 min");
    }
}
