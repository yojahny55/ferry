// Dragging files between Ferry and other apps (a browser, a chat, another file manager), on
// Wayland only: winit, under egui, handles neither half.
//
// Dragging out: this module binds its own seat, pointer and data device on a private event
// queue, remembers the serial of the last button press (the compositor only starts a drag for
// the press that is still held), and serves the dragged files as text/uri-list, which browsers
// and file managers take as dropped files.
//
// Dragging in: the same data device receives drops from other apps — one device per seat is
// the whole protocol's rule, and the events this module used to ignore were them. On enter the
// offer's mime types are chosen (paths first, then plain text), on drop the data is read from
// a pipe and sent to the app as a `Dropped`. The device also advertises selection offers
// (other clients' copy/paste); Ferry never accepts them, it only destroys the stale offers.
//
// The connection belongs to winit, which frees it when the window closes. So the event thread
// is stopped and joined while the window still exists (see `shutdown`, called from the app's
// on_exit), and the objects made here are never destroyed: destroying them after winit has
// freed the connection reads freed memory, which crashed Ferry on quit in 0.1.0.

use std::io::{Read, Write};
use std::mem::ManuallyDrop;
use std::os::fd::{AsRawFd, FromRawFd};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_data_device::{self, WlDataDevice};
use wayland_client::protocol::wl_data_device_manager::{DndAction, WlDataDeviceManager};
use wayland_client::protocol::wl_data_offer::{self, WlDataOffer};
use wayland_client::protocol::wl_data_source::{self, WlDataSource};
use wayland_client::protocol::wl_pointer::{self, WlPointer};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, event_created_child,
};

/// The most a drop is read: plenty for a list of files or a pasted note, and small enough
/// that saving dropped text as a file never stalls the window. Text over it is refused.
pub const MAX_DROP: usize = 4 * 1024 * 1024;

/// What another app dropped onto Ferry. Paths are the dragged files (from text/uri-list),
/// links the dragged non-file URIs kept as text, and text the plain text when there were no
/// paths. What Ferry does with them is the app's business.
#[derive(Debug, Clone)]
pub struct Dropped {
    pub paths: Vec<PathBuf>,
    pub links: Vec<String>,
    pub text: String,
}

/// What the pump thread tells the app about drops: a drag entering or leaving (for hover
/// feedback), or a drop that was read.
#[derive(Debug, Clone)]
pub enum DropEvent {
    Enter,
    Leave,
    Dropped(Dropped),
}

struct Shared {
    /// Serial of the last pointer button press on our window.
    serial: Option<u32>,
    /// What a drop target receives: one file:// URI per line.
    uris: String,
    /// The sender for the drop events read on the pump thread.
    drop_tx: Sender<DropEvent>,
    /// Wakes the UI when a drop event arrives, so the hover tint and the status show without
    /// waiting for the next key or mouse move. Set once, when the app wires itself in.
    repaint: Option<eframe::egui::Context>,
}

struct State {
    shared: Arc<Mutex<Shared>>,
    /// The offer just introduced by `data_offer`, with the mime types gathered so far. It is
    /// a drag offer once `enter` names it; until then it may still become a selection offer.
    pending: Option<(WlDataOffer, Vec<String>)>,
    /// The drag in progress: its offer and the mimes to read it as, fixed when it entered.
    drag: Option<(WlDataOffer, Vec<String>)>,
    /// The serial of the last `enter`, which `accept` must quote back.
    drag_serial: u32,
    /// Selection offers made to this device (other clients' clipboard). Ferry never accepts
    /// them, but they must not pile up: the previous one is destroyed when a new one arrives.
    selection: Option<WlDataOffer>,
    /// The mouse, while there is one: its presses start drags.
    pointer: Option<WlPointer>,
}

/// The objects this module made on winit's connection; never dropped (see the top of the file).
struct Wayland {
    conn: Connection,
    qh: QueueHandle<State>,
    manager: WlDataDeviceManager,
    device: WlDataDevice,
    surface: WlSurface,
}

pub struct Dnd {
    wl: ManuallyDrop<Wayland>,
    shared: Arc<Mutex<Shared>>,
    drop_rx: Option<Receiver<DropEvent>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// The mime types a drop is read as, in preference order: paths first, then plain text.
/// Whatever the source does not offer simply isn't in the list.
pub fn pick_mimes(offers: &[String]) -> Vec<String> {
    let mut mimes = Vec::new();
    for want in ["text/uri-list", "text/plain"] {
        if offers.iter().any(|o| o == want) {
            mimes.push(want.to_string());
        }
    }
    mimes
}

/// What a drop turned out to be: files to copy in, text to save, or links to keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropKind {
    Paths,
    Text,
    Links,
}

pub fn classify(dropped: &Dropped) -> DropKind {
    if !dropped.paths.is_empty() {
        DropKind::Paths
    } else if !dropped.text.trim().is_empty() {
        DropKind::Text
    } else {
        DropKind::Links
    }
}

/// Parses a text/uri-list payload: one URI per line, `#`-comments skipped, CRLF or LF
/// terminated. `file://` URIs become paths (percent-decoded); every other scheme stays a
/// link, kept as text — Ferry never fetches what was dragged.
pub fn parse_uri_list(text: &str) -> (Vec<PathBuf>, Vec<String>) {
    let mut paths = Vec::new();
    let mut links = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("file://")
            && let Ok(decoded) = percent_decode(rest)
        {
            let path = PathBuf::from(decoded.as_str());
            if path.is_absolute() {
                paths.push(path);
                continue;
            }
        }
        links.push(line.to_string());
    }
    (paths, links)
}

/// A file name for a dragged link: the URL's last path segment, minus query and fragment.
/// It always ends in `.url`, so desktops recognise it as a shortcut, and never starts with a dot.
/// The link is never fetched — Ferry only writes the address down.
pub fn shortcut_name(url: &str) -> String {
    // Query and fragment go first: "photo.jpg?v=2#x" is named after "photo.jpg".
    let base = url
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("");
    // Never a hidden name: a link ending in "/.zshenv" must not become a file a shell runs at
    // startup. A long one is cut on a character boundary to stay well inside NAME_MAX.
    let base: String = base.trim_start_matches('.').chars().take(120).collect();
    if base.is_empty() {
        return "link.url".to_string();
    }
    // Always .url, even for "photo.jpg": the file holds a link, not the photo.
    format!("{base}.url")
}

/// Percent-decodes a URI fragment: `%XX` becomes the byte it names. Anything that is not a
/// valid escape stays as written; the result is lossy UTF-8, which is the best a file name
/// can hope for anyway.
fn percent_decode(s: &str) -> Result<String, String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && bytes[i + 1].is_ascii_hexdigit()
            && bytes[i + 2].is_ascii_hexdigit()
        {
            let hi = (bytes[i + 1] as char).to_digit(16).unwrap();
            let lo = (bytes[i + 2] as char).to_digit(16).unwrap();
            out.push((hi << 4 | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "invalid UTF-8 in URI".to_string())
}

impl Dnd {
    /// Sets up dragging out and drops in for the window behind `handles`; `None` outside
    /// Wayland.
    pub fn new(handles: &(impl HasDisplayHandle + HasWindowHandle)) -> Option<Self> {
        let RawDisplayHandle::Wayland(display) = handles.display_handle().ok()?.as_raw() else {
            return None;
        };
        let RawWindowHandle::Wayland(window) = handles.window_handle().ok()?.as_raw() else {
            return None;
        };
        // Safety: the pointers come from the live window. Everything here stops using them
        // before it goes away: `shutdown` runs while the window still exists.
        let backend = unsafe {
            wayland_backend::client::Backend::from_foreign_display(display.display.as_ptr().cast())
        };
        let conn = Connection::from_backend(backend);
        let surface_id = unsafe {
            wayland_backend::client::ObjectId::from_ptr(
                WlSurface::interface(),
                window.surface.as_ptr().cast(),
            )
        }
        .ok()?;
        let surface = WlSurface::from_id(&conn, surface_id).ok()?;

        let (globals, queue) = registry_queue_init::<State>(&conn).ok()?;
        let qh = queue.handle();
        let seat: WlSeat = globals.bind(&qh, 1..=7, ()).ok()?;
        let manager: WlDataDeviceManager = globals.bind(&qh, 3..=3, ()).ok()?;
        let device = manager.get_data_device(&seat, &qh, ());

        let (drop_tx, drop_rx) = channel();
        let shared = Arc::new(Mutex::new(Shared {
            serial: None,
            uris: String::new(),
            drop_tx,
            repaint: None,
        }));
        let mut state = State {
            shared: shared.clone(),
            pending: None,
            drag: None,
            drag_serial: 0,
            selection: None,
            pointer: None,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("ferry-dnd".into())
                .spawn(move || pump(queue, &mut state, &stop))
                .ok()?
        };
        Some(Dnd {
            wl: ManuallyDrop::new(Wayland {
                conn,
                qh,
                manager,
                device,
                surface,
            }),
            shared,
            drop_rx: Some(drop_rx),
            stop,
            thread: Some(thread),
        })
    }

    /// Lets the pump thread wake the UI when a drop event arrives, and hands over the
    /// receiving end of those events. The receiver can only be taken once.
    pub fn attach(&mut self, ctx: &eframe::egui::Context) -> Option<Receiver<DropEvent>> {
        self.shared.lock().unwrap().repaint = Some(ctx.clone());
        self.drop_rx.take()
    }

    /// Stops the event thread and waits for it. Call while the window still exists.
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    /// Hands a drag of `paths` to the compositor. Must happen while the button that began the
    /// drag is still held.
    pub fn start(&self, paths: &[PathBuf]) -> Result<(), String> {
        let serial = {
            let mut shared = self.shared.lock().unwrap();
            shared.uris = uri_list(paths);
            shared.serial.ok_or("no pointer press seen yet")?
        };
        let wl = &self.wl;
        let source = wl.manager.create_data_source(&wl.qh, ());
        source.offer("text/uri-list".into());
        if source.version() >= 3 {
            source.set_actions(DndAction::Copy);
        }
        wl.device
            .start_drag(Some(&source), &wl.surface, None, serial);
        wl.conn.flush().map_err(|e| e.to_string())
    }
}

impl Drop for Dnd {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Dispatches this module's events until told to stop or the connection fails. It waits on
/// the socket at most 100 ms at a time, so a stop request is noticed promptly; a plain
/// `blocking_dispatch` would sit in the socket until winit had already freed the connection.
fn pump(mut queue: EventQueue<State>, state: &mut State, stop: &AtomicBool) {
    while !stop.load(Ordering::Relaxed) {
        if queue.dispatch_pending(state).is_err() {
            break;
        }
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let mut poll = libc::pollfd {
            fd: guard.connection_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // Safety: one valid pollfd for the duration of the call.
        let ready = unsafe { libc::poll(&mut poll, 1, 100) } > 0;
        // Dropping the guard without reading cancels this read, as libwayland requires.
        if ready && guard.read().is_err() {
            break;
        }
    }
    // Never drop the queue: its last reference would destroy objects on winit's connection.
    std::mem::forget(queue);
}

/// text/uri-list: CRLF-terminated file:// URIs.
pub fn uri_list(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|p| crate::files::file_uri(p) + "\r\n")
        .collect()
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        state: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        // Asking for a pointer the seat doesn't have is a protocol error that ends the program,
        // and a mouse can be plugged in later.
        if let wl_seat::Event::Capabilities { capabilities } = event {
            let has =
                matches!(capabilities, WEnum::Value(c) if c.contains(wl_seat::Capability::Pointer));
            if has && state.pointer.is_none() {
                state.pointer = Some(seat.get_pointer(qh, ()));
            } else if !has
                && let Some(pointer) = state.pointer.take()
                && pointer.version() >= 3
            {
                pointer.release();
            }
        }
    }
}

impl Dispatch<WlDataDeviceManager, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlDataDeviceManager,
        _: <WlDataDeviceManager as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlPointer, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Button {
            serial,
            state: WEnum::Value(wl_pointer::ButtonState::Pressed),
            ..
        } = event
        {
            state.shared.lock().unwrap().serial = Some(serial);
        }
    }
}

impl Dispatch<WlDataDevice, ()> for State {
    fn event(
        state: &mut Self,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        conn: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let (tx, repaint) = {
            let shared = state.shared.lock().unwrap();
            (shared.drop_tx.clone(), shared.repaint.clone())
        };
        match event {
            // A new offer arrives for either a drag (enter follows) or the selection. Its
            // mime types come as offer events until one of those names it.
            wl_data_device::Event::DataOffer { id } => {
                state.pending = Some((id, Vec::new()));
            }
            // The drag entered our surface: fix what a drop would be read as, now, while the
            // mime list is complete.
            wl_data_device::Event::Enter { serial, id, .. } => {
                if let Some((offer, mimes)) = state.pending.take() {
                    let offer = id.unwrap_or(offer);
                    state.drag_serial = serial;
                    let mimes = pick_mimes(&mimes);
                    state.drag = Some((offer, mimes.clone()));
                    if let Some(ctx) = &repaint {
                        ctx.request_repaint();
                    }
                    let _ = tx.send(DropEvent::Enter);
                }
            }
            wl_data_device::Event::Leave => {
                state.drag = None;
                if let Some(ctx) = &repaint {
                    ctx.request_repaint();
                }
                let _ = tx.send(DropEvent::Leave);
            }
            // The drop landed: read the first preferred mime through a pipe. The blocking
            // read must not happen here — the source only starts writing once our requests
            // are flushed, so reading inside the dispatch would deadlock the queue. A small
            // thread does it instead and reports back over the channel.
            wl_data_device::Event::Drop => {
                let Some((offer, mimes)) = state.drag.take() else {
                    return;
                };
                let Some(mime) = mimes.first().cloned() else {
                    return;
                };
                if let Err(e) = read_drop(conn, &offer, state.drag_serial, mime, tx, repaint) {
                    eprintln!("ferry: drop not read: {e}");
                }
            }
            // Another client's clipboard. Ferry has no use for it; the offer must not pile
            // up, so the previous one goes when a new one is advertised.
            wl_data_device::Event::Selection { id } => {
                if state
                    .pending
                    .as_ref()
                    .is_some_and(|(o, _)| id.as_ref().is_none_or(|n| o.id() == n.id()))
                {
                    state.pending = None;
                }
                if let Some(old) = state.selection.take() {
                    old.destroy();
                }
                state.selection = id;
            }
            _ => {}
        }
    }

    event_created_child!(State, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

/// Asks for `mime` through a pipe, accepts it, and reads the payload on a thread of its own
/// (see the Drop arm). The offer is never destroyed, like every object here.
fn read_drop(
    conn: &Connection,
    offer: &WlDataOffer,
    serial: u32,
    mime: String,
    tx: Sender<DropEvent>,
    repaint: Option<eframe::egui::Context>,
) -> Result<(), String> {
    let (read_fd, write_fd): (std::os::fd::OwnedFd, std::os::fd::OwnedFd) = {
        let mut fds = [0 as libc::c_int; 2];
        // Safety: two valid ints for the duration of the call.
        let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) };
        if rc != 0 {
            return Err("pipe failed".into());
        }
        // Safety: the raw fds are fresh and owned by no one yet.
        unsafe {
            (
                std::os::fd::OwnedFd::from_raw_fd(fds[0]),
                std::os::fd::OwnedFd::from_raw_fd(fds[1]),
            )
        }
    };
    // The compositor dups the write end; ours goes away once the request is sent, so the
    // reader sees EOF as soon as the source is done. The fd rides out with the flush below,
    // so it must outlive this call.
    // Safety: the pipe is alive until the flush.
    let borrowed = unsafe { std::os::fd::BorrowedFd::borrow_raw(write_fd.as_raw_fd()) };
    offer.receive(mime.clone(), borrowed);
    offer.accept(serial, Some(mime.clone()));
    if offer.version() >= 3 {
        offer.set_actions(DndAction::Copy, DndAction::Copy);
    }
    conn.flush().map_err(|e| e.to_string())?;
    drop(write_fd);
    // The offer outlives this call: the proxy is reference-counted, and like every object
    // here it is never destroyed.
    let offer = offer.clone();
    std::thread::Builder::new()
        .name("ferry-drop".into())
        .spawn(move || {
            let file = std::fs::File::from(read_fd);
            let mut data = Vec::new();
            // One byte over the cap is enough to tell that it was too large.
            let _ = file.take(MAX_DROP as u64 + 1).read_to_end(&mut data);
            let text = String::from_utf8_lossy(&data).into_owned();
            let (paths, links) = if mime == "text/uri-list" {
                parse_uri_list(&text)
            } else {
                (Vec::new(), Vec::new())
            };
            let text = if mime == "text/plain" {
                text
            } else {
                String::new()
            };
            if let Some(ctx) = &repaint {
                ctx.request_repaint();
            }
            let _ = tx.send(DropEvent::Dropped(Dropped { paths, links, text }));
            offer.finish();
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
}

impl Dispatch<WlDataOffer, ()> for State {
    fn event(
        state: &mut Self,
        offer: &WlDataOffer,
        event: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // Only the offer just introduced by data_offer gets its mimes gathered; the rest
        // (a stale selection offer, say) are ignored.
        if state
            .pending
            .as_ref()
            .is_none_or(|(pending, _)| pending.id() != offer.id())
        {
            return;
        }
        if let wl_data_offer::Event::Offer { mime_type, .. } = event
            && let Some((_, mimes)) = state.pending.as_mut()
        {
            mimes.push(mime_type);
        }
    }
}

impl Dispatch<WlDataSource, ()> for State {
    fn event(
        state: &mut Self,
        source: &WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_data_source::Event::Send { fd, .. } => {
                let uris = state.shared.lock().unwrap().uris.clone();
                let _ = std::fs::File::from(fd).write_all(uris.as_bytes());
            }
            wl_data_source::Event::Cancelled | wl_data_source::Event::DndFinished => {
                source.destroy()
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_list_is_crlf_terminated_and_encoded() {
        let list = uri_list(&[
            PathBuf::from("/home/a/My Photo.jpg"),
            PathBuf::from("/tmp/b"),
        ]);
        assert_eq!(list, "file:///home/a/My%20Photo.jpg\r\nfile:///tmp/b\r\n");
    }

    #[test]
    fn parse_uri_list_decodes_files_and_keeps_other_schemes() {
        let text = "# a comment\r\nfile:///home/a/My%20Photo.jpg\nfile:///tmp/caf%C3%A9.txt\r\n\
                    \nhttps://example.org/page\nftp://host/x\n";
        let (paths, links) = parse_uri_list(text);
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/home/a/My Photo.jpg"),
                PathBuf::from("/tmp/café.txt"),
            ]
        );
        assert_eq!(links, vec!["https://example.org/page", "ftp://host/x"]);
    }

    #[test]
    fn parse_uri_list_skips_comments_and_blank_lines() {
        let (paths, links) = parse_uri_list("\n#comment\r\n\r\nfile:///x\r\n");
        assert_eq!(paths, vec![PathBuf::from("/x")]);
        assert!(links.is_empty());
    }

    #[test]
    fn parse_uri_list_keeps_relative_file_uris_as_links() {
        let (paths, links) = parse_uri_list("file://relative/x\nfile:///ok\n");
        assert_eq!(paths, vec![PathBuf::from("/ok")]);
        assert_eq!(links, vec!["file://relative/x"]);
    }

    #[test]
    fn shortcut_name_takes_the_last_segment() {
        assert_eq!(shortcut_name("https://example.org/page"), "page.url");
        assert_eq!(
            shortcut_name("https://example.org/photo.jpg?v=2#x"),
            "photo.jpg.url"
        );
        assert_eq!(shortcut_name("https://example.org/"), "example.org.url");
        // A crafted link can't plant a dotfile a shell would run.
        assert_eq!(shortcut_name("http://e/x;id;/.zshenv"), "zshenv.url");
        assert_eq!(shortcut_name("http://e/.."), "link.url");
        assert!(shortcut_name(&format!("http://e/{}", "é".repeat(500))).len() < 255);
        assert_eq!(shortcut_name("ftp://host/x/"), "x.url");
    }

    #[test]
    fn pick_mimes_prefers_paths_then_text() {
        assert_eq!(
            pick_mimes(&["text/plain".into(), "text/uri-list".into()]),
            vec!["text/uri-list".to_string(), "text/plain".to_string()]
        );
        assert_eq!(
            pick_mimes(&["image/png".into(), "text/plain".into()]),
            vec!["text/plain".to_string()]
        );
        assert!(pick_mimes(&["image/png".into()]).is_empty());
    }

    #[test]
    fn classify_orders_paths_text_links() {
        let empty = Dropped {
            paths: Vec::new(),
            links: Vec::new(),
            text: String::new(),
        };
        assert_eq!(classify(&empty), DropKind::Links);
        assert_eq!(
            classify(&Dropped {
                text: "  ".into(),
                ..empty.clone()
            }),
            DropKind::Links
        );
        assert_eq!(
            classify(&Dropped {
                text: "hi".into(),
                ..empty.clone()
            }),
            DropKind::Text
        );
        assert_eq!(
            classify(&Dropped {
                paths: vec![PathBuf::from("/x")],
                text: "hi".into(),
                ..empty
            }),
            DropKind::Paths
        );
    }
}
