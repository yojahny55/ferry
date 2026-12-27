# Changelog

All notable changes to Ferry are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and Ferry uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.6.0] - 2026-12-27

### Added

- Copies and moves show their progress in a panel above the status bar: how far, how fast, the
  time left, and buttons to pause or cancel. Ones on the same drive take turns, and quitting
  meanwhile asks first.
- Pasting or dropping onto a name that is taken asks whether to keep both, replace the existing
  one (it goes to the trash) or skip, for one item or all of them.

### Changed

- Many small files copy several at a time: pasting 1,000 selected files takes 30 ms instead of
  550. Copies within a Btrfs or XFS disk stay instant.
- On USB and other removable drives a copy is done when the drive has it, not when it is in memory.
- An unfinished copy keeps a hidden name and is removed when it fails or is cancelled. A move
  deletes the original only once its copy is complete, and keeps it if it changed meanwhile.
- One unreadable file no longer stops the rest of a copy, and what did arrive can be undone.

### Fixed

- Undoing a delete: files come back from the trash.
- With the split view on, reloading the pane that isn't active could show its files in the other
  pane, or switch to another pane or tab.
- Starting without a mouse or touchpad connected crashed.

## [0.5.0] - 2026-12-21

### Added

- A columns (Miller) view: Ctrl+3 or the toolbar toggle shows the folder and its subfolders side
  by side, each opening as you select it. ↓/↑ move within a column, → steps into the selected
  folder's column, ← back to the column before; Ctrl+L starts from the deepest column. The
  folder each column opens stays highlighted in the one before.
  Selecting a file previews it beside the last column: images, videos and documents as
  pictures, text and code with highlighting (select to copy), anything else as its icon, size
  and date. Drag the gap between columns to resize them, or double-click it to fit the longest
  name.
- "Open With…" in a file's menu: pick which installed app opens it, with the current default
  marked, and an "Always use this app" box to make the pick the system default.
- Bulk rename (F2 with several files selected, or "Bulk rename…" in a file's menu): find and
  replace in many names at once, with a literal or regex mode, a live preview, and one undo for
  the whole batch.
- Custom actions: a `*.action` file in `~/.config/ferry/actions/` adds an entry to the
  right-click menu that runs your shell command on the selection, with `%f`, `%F` and `%d`
  placeholders for paths.
- Animated previews: in the details view zoomed past 150%, the file under the cursor plays as an
  animation when it is a GIF or an animated WebP; everything else keeps its static thumbnail.
- Locked LUKS drives show in the sidebar with a lock icon; clicking one (or choosing "Unlock…")
  asks for the passphrase and unlocks it through udisksctl.
- "Write to device…" for ISO and IMG files: pick a removable drive, type its name to confirm,
  and Ferry writes the image with `dd` and verifies it by checksum. Internal disks and any disk
  with something mounted outside the desktop's media folders (the system on LUKS, LVM or btrfs
  included) are refused, and the drive is written by its serial-number name, so swapping sticks
  while the dialog is open can't send the image to the wrong one.
- Dragging files onto a folder moves them there, in every view and between split halves and
  columns; hold Ctrl to copy. The folder that would take them lights up, and the label by the
  pointer says what letting go will do. Nothing is overwritten, and Ctrl+Z undoes it.
- Drops from other apps: dragging files, text or links onto the file list accepts them — files
  are copied in without ever overwriting, text opens the new-file dialog filled with it, and
  links are saved as shortcut files (the address is written down, never fetched). The list is
  tinted while a drag hovers over it.
- Rebindable keyboard shortcuts: `~/.config/ferry/keys.toml` maps `"action" = "chord"` lines onto
  the default bindings (navigation, file operations, views, zoom, help), unreadable lines are
  skipped with a warning in the status bar, and the `?` overlay always shows the chords as they
  are bound. Ctrl+Q, Ctrl+L, Ctrl+F, Ctrl+Shift+F, the tab and undo chords stay hard-wired.
- Network shares in the path bar: Ctrl+L (or the path bar) accepts `smb://server/share`,
  `sftp://`, `ftp://`, `dav://`, `mtp://` and `afc://` URIs and browses them read-only through
  `gio`, so the share's own password keeps working. Opening files, copying paths and
  bookmarking work; writing, renaming and deleting refuse with *Read-only network view* until
  Ferry can write through GVfs too.

### Changed

- Folders noticed when another app changes them — a file added, removed or renamed elsewhere —
  and reload themselves, keeping the selection. The once-a-second look now compares the folder's
  names as well as its mtime, so mounts that do not bump mtime are caught too. Set
  `"monitor": false` in `~/.config/ferry/settings.json` to turn it off.

### Fixed

- Toolbar icons sit in the middle of their buttons, and the Appearance button matches the rest.

## [0.4.0] - 2026-11-24

### Fixed

- The active tab no longer has a line drawn across its name, and the tab's × sits centered on
  the right with room before it (it highlights on hover).
- Clicking anywhere in a split pane (a file, empty space, a right-click) now makes it the active
  one, so the toolbar and view switches act on it (F6 already did; the mouse didn't). Each half also keeps its own grid column width instead of sharing one.

### Added

- "Show in folder" from a browser or another app opens Ferry with the file selected: Ferry now
  answers the desktop's standard org.freedesktop.FileManager1 request over D-Bus.
- Tabs: Ctrl+T opens one in the current folder, Ctrl+W closes it (quitting when it is the last),
  Ctrl+Tab and Ctrl+Shift+Tab move between them. A tab strip appears once there are two or more;
  each tab shows its folder, clicking switches to it, and its × closes it. Alt+X opens a terminal
  in the active pane's folder, like F4.
- Split view: F3 splits the window into two side-by-side panes that browse independently (one
  shared sidebar), F6 switches between them, F3 again closes it. With no destination given, a
  copy or move goes from the active pane to the other one.
- Undo and redo: Ctrl+Z and Ctrl+Shift+Z reverse moves, copies, renames, new folders and files,
  and deletes to the trash (up to 20 steps). A reversal is refused with a message when it would
  overwrite something or its item is gone; permanent deletes can't be undone.

## [0.3.1] - 2026-11-23

### Fixed

- Pasting text copied in other apps into the editor and text fields, and Copy Path reaching
  other apps: Ferry was built without the system clipboard, so it only saw its own copies.

## [0.3.0] - 2026-11-23

### Added

- Compress and extract. Opening an archive shows what's inside, then extracts it: an archive
  holding one folder comes out as that folder, anything else goes into a new folder named after
  the archive, and nothing is ever overwritten. *Extract Here*, *Extract To…* (the desktop's folder picker, through xdg-desktop-portal) and
  *Compress…* (zip, tar.zst, tar.gz, tar.xz, 7z) are in the file menu. It all goes through
  bsdtar (libarchive, which every Arch system has), so zip, 7z, rar, tar in every compression,
  iso, cpio and deb open, as do single compressed files (`.gz`, `.xz`, `.zst`, `.bz2`, `.lz4`).
  Work happens beside the result and is renamed into place, so a failure leaves nothing behind.
- Properties (Alt+Enter, or in the right-click menu): type, location, size and size on disk,
  a folder's contents counted in the background, dates, owner and group, read/write/run
  permissions for owner, group and others, and SHA-256/MD5 checksums with a paste-to-compare
  field. Several selected items show their combined contents.
- *Make Executable* / *Make Not Executable* in the file menu, for scripts and programs.
- Archives are recognized by their whole suffix (`.tar.zst`, `.tgz`, `.cbz`…) and get the
  archive icon.

## [0.2.1] - 2026-11-23

### Added

- Each release carries a pacman package, `ferry-fm-<version>-1-x86_64.pkg.tar.zst`, built on
  a clean Arch machine: install it with `sudo pacman -U`. The package is named `ferry-fm`
  (the command is still `ferry`), since another app already claims the name `ferry`.
- An AUR PKGBUILD for `ferry-fm` in `aur/`, published as soon as AUR registration reopens.
  Until then, `makepkg -si` with it builds and installs Ferry from source.

## [0.2.0] - 2026-11-23

### Added

- A built-in text editor and viewer. Text files (notes, Markdown, code, configs) open inside
  Ferry with line numbers, undo and zoom; Ctrl+S saves, Esc or Ctrl+W goes back to the folder.
  Saving writes beside the file and renames it into place, keeps permissions and symlinks, and
  asks before overwriting changes made by another program. Closing or quitting with unsaved
  changes asks first. Files that aren't valid UTF-8 open read-only; binary files and files over
  5 MiB open in the default app.
- *Open in Text Editor* and *Open With Default App* in the file context menu.
- Search in subfolders (Ctrl+Shift+F), by name or by contents, built on ripgrep's crates:
  parallel, respects `.gitignore` and hidden files unless asked not to, skips binary files,
  streams results, and cancels a search as soon as the query changes. Names are matched fuzzily
  with nucleo. Contents results show the matching lines and open the file at that line. Pressing
  Enter in the filter when nothing in the folder matches searches the subfolders.
- In the text editor: syntax highlighting colored from the Omarchy theme, a find bar (Ctrl+F,
  Enter / Shift+Enter, F3), and a rendered Markdown preview (Ctrl+E), which Markdown files open in.
- *New Text File…* (Ctrl+Alt+N).
- Drives show how full they are, with an eject button, and *Mount*, *Unmount*, *Eject* and
  *Format…* in their menu, through UDisks. Plugged-in drives that aren't mounted yet show too,
  and mount when opened. Drives without a label go by their size instead of their UUID.

### Changed

- Ferry follows the desktop's text size (GTK's `text-scaling-factor`), so on a high-resolution
  screen it's as big as your other apps instead of tiny.
- Glassy Omarchy windows make Ferry see-through, like the terminals: the background lets the
  blurred desktop through while text and icons stay solid. Opaque and default windows stay solid.
- An Appearance menu sets size and transparency by hand, saved between launches.
- Secondary text, icons and section titles are made readable on every theme (WCAG AA, 4.5:1),
  and the theme's `muted` color draws lines and tracks. Light themes get light controls.
- Sidebar rows are taller, and the current place is a soft accent pill instead of a hard bar.

### Fixed

- NFS and other network shares showed as USB drives. They now have their own *Network* section,
  read from `/proc/mounts` and `/etc/fstab` without touching the network.

## [0.1.1] - 2026-11-23

### Fixed

- A crash when quitting: the drag-and-drop thread could clean up Wayland objects after the
  window had already closed their connection.

### Changed

- Release binaries keep function names, so crash reports show where a crash happened.

## [0.1.0] - 2026-11-23

The first release.

### Added

- Details and icons views with sortable columns, natural name ordering, and a filter.
- Places sidebar with home, user folders, trash, root and mounted drives.
- Bookmarks: drag folders onto the sidebar, press **+**, or Ctrl+D; shared with GTK's bookmarks file.
- Copy, cut, paste, rename, new folder, move to trash, and permanent delete with confirmation.
  Paste never overwrites existing files.
- Previews of images, videos, PDFs and office files through the freedesktop thumbnail cache and
  the system's thumbnailers.
- Zoom per view with Ctrl+wheel, Ctrl+± and Ctrl+0.
- Dragging files out to other apps through native Wayland drag-and-drop.
- Live theme, window rounding, font and language following Omarchy.
- English and Spanish translations.
- Settings (view, zoom, sorting, hidden files) remembered between launches.
- Background folder loading, so slow or unreachable network mounts never freeze the window.
- `FERRY_DEBUG=1` logging for drags, thumbnails and settings.

[Unreleased]: https://github.com/yojahny55/ferry/compare/v0.6.0...HEAD
[0.6.0]: https://github.com/yojahny55/ferry/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/yojahny55/ferry/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/yojahny55/ferry/compare/v0.3.1...v0.4.0
[0.3.1]: https://github.com/yojahny55/ferry/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/yojahny55/ferry/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/yojahny55/ferry/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/yojahny55/ferry/compare/v0.1.1...v0.2.0
[0.1.1]: https://github.com/yojahny55/ferry/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/yojahny55/ferry/releases/tag/v0.1.0
