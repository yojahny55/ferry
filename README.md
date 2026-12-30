<div align="center">

<img src="pkgbuild/ferry.svg" width="96" alt="Ferry icon">

# Ferry

**A fast, keyboard-first file manager for [Omarchy](https://omarchy.org) that follows your theme live.**

In the spirit of Dolphin, written in Rust, and at home on Hyprland.

[![CI](https://github.com/yojahny55/ferry/actions/workflows/ci.yml/badge.svg)](https://github.com/yojahny55/ferry/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/yojahny55/ferry)](https://github.com/yojahny55/ferry/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Rust 1.95+](https://img.shields.io/badge/rust-1.95%2B-orange.svg)

<img src="docs/screenshots/icons.png" alt="Ferry showing a folder of photos with previews, in Omarchy's default theme">

</div>

## Why Ferry

Omarchy's look is consistent until you open a file manager. Ferry takes its whole palette from
the current Omarchy theme, not just the accent, and changes with it the moment you switch
themes. Corners follow Hyprland's rounding, text uses your Omarchy font, and the window speaks
the language you picked in Omarchy's setup.

It is also built to stay out of your way: every action has a key, folders load in the
background so a sleeping NAS never freezes the window, and the app starts instantly.

## Features

- **Follows the desktop, live**: the whole Omarchy palette (light themes too), window rounding,
  font, language, the desktop's text size (GTK's text scaling, so Ferry matches your other apps
  on high-resolution screens), and Omarchy's window opacity: when windows are glassy, Ferry is
  see-through like the terminals, with text kept crisp. Secondary text is nudged until it meets
  WCAG AA contrast, since many themes' dark foregrounds are too faint to read.
- **Appearance menu** (the sliders icon) to set size and transparency yourself instead.
- **Details, icons and columns views**, with sorting and natural ordering (`photo2` before
  `photo10`). Columns (Ctrl+3) open each folder beside the last, resize by dragging, and preview
  the selected file: pictures, videos, documents, and text you can select and copy.
- **Tabs and a split view**: Ctrl+T opens a tab, F3 splits the window into two panes that
  browse on their own (F6 or a click switches between them), and a copy or move with no
  destination goes from one pane to the other.
- **Undo** (Ctrl+Z) for moves, copies, renames, new files and folders, and deletes to the trash.
- **Show in folder** from your browser's downloads (or any app that asks the desktop's file
  manager) opens Ferry with the file selected.
- **Zoom** with Ctrl+wheel or Ctrl+±, kept separately for each view and remembered.
- **Previews** of images, videos, PDFs and office files, read from and written to the shared
  freedesktop thumbnail cache, so previews other apps already made appear instantly.
- **Bookmarks** you can drag folders onto or add with **+**, shared with GTK's bookmarks, so
  they also show up in the desktop's file pickers.
- **Fast search below any folder**, by name or inside files (Ctrl+Shift+F). It uses the
  same engine as ripgrep and fd: every core walks the folders, `.gitignore`d and hidden files are
  skipped unless you ask, binary files are never read, and results stream in as they're found.
  Names match fuzzily and are ranked like fzf (with Helix's
  [nucleo](https://github.com/helix-editor/nucleo)), so `trp plan` finds `trips/lisbon/plan.md`.
  A contents match opens the file at that line. No indexer runs in the background.
- **A built-in text editor** for notes, Markdown, code and config files: syntax highlighting in
  your theme's colors, find (Ctrl+F), a rendered Markdown preview (Ctrl+E), line numbers, and
  undo. Ctrl+S saves, Esc goes back. Saving is atomic, keeps file permissions, and won't
  overwrite changes another program made in the meantime. Images, videos and documents still
  open in your default apps.
- **Drives and network shares**, told apart: USB drives and disk images under *Devices*, with
  a bar showing how full they are, an eject button, and *Mount*, *Unmount* and *Format…* (exFAT,
  FAT32, ext4, NTFS) in their menu, all through UDisks like GNOME and KDE. NFS, SMB and SSHFS
  shares from `/etc/fstab` or `/proc/mounts` go under *Network*, and are never touched until
  opened, so a sleeping NAS never stalls the sidebar.
- **Drag files onto a folder** to move them there, or hold Ctrl to copy: in any view, between
  columns, or across the split. The target lights up before you let go.
- **Drag files out** into other apps (a browser, a chat, another file manager), and **drop
  files, text or links in**: dropped files are copied without overwriting, dropped text asks
  for a name and saves, dropped links are written down as shortcut files — never fetched. Both
  ways through native Wayland drag-and-drop.
- **Compress and extract** zip, 7z, rar, tar.gz/zst/xz, iso and more, with nothing to install:
  opening an archive shows what's inside first, and extracting never scatters files or
  overwrites anything. *Extract To…* picks the destination with the desktop's folder picker, and *Compress…* makes zip, tar.zst, tar.gz, tar.xz or 7z.
- **Properties** (Alt+Enter): size, size on disk, folder contents, dates, owner, permissions
  you can change, and checksums to verify a download. *Make Executable* is one click away in
  the file menu.
- **Custom actions**: drop a JSON file in `~/.config/ferry/actions/` and it joins the
  right-click menu, running any shell command on the selection. See
  [Custom actions](#custom-actions).
- **Copies you can watch**: a progress panel with speed, time left, pause and cancel. When a name
  is taken, Ferry asks: keep both, replace (the old one goes to the trash) or skip.
- **Safe file operations**: nothing is ever overwritten or left half-copied, Delete moves to the trash,
  and only Shift+Delete deletes, after asking.
- **Never blocks on slow disks**: folder loading and change checks run in the background, so an
  unreachable network mount shows *Loading…* instead of freezing the window.
- **Type to jump** to a name, filter as you type, and edit the path directly.
- **Network shares**: type `smb://server/share`, `sftp://host/path`, `ftp://…`, `dav://…`,
  `mtp://…` or `afc://…` in the path bar (Ctrl+L) to browse them read-only. They go
  through `gio`, which connects with the password the desktop has saved, like Nautilus. Copying
  *into* a share, renaming and deleting there come later — for now those refuse with *Read-only
  network view*, while opening files, copying paths and bookmarking work.
- Copy and paste interoperate with the terminal: copied files go to the clipboard as paths, and pasted paths become files.

### Glassy windows

With Omarchy's windows set to glassy (Appearance → Windows → Window Opacity), Ferry turns
see-through like the terminals. Text and icons stay solid, and the desktop shows through the
background, blurred by Hyprland. The Appearance menu sets the opacity by hand too.

<p align="center">
<img src="docs/screenshots/glass.png" width="620" alt="Ferry see-through over the Tokyo Night wallpaper, showing a folder of photo previews, two USB drives with capacity bars and a network share">
</p>

<details>
<summary>Details view</summary>

<img src="docs/screenshots/details.png" alt="Ferry's details view with name, size and modified columns">

</details>

### Custom actions

Drop a `*.action` file into `~/.config/ferry/actions/` and its name appears in the
right-click menu, after the built-in entries:

```json
{ "name": "Send a notification", "target": "any", "command": "notify-send Ferry %F" }
```

- `target` is `file`, `folder` or `any`: what the entry applies to, judged by what you
  right-clicked.
- `command` runs through `sh -c` with `%f` (the first path), `%F` (all selected paths) and
  `%d` (the first path's folder). The paths reach the shell as arguments, never as part of the
  command's text, so a file name can't run anything, and each stays one word with or without
  quotes around the placeholder.
- The folder is rescanned every time a menu opens, so edits show up without a restart;
  a malformed file is skipped with a warning instead of breaking the rest.

## Install

Ferry targets Omarchy and other Arch-based Hyprland desktops. It needs a Wayland session for
dragging files in and out; the rest also builds for X11, but that path is untested.

### Arch / Omarchy

Each [release](https://github.com/yojahny55/ferry/releases/latest) carries a pacman package,
`ferry-fm-<version>-1-x86_64.pkg.tar.zst`, built on a clean Arch machine. Install it with:

```sh
sudo pacman -U ferry-fm-*-x86_64.pkg.tar.zst
```

The package is named `ferry-fm`; the command it installs is `ferry`. An AUR package of the
same name is ready (its PKGBUILD is in [`aur/`](aur/PKGBUILD)) and goes up as soon as AUR
registration reopens. Until then you can also build it yourself:

```sh
curl -LO https://raw.githubusercontent.com/yojahny55/ferry/main/aur/PKGBUILD
makepkg -si
```

### From a release

Download the latest `ferry-*-x86_64-linux.tar.gz` from
[Releases](https://github.com/yojahny55/ferry/releases/latest), then:

```sh
tar xf ferry-*-x86_64-linux.tar.gz
cd ferry-*-x86_64-linux
sudo install -Dm755 ferry /usr/local/bin/ferry
sudo install -Dm644 ferry.desktop /usr/local/share/applications/ferry.desktop
sudo install -Dm644 ferry.svg /usr/local/share/icons/hicolor/scalable/apps/ferry.svg
```

### From source (Arch / Omarchy)

```sh
git clone https://github.com/yojahny55/ferry
cd ferry
bin/install        # builds a pacman package with makepkg and installs it
```

This puts Ferry in the app launcher (Super + Space). Building needs Rust 1.95 or newer
(`sudo pacman -S rust`).

### Make it the default

```sh
xdg-mime default ferry.desktop inode/directory
```

Omarchy's own package leaves "Show in folder" to the Files app. To have Ferry answer it, run this
and log in again:

```sh
mkdir -p ~/.local/share/dbus-1/services
ln -s /usr/share/ferry/ferry-file-manager1.service ~/.local/share/dbus-1/services/
```

Packages from this repository answer it without that step.

To open it with Super+E on Omarchy, add this to `~/.config/hypr/bindings.lua`:

```lua
o.bind("SUPER + E", "File manager", { launch = "ferry" })
```

### Runtime dependencies

Ferry uses tools Omarchy already ships: `gio` (trash, browsing GVfs locations like `smb://`),
`xdg-open` (opening files),
`coreutils` (`cp`, `mv`), `bsdtar` (archives), `lsblk`, and `udisksctl` and `gdbus` (mounting, ejecting and
formatting drives through UDisks; formatting asks for your password through the desktop's
polkit agent). Formatting offers the filesystems whose `mkfs` is installed (`exfatprogs`,
`dosfstools`, `e2fsprogs`, `ntfs-3g`). Writing a disk image (*Write to device…*) uses `dd`,
`sha256sum` and `pkexec` for its password. Optional: `xdg-terminal-exec` for *Open Terminal Here*, and the
thumbnailers in `/usr/share/thumbnailers` (glycin, ffmpegthumbnailer, papers…) for previews.

## Keyboard shortcuts

Press `?` in the app for this list.

| Key | Action |
| --- | --- |
| Enter / Space | Open |
| Backspace / Alt+Left | Back |
| Alt+Right | Forward |
| Alt+Up | Parent folder |
| Alt+Home | Home folder |
| Ctrl+L | Edit the path |
| Ctrl+F | Filter this folder |
| Ctrl+Shift+F | Search in subfolders (Tab switches names / contents, Alt+Enter shows a result in its folder) |
| a–z | Jump to a name |
| Ctrl+C / Ctrl+X / Ctrl+V | Copy, cut, paste |
| Ctrl+Alt+C | Copy path |
| F2 | Rename |
| Del | Move to trash |
| Shift+Del | Delete permanently |
| Ctrl+Shift+N | New folder |
| Ctrl+Alt+N | New text file |
| Ctrl+D | Bookmark the selected folders, or this one |
| Ctrl+Z / Ctrl+Shift+Z | Undo, redo (move, copy, rename, new folder or file, delete to trash) |
| Ctrl+A | Select all |
| Ctrl+H | Show hidden files |
| Ctrl+1 / Ctrl+2 / Ctrl+3 | Details, icons or columns |
| Ctrl+Wheel, Ctrl++ / Ctrl+- | Zoom the current view |
| Ctrl+0 | Reset zoom |
| Ctrl+T / Ctrl+W | New tab, close the current one (Ctrl+Tab / Ctrl+Shift+Tab switch) |
| F3 | Split the view in two panes, or close it (F6 switches between them) |
| F4 | Open a terminal here (Alt+X too) |
| F5 | Refresh |
| Alt+Enter | Properties |
| ? / F1 | Keyboard shortcuts |
| Ctrl+S | Save (text editor) |
| Esc / Ctrl+W | Close the text editor |
| Ctrl+F, Enter / Shift+Enter, F3 | Find in the text editor, next / previous match |
| Ctrl+E | Markdown preview or source |
| Ctrl+Q | Quit (asks first if there are unsaved changes) |

### Custom keys

Most of the table above is read from `~/.config/ferry/keys.toml` at startup — one
`"action" = "chord"` line per binding, chords written like `ctrl+shift+f`, `alt+left` or
`f2` (modifiers `ctrl`, `shift`, `alt`, any case). Lines Ferry can't use are skipped with a
warning in the status bar; a missing file just means the defaults. For example:

```toml
[keys]
"trash" = "shift+del"
"open" = "ctrl+o"
```

The actions are `up`, `back`, `forward`, `home`, `open`, `properties`, `rename`, `trash`,
`delete`, `terminal`, `split`, `switch_pane`, `refresh`, `select_all`, `hidden`, `bookmark`,
`new_file`, `new_folder`, `copy_path`, `zoom_in`, `zoom_out`, `zoom_reset`, `view_details`,
`view_grid`, `view_columns` and `help`; the keys are the letters `a c d f h i l n o u x`,
`f1`–`f6`, `num0`–`num3`, the arrows, `home`, `end`, `pageup`, `pagedown`, `enter`, `space`,
`esc`, `backspace`, `del`, `tab`, `plus` and `minus`. The `?` help overlay always shows the
chords as they are actually bound.

Two actions can swap keys; a key given to two actions keeps the first and warns. Ctrl+Q,
Ctrl+L, Ctrl+F / Ctrl+I, Ctrl+Shift+F, Ctrl+T / Ctrl+W / Ctrl+Tab, Ctrl+Z / Ctrl+Shift+Z and
Ctrl+C / Ctrl+X stay hard-wired so they always work, and can't be given to an action.

## Files Ferry reads and writes

| Path | What for |
| --- | --- |
| `~/.local/state/omarchy/current/theme/colors.toml` | Theme palette (read; Omarchy's yellow accent when absent) |
| `~/.config/omarchy/language` | Interface language (read) |
| `~/.local/state/omarchy/toggles/hypr/window-glassy.lua` | Whether Omarchy's windows are glassy (looked for) |
| GNOME's `text-scaling-factor` (via `gsettings`) | Text size (read) |
| `~/.config/gtk-3.0/bookmarks` | Bookmarks, shared with GTK apps (read and written; other entries are kept as they are) |
| `~/.cache/thumbnails/` | Shared preview cache, per the freedesktop spec (read and written) |
| `~/.config/ferry/settings.json` | View, zoom, sorting, hidden files, folder monitoring (`"monitor": false` turns it off), size and transparency when set by hand (written) |
| `~/.config/ferry/actions/*.action` | Custom right-click menu actions (read) |
| `~/.config/ferry/keys.toml` | Your keybindings (read; when absent, the defaults apply) |
| `/proc/mounts`, `/etc/fstab` | Mounted drives and network shares (read) |

Ferry never changes Omarchy's or Hyprland's configuration.

## Languages

English and Spanish ship today, following Omarchy's language setting. Adding a language is a
single JSON file; see [CONTRIBUTING.md](CONTRIBUTING.md#translations).

## Known limitations

- Open tabs and the split view aren't restored when Ferry restarts, and undo history lasts one
  session.
- Right-to-left languages aren't laid out right to left yet.
- The text editor has no replace or go-to-line yet, edits files up to 5 MiB, and highlights
  files up to 256 KiB. Links in the Markdown preview aren't clickable, and images show their
  description.
- Search reads the disk each time rather than keeping an index, so a contents search of a whole
  home folder takes about a second; files over 50 MiB aren't searched inside.

See the [issues](https://github.com/yojahny55/ferry/issues) for what's planned, and feel free to
open one for what you'd like.

## Troubleshooting

Run Ferry from a terminal with `FERRY_DEBUG=1 ferry` to log drags, thumbnails and settings.
Please include that output when you [report a bug](https://github.com/yojahny55/ferry/issues/new/choose).

## Contributing

Contributions are welcome: bug reports, translations, and code. Start with
[CONTRIBUTING.md](CONTRIBUTING.md). Everyone taking part is expected to follow the
[Code of Conduct](CODE_OF_CONDUCT.md). To report a security problem, see [SECURITY.md](SECURITY.md).

## Credits

- Built with [egui](https://github.com/emilk/egui) and [eframe](https://github.com/emilk/egui/tree/main/crates/eframe).
- Search uses [ripgrep](https://github.com/BurntSushi/ripgrep)'s `ignore` and `grep` crates and
  [nucleo](https://github.com/helix-editor/nucleo); the editor uses
  [syntect](https://github.com/trishume/syntect) and [pulldown-cmark](https://github.com/pulldown-cmark/pulldown-cmark).
- Theme following is modeled on Omarchy's own apps, such as [Omacut](https://github.com/omacom-io/omacut) (MIT, David Heinemeier Hansson).
- Inspired by KDE's [Dolphin](https://apps.kde.org/dolphin/).

## License

[MIT](LICENSE) © Yojahny Chavez
