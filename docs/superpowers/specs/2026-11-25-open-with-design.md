# Open With — Design

Date: 2026-11-25
Status: Approved by user

## Problem

README "Known limitations": "*Open with…* (choosing among apps) isn't there yet; files open in
their default app." Files open via `xdg-open` only; the user cannot pick which app opens a file
(video player, text editor, browser, …).

## Decisions (all confirmed with user)

| Question | Decision |
|----------|----------|
| Candidates shown | Installed apps that claim the file's MIME type. No "all apps" fallback group. |
| Selection | Arrow keys + mouse over the list; Enter launches the highlighted app. |
| Default app | "Always use this app" checkbox in the dialog; when checked, the pick becomes the system default (user `~/.config/mimeapps.list`). The current default is marked in the list. |
| Scope | Single file only (like "Open With Default App"). No multi-select. |
| No apps / unknown type | Dialog says so and offers nothing to launch. |
| Search box | None. |
| i18n | Every visible string through `tr()`; added to `src/i18n/es.json`. |
| Docs | README limitation line removed; CHANGELOG entry under *Unreleased*. |
| Dependencies | None. `gio` is already a runtime tool (README line 158); `serde_json` is not needed — see below. |

## How it works — `gio` on this desktop (glib 2.90.1, verified)

This glib has the unified `gio mime` subcommand; there is no `gio list-apps` / `list-mime-apps`.

1. **The file's type**: `gio info --attributes=standard::content-type <path>` → last line
   `standard::content-type: text/plain`. (Same shared-mime-info database Ferry already reads via
   globs2; no local fallback needed.)
2. **Candidates + current default**: `gio mime <type>`:
   ```
   Default application for “text/plain”: nvim.desktop
   Registered applications:
   	omawrite.desktop
   	nvim.desktop
   	libreoffice-writer.desktop
   Recommended applications:
   	…
   ```
   or `No default applications for “<type>”` when nothing claims it. Show the *Recommended*
   list, falling back to *Registered* if that is empty.
3. **App names**: app ids are desktop-file ids (`mpv.desktop`). Read `Name=` from the
   desktop file (`~/.local/share/applications`, `$XDG_DATA_DIRS/applications`,
   `/usr/local/share/applications`, `/usr/share/applications`), with a locale-aware fallback
   (`Name[es]` before `Name=` when the locale is Spanish, say). `thumbs.rs` already parses
   desktop files' `Name`-like fields, so this fits the house style.
4. **Launch**: `gio launch <app-id> <path>` (same helper path as `open_external` today:
   `self.launch(command, name)` reports a failed spawn/wait in the status bar).
5. **Set default**: `gio mime <type> <app-id>` writes the user's `mimeapps.list` — the
   same behavior as Dolphin's "Set as Default".

All of 1–3 and 5 run off the UI thread (a background thread sends the result through the
existing `Loaded` channel, exactly like `Loaded::Listing` does for the Extract dialog).

## Wiring into Ferry

- **`src/openwith.rs`** (new, small): `App { id, name, default: bool }`,
  `apps(path) -> Result<(mime: String, Vec<App>), String>`, and `set_default(mime, id)`.
- **`Action::OpenWith(PathBuf)`** — from `item_menu`, right after "Open With Default App"
  (enabled for a single non-folder file). No global shortcut.
- **`Dialog::OpenWith { path, result: Option<Result<(String, Vec<App>)>>, cursor: usize,
  always: bool }`** — `result == None` is the "asking gio…" state. Drawn like the other
  dialogs (its own button row, added to the OK/Cancel `matches!` exclusion list): a
  scrollable list of apps (current default marked, e.g. "· default" suffix), the checkbox,
  an accent **Open** button and **Cancel**. ArrowUp/ArrowDown move the cursor — the dialog
  handles them itself, since `keys()` is skipped while any dialog is open. Enter = Open.
- **`Loaded::Apps { path, result }`** — handled in `App::poll` like `Loaded::Listing`:
  applied only if the dialog still shows that same path.
- **Confirm** (`App::confirm`): `gio launch` the chosen app; if `always`, `set_default`
  first — its failure is an error in the status bar but the launch still happens (the app
  the user just picked is what matters most).

## Left to the builder

- Exact list-row look (marking the default, scroll area size) within the dialog's existing
  width and theme palette.
- The precise parse of `gio mime` output (tabs, the "No default applications" line) and how
  locale lookup reads `LANG`.
- App-flow test: build an `App` on a real `egui::Context`, push `Action::OpenWith`, settle,
  assert the dialog opens and an empty-state result renders without panicking (gio on the CI
  box is real; the test must not depend on which apps are installed — it should inject the
  `Loaded::Apps` result directly, the way other tests drive state, and assert UI state, not
  the app list).

## Non-goals

- Multi-file "open with", per-user vs system defaults, editing the desktop database, a
  "remember for this folder" option.
