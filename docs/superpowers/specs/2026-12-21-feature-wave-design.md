# Feature wave from Strata & Flea — Design

Date: 2026-12-21
Status: Approved by user ("let's implement 1 to 10 non stop")

## Problem

Two Omarchy file managers, Strata (lgse/strata) and Flea (thisisgm/flea), ship a set of
features Ferry lacks. The user picked ten, in this order, and asked for all of them:

1. Columns (Miller) view
2. Live folder monitoring
3. Bulk rename
4. Custom context-menu actions (user scripts)
5. Animated previews (GIF/WebP)
6. LUKS unlock from the drive menu
7. Write ISO/IMG to USB with verify
8. Drag files/text/links *into* Ferry
9. Keymap customization
10. GVfs locations (smb://, sftp://…) in the path bar

## Global constraints (Ferry rules, apply to every feature)

- User intent is an `Action` variant queued to `self.pending`, handled in `apply`.
  (Existing inline exceptions: zoom, view toggle.)
- Background work never blocks the UI thread: `self.job(…)` for fire-and-forget, or
  thread + `load_tx.send(Loaded::…)` handled in `poll`. Dialog results re-check dialog
  identity before applying.
- Every visible string is `tr()` / `trn()`; every new string goes into `src/i18n/es.json`
  (counted strings as `{"one","other"}`, also `en.json` when counted).
- Never overwrite, never lose data. Long operations write beside the target and rename.
- Prefer tools Arch already ships (bsdtar, udisksctl, gdbus, gio, dd, sha1sum/sha256sum)
  and the standard library over new crates. New runtime tools go into `depends`/`optdepends`
  in both PKGBUILDs and the README.
- New behavior ships with tests in the same file (`#[cfg(test)] mod tests` or the
  `*_tests` modules at the end of app.rs).
- Each feature is its own commit, short imperative message, CHANGELOG *Unreleased* entry,
  `cargo fmt` + `clippy --all-targets --locked -- -D warnings` + `cargo test --locked` green.

## Feature 1 — Columns (Miller) view

**Decision (confirmed):** a third view *mode* inside the existing pane, not a new pane
type. Tabs, split, undo, search all keep working unchanged.

- Replace `Pane.grid: bool` with `Pane.view_mode: ViewMode { Details, Grid, Columns }`
  (new small enum in app.rs). Settings key `"grid"` (bool) migrates: `true` → Grid,
  `false` → Details; a new `"view"` string key ("details"/"grid"/"columns") is written
  going forward. Old builds keep reading `"grid"`, so write both during migration.
- Keys: existing Ctrl+Num1 (details) / Ctrl+Num2 (grid) stay; **Ctrl+Num3** selects
  Columns. Toolbar view buttons gain a third toggle.
- `App::folder` branch becomes a three-way match on `view_mode`.
- New `columns_view(ui)`: a horizontal strip of child `Ui`s (manual split, same pattern as
  `split_view`). One column per depth level from the pane's cwd. Column contents reuse
  `Pane.entries` filtered/sorted by the same `rebuild_view` logic; each column lists only
  directories plus files at its own level.
- Navigation: selecting a directory in column *n* loads column *n+1* in the background
  (thread + `load_tx`, `PaneId`-tagged like existing loads) and selects its first entry;
  ← moves selection up one column, → enters. Enter/F10-style open stays Enter.
- Selection, cursor, filter, hidden-files all keep their current meaning per column.
  The path bar and Ctrl+L path edit navigate into the deepest visible column.
- Undo/paste/preview operate on the selection exactly as today.

**Effort:** M. Touches: `Pane` (app.rs:250–279), `folder` dispatch (app.rs:3585+),
settings read/write (app.rs:561, 591), key handler (app.rs:2927–2934), toolbar buttons,
new `columns_view` + column-load plumbing, i18n, tests.

## Feature 2 — Live folder monitoring

**Decision:** extend the existing 1 s poll loop (`poll`, app.rs:4977–5019), which already
sends `Loaded::Check` per pane and compares mtime. No new crate, no inotify.

- Today the check only reacts to the *current* folder's mtime. Extend it: remember each
  pane's full entry signature (names+sizes+mtimes, computed on load), and when the periodic
  check finds the folder's mtime unchanged but a cheap re-list differs, refresh anyway.
  Simplest correct version: on each `Loaded::Check`, compare `metadata.mtime` **and** a
  quick entry count/names hash fetched on the same background thread.
- On change: reload the pane in the background (existing load path), preserving selection,
  cursor, filter, scroll, and view state. Never yank the cursor: if the selected path still
  exists keep it selected; otherwise keep the cursor index clamped.
- Only the *active* tab and the split pane are monitored (they're the only ones with UI);
  background tabs refresh when switched to (already the case via the load path).
- Editor-open panes are not monitored (the editor owns the file); search view is not
  monitored (it has its own lifecycle).
- Setting: `"monitor": true/false` in settings.json, default on. Folder menu already has
  Refresh (F5) as the manual fallback.

**Effort:** S–M. Touches: the poll loop, the `Load`/`Loaded` plumbing, `Pane` (store the
signature), one settings field, i18n (status message "Folder changed, refreshed" — reuse
existing status wording if possible), tests (temp-dir: mutate a folder, run the check fn,
assert the pane reloaded).

## Feature 3 — Bulk rename

**Decision:** a dialog (like AskRename but multi), find/replace over selected names.

- New `Action::AskBulkRename` (F2 on a multi-selection opens it; F2 on a single file keeps
  today's inline rename). New `Dialog::BulkRename { targets: Vec<PathBuf>, pattern: String,
  replacement: String, regex: bool, preview: Vec<(String, String)> }`.
- Fields: *Find*, *Replace with*, a *Regex* checkbox. Preview list updates live: old name →
  new name. Entries whose new name equals the old are shown greyed/unchanged.
- Collision rule: never overwrite. If a computed target exists and isn't one of the
  selection's own targets, mark that row red and refuse *Rename* until fixed (status
  message names the clash). Renames within the same batch are allowed to chain (a→b where b
  is also in the batch) by applying in a deterministic order with a two-phase rename via
  `files::unique_name`-style temp names only when needed.
- Regex via the already-present `grep-regex` crate's regex engine (same one nucleo/search
  use) — no new dependency. Non-regex mode is a literal whole-substring replace, all
  occurrences per name.
- Execution: one `self.job` that renames all targets (fs::rename beside, no temp needed for
  pure renames within the same dir, but still refuse cross-device), returns per-item
  results; the whole batch is **one undo entry** (matches the tabs/undo design decision:
  "Batch rename of N files = one undo action reverting all N").
- Cancel = Esc, nothing touched.

**Effort:** M. Touches: `Action`, `Dialog`, `dialogs` renderer, `confirm`, `apply`, key
handler (F2 branch), i18n, tests (dialog builds, preview computation as a pure fn
`bulk_rename_preview(names, pattern, replacement, regex) -> Vec<(String,String)>` unit
tested; collision logic unit tested; one app-flow test).

## Feature 4 — Custom context-menu actions

**Decision:** user scripts in a config dir, listed in the file/folder menu, run through the
existing job system. No plugin runtime.

- Directory: `~/.config/ferry/actions/`. Each `*.action` file is JSON:
  `{"name": "…", "for": "file"|"folder"|"any", "command": "…", "confirm": false}`.
  (`command` may contain `%f` = first path, `%F` = all paths space-quoted, `%d` = the
  containing folder — same placeholder style as the thumbnailer convention Ferry already
  uses.) Parsed by a pure fn, unit tested; malformed files are skipped with a one-line
  status message naming the file.
- Menus: `item_menu`/`folder_menu` append one entry per matching action after the built-ins,
  separated by a gap. New `Action::RunCustom(usize, Vec<PathBuf>)` index into the loaded
  list.
- Execution: `self.job(name, …)` spawns the command with `sh -c`, captures stdout+stderr,
  shows the exit status ("Action 'X' finished" / "failed: …") in the status bar, and
  refreshes the pane afterwards (scripts often change files). Long-running scripts show the
  label while running like other jobs.
- No sandboxing promise is made — the settings/status text says scripts run with the user's
  permissions. (Strata sandboxes Luau; Ferry runs shell commands the user wrote. Same
  trust model as the user's own shell.)
- Settings UI: none beyond the directory. README documents the format. `xdg-open`-style
  discovery only; no watching (re-scan the dir on menu open — cheap).

**Effort:** M. Touches: new small module `src/actions.rs` (parse + list), `Action::RunCustom`,
menu appends in `item_menu`/`folder_menu`, `apply`, i18n, PKGBUILD/README docs, tests
(parser unit tests incl. malformed; one app-flow test with a temp actions dir via an
injectable path).

## Feature 5 — Animated previews (GIF / WebP)

**Decision:** in-process decode with the already-present `image` crate (0.25, has GIF and
WebP animation). No ffmpeg, no gstreamer.

- New `src/anim.rs`: `Anim { frames: Vec<RgbaImage>, delays: Vec<Duration>, loop: bool }`,
  `load(path) -> Option<Anim>` using `image::ImageReader::with_gif_frame`-style frame
  iteration (`image::codecs::gif::GifDecoder` / webp animation features). Cap: skip files
  > 32 MiB and animations > 300 frames (status-free skip, fall back to static thumbnail).
- Preview path: `App::preview` currently asks `Thumbs::get`. Add: if the extension is
  `.gif`/`.webp` and animation decoding succeeds, run a small `AnimPlayer` state
  (frame index + start instant) on the App, advance the frame in `poll` (~30 fps via
  `request_repaint_after`), decode frames lazily on a background thread keyed by
  (path, frame) through a channel, upload as egui textures.
- Static first frame shows immediately (existing thumbnail), so nothing regresses when
  animation is unavailable.
- Respects the existing preview slot sizing/aspect logic (`paint_preview`).
- Grid tiles keep static thumbnails (animation only in the large preview) — cheap and
  avoids N decoders.

**Effort:** M. Touches: new `src/anim.rs`, `Thumbs`/`preview` interplay in app.rs, poll
loop repaint scheduling, i18n (none new expected), tests (`anim.rs`: decode a generated
GIF fixture written in-test via the `image` encoder; frame count/delay assertions; the
300-frame cap fn).

## Feature 6 — LUKS unlock from the drive menu

**Decision:** `udisksctl unlock` through the existing `udisks()` helper. No udiskie
integration (that's Strata's model; Ferry's UDisks path is simpler and already there).

- `devices::parse`: detect encrypted partitions — lsblk already reports `FSTYPE`
  ("crypto_LUKS"); they're currently filtered by `NOT_FILES`. Add a `Kind::Encrypted` (or a
  `locked: bool` on Device) so a LUKS partition with no mount shows in the drive list with
  a lock icon and *Unlock…* in its menu.
- `devices::unlock(block)`: `udisksctl unlock --block-device …` (polkit prompt is UDisks's,
  same as format/mount today). On success the device appears/refreshes via the normal 1 s
  scan; result message through the existing `Loaded::Mounted`-style flow.
- New `Action::AskUnlock { block }` → confirm dialog (explain: password prompt follows) →
  `self.job`.

**Effort:** S. Touches: `devices.rs` (parse + unlock fn + unit tests with synthetic lsblk
JSON), `device_row` menu, `Action`/`Dialog`/`apply`, i18n, README runtime deps unchanged
(udisksctl already required).

## Feature 7 — Write ISO/IMG to USB

**Decision:** `dd` + checksum verify, both Arch tools. Confirmation dialog is mandatory
(it destroys the target).

- New `src/imager.rs`: pure planning fn `plan(image: &Path, target_disk: &str) ->
  Result<Plan, String>` (image exists, target is a whole disk from lsblk not the user's
  system disk — refuse any disk with a mounted partition carrying `/`, `/home`, or the
  current root; require `removable` or at least not the boot disk), plus
  `write(plan, progress_tx) -> Result<String,String>` running
  `dd if=<image> of=/dev/<disk> bs=4M status=progress conv=fsync` (progress parsed from
  stderr or polled via /proc), then a verify pass comparing `sha256sum` of the image and of
  the disk's first bytes (`dd if=/dev/<disk> bs=1M count=<n> status=none | sha256sum`).
- UI: ISO/IMG file context menu → *Write to device…* → dialog picks the target disk (list
  from `devices::scan`, system disks greyed out with a reason) → type-to-confirm ("type
  the device name to confirm", like GitHub's destroy flow) → job with progress in the
  status bar → verify result message.
- Undo: impossible (data destroyed) — the dialog says so plainly.

**Effort:** M. Touches: new `src/imager.rs` (planning fn unit tested hard: system-disk
refusal, missing image, non-disk target), `Dialog::AskWrite { image, disks, typed }`,
dialog renderer, `Action::AskWrite`, menu entry, i18n, README (dd already in coreutils).

## Feature 8 — Drag files/text/links INTO Ferry

**Decision:** receive-side Wayland data device on the connection `dnd.rs` already owns.
winit 0.30 does not surface dnd to egui, so this follows the codebase's proven pattern:
private objects + pump thread + channel to `poll`.

- `dnd.rs`: bind a second `wl_data_device` in `Dnd::new` (same seat, same manager). The
  pump thread handles `data_offer` (offer), `enter` (remember serial + location),
  `selection`/`action`, `drop` → read `text/uri-list` (files/folders/URLs) and
  `text/plain` (text, and Strata-style: a dropped link is saved as a `.url`-ish link file,
  never fetched — same rule as Strata) → send `Drop { paths, texts, links }` over a
  channel. `enter` outside the window bounds or with no accepted mime types → ignore.
- App: new channel drained in `poll`; on drop, resolve targets: if the pointer is over the
  file list → copy/move into that folder (default copy, like other file managers; Shift
  held = move — read modifiers at drop time), using the existing `files::paste` machinery
  so `unique_name` never-overwrite applies; if over the sidebar → add bookmark.
- Drag-over feedback: on `enter` with uri-list, highlight the drop target row/folder
  (egui can't know this natively — the channel carries an `enter/leave` too).
- Fallback honesty: X11 sessions get nothing (dnd.rs is Wayland-only today); document it.
- **Stop condition (agreed with user):** if binding the second data device proves unstable
  on this machine (crashes, deadlock with the existing source device), stop, report, and
  leave drag-in out rather than destabilize drag-out.

**Effort:** M–L, riskiest. Touches: `dnd.rs` (receive side + tests are hard headless —
the pure parsing of uri-list/text payloads is unit tested; the live path is verified by
hand per AGENTS.md), `poll` (drop handling), `apply`-adjacent paste path, i18n (status
messages), README.

## Feature 9 — Keymap customization

**Decision:** `~/.config/ferry/keys.toml` overrides, hand-edited (Flea's model). No
in-app rebinding UI in this wave (Strata's Settings→Keyboard is the follow-up if wanted).

- New `src/keys.rs`: `KeyMap` built from a static default table (action id → chord),
  overridden by the user file. TOML parsing: **no toml crate in the tree** — the file is
  simple enough (`"copy" = "ctrl+c"` lines under `[keys]`) that a ~40-line hand parser is
  the ponytail answer and keeps the no-new-crates rule; it is unit tested (valid, unknown
  action, bad chord, malformed line). Chord syntax: `ctrl+shift+f`, `f2`, `alt+left`,
  `ctrl+num3` etc., parsed to (modifiers, Key).
- `App::keys`/`key` look up actions by id through `KeyMap` instead of hard-coded matches
  where a binding exists. Built-in *always-on* system chords (Ctrl+Q quit, Ctrl+L path,
  Ctrl+Z undo…) stay hard-coded — document that.
- Defaults mirror today's bindings exactly; the file only *overrides*.
- Help overlay (F1) renders from the same table, so it never drifts.
- Malformed/unknown entries: skipped, one status message naming the line; Ferry still runs.

**Effort:** M. Touches: new `src/keys.rs`, rework of `key`/`keys` matchers to table
lookups (biggest mechanical diff of the wave — do it as its own commit after 1–8 land),
F1 help from the table, i18n (help strings already tr()), README docs, tests.

## Feature 10 — GVfs locations in the path bar

**Decision:** Ctrl+L (and the path bar) accept `smb://`, `sftp://`, `ftp://`, `dav://`,
`mtp://`, `afc://` URIs. Browsing happens through `gio` (Arch tool) — Ferry mounts nothing
itself; GVfs mounts on demand.

- Path-bar edit: when the typed string parses as a non-file URI, `self.job` runs
  `gio info <uri>` (existence/type) then `gio list <uri>` in the background; results feed
  the *existing* folder-view state as synthetic `files::Entry`s (name, is_dir, size where
  known, mtime where known). The pane's cwd becomes a display string, not a PathBuf —
  `Pane` grows `uri: Option<String>`; when set, disk paths ops (paste, rename, trash) are
  disabled for that pane with a status message ("Read-only network view" / per-op
  messages), EXCEPT open/copy-path/bookmark which work.
  **Scope call (ponytail):** write operations through GVfs (rename, trash, paste into the
  share) are NOT in this wave — browse + open + copy path only. Documented as a
  limitation; follow-up wave if wanted.
- Sidebar *Network* section gains "Connect to server…" (Ctrl+K-style small dialog or just
  focus the path bar with `smb://` pre-filled — pick the path-bar route, it's less UI).
- History/back/forward work on URIs the same as paths (they're strings in the stacks).
- `gio` is already a Ferry runtime tool (content-type parse exists per recent commits), so
  no PKGBUILD change beyond README mention.

**Effort:** M. Touches: `Pane` (uri field + entries source flag), path-bar commit logic,
`devices.rs`/`files.rs` boundary (synthetic entries), disabled-op guards, i18n, tests
(pure fn: URI parse/dispatch decision; gio output parsing as a pure fn with fixture
strings; live check by hand with FERRY_PORTAL-style env gate).

## Build order & commits

One commit per feature, in the user's order 1→10, each green (fmt/clippy/test) with its
tests and CHANGELOG entry. Feature 9's keymap rework lands last among code features
because it rewrites the matchers other features touch. Feature 8's stop condition is
checked before starting it.

Live verification on this machine per AGENTS.md: fake-home debug build, hyprctl window
targeting, grim screenshots — for the view (1), monitor (2), previews (5), and drag-in (8)
especially. Ferry is the installed default file manager, so never point the debug build at
real user folders.

## Out of scope (named, not built)

- In-app keybinding editor UI (file only, feature 9).
- Write operations over GVfs (feature 10 browse-only).
- Plugin runtime, TUI, bar shelf, updater, 3D/RAW/media previews (the rest of the
  comparison — deliberate).
- X11 drag-in (Wayland-only, documented).