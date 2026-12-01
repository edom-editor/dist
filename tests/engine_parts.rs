//! What the engine's own unit tests checked of the packages before they left the edom
//! repository (edom decision 0182), through `petra::testing`: jinx's lighter on the mode
//! line, the Agda input method by its title, and the buffer switcher's annotation of a
//! terminal waiting for the owner.

use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{Editor, FakeReply, FakeTerminal, KeySeq, MemFs, MemProcesses};

fn keys(editor: &mut Editor, keys: &str) {
    let seq: KeySeq = keys.parse().unwrap();
    for chord in seq.chords() {
        editor.handle_key(*chord);
    }
}

fn type_text(editor: &mut Editor, text: &str) {
    for c in text.chars() {
        editor.handle_key(edom_core::KeyChord::char(c));
    }
}

fn wait(editor: &mut Editor, what: &str, done: impl Fn(&Editor) -> bool) {
    let started = Instant::now();
    loop {
        editor.poll_background();
        editor.update_syntax(edom_core::SYNTAX_BUDGET);
        if done(editor) {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn right(editor: &Editor) -> String {
    petra::testing::mode_line_right_text(editor)
}

/// Jinx's lighter: spelling is checked (decision 0079), beside the core's minor modes, and
/// collapsed with them (engine's `the_mode_line_has_the_project_the_kind_the_scroll_and_the_selection`
/// and `the_mode_line_text_follows_the_buffer_its_file_and_point`).
#[test]
fn jinxs_lighter_is_on_the_mode_line() {
    crate::init();
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_dir("/home/me/proj/.git");
    let long: String = (0..200).map(|n| format!("line {n}\n")).collect();
    fs.add_file("/home/me/proj/notes.typ", long.as_bytes());
    fs.add_file("/home/me/proj/dos.txt", "a\r\nb\r\n");
    let mut editor = edom_example_config::editor_with(crate::packages());
    editor.set_file_system(fs);
    editor.set_evil(true);
    editor.open_file("notes.typ").unwrap();
    assert_eq!(right(&editor), "Wrap  Fill  Jinx  proj  Typst");
    editor.open_file("dos.txt").unwrap();
    assert_eq!(right(&editor), "CRLF  Wrap  Fill  Jinx  proj  Text");

    let mut editor = edom_example_config::editor_with(crate::packages());
    type_text(&mut editor, "one\ntwo");
    assert_eq!(right(&editor), "Jinx  Fundamental");
    // mode-line-collapse-minor-modes hides the lighters behind one ellipsis.
    editor
        .set_setting(
            "mode-line-collapse-minor-modes",
            edom_core::Value::Bool(true),
        )
        .unwrap();
    assert_eq!(right(&editor), "\u{2026}  Fundamental");
}

/// The Agda input method on the mode line by its title (engine's
/// `the_input_method_is_on_the_mode_line_by_its_title`).
// spec: engine/faces-themes#R55
#[test]
fn the_agda_input_method_is_on_the_mode_line_by_its_title() {
    crate::init();
    let mut editor = edom_example_config::editor_with(crate::packages());
    // The Agda method is the edom-agda package's (decision 0152).
    editor.package_enable("edom-agda").unwrap();
    let buffer = editor.current_buffer();
    let method = |editor: &Editor| {
        petra::testing::mode_line_parts(editor)
            .into_iter()
            .find(|s| s.name == "input-method")
            .map(|s| s.text)
    };
    assert_eq!(method(&editor), None);
    editor
        .activate_input_method(buffer, edom_core::InputMethod::new("Agda"))
        .unwrap();
    assert_eq!(method(&editor).as_deref(), Some("∏"));
}

/// The buffer switcher's annotation says a terminal waits for the owner, from another
/// buffer (engine's `a_terminal_waits_for_the_owner_after_a_bell_or_a_notification_until_a_key`).
#[test]
fn the_buffer_switcher_says_a_terminal_waits_for_the_owner() {
    crate::init();
    let mut editor = edom_example_config::editor_with(crate::packages());
    editor.set_evil(true);
    let processes = Arc::new(MemProcesses::new());
    // Each letter is answered with BEL and the letter in capitals.
    processes.pty_program("sh", |_| {
        FakeTerminal::new("$ ", |input: &[u8]| FakeReply {
            output: match input.first() {
                Some(c) if c.is_ascii_lowercase() => vec![0x07, c.to_ascii_uppercase()],
                _ => Vec::new(),
            },
            exit: None,
        })
    });
    editor.set_process_runner(processes.clone());
    editor.set_terminal_shell("sh");
    editor.run_command("terminal", None);
    let term = editor.current_buffer();
    // With claude in the foreground a bell is for the owner.
    processes.set_tty_foreground(0, Some("claude"));
    editor.terminal_send(term, b"c").unwrap();
    wait(&mut editor, "the answer", |editor| {
        editor.buffer(term).unwrap().text().contains('C')
    });
    assert!(editor.terminal_waiting(term).is_some());
    editor.run_command("scratch-buffer", None);
    editor.run_command("switch-to-buffer", None);
    let prompt = editor.minibuffer().expect("the switcher");
    let at = (0..prompt.matches().len())
        .find(|i| {
            prompt
                .matched(*i)
                .is_some_and(|c| c.text.contains("terminal"))
        })
        .expect("the terminal is a candidate");
    let shown = editor.candidate_annotation(at).unwrap_or_default();
    assert!(shown.contains("waiting"), "{shown:?}");
    keys(&mut editor, "C-g");
}
