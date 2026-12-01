//! The tables of edom's `docs/notes/owner-keys.md` (decision 0027), read for the tests that check them:
//! `core/tests/key_table.rs` (edom's defaults and the example keys bound from Rust) and
//! `tests/integration/tests/owner_config.rs` (a real init directory's keys, when
//! `EDOM_OWNER_CONFIG` names one).
#![allow(dead_code)]

use edom_core::{Editor, KeyOutcome, KeySeq};

/// edom's `docs/notes/owner-keys.md`, read from the edom checkout this distribution builds
/// with.
pub fn keys_md() -> String {
    std::fs::read_to_string(edom_test_support::edom_root().join("docs/notes/owner-keys.md"))
        .expect("edom's docs/notes/owner-keys.md")
}

/// Statuses whose rows name a binding edom has.
pub const CHECKED: [&str; 5] = ["have", "ported", "different", "conflict", "default"];

/// Every status a row may have.
pub const STATUSES: [&str; 8] = [
    "have",
    "ported",
    "different",
    "conflict",
    "in progress",
    "needs a feature",
    "n/a",
    "default",
];

/// Where a row says edom binds its key.
pub const BOUND: [&str; 4] = ["core", "~/.edom", "core, ~/.edom", "—"];

#[derive(Debug)]
pub struct Row {
    pub line: usize,
    pub key: String,
    pub place: String,
    pub command: Option<String>,
    /// Where edom binds it: `core`, `~/.edom`, both, or `—`.
    pub bound: String,
    pub status: String,
}

impl Row {
    /// Whether the row names one command edom binds the key to.
    pub fn checked(&self) -> Option<&str> {
        let command = self.command.as_deref()?;
        CHECKED.contains(&self.status.as_str()).then_some(command)
    }
}

/// The text of a cell that is one piece of code (`` `x` ``), if it is.
fn code(cell: &str) -> Option<String> {
    let inner = cell.strip_prefix('`')?.strip_suffix('`')?;
    (!inner.contains('`')).then(|| inner.to_owned())
}

/// The rows of the key tables: those whose first cell is a key in backticks and that have
/// seven cells.
pub fn rows() -> Vec<Row> {
    let mut rows = Vec::new();
    for (i, line) in keys_md().lines().enumerate() {
        let Some(body) = line.strip_prefix("| `") else {
            continue;
        };
        let cells: Vec<&str> = format!("`{body}")
            .leak()
            .split(" | ")
            .map(str::trim)
            .collect();
        if cells.len() != 7 {
            continue;
        }
        let (Some(key), Some(place)) = (code(cells[0]), code(cells[1])) else {
            continue;
        };
        rows.push(Row {
            line: i + 1,
            key,
            place,
            command: code(cells[3]),
            bound: cells[4].to_owned(),
            status: cells[5].trim_end_matches(" |").to_owned(),
        });
    }
    rows
}

pub fn chords(ed: &mut Editor, keys: &str) -> KeyOutcome {
    let seq: KeySeq = keys.parse().unwrap();
    let mut last = KeyOutcome::Pending;
    for chord in seq.chords() {
        last = ed.handle_key(*chord);
    }
    last
}

/// The keymap layers a kind of buffer brings.
fn mode_layers(place: &str) -> Option<&'static [&'static str]> {
    Some(match place {
        "jj" => &["vc", "vc/normal", "jj", "jj/normal"],
        "magit" => &["vc", "vc/normal", "magit", "magit/normal"],
        "dired" => &["dired", "dired/normal"],
        "dired-emacs" => &["dired", "dired/emacs"],
        "agda" => &["agda", "agda/normal"],
        "helia" => &["helia-mode", "helia-mode/normal"],
        "terminal" => &["terminal", "terminal/normal"],
        "terminal-insert" => &["terminal", "terminal/insert"],
        _ => return None,
    })
}

/// `ed` put in the context a row names, with the buffer keys are looked up in.
pub fn context_in(mut ed: Editor, place: &str) -> Editor {
    ed.set_evil(!matches!(place, "global" | "dired-emacs"));
    match place {
        "global" | "leader" | "normal" => {}
        "visual" => {
            chords(&mut ed, "v");
        }
        "insert" => {
            chords(&mut ed, "i");
        }
        "minibuffer" | "minibuffer-normal" => {
            ed.run_command("execute-extended-command", None);
            assert!(ed.minibuffer().is_some(), "M-x prompts");
            if place == "minibuffer-normal" {
                chords(&mut ed, "ESC");
            }
        }
        "file-prompt" => {
            ed.run_command("find-file", None);
            assert!(ed.minibuffer().is_some(), "find-file prompts");
        }
        other => {
            let layers = mode_layers(other).unwrap_or_else(|| panic!("unknown place {other}"));
            let buffer = ed.current_buffer();
            for layer in layers {
                ed.set_layer_enabled_in(layer, buffer, true).unwrap();
            }
            if other.ends_with("-insert") {
                chords(&mut ed, "i");
            }
        }
    }
    ed
}
