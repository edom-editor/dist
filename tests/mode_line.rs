//! The mode line's parts of the packages, as the engine draws them (moved from
//! `engine/src/view/tests/mode_line.rs` by edom decision 0182): the version control
//! branch, a language server's diagnostics.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{Editor, FakePipeReply, FakePiped, MemFs, MemProcesses};

/// The text of the segment `name`'s first piece on the selected window's mode line.
fn segment(editor: &Editor, name: &str) -> Option<String> {
    petra::testing::mode_line_parts(editor)
        .into_iter()
        .find(|s| s.name == name)
        .map(|s| s.text)
}

/// The mode line's version control segment of the current buffer: its text and what a
/// click on it runs.
fn vc_segment(editor: &Editor) -> Option<(String, Option<String>)> {
    editor
        .mode_line_segments(editor.current_buffer())
        .into_iter()
        .find(|s| s.name == "vc")
        .map(|s| (s.text.text, s.text.command.map(|(command, _)| command)))
}

/// Poll the editor's background work until `done` holds, for up to five seconds.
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

/// An editor with evil on, on a file system with a project `/home/me/proj` (a git
/// repository on branch `main`) holding `src/main.rs`.
fn project_editor() -> (Editor, Arc<MemProcesses>) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_dir("/home/me/proj/.git");
    fs.add_file("/home/me/proj/.git/HEAD", "ref: refs/heads/main\n");
    fs.add_file(
        "/home/me/proj/src/main.rs",
        "struct Editor;\nimpl Editor {\n    fn terminal_wheel(&self) {\n        let x = 1;\n    }\n}\n",
    );
    let mut editor = edom_example_config::editor_with(crate::packages());
    editor.set_file_system(fs);
    let processes = Arc::new(MemProcesses::new());
    editor.set_process_runner(processes.clone());
    editor.set_evil(true);
    (editor, processes)
}

#[test]
fn the_branch_is_read_only_in_a_trusted_repository_and_nothing_runs_otherwise() {
    crate::init();
    let (mut editor, processes) = project_editor();
    // jj as well as git: a jj repository's head comes from running jj.
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/jjproj");
    fs.add_dir("/home/me/jjproj/.jj");
    fs.add_file("/home/me/jjproj/a.rs", "fn a() {}\n");
    let mut jj_editor = edom_example_config::editor_with(crate::packages());
    jj_editor.set_file_system(fs);
    let jj_processes = Arc::new(MemProcesses::new());
    jj_processes.program("jj", |_| {
        edom_core::FakeRun::prints("kxqvzlpw\x1f[]\nzzplnmox\x1f[\"main\"]\n")
    });
    jj_editor.set_process_runner(jj_processes.clone());

    editor.open_file("src/main.rs").unwrap();
    jj_editor.open_file("a.rs").unwrap();
    for _ in 0..20 {
        assert_eq!(segment(&editor, "vc"), None);
        assert_eq!(segment(&jj_editor, "vc"), None);
        editor.poll_background();
        jj_editor.poll_background();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(processes.spawned().is_empty(), "{:?}", processes.spawned());
    assert!(jj_processes.spawned().is_empty());
    assert!(
        !editor.trust_question_pending() && !jj_editor.trust_question_pending(),
        "the mode line asks nobody"
    );

    editor
        .trust_directory(Path::new("/home/me/proj"), false)
        .unwrap();
    wait(&mut editor, "the branch", |editor| {
        segment(editor, "vc").is_some()
    });
    // A click shows the status in the porcelain for git.
    assert_eq!(
        vc_segment(&editor),
        Some(("main".to_owned(), Some("magit-status".to_owned())))
    );
    let shown = petra::testing::mode_line_parts(&editor);
    let vc = shown.iter().find(|s| s.name == "vc").unwrap();
    assert!(vc.left && vc.icon == Some("branch"), "{vc:?}");
    assert!(
        processes.spawned().is_empty(),
        "git's HEAD is read, not run"
    );

    jj_editor
        .trust_directory(Path::new("/home/me/jjproj"), false)
        .unwrap();
    wait(&mut jj_editor, "the bookmark", |editor| {
        segment(editor, "vc").is_some()
    });
    assert_eq!(
        vc_segment(&jj_editor),
        Some(("main".to_owned(), Some("majutsu-log".to_owned())))
    );
    let spawned = jj_processes.spawned();
    assert_eq!(spawned.len(), 1);
    assert!(spawned[0].args.iter().any(|a| a == "--ignore-working-copy"));
}

/// A language server that answers `initialize` and, when a document is opened, publishes
/// two errors, a warning and a hint for it.
fn diagnosing_server() -> FakePiped {
    let mut pending = String::new();
    FakePiped::new(move |input| {
        pending.push_str(&String::from_utf8_lossy(input));
        let mut out = String::new();
        let frame = |body: &str| format!("Content-Length: {}\r\n\r\n{body}", body.len());
        while let Some(end) = pending.find("\r\n\r\n") {
            let length: usize = pending[..end]
                .trim()
                .trim_start_matches("Content-Length: ")
                .parse()
                .unwrap();
            if pending.len() < end + 4 + length {
                break;
            }
            let body: String = pending[end + 4..end + 4 + length].to_owned();
            pending.drain(..end + 4 + length);
            if body.contains("\"method\":\"initialize\"") {
                let id = body.split("\"id\":").nth(1).unwrap();
                let id: String = id.chars().take_while(char::is_ascii_digit).collect();
                out.push_str(&frame(&format!(
                    "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"capabilities\":{{}}}}}}"
                )));
            }
            if body.contains("\"method\":\"textDocument/didOpen\"") {
                let diagnostic = |severity: u8| {
                    format!(
                        "{{\"range\":{{\"start\":{{\"line\":0,\"character\":0}},\
                         \"end\":{{\"line\":0,\"character\":1}}}},\
                         \"severity\":{severity},\"message\":\"m\"}}"
                    )
                };
                let all: Vec<String> = [1, 1, 2, 4].into_iter().map(diagnostic).collect();
                out.push_str(&frame(&format!(
                    "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/publishDiagnostics\",\
                     \"params\":{{\"uri\":\"file:///home/me/proj/src/main.rs\",\
                     \"diagnostics\":[{}]}}}}",
                    all.join(",")
                )));
            }
        }
        FakePipeReply {
            stdout: out.into_bytes(),
            ..FakePipeReply::default()
        }
    })
}

#[test]
fn diagnostics_are_counted_and_the_server_named() {
    crate::init();
    let (mut editor, processes) = project_editor();
    processes.piped_program("rust-analyzer", |_| diagnosing_server());
    {
        use edom_lsp::Lsp;
        edom_api::host::Host::api(&mut editor).set_lsp(true);
    }
    editor
        .trust_directory(Path::new("/home/me/proj"), false)
        .unwrap();
    editor.open_file("src/main.rs").unwrap();
    wait(&mut editor, "the diagnostics", |editor| {
        segment(editor, "lsp-diagnostics").is_some()
    });
    let parts = petra::testing::mode_line_parts(&editor);
    let palette = editor.theme().palette;
    let counts: Vec<(&str, Option<u32>)> = parts
        .iter()
        .filter(|s| s.name == "lsp-diagnostics")
        .map(|s| (s.text.as_str(), s.color))
        .collect();
    assert_eq!(
        counts,
        [
            ("\u{25CF} 2", Some(palette.error)),
            ("\u{25B2} 1", Some(palette.amber))
        ],
        "a hint is neither"
    );
    assert_eq!(
        petra::testing::mode_line_right_text(&editor),
        "\u{25CF} 2  \u{25B2} 1  rust-analyzer  Jinx  proj  Rust"
    );
}
