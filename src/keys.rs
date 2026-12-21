//! Keybindings: the default table, `~/.config/ferry/keys.toml` overrides, and matching.
//!
//! The chords below are the actions a user may rebind. A handful of system chords
//! (Ctrl+Q quit, Ctrl+L path edit, Ctrl+F filter, Ctrl+Shift+F search, Ctrl+T / Ctrl+W
//! / Ctrl+Tab tabs, Ctrl+Z / Ctrl+Shift+Z undo) stay hard-coded in `App::keys` and are
//! deliberately absent here — they must work no matter what keys.toml says.

use crate::i18n::tr;

/// The key part of a chord, limited to the variants the app uses.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum KeyId {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Enter,
    Space,
    Escape,
    Backspace,
    Delete,
    Tab,
    Plus,
    Minus,
    Num0,
    Num1,
    Num2,
    Num3,
    A,
    C,
    D,
    F,
    H,
    I,
    L,
    N,
    O,
    U,
    X,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
}

impl KeyId {
    /// The spelling used in keys.toml, the help overlay and warnings.
    fn name(self) -> &'static str {
        use KeyId::*;
        match self {
            Left => "left",
            Right => "right",
            Up => "up",
            Down => "down",
            Home => "home",
            End => "end",
            PageUp => "pageup",
            PageDown => "pagedown",
            Enter => "enter",
            Space => "space",
            Escape => "esc",
            Backspace => "backspace",
            Delete => "del",
            Tab => "tab",
            Plus => "plus",
            Minus => "minus",
            Num0 => "num0",
            Num1 => "num1",
            Num2 => "num2",
            Num3 => "num3",
            A => "a",
            C => "c",
            D => "d",
            F => "f",
            H => "h",
            I => "i",
            L => "l",
            N => "n",
            O => "o",
            U => "u",
            X => "x",
            F1 => "f1",
            F2 => "f2",
            F3 => "f3",
            F4 => "f4",
            F5 => "f5",
            F6 => "f6",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        use KeyId::*;
        Some(match text {
            "left" => Left,
            "right" => Right,
            "up" => Up,
            "down" => Down,
            "home" => Home,
            "end" => End,
            "pageup" | "pgup" => PageUp,
            "pagedown" | "pgdn" => PageDown,
            "enter" | "return" => Enter,
            "space" => Space,
            "esc" | "escape" => Escape,
            "backspace" | "bs" => Backspace,
            "del" | "delete" => Delete,
            "tab" => Tab,
            "plus" | "equals" => Plus,
            "minus" => Minus,
            "num0" => Num0,
            "num1" => Num1,
            "num2" => Num2,
            "num3" => Num3,
            "a" => A,
            "c" => C,
            "d" => D,
            "f" => F,
            "h" => H,
            "i" => I,
            "l" => L,
            "n" => N,
            "o" => O,
            "u" => U,
            "x" => X,
            "f1" => F1,
            "f2" => F2,
            "f3" => F3,
            "f4" => F4,
            "f5" => F5,
            "f6" => F6,
            _ => return None,
        })
    }
}

/// The `KeyId` an egui key event refers to, or None for keys the table has no bindings for
/// (F7 and beyond, for instance).
pub fn from_egui(key: eframe::egui::Key) -> Option<KeyId> {
    use eframe::egui::Key as K;
    let id = match key {
        K::ArrowLeft => KeyId::Left,
        K::ArrowRight => KeyId::Right,
        K::ArrowUp => KeyId::Up,
        K::ArrowDown => KeyId::Down,
        K::Home => KeyId::Home,
        K::End => KeyId::End,
        K::PageUp => KeyId::PageUp,
        K::PageDown => KeyId::PageDown,
        K::Enter => KeyId::Enter,
        K::Space => KeyId::Space,
        K::Escape => KeyId::Escape,
        K::Backspace => KeyId::Backspace,
        K::Delete => KeyId::Delete,
        K::Tab => KeyId::Tab,
        K::Plus => KeyId::Plus,
        K::Equals => KeyId::Plus,
        K::Minus => KeyId::Minus,
        K::Num0 => KeyId::Num0,
        K::Num1 => KeyId::Num1,
        K::Num2 => KeyId::Num2,
        K::Num3 => KeyId::Num3,
        K::A => KeyId::A,
        K::C => KeyId::C,
        K::D => KeyId::D,
        K::F => KeyId::F,
        K::H => KeyId::H,
        K::I => KeyId::I,
        K::L => KeyId::L,
        K::N => KeyId::N,
        K::O => KeyId::O,
        K::U => KeyId::U,
        K::X => KeyId::X,
        K::F1 => KeyId::F1,
        K::F2 => KeyId::F2,
        K::F3 => KeyId::F3,
        K::F4 => KeyId::F4,
        K::F5 => KeyId::F5,
        K::F6 => KeyId::F6,
        _ => return None,
    };
    Some(id)
}

/// A parsed chord: at most ctrl, shift and alt plus one key.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Chord {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: KeyId,
}

impl Chord {
    /// Parses `ctrl+shift+f`, `alt+left`, `f2`, `ctrl+num3` …, case-insensitive.
    pub fn parse(text: &str) -> Result<Chord, String> {
        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;
        let mut key = None;
        for part in text.split('+') {
            let part = part.trim().to_ascii_lowercase();
            match part.as_str() {
                "ctrl" | "control" => ctrl = true,
                "shift" => shift = true,
                "alt" | "opt" | "option" => alt = true,
                _ => {
                    if key.is_some() {
                        return Err(tr("two keys in chord `%1`").replace("%1", text));
                    }
                    key = Some(KeyId::parse(&part).ok_or_else(|| {
                        tr("unknown key `%1` in chord `%2`")
                            .replace("%1", &part)
                            .replace("%2", text)
                    })?);
                }
            }
        }
        key.map(|key| Chord {
            ctrl,
            shift,
            alt,
            key,
        })
        .ok_or_else(|| tr("chord `%1` has no key").replace("%1", text))
    }

    /// Whether a pressed key matches, ignoring the Mac ⌘ alias (egui sets `command`
    /// to the control key on Linux and Windows, so both mean the same here).
    /// On most layouts `+` is typed with Shift, so a chord naming `plus` without Shift also
    /// takes it with Shift held.
    pub fn matches(&self, key: KeyId, ctrl: bool, shift: bool, alt: bool) -> bool {
        let shift_ok = shift == self.shift || (key == KeyId::Plus && shift && !self.shift);
        key == self.key && ctrl == self.ctrl && shift_ok && alt == self.alt
    }

    /// The spelling used in the help overlay and tooltips.
    pub fn to_display(self) -> String {
        let mut text = String::new();
        if self.ctrl {
            text.push_str("Ctrl+");
        }
        if self.shift {
            text.push_str("Shift+");
        }
        if self.alt {
            text.push_str("Alt+");
        }
        let mut chars = self.key.name().chars();
        if let Some(first) = chars.next() {
            text.extend(first.to_uppercase());
            text.extend(chars);
        }
        text
    }
}

/// One rebindable action: its stable id, the help-overlay description and its default chord.
pub struct Binding {
    pub id: &'static str,
    pub description: &'static str,
    pub chord: Chord,
}

/// The defaults, mirroring the hand-written matches in `App::key` exactly.
pub fn defaults() -> Vec<Binding> {
    let chord = |ctrl, shift, alt, key| Chord {
        ctrl,
        shift,
        alt,
        key,
    };
    use KeyId::*;
    vec![
        Binding {
            id: "up",
            description: "Parent folder",
            chord: chord(false, false, true, Up),
        },
        Binding {
            id: "back",
            description: "Back",
            chord: chord(false, false, true, Left),
        },
        Binding {
            id: "back_alt",
            description: "Back",
            chord: chord(false, false, false, Backspace),
        },
        Binding {
            id: "forward",
            description: "Forward",
            chord: chord(false, false, true, Right),
        },
        Binding {
            id: "home",
            description: "Home folder",
            chord: chord(false, false, true, Home),
        },
        Binding {
            id: "open",
            description: "Open",
            chord: chord(false, false, false, Enter),
        },
        Binding {
            id: "properties",
            description: "Properties",
            chord: chord(false, false, true, Enter),
        },
        Binding {
            id: "rename",
            description: "Rename",
            chord: chord(false, false, false, F2),
        },
        Binding {
            id: "trash",
            description: "Move to Trash",
            chord: chord(false, false, false, Delete),
        },
        Binding {
            id: "delete",
            description: "Delete permanently",
            chord: chord(false, true, false, Delete),
        },
        Binding {
            id: "terminal",
            description: "Open Terminal Here",
            chord: chord(false, false, false, F4),
        },
        Binding {
            id: "terminal_alt",
            description: "Open Terminal Here",
            chord: chord(false, false, true, X),
        },
        Binding {
            id: "split",
            description: "Toggle Split View",
            chord: chord(false, false, false, F3),
        },
        Binding {
            id: "switch_pane",
            description: "Switch Pane",
            chord: chord(false, false, false, F6),
        },
        Binding {
            id: "refresh",
            description: "Refresh",
            chord: chord(false, false, false, F5),
        },
        Binding {
            id: "select_all",
            description: "Select All",
            chord: chord(true, false, false, A),
        },
        Binding {
            id: "hidden",
            description: "Hidden files",
            chord: chord(true, false, false, H),
        },
        Binding {
            id: "bookmark",
            description: "Add to Bookmarks",
            chord: chord(true, false, false, D),
        },
        Binding {
            id: "new_file",
            description: "New Text File",
            chord: chord(true, false, true, N),
        },
        Binding {
            id: "new_folder",
            description: "New Folder",
            chord: chord(true, true, false, N),
        },
        Binding {
            id: "copy_path",
            description: "Copy Path",
            chord: chord(true, false, true, C),
        },
        Binding {
            id: "zoom_in",
            description: "Zoom in",
            chord: chord(true, false, false, Plus),
        },
        Binding {
            id: "zoom_out",
            description: "Zoom out",
            chord: chord(true, false, false, Minus),
        },
        Binding {
            id: "zoom_reset",
            description: "Reset zoom",
            chord: chord(true, false, false, Num0),
        },
        Binding {
            id: "view_details",
            description: "Details view",
            chord: chord(true, false, false, Num1),
        },
        Binding {
            id: "view_grid",
            description: "Icons view",
            chord: chord(true, false, false, Num2),
        },
        Binding {
            id: "view_columns",
            description: "Columns view",
            chord: chord(true, false, false, Num3),
        },
        Binding {
            id: "help",
            description: "Keyboard shortcuts",
            chord: chord(false, false, false, F1),
        },
    ]
}

/// Chords `App::keys` handles before the key map (filter, search, path edit, tabs) or that
/// arrive as clipboard events: binding one would fire both, so keys.toml can't take them.
const RESERVED: [&str; 8] = [
    "ctrl+f",
    "ctrl+shift+f",
    "ctrl+i",
    "ctrl+l",
    "ctrl+tab",
    "ctrl+shift+tab",
    "ctrl+c",
    "ctrl+x",
];

/// The action table after defaults plus keys.toml, with the warnings `apply` collected.
pub struct KeyMap {
    pub bindings: Vec<Binding>,
    /// "line 3: unknown action `nope`" and friends, one per bad line.
    pub warnings: Vec<String>,
}

impl KeyMap {
    pub fn new() -> KeyMap {
        KeyMap {
            bindings: defaults(),
            warnings: Vec::new(),
        }
    }

    /// The chord an action id is bound to, or None when the id is unknown.
    #[cfg(test)]
    pub fn chord(&self, id: &str) -> Option<Chord> {
        self.bindings.iter().find(|b| b.id == id).map(|b| b.chord)
    }

    /// The help rows (chord display, description), in table order.
    pub fn help_rows(&self) -> Vec<(String, String)> {
        self.bindings
            .iter()
            .map(|b| (b.chord.to_display(), b.description.to_string()))
            .collect()
    }

    /// Applies a keys.toml file: `"<action>" = "<chord>"` lines under an optional
    /// `[keys]` header, `#` comments (whole-line or trailing) and blank lines skipped;
    /// anything else warns. The file is taken as a whole, so two actions can swap chords; a
    /// chord that still ends up on two actions keeps the earlier line and warns.
    pub fn apply_toml(&mut self, text: &str) {
        let has_sections = text.lines().any(|l| l.trim().starts_with('['));
        let mut in_keys = false;
        let mut wanted: Vec<Wanted> = Vec::new();
        for (n, line) in text.lines().enumerate() {
            let number = n + 1;
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') {
                in_keys = line == "[keys]";
                continue;
            }
            if has_sections && !in_keys {
                self.warn(
                    number,
                    tr("skipped `%1` (outside [keys])").replace("%1", line),
                );
                continue;
            }
            if let Some(entry) = self.parse_line(line, number) {
                wanted.push(entry);
            }
        }
        let defaults: Vec<Chord> = self.bindings.iter().map(|b| b.chord).collect();
        for w in &wanted {
            if let Some(b) = self.bindings.iter_mut().find(|b| b.id == w.id) {
                b.chord = w.chord;
            }
        }
        // Undo the latest override that still clashes until none does. Each pass drops one,
        // so this ends; a default coming back may clash again, hence the loop.
        loop {
            let clash = wanted.iter().rposition(|w| {
                self.chord_of(w.id) == Some(w.chord)
                    && self
                        .bindings
                        .iter()
                        .any(|b| b.id != w.id && b.chord == w.chord)
            });
            let Some(i) = clash else { break };
            let w = wanted.remove(i);
            let other = self
                .bindings
                .iter()
                .find(|b| b.id != w.id && b.chord == w.chord)
                .map_or("", |b| b.id);
            self.warn(
                w.number,
                tr("`%1` is already `%2`")
                    .replace("%1", &w.value)
                    .replace("%2", other),
            );
            if let Some((b, d)) = self
                .bindings
                .iter_mut()
                .zip(&defaults)
                .find(|(b, _)| b.id == w.id)
            {
                b.chord = *d;
            }
        }
    }

    fn chord_of(&self, id: &str) -> Option<Chord> {
        self.bindings.iter().find(|b| b.id == id).map(|b| b.chord)
    }

    fn warn(&mut self, number: usize, message: String) {
        self.warnings.push(
            tr("line %1: %2")
                .replace("%1", &number.to_string())
                .replace("%2", &message),
        );
    }

    /// One `"action" = "chord"` line, or None after warning why it can't be used.
    fn parse_line(&mut self, line: &str, number: usize) -> Option<Wanted> {
        let Some((action, value)) = line.split_once('=') else {
            self.warn(
                number,
                tr("`%1` is not `\"action\" = \"chord\"`").replace("%1", line),
            );
            return None;
        };
        let action = action.trim().trim_matches('"').trim_matches('\'');
        let value = value.trim();
        // A quoted value ends at its closing quote; anything after it (a # comment) is ignored.
        let value = match value.chars().next() {
            Some(q @ ('"' | '\'')) => value[1..].split(q).next().unwrap_or(""),
            _ => value.split('#').next().unwrap_or("").trim(),
        };
        let Some(id) = self.bindings.iter().map(|b| b.id).find(|id| *id == action) else {
            self.warn(number, tr("unknown action `%1`").replace("%1", action));
            return None;
        };
        let chord = match Chord::parse(value) {
            Ok(chord) => chord,
            Err(message) => {
                self.warn(number, message);
                return None;
            }
        };
        if RESERVED.iter().any(|r| Chord::parse(r) == Ok(chord)) {
            self.warn(
                number,
                tr("`%1` is kept for a built-in shortcut").replace("%1", value),
            );
            return None;
        }
        Some(Wanted {
            number,
            id,
            chord,
            value: value.to_owned(),
        })
    }
}

/// One usable keys.toml line.
struct Wanted {
    number: usize,
    id: &'static str,
    chord: Chord,
    value: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn chord(text: &str) -> Chord {
        Chord::parse(text).unwrap()
    }

    #[test]
    fn parses_chords() {
        let c = chord("ctrl+shift+f");
        assert!(c.ctrl && c.shift && !c.alt && c.key == KeyId::F);
        assert!(chord("ALT+left").alt && chord("alt+left").alt);
        assert_eq!(chord("f2").key, KeyId::F2);
        assert!(!chord("f2").ctrl);
        assert_eq!(chord("ctrl+num3").key, KeyId::Num3);
        assert_eq!(chord("esc").key, KeyId::Escape);
    }

    #[test]
    fn rejects_bad_chords() {
        assert!(Chord::parse("").is_err());
        assert!(Chord::parse("ctrl").is_err());
        assert!(Chord::parse("ctrl+z+f").is_err());
        assert!(Chord::parse("ctrl+nope").is_err());
    }

    #[test]
    fn display_rounds_trips_through_parse() {
        for text in ["ctrl+shift+n", "alt+left", "del", "ctrl+num3", "shift+del"] {
            let parsed = Chord::parse(text).unwrap();
            assert_eq!(
                Chord::parse(&parsed.to_display()).unwrap(),
                parsed,
                "display `{}`",
                parsed.to_display()
            );
        }
    }

    #[test]
    fn matches_ignores_only_the_exact_combination() {
        let c = chord("ctrl+shift+n");
        assert!(c.matches(KeyId::N, true, true, false));
        assert!(!c.matches(KeyId::N, true, false, false));
        assert!(!c.matches(KeyId::N, true, true, true));
    }

    #[test]
    fn defaults_have_no_conflicts() {
        let map = KeyMap::new();
        let mut seen: HashMap<Chord, &str> = HashMap::new();
        for b in &map.bindings {
            assert!(
                seen.insert(b.chord, b.id).is_none(),
                "{} and {} share {}",
                seen[&b.chord],
                b.id,
                b.chord.to_display()
            );
        }
    }

    #[test]
    fn toml_rebinds_and_warns() {
        let mut map = KeyMap::new();
        map.apply_toml(
            "# my keys\n\
             [keys]\n\
             \"up\" = \"ctrl+u\"\n\
             \"nope\" = \"f9\"\n\
             \"back\" = \"ctrl+u\"\n\
             broken line\n\
             \"open\" = \"ctrl+o\"\n",
        );
        assert_eq!(map.chord("up"), Some(chord("ctrl+u")));
        assert_eq!(map.chord("open"), Some(chord("ctrl+o")));
        assert_eq!(map.warnings.len(), 3);
        // Clashes are settled after every line is read, so their warnings come last.
        assert!(map.warnings[0].contains("unknown action `nope`"));
        assert!(map.warnings[1].contains("line 6"));
        assert!(map.warnings[2].contains("line 5") && map.warnings[2].contains("already `up`"));
        // The clashing line left "back" on its default.
        assert_eq!(map.chord("back"), KeyMap::new().chord("back"));
    }

    #[test]
    fn toml_swaps_and_takes_trailing_comments() {
        let mut map = KeyMap::new();
        let (back, forward) = (map.chord("back").unwrap(), map.chord("forward").unwrap());
        map.apply_toml(&format!(
            "\"back\" = \"{}\"  # swapped\n\"forward\" = '{}'\n\"open\" = ctrl+o # bare\n",
            forward.to_display(),
            back.to_display()
        ));
        assert!(map.warnings.is_empty(), "{:?}", map.warnings);
        assert_eq!(map.chord("back"), Some(forward));
        assert_eq!(map.chord("forward"), Some(back));
        assert_eq!(map.chord("open"), Some(chord("ctrl+o")));
    }

    #[test]
    fn toml_refuses_built_in_shortcuts() {
        let mut map = KeyMap::new();
        let up = map.chord("up");
        map.apply_toml("\"up\" = \"ctrl+f\"\n");
        assert_eq!(map.chord("up"), up);
        assert!(map.warnings[0].contains("built-in"), "{:?}", map.warnings);
    }

    #[test]
    fn defaults_avoid_built_in_shortcuts() {
        for b in KeyMap::new().bindings {
            assert!(
                !RESERVED.iter().any(|r| Chord::parse(r) == Ok(b.chord)),
                "{}",
                b.id
            );
        }
    }

    #[test]
    fn plus_matches_with_or_without_shift() {
        let c = chord("ctrl+plus");
        assert!(c.matches(KeyId::Plus, true, false, false));
        assert!(c.matches(KeyId::Plus, true, true, false));
        assert!(!chord("ctrl+minus").matches(KeyId::Minus, true, true, false));
    }

    #[test]
    fn toml_without_header_still_works() {
        let mut map = KeyMap::new();
        map.apply_toml("\"trash\" = \"shift+d\"");
        assert_eq!(map.chord("trash"), Some(chord("shift+d")));
        assert!(map.warnings.is_empty());
    }

    #[test]
    fn help_rows_follow_the_table() {
        let mut map = KeyMap::new();
        map.apply_toml("[keys]\n\"up\" = \"ctrl+u\"");
        let rows = map.help_rows();
        assert!(rows.iter().any(|(keys, _)| keys == "Ctrl+U"));
    }
}
