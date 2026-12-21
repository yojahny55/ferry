# Feature wave from Strata & Flea — Implementation Plan

> **For agentic workers:** Use superpowers:executing-plans to implement this plan task by task.
> Steps use checkbox syntax (`- [ ]`) for tracking.

**Goal:** Ten features Ferry lacks compared with Strata and Flea, in the user's order, each
shipped as its own green commit.

**Architecture:** Everything lands on shapes the codebase already has: new user intent is a new
`Action` variant queued to `self.pending` and handled in `App::apply`; background work is
`self.job(…)` or a thread + `load_tx.send(Loaded::…)` drained in `App::poll`; new pure logic goes
in a module with unit tests in the same file; UI lives in `app.rs` beside its neighbours.

**Tech Stack:** Rust, eframe/egui 0.37, winit 0.30.13, wayland-client 0.31, serde_json, ignore,
nucleo-matcher, grep-regex (regex engine), image 0.25 (already in the tree), png. **No new crates.**

**Spec:** `docs/superpowers/specs/2026-12-21-feature-wave-design.md` — decisions are settled there.

## Global Constraints

- **Never lose data.** Renames refuse collisions; destructive actions need typed confirmation.
- **The UI thread never blocks.** `self.job(label, closure)` (app.rs:1427) for fire-and-forget;
  thread + `load_tx` for state; dialog results re-check identity before applying.
- **Every visible string** is `tr("…")`/`trn("%n items", n)`, added to `src/i18n/es.json`
  (counted: `{"one": …, "other": …}`), and `en.json` when counted.
- **Colors/rounding** from `self.theme.palette`.
- **Commits:** short imperative message + CHANGELOG *Unreleased* entry; each commit green on
  `cargo fmt` && `cargo clippy --all-targets --locked -- -D warnings` && `cargo test --locked`.
- **Line numbers below are from the pre-wave tree** (commit f0c7606); they shift as features land.
---

## Task 1 — Columns (Miller) view

**Commit:** `Add a columns view`

### 1.1 ViewMode enum + Pane field
- [ ] In app.rs, replace `Pane.grid: bool` (app.rs:261) with
  `view: ViewMode`, and add near the top of app.rs:
  `#[derive(Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize, Default)]
   enum ViewMode { #[default] Details, Grid, Columns }`
  with `fn from_str_name(&self) -> &'static str` ("details"/"grid"/"columns") and
  `fn parse_name(&str) -> Option<ViewMode>`.
- [ ] Rename every `self.grid` / `pane.grid` read/write (~20 sites: keys 2927–2934, folder
  dispatch 3638–3642, tile size 2991, columns 2950, settings 591) to the enum.
  `if self.grid` → `if self.view == ViewMode::Grid`.
- [ ] Settings (app.rs:561 `with_settings`, 591 `settings_json`): read legacy `"grid"` bool as a
  fallback — old builds keep working; write `"grid"` (bool, kept for the old build) **and**
  `"view"` (string) from now on. On load prefer `"view"`, fall back to `"grid"`.
- [ ] Keys: Ctrl+Num1 → Details, Ctrl+Num2 → Grid, **Ctrl+Num3 → Columns** (keep the inline
  write style at 2927–2934; columns mode ignores Num1/2-style inline zoom conflicts).
- [ ] Toolbar: the existing grid/details toggle row gains a third button (glyphs from
  `files::glyph`; tooltip via tr()).

### 1.2 columns_view
- [ ] New `fn columns_view(&mut self, ui: &mut egui::Ui)` beside `grid_view` (app.rs:3863).
  Horizontal strip of child panels, manual split like `split_view` (3647): one column per depth
  level from the pane's cwd, each column a fixed width (theme-scaled, ~220 px), horizontal
  scrolling when deeper than the width allows.
- [ ] Column *k* contents: `cwd` for k=0 (existing `entries`/`view`); for k>0, a background load
  of `cwd/<selected dir at k-1>` reusing the `Load`/`load_tx` machinery with a new
  `PaneId::Columns(usize)` tag, cached per pane in `Pane: HashMap<usize, (PathBuf, Vec<Entry>)>`
  (add field `columns_cache` to `Pane`; cleared on Go/Back/Forward/Refresh/monitor reload).
- [ ] Rows reuse `files::glyph`, `detail_row`-style compact layout, selection accent. Directories
  marked with a chevron; files shown but not enterable (selecting a file still selects it).
- [ ] Navigation: click selects + loads next column; → enters (selects the dir, moves focus to
  next column); ← moves selection up a column; Enter opens as today. Filter and hidden-file
  rules apply per column via the same `rebuild_view` filter fn.
- [ ] Path bar/Ctrl+L: navigate to the deepest visible column's directory (pure fn
  `deepest_col(&self, cols) -> Option<&PathBuf>` for tests).

### 1.3 i18n + tests
- [ ] i18n: "Columns" (view toggle tooltip), any new status strings → es.json + en.json.
- [ ] Tests (app.rs `*_tests` style or a `#[cfg(test)]` in app.rs): ViewMode parse/roundtrip;
  legacy-settings migration (grid bool → variant); `deepest_col`; one app-flow test: build App,
  set view to Columns, `settle`, assert the first column draws entries and selecting a folder
  loads the next (background load awaited via settle).

---

## Task 2 — Live folder monitoring

**Commit:** `Refresh folders that changed outside Ferry`

### 2.1 Signature + periodic check
- [ ] Add to `Pane` (app.rs:250): `sig: Option<(u64, u64)>` — `(mtime_nanos_of_dir, entry_count)`
  or a cheap hash; computed in the existing load path when a `Loaded::Dir` arrives
  (pure fn `signature(entries: &[Entry], dir_mtime: Option<SystemTime>) -> (u64, u64)`,
  unit-tested: count + sum of `name.len() ^ size ^ mtime` style fold, deterministic).
- [ ] In the 1 s poll loop (app.rs:4977–5019): the existing per-pane `Loaded::Check` compares
  dir mtime only. When mtime is unchanged but the pane was loaded more than 2 s ago, spawn the
  same check work to also re-list the dir cheaply (`std::fs::read_dir` count + names fold on the
  background thread) and compare the fold. Different → request a pane reload via the existing
  load path with `Load.fresh = false` semantics (preserve selection/cursor/filter/scroll:
  reload must keep `select` = current selected path when it still exists, else None; clamp
  cursor).
- [ ] Guard rails: skip when the editor is open for that pane, when search view is active,
  while a `Dialog` for that pane is open, and while any job targeting the pane is running
  (check the pane's `job` label state). Reloads are rate-limited to one per 2 s per pane.

### 2.2 Setting + i18n + tests
- [ ] `Pane`-independent setting `monitor: bool` in settings.json (default true), read in
  `with_settings` (561), written in `settings_json` (591). Toggle: none in this wave (document
  the setting; folder menu already has Refresh).
- [ ] Tests: `signature` unit tests (same entries → same sig; one entry changed → different);
  one app-flow test with a temp dir: load, settle, delete a file externally, force the poll
  check, assert `app.entries` shrank (or the reload landed after settle).

---

## Task 3 — Bulk rename

**Commit:** `Add bulk rename`

### 3.1 Pure rename engine
- [ ] New pure fns in files.rs (or a small `#[cfg(test)]`-tested block in app.rs if they only
  serve the dialog — prefer files.rs since undo needs them):
  - `bulk_plan(targets: &[PathBuf], pattern: &str, replacement: &str, regex: bool)
     -> Result<Vec<(PathBuf, PathBuf)>, String>`: computes new paths, detects collisions
     (target exists and isn't one of the targets → Err naming the clash), detects empty results.
     Literal mode replaces **all** occurrences of `pattern` in the file name; regex mode uses
     `grep_regex::Regex` (already a dependency via search.rs) with capture groups allowed
     (`$1` style via `Regex::replace_all` semantics — check grep-regex's API; if it lacks
     replace, use `find_iter` + manual concat).
  - `bulk_apply(plan: Vec<(PathBuf, PathBuf)>) -> Result<Vec<(PathBuf, PathBuf)>, String>`:
     `fs::rename` each pair; on mid-batch failure, revert the completed ones and return Err
     (never half-renamed). Same-directory renames only (both paths share a parent — refuse
     otherwise in `bulk_plan`).
- [ ] Undo: the batch is **one** `Op` entry — `Op::Rename(Vec<(from, to)>)` if the Op enum takes
  Vec, else reuse the existing rename Op shape with multiple pairs; redo reverses. Match the
  tabs/undo design decision "batch = one undo action".

### 3.2 Dialog
- [ ] `Action::AskBulkRename(Vec<PathBuf>)`; F2 on a selection of >1 item opens it (F2 on one
  item keeps today's AskRename). New `Dialog::BulkRename { targets, pattern, replacement,
  regex, plan: Option<Result<Vec<(PathBuf,PathBuf)>, String>> }` drawn in `dialogs` (4181) with
  two text fields (focus order: pattern → replacement), a Regex checkbox, a live preview list
  (`old → new`, greyed when unchanged, red row + message when collision), Rename/Cancel buttons
  (right-aligned row inside `ui.horizontal`, per the repo rule). Enter in a field confirms.
- [ ] `apply` handles AskBulkRename (open dialog) and the confirm path runs `bulk_apply` in a
  `self.job` (renames are fast but same-dir fs::rename on big batches can block; job it), pushes
  one undo Op, refreshes, status `trn("Renamed %n items", n)`.
- [ ] i18n: "Bulk rename…", "Find", "Replace with", "Regex", preview strings, "Renamed %n
  items", collision message → es.json + en.json (counted strings as one/other).
- [ ] Tests: `bulk_plan` unit tests (literal all-occurrences, regex with capture, collision
  detected, empty pattern refused, cross-dir refused); `bulk_apply` unit test with temp dirs
  (success + mid-failure revert); one app-flow test opening the dialog and confirming.

---

## Task 4 — Custom context-menu actions

**Commit:** `Add user-defined file actions`

### 4.1 actions.rs
- [ ] New `src/actions.rs`:
  - `struct ActionDef { name: String, target: Target /* File | Folder | Any */, command: String }`
    with serde Deserialize; file format is one JSON object per `*.action` file in
    `~/.config/ferry/actions/` (path fn `actions_dir()` respecting XDG_CONFIG_HOME, beside
    `settings_file()` app.rs:5666).
  - `fn list(dir: &Path) -> Vec<(PathBuf, ActionDef)>` — sorted by name, malformed files
    skipped, returns `(bad_files, defs)`-style so the app can status-warn once
    (`trn("%n action files skipped", n)`).
  - `fn expand(def: &ActionDef, paths: &[PathBuf]) -> String` — replaces `%f` (first path),
    `%F` (all paths, each shell-quoted via existing quoting if any, else single-quote wrap),
    `%d` (parent of first path). Pure, unit-tested incl. paths with spaces/quotes.
- [ ] Unit tests: valid parse, missing name/command refused, bad JSON skipped, `%F` quoting,
  empty dir.

### 4.2 App wiring
- [ ] `App.actions: Vec<(PathBuf, actions::ActionDef)>` re-scanned on menu open (cheap; also at
  startup). `item_menu` (4007) / `folder_menu` (4123): after built-ins, a separator then one
  `ui.add_enabled` entry per matching def (target File → item_menu; Folder → folder_menu; Any →
  both), label `def.name`, pushes `Action::RunCustom { index, paths }`.
- [ ] `apply` for RunCustom: `self.job(def.name.clone(), move || { Command::new("sh").args(["-c", &cmd])... })`,
  capture stdout+stderr, Err on non-zero exit with the last stderr line (truncated), Ok with
  `tr("Action '%1' finished", name)`. Job completion refreshes the pane (existing job behavior).
- [ ] i18n: "Action '%1' finished", skip message, any menu-adjacent strings → es.json + en.json.
- [ ] Docs: README section "Custom actions" with the JSON format and `%f/%F/%d`; no PKGBUILD
  change (sh is core).
- [ ] Tests: expand/list unit tests; one app-flow test: temp actions dir injected (make the dir
  path a parameter or an App field set in `new` — check how `with_settings` injects; mirror it),
  menu contains the entry, apply runs it and the job's effect lands on disk.

---

## Task 5 — Animated previews (GIF / WebP)

**Commit:** `Animate GIF and WebP previews`

### 5.1 anim.rs
- [ ] New `src/anim.rs`:
  - `struct Anim { frames: Vec<egui::ColorImage>, delays: Vec<std::time::Duration>, loop_: bool }`
    (store decoded frames as `image::RgbaImage` in the loader, convert to ColorImage at upload;
    keep anim.rs egui-free if cheap — ColorImage is egui, so return `Vec<RgbaImage>` and let
    app.rs convert).
  - `fn load(path: &Path) -> Option<Anim>`: `.gif` via `image::codecs::gif::GifDecoder` +
    `image::io::Reader`, `.webp` via the webp animation decoder if the `image` build has it
    (check `image::codecs::webp::WebPDecoder` animation support in 0.25; if the enabled
    features lack animation, enable the `image` crate's animation feature flags in Cargo.toml —
    it's already a dependency, feature flags are not new crates). Caps: file > 32 MiB → None;
    frames > 300 → None (pure fn `capped(frames, bytes) -> bool`, tested).
  - `fn frame_index(anim: &Anim, elapsed: Duration) -> usize` — pure, unit-tested (delays
    accumulate; loops).
- [ ] Tests: generate a 3-frame GIF in-test with the `image` encoder into a temp dir, decode,
    assert frame count + delays; cap fn; frame_index math.

### 5.2 App playback
- [ ] `App.anims: HashMap<PathBuf, (Anim, usize, std::time::Instant)>` — only for the single
    previewed file (details-view zoom ≥ 1.5 preview, app.rs:3813, and any future preview pane).
    Decode on a background thread (`thread::spawn` + `load_tx.send(Loaded::Anim { path,
    anim: Option<Anim> })`), upload per visible frame in `poll` via `ctx.forget`/texture re-add,
    advance in `poll` using `frame_index`, `ctx.request_repaint_until(next_frame_instant)`.
- [ ] Static fallback unchanged: thumbnail still shows first frame / existing cache while the
    anim loads; non-animated files never enter the map. Grid tiles stay static.
- [ ] i18n: none expected (no new user-visible strings); verify.
- [ ] Tests: anim.rs unit tests; one app-flow test: create a temp GIF, set it as the previewed
    path (or call the preview fn directly), settle, assert the anim map holds it and the frame
    index advances after a repaint burst (use `ctx.wait_for_repaint` or sleep+settle).

---

## Task 6 — LUKS unlock from the drive menu

**Commit:** `Unlock encrypted drives`

### 6.1 devices.rs
- [ ] Detect LUKS: `lsblk` FSTYPE `crypto_LUKS` currently lands in `NOT_FILES` (devices.rs:99).
    Change `parse` to emit a `Device { kind: Kind::Encrypted (new variant), locked: true,
    detail: "Encrypted", icon: lock glyph, mount: None }` for crypto_LUKS partitions with no
    mounted child; keep filtering other NOT_FILES entries. Unit tests with synthetic lsblk JSON
    (mirroring existing parse tests).
- [ ] `fn unlock(block: &str) -> Result<String, String>` using the existing `udisks()` helper
    (devices.rs:304): `udisksctl unlock --block-device <block>`; the password prompt is polkit/
    UDisks's, same trust path as mount/format today. Unit-test the arg construction by factoring
    the command builder if the existing code does; otherwise the live check covers it.

### 6.2 App wiring
- [ ] Sidebar device list renders Encrypted devices (they have no mount → clicking asks to
    unlock instead of OpenDevice). Context menu on them: **Unlock…** only.
- [ ] `Action::AskUnlock { block: String }` → confirm dialog explaining the password prompt
    follows → `self.job(tr("Unlocking…"), move || devices::unlock(&block))`; success message
    `tr("Unlocked %1", name)`, failure through `self.error`.
- [ ] i18n: "Unlock…", "Unlocking…", "Unlocked %1", dialog body → es.json + en.json.
- [ ] Tests: parse tests (LUKS → Encrypted device; non-LUKS crypto entries still hidden);
    one app-flow test that AskUnlock's confirm path reaches the job (mock-free: assert dialog
    state transitions, not the udisksctl call).

---

## Task 7 — Write ISO/IMG to USB

**Commit:** `Write disk images to devices`

### 7.1 imager.rs
- [ ] New `src/imager.rs`:
  - `fn plan(image: &Path, target: &devices::Device, root: &Path) -> Result<(), String>`:
    image exists + is a file; target is a whole disk (`device.disk`); **refuse** any disk whose
    mounted partitions include `/`, `/home`, or the current root fs (pure fn taking a list of
    `(block, mountpoints)` — unit-tested with fixture data); refuse non-removable non-boot-safe
    cases with a clear message.
  - `fn write(image: &Path, disk: &str, progress: Option<std::sync::mpsc::Sender<u64>>)
     -> Result<String, String>`: `dd if=<image> of=/dev/<disk> bs=4M conv=fsync status=none`
    via `Command` (dd is coreutils); then verify: `sha256sum <image>` vs
    `dd if=/dev/<disk> bs=1M count=<ceil(size/MiB)> status=none | sha256sum`. Return
    `tr("Wrote %1 and verified", name)`-shaped Ok(String) or Err.
  - Unit tests: plan refusals (system disk, missing image, partition-not-disk); a full
    write+verify round-trip against a loop device is the ignored `FERRY_LOOP`-style test
    (name it `#[ignore]`, document how to run).
- [ ] Progress: parse nothing — status bar shows the job label (`tr("Writing %1…", name)`) and
    the finished message; dd's own progress is optional polish, skip it (ponytail).

### 7.2 App wiring
- [ ] `item_menu`: when the single selection is a `.iso`/`.img` (extension check, pure fn
    `is_disk_image`), add **Write to device…** → `Action::AskWrite(PathBuf)`.
- [ ] `Dialog::AskWrite { image, disks: Vec<devices::Device>, typed: String }`: lists candidate
    disks from `devices::scan()` (whole disks + USB, system disks greyed with the refusal
    reason), a text field "type <diskname> to confirm" (empty disables Write), a plain-language
    warning that the target is destroyed and this cannot be undone. `confirm` runs the plan +
    write in `self.job`.
- [ ] i18n: menu label, dialog warning, typed-confirm placeholder, result messages → es.json +
    en.json. README: mention dd (coreutils, no dep change).
- [ ] Tests: plan unit tests; dialog-state app-flow test (open, type name, Write enabled,
    confirm path reaches job); is_disk_image unit tests.

---

## Task 8 — Drag files/text/links INTO Ferry

**Commit:** `Accept drops from other apps` — **stop condition: if the second wl_data_device is
unstable on this machine (crash/deadlock with the existing source device), stop, report, and
ship features 9–10 instead. Do not destabilize drag-out.**

### 8.1 Receive side in dnd.rs
- [ ] In `Dnd::new` (dnd.rs:66): after the existing source-device setup, bind a **second**
    `wl_data_device` on the same seat/manager. The pump thread (dnd.rs:158) gains listeners:
    - `data_offer`: remember the offer, query `wl_data_offer.offer` for accepted mimes
      (`text/uri-list`, `text/plain`).
    - `enter`: remember serial + pointer location, send `DropEvent::Enter` (for hover feedback).
    - `leave`: `DropEvent::Leave`.
    - `drop`: read the offer (`receive` on `text/uri-list` first, else `text/plain`), parse:
      uri-list lines → `file://` paths and other schemes → links; text/plain → text. Send
      `DropEvent::Drop { paths, links, text }` over the existing channel pattern (dnd.rs already
      has a tx into the app? — check; if not, add `drop_tx` to `Dnd::new` like `load_tx`).
    - `selection`/`action`: accept as Copy (default), Move when Shift was held at drop time —
      read modifiers from the enter event if winit/wayland exposes them, else always Copy and
      document it.
- [ ] Pure fns, unit-tested headless: `parse_uri_list(&str) -> (Vec<PathBuf>, Vec<String>)`
    (file:// percent-decoding via a small stdlib decoder, other schemes kept as links),
    `classify(drops) -> DropKind`.
- [ ] `Dnd::drop_rx` exposed; app drains it in `poll`.

### 8.2 App behavior
- [ ] On `Drop { paths, .. }` with the pointer over the file list: copy into the active pane's
    cwd through the existing paste machinery so `files::unique_name` never-overwrite applies
    (reuse `files::paste` with a synthetic clip if it takes paths, else a small
    `paste_paths(srcs, dest)` helper in files.rs). Status: `trn("Copied %n items here", n)`.
    On `Drop { text }` with no paths: offer to save as a new text file (open the New Text File
    dialog prefilled) — Strata parity. On `Drop { links }`: save each link as a `.url`-style
    file (`[InternetShortcut]\nURL=…`) via `files::unique_name`, never fetched.
- [ ] Hover feedback: on Enter, `self.drag_hover: Option<()>` tints the list background with
    `p.accent` at low alpha; Leave clears. (Skip per-row targeting — the whole pane is the drop
    target; simpler and honest.)
- [ ] README: Wayland-only note. i18n: status strings → es.json + en.json.
- [ ] Tests: parse_uri_list (percent-decoding, mixed schemes, empty lines); classify; one
    app-flow test feeding a synthetic `Drop` through the channel and asserting files landed in
    the temp cwd with unique names. Live verification by hand per AGENTS.md (drag from nautilus/
    browser into the fake-home instance).

---

## Task 9 — Keymap customization

**Commit:** `Read keybindings from ~/.config/ferry/keys.toml`

### 9.1 keys.rs
- [ ] New `src/keys.rs`:
  - `struct Chord { ctrl: bool, shift: bool, alt: bool, key: KeyId }` with
    `parse(&str) -> Result<Chord, String>` — syntax `ctrl+shift+f`, `alt+left`, `f2`,
    `ctrl+num3`, case-insensitive; `KeyEnum` maps to `egui::Key` variants used today.
  - `struct KeyMap { binds: HashMap<KeyId, Chord>, conflicts: Vec<String> }` built from
    `defaults()` (a static table mirroring today's `key`/`keys` matches exactly — enumerate
    every binding in app.rs:2860–2946 into the table) then `apply_toml(&mut self, text: &str,
    warn: &mut Vec<String>)`.
  - Hand-rolled TOML subset parser (~40 lines): lines of `"<action>" = "<chord>"` under an
    optional `[keys]` header, `#` comments, blank lines skipped; anything else → warn line.
    Unit tests: valid file, unknown action id (warn), bad chord (warn), malformed line (warn),
    duplicate binding (warn, last wins or first wins — pick first, document).
  - Action ids are stable slugs: `"open"`, `"up"`, `"back"`, `"forward"`, `"rename"`, `"trash"`,
    `"delete"`, `"properties"`, `"terminal"`, `"new_folder"`, `"new_file"`, `"select_all"`,
    `"hidden"`, `"bookmark"`, `"copy_path"`, `"zoom_in"`, `"zoom_out"`, `"zoom_reset"`,
    `"view_details"`, `"view_grid"`, `"view_columns"`, `"split"`, `"switch_pane"`, `"tab_new"`,
    `"tab_close"`, `"tab_next"`, `"tab_prev"`, `"undo"`, `"redo"`, `"refresh"`, `"help"`,
    `"search"`, `"filter"`.
- [ ] Always-on system chords stay hard-coded (Ctrl+Q, Ctrl+L, Ctrl+Z, Ctrl+Shift+Z,
    Ctrl+Shift+F, Ctrl+F, Ctrl+T, Ctrl+W, Ctrl+Tab) — documented in README and in a keys.rs
    comment.

### 9.2 App rewiring (biggest mechanical diff — own commit)
- [ ] `App.keys`/`key` (app.rs:2799/2860): replace the non-system arm of the match with a
    `KeyMap::match_key(&self.keys, input) -> Option<KeyId>` lookup, then match on KeyId to push
    the same Actions. Type-ahead `jump_to` still consumes unbound printable keys.
- [ ] Load `keys.toml` at startup beside settings (`keys_file()`); warnings (unknown action,
    bad chord) go to the status bar once, each naming the line. Missing file = defaults.
- [ ] F1 help overlay: render from the same KeyMap table (it already lists bindings — make it
    read the table instead of the literal strings at app.rs:5771) so help never drifts.
- [ ] README: the full default table + file format + examples. i18n: help labels already tr();
    warn strings → es.json + en.json.
- [ ] Tests: parse/chord/warn unit tests; one app-flow test: inject a keys.toml rebinding
    `"up"` to `ctrl+u` (mirror how tests inject settings), send the chord through the same
    input path the app-flow tests use, assert navigation happened.

---

## Task 10 — GVfs locations in the path bar

**Commit:** `Browse GVfs locations (smb://, sftp://, …)`

### 10.1 Pure layer
- [ ] New `src/gvfs.rs`:
  - `fn classify_uri(&str) -> Option<&'static str>` — "sftp", "smb", "ftp", "dav", "mtp",
    "afc" when the string parses as `<scheme>://…`; None for plain paths and file://.
  - `fn parse_listing(&str, base: &str) -> Vec<Entry>` — parse `gio list -A --output-format`
    or plain `gio list` output plus `gio info` fields into `files::Entry`s (name, is_dir, size,
    mtime where present). Fixture-string unit tests (no gio needed).
  - `fn uri_join(base: &str, name: &str) -> String` — scheme-safe join, unit-tested
    (trailing slashes, encoded chars).

### 10.2 App layer (browse-only, per spec)
- [ ] `Pane` gains `uri: Option<String>`; when Some, the pane's entries come from gio instead
    of `std::fs`. Load path: `self.job`/thread runs `gio info <uri>` (exists? dir?) then
    `gio list <uri>` on a background thread; `Loaded::Dir` carries the synthetic entries and a
    `via_gvfs: bool`. Path bar shows the URI; Ctrl+L accepts a URI (classify_uri decides).
- [ ] History/back/forward store URIs as strings in the same stacks (they're display strings;
    `Go` stays PathBuf for local, add `GoUri(String)` or make Go take an enum — pick the smaller
    diff after reading `Go`'s call sites).
- [ ] Guard disk-only ops when `uri.is_some()`: paste/rename/trash/compress/extract/chmod/
    properties-usage show `tr("Read-only network view")` status instead of acting. Open (xdg-open
    on the URI), copy-path, bookmark (as text) stay enabled.
- [ ] Sidebar Network section: no new UI — the path bar is the entry point (spec decision);
    document `smb://server/share` in README.
- [ ] i18n: "Read-only network view", connect hints, gio error wording → es.json + en.json.
- [ ] Tests: classify_uri, parse_listing fixtures, uri_join; one app-flow test with a fake
    gio: make the gio command path injectable (App field defaulting to "gio", tests point it at
    a shell script in a temp dir printing fixture output), assert the pane lists entries and
    paste is refused. Live check by hand: `FERRY_GVFS=1`-gated ignored test opening a real
    `sftp://` only if the user has one (document, don't require).

---

## Task 11 — Final verification (after feature 10)

- [ ] `cargo fmt && cargo clippy --all-targets --locked -- -D warnings && cargo test --locked`
      green.
- [ ] CHANGELOG *Unreleased*: one bullet per feature, user-facing wording.
- [ ] Live pass per AGENTS.md: fake-home debug build (`HOME=$S/home …`), never real folders;
      hyprctl window targeting by PID; grim screenshots of columns view, animated preview,
      bulk-rename dialog, write-to-device dialog; verify drag-in/out both directions; restore
      clipboard if touched.
- [ ] Do not push or tag (AGENTS.md rule).
