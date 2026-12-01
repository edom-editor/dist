//! The keys of an Emacs configuration in edom (`docs/notes/owner-keys.md`, decision 0027), and the
//! commands written for them.
//!
//! `every_key_in_the_table_runs_what_the_table_says` reads the tables of `docs/notes/owner-keys.md`
//! and checks, for each row edom has, that `describe-key` in that row's context names the
//! row's command, with the example keys bound as an init file binds them
//! (`edom_example_config`, decision 0127; a real init directory is loaded and checked
//! against the same table in `tests/integration/tests/owner_config.rs` when
//! `EDOM_OWNER_CONFIG` names one). Rows bound in `core` are checked without them too:
//! edom's defaults (decision 0035).

use crate::keys_md;
use edom_example_config as example_config;

use keys_md::{chords, rows, CHECKED, STATUSES};

use std::path::{Path, PathBuf};
use std::sync::Arc;

use edom_core::evil::EVIL_LEADER_LAYER;
use edom_core::{Editor, KeyChord, KeyOutcome, KeySeq, MemFs, Value};

fn type_str(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(KeyChord::char(c));
    }
}

fn ran(command: &str) -> KeyOutcome {
    KeyOutcome::Ran {
        command: command.to_owned(),
    }
}

/// Home is `/home/me`, the working directory `/home/me/proj`.
fn files() -> (Editor, Arc<MemFs>) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_file("/home/me/proj/notes.txt", "alpha\nbeta\n");
    fs.add_file("/home/me/proj/src/main.rs", "fn main() {}\n");
    let mut ed = example_config::editor_with(crate::packages());
    ed.set_file_system(fs.clone());
    (ed, fs)
}

/// An editor in the context a row names, with or without the example keys.
fn context_with(place: &str, example: bool) -> Editor {
    let (ed, _fs) = if example { files() } else { plain_files() };
    keys_md::context_in(ed, place)
}

fn context(place: &str) -> Editor {
    context_with(place, true)
}

/// As [`files`], without the example keys: edom as a fresh user has it, with the packages
/// that are off by default turned on (decision 0128), so that rows in their buffers are
/// checked too.
fn plain_files() -> (Editor, Arc<MemFs>) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    let mut ed = edom_dist::editor_with(crate::packages());
    example_config::enable_all_packages(&mut ed);
    ed.set_file_system(fs.clone());
    (ed, fs)
}

/// Every row bound in `core` runs its command in an editor without any init file: edom's
/// defaults (decision 0035). Rows bound only in `~/.edom` are left to the example keys.
#[test]
fn the_core_rows_hold_without_an_init_file() {
    crate::init();
    let mut checked = 0;
    let mut wrong = Vec::new();
    for row in rows() {
        let Some(command) = &row.command else {
            continue;
        };
        if !CHECKED.contains(&row.status.as_str()) || !row.bound.starts_with("core") {
            continue;
        }
        let ed = context_with(&row.place, false);
        let key: KeySeq = row.key.parse().unwrap();
        let got = ed.describe_key(&key).map(|d| d.command);
        if got.as_deref() != Some(command.as_str()) {
            wrong.push(format!(
                "keys.md:{}: {} in {}: want {command}, got {got:?}",
                row.line, row.key, row.place
            ));
        }
        checked += 1;
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(checked > 150, "{checked} keys checked");
}

#[test]
fn every_key_in_the_table_runs_what_the_table_says() {
    crate::init();
    let rows = rows();
    assert!(
        rows.len() > 250,
        "the tables were read: {} rows",
        rows.len()
    );
    let mut checked = 0;
    let mut wrong = Vec::new();
    for row in &rows {
        assert!(
            STATUSES.contains(&row.status.as_str()),
            "keys.md:{}: unknown status {:?}",
            row.line,
            row.status
        );
        let Some(command) = &row.command else {
            continue;
        };
        if !CHECKED.contains(&row.status.as_str()) {
            continue;
        }
        // A package compiled in and enabled by default binds its own (decision 0058).
        assert!(
            ["core", "~/.edom", "core, ~/.edom"].contains(&row.bound.as_str())
                || row.bound.ends_with(" package"),
            "keys.md:{}: bound in {:?}",
            row.line,
            row.bound
        );
        let ed = context(&row.place);
        // Commands an init file defines in Lisp are checked with the Lisp runtime, in
        // tests/integration/tests/owner_config.rs.
        if row.bound == "~/.edom" && ed.command(command).is_none() {
            continue;
        }
        let key: KeySeq = row
            .key
            .parse()
            .unwrap_or_else(|e| panic!("keys.md:{}: {e}", row.line));
        let found = ed.describe_key(&key);
        let got = found.as_ref().map(|d| d.command.as_str());
        let defined = found.as_ref().is_some_and(|d| d.spec.is_some());
        if got != Some(command.as_str()) || !defined {
            wrong.push(format!(
                "keys.md:{}: {} in {}: want {command}, got {got:?} (defined: {defined})",
                row.line, row.key, row.place
            ));
        }
        checked += 1;
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(checked > 200, "{checked} keys checked");
}

#[test]
fn which_key_names_the_example_prefixes() {
    crate::init();
    let mut ed = example_config::editor_with(crate::packages());
    ed.set_evil(true);
    // The `:which-key` strings of the prefixes in keybinds.el.
    for (key, label) in [
        ("SPC e", "Eval"),
        ("SPC c", "Configuration"),
        ("SPC c n", "Configure Nix"),
        ("SPC c e", "Configure edom"),
        ("SPC c t", "Toggles"),
        ("SPC s", "search"),
        ("SPC p", "Project"),
        ("SPC w", "Evil window"),
        ("SPC f", "File Management"),
        ("SPC b", "Buffer"),
        ("SPC h", "Help"),
        ("SPC t", "Terminal"),
        ("SPC g", "VCS"),
        ("SPC m", "Music"),
        ("SPC TAB", "Tabs"),
        ("SPC n", "Org"),
        ("SPC r", "Notes"),
        ("SPC r q", "Query"),
        ("SPC r S", "Server"),
        ("SPC r v", "visibility"),
    ] {
        let seq: KeySeq = key.parse().unwrap();
        assert_eq!(
            ed.prefix_label(EVIL_LEADER_LAYER, &seq),
            Some(label),
            "{key}"
        );
    }
}

// ----- the commands ----------------------------------------------------------------------------

#[test]
fn rename_buffer_reads_a_name_and_refuses_one_in_use() {
    crate::init();
    let (mut ed, _fs) = files();
    ed.set_evil(true);
    let notes = ed.open_file("notes.txt").unwrap();
    chords(&mut ed, "SPC b R");
    let minibuffer = ed.minibuffer().expect("a prompt").buffer();
    assert_eq!(ed.buffer(minibuffer).unwrap().text(), "notes.txt");
    chords(&mut ed, "ESC ESC");
    assert!(ed.minibuffer().is_none());

    let outcome = ed.run_command_with_args("rename-buffer", None, vec![Value::Str("todo".into())]);
    assert_eq!(outcome, ran("rename-buffer"));
    assert_eq!(ed.buffer_name(notes), Some("todo"));
    // The file it visits is the same.
    assert_eq!(
        ed.buffer_file(notes).map(Path::to_owned),
        Some(PathBuf::from("/home/me/proj/notes.txt"))
    );
    let taken =
        ed.run_command_with_args("rename-buffer", None, vec![Value::Str("*scratch*".into())]);
    match taken {
        KeyOutcome::Failed { error, .. } => {
            assert_eq!(error.message, "Buffer name `*scratch*' is in use")
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(ed.buffer_name(notes), Some("todo"));
}

#[test]
fn kill_other_buffers_in_workspace_keeps_the_other_workspaces() {
    crate::init();
    let (mut ed, _fs) = files();
    ed.set_evil(true);
    let here = ed.create_buffer("here");
    let keep = ed.create_buffer("keep");
    chords(&mut ed, "s-L");
    let there = ed.create_buffer("there");
    chords(&mut ed, "s-h");
    ed.switch_to_buffer(keep).unwrap();

    assert_eq!(
        chords(&mut ed, "SPC b K"),
        ran("kill-other-buffers-in-workspace")
    );
    assert_eq!(ed.current_buffer(), keep);
    assert!(ed.buffer(here).is_none());
    assert!(ed.buffer(1).is_none(), "the workspace's *scratch* went too");
    assert!(ed.buffer(there).is_some());
    assert_eq!(ed.message(), Some("Killed 2 buffers in 1"));
}

#[test]
fn kill_other_buffers_asks_about_unsaved_changes_then_kills_in_every_workspace() {
    crate::init();
    let (mut ed, fs) = files();
    ed.set_evil(true);
    let notes = ed.open_file("notes.txt").unwrap();
    chords(&mut ed, "i");
    type_str(&mut ed, "x");
    chords(&mut ed, "ESC s-L");
    let other = ed.create_buffer("other");
    let here = ed.current_buffer();
    assert_ne!(here, other);

    chords(&mut ed, "SPC b C-k");
    assert_eq!(
        ed.minibuffer().unwrap().prompt(),
        "1 buffer has unsaved changes; kill anyway? (yes or no) "
    );
    // No: nothing goes.
    chords(&mut ed, "RET");
    assert!(ed.buffer(notes).is_some());
    assert!(ed.buffer(other).is_some());

    chords(&mut ed, "SPC b C-k");
    type_str(&mut ed, "yes");
    assert_eq!(chords(&mut ed, "RET"), ran("kill-buffers-discard-changes"));
    assert!(ed.buffer(notes).is_none());
    assert!(ed.buffer(other).is_none());
    assert!(ed.buffer(here).is_some());
    assert_eq!(ed.buffers().len(), {
        // The current buffer, the minibuffer and the first workspace's new *scratch*.
        3
    });
    // The file was not written.
    assert_eq!(
        fs.file("/home/me/proj/notes.txt").unwrap(),
        b"alpha\nbeta\n"
    );
}

#[test]
fn describe_char_says_what_cursor_position_says() {
    crate::init();
    let (mut ed, _fs) = files();
    ed.set_evil(true);
    ed.open_file("notes.txt").unwrap();
    chords(&mut ed, "j l");
    chords(&mut ed, "SPC h c");
    assert_eq!(
        ed.message(),
        Some("Char: e (101, #o145, #x65) point=8 of 11 (63%) column=1")
    );
    // The newline that ends the last line, where only Emacs state lets point be.
    ed.set_evil(false);
    ed.set_point(ed.current_buffer(), 10).unwrap();
    ed.run_command("describe-char", None);
    assert_eq!(
        ed.message(),
        Some("Char: C-j (10, #o12, #xa) point=11 of 11 (90%) column=4")
    );
}

// spec: input/emacs-editing#R26, input/emacs-editing#R27
#[test]
fn yank_from_kill_ring_offers_the_kills_newest_first_and_inserts_one() {
    crate::init();
    let (mut ed, _fs) = files();
    ed.set_evil(true);
    chords(&mut ed, "i");
    type_str(&mut ed, "one two");
    chords(&mut ed, "ESC 0 d w d w");
    assert_eq!(ed.text(), "");
    chords(&mut ed, "M-y");
    let minibuffer = ed.minibuffer().expect("a prompt");
    let offered: Vec<&str> = minibuffer
        .candidates()
        .iter()
        .map(|c| c.text.as_str())
        .collect();
    assert_eq!(offered, ["two", "one "]);
    chords(&mut ed, "C-n RET");
    assert_eq!(ed.text(), "one ");
    // One undo step.
    chords(&mut ed, "u");
    assert_eq!(ed.text(), "");
}

// spec: input/emacs-editing#R26, input/emacs-editing#R27
#[test]
fn a_password_managers_copy_is_not_offered() {
    crate::init();
    let (mut ed, _fs) = files();
    ed.clipboard_arrived("seen".to_owned());
    ed.clipboard_arrived_marked("hunter2".to_owned(), true);
    ed.run_command("yank-from-kill-ring", None);
    let offered: Vec<String> = ed
        .minibuffer()
        .expect("a prompt")
        .candidates()
        .iter()
        .map(|c| c.text.clone())
        .collect();
    assert_eq!(offered, ["seen"]);
}

// spec: input/minibuffer#R24
#[test]
fn del_in_a_file_prompt_goes_up_a_directory() {
    crate::init();
    let (mut ed, _fs) = files();
    ed.set_evil(true);
    ed.run_command("find-file", None);
    let input = |ed: &Editor| {
        let minibuffer = ed.minibuffer().expect("a prompt").buffer();
        ed.buffer(minibuffer).unwrap().text()
    };
    assert_eq!(input(&ed), "~/proj/");
    chords(&mut ed, "DEL");
    assert_eq!(input(&ed), "~/");
    type_str(&mut ed, "proj/sr");
    chords(&mut ed, "DEL");
    assert_eq!(input(&ed), "~/proj/s");
    chords(&mut ed, "M-DEL");
    assert_eq!(input(&ed), "~/proj/");
    chords(&mut ed, "M-DEL");
    assert_eq!(input(&ed), "~/");
    // In normal state DEL moves left, as evil's does.
    chords(&mut ed, "ESC DEL");
    assert_eq!(input(&ed), "~/");
}

// spec: input/minibuffer#R24
#[test]
fn del_elsewhere_deletes_a_character_and_m_del_a_word() {
    crate::init();
    let (mut ed, _fs) = files();
    ed.set_evil(true);
    ed.run_command("execute-extended-command", None);
    type_str(&mut ed, "kill-other/");
    let input = |ed: &Editor| {
        let minibuffer = ed.minibuffer().expect("a prompt").buffer();
        ed.buffer(minibuffer).unwrap().text()
    };
    chords(&mut ed, "DEL");
    assert_eq!(input(&ed), "kill-other");
    chords(&mut ed, "M-DEL");
    assert_eq!(input(&ed), "kill-");
}

// spec: shell/app#R46
#[test]
fn s_q_does_nothing_and_c_x_c_c_quits() {
    crate::init();
    for evil_on in [false, true] {
        let (mut ed, _fs) = files();
        ed.set_evil(evil_on);
        assert_eq!(chords(&mut ed, "s-q"), ran("ignore"));
        assert!(!ed.take_requests().quit);
        assert_eq!(
            chords(&mut ed, "C-x C-c"),
            ran("save-buffers-kill-terminal")
        );
        assert!(ed.take_requests().quit);
    }
}
