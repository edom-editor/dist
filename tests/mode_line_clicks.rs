//! Clicks on the mode line and the row of workspaces through the engine's click entry
//! point, at the places the last frame drew the parts (decision 0022): each part runs its
//! command through the session, a click on another window's mode line selects that window
//! first, and the part under the pointer is highlighted. Skipped, visibly, on a machine
//! with no usable GPU.

use edom_example_config as example_config;

use std::sync::Arc;
use std::time::{Duration, Instant};

use petra::edom_core::{MemFs, MemNet, MemProcesses, SYNTAX_BUDGET};
use petra::{Engine, EvilState, Frame, KeySeq, ModeLinePart, Rect, Session};

const MAIN_RS: &str =
    "struct Editor;\nimpl Editor {\n    fn terminal_wheel(&self) {\n        let x = 1;\n    }\n}\n";

/// An engine with evil on, showing `src/main.rs` of a project `/home/me/proj` on a file
/// system in memory; no program can run.
fn engine(name: &str) -> Option<Engine> {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_dir("/home/me/proj/.git");
    fs.add_file("/home/me/proj/src/main.rs", MAIN_RS);
    let mut session = Session::headless(edom_dist::editor_with(crate::packages()));
    session.editor = example_config::editor_with(crate::packages());
    let editor = &mut session.editor;
    editor.set_fetcher(Arc::new(MemNet::new()));
    editor.set_file_system(fs);
    editor.set_process_runner(Arc::new(MemProcesses::new()));
    editor.set_evil(true);
    editor.open_file("src/main.rs").expect("the file opens");
    match Engine::new(session) {
        Ok(mut engine) => {
            engine.resize(900, 400, 1.0);
            Some(engine)
        }
        Err(error) => {
            edom_test_support::skip("gpu", &format!("{name}: {error}"));
            None
        }
    }
}

fn keys(engine: &mut Engine, keys: &str, at: Instant) {
    let keys: KeySeq = keys.parse().expect("key syntax");
    for chord in keys.chords() {
        engine.key_at(*chord, at);
    }
}

/// Draw until nothing is due.
fn settle(engine: &mut Engine) {
    let mut frame = Frame::new(0, 0);
    for _ in 0..20 {
        engine.render_to_frame(&mut frame).expect("a frame");
        if !engine.needs_redraw() {
            return;
        }
    }
    panic!("the frames do not settle");
}

/// Wait for the syntax tree, which gives the breadcrumbs.
fn parsed(engine: &mut Engine) {
    let started = Instant::now();
    loop {
        let editor = engine.editor_mut();
        editor.poll_background();
        editor.update_syntax(SYNTAX_BUDGET);
        let buffer = editor.current_buffer();
        if !editor.breadcrumbs(buffer, editor.point()).is_empty() {
            return;
        }
        assert!(started.elapsed() < Duration::from_secs(5), "no syntax tree");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn center(rect: Rect) -> (f32, f32) {
    (
        rect.x as f32 + rect.width as f32 / 2.0,
        rect.y as f32 + rect.height as f32 / 2.0,
    )
}

/// Where the selected window's mode line drew `part` (its last element, for the mode,
/// whose icon comes first).
fn part(engine: &Engine, part: ModeLinePart) -> Rect {
    let window = engine.editor().selected_window();
    engine
        .renderer()
        .mode_line_parts(window)
        .into_iter()
        .filter(|(p, _)| *p == part)
        .map(|(_, rect)| rect)
        .max_by_key(|rect| rect.x)
        .unwrap_or_else(|| panic!("{part:?} is not drawn"))
}

fn click(engine: &mut Engine, rect: Rect, at: Instant) {
    let (x, y) = center(rect);
    engine.click_at(x, y, at);
    settle(engine);
}

/// Click where the selected window's mode line drew `which`.
fn click_part(engine: &mut Engine, which: ModeLinePart, at: Instant) {
    let rect = part(engine, which);
    click(engine, rect, at);
}

#[test]
fn a_click_on_each_part_of_the_mode_line_runs_its_command() {
    crate::init();
    let Some(mut engine) = engine("a_click_on_each_part_of_the_mode_line_runs_its_command") else {
        return;
    };
    let t0 = Instant::now();
    // Point on `let`, found by a search: the matches, and the crumbs around it.
    keys(&mut engine, "/ l e t RET", t0);
    parsed(&mut engine);
    settle(&mut engine);
    let window = engine.editor().selected_window();
    let parts = engine.renderer().mode_line_parts(window);
    let expected = |part: ModeLinePart| -> Option<(String, Option<i64>)> {
        let (command, prefix) = match part {
            ModeLinePart::State => ("evil-insert", None),
            ModeLinePart::Workspace => ("workspace-switch", None),
            ModeLinePart::Place | ModeLinePart::Name => ("switch-to-buffer", None),
            ModeLinePart::Dir => ("dired-jump", None),
            ModeLinePart::Matches => ("search-next", None),
            ModeLinePart::Position => ("goto-line", None),
            ModeLinePart::Crumb(index) => ("breadcrumb-jump", Some(index as i64 + 1)),
            ModeLinePart::Segment("project", _) => ("project-switch", None),
            // A minor mode's lighter (jinx-mode's): what describe-mode lists (decision 0079).
            ModeLinePart::Segment("minor-modes", _) => ("describe-mode", None),
            ModeLinePart::Mode => ("describe-mode", None),
            other => panic!("{other:?} is not expected in this mode line"),
        };
        Some((command.to_owned(), prefix))
    };
    // Every part drawn answers with its command where it was drawn.
    for (part, rect) in &parts {
        let (x, y) = center(*rect);
        assert_eq!(
            engine.click_command_at(x, y),
            expected(*part),
            "{part:?} at {rect:?}"
        );
    }
    let drawn = |part: ModeLinePart| parts.iter().any(|(p, _)| *p == part);
    for part in [
        ModeLinePart::State,
        ModeLinePart::Workspace,
        ModeLinePart::Place,
        ModeLinePart::Name,
        ModeLinePart::Dir,
        ModeLinePart::Matches,
        ModeLinePart::Position,
        ModeLinePart::Crumb(0),
        ModeLinePart::Crumb(1),
        ModeLinePart::Segment("project", 0),
        ModeLinePart::Mode,
    ] {
        assert!(drawn(part), "{part:?} in {parts:?}");
    }
    // Between the parts nothing happens.
    let line = engine.renderer().mode_line().unwrap().rect;
    let gap = part(&engine, ModeLinePart::Position);
    let (_, y) = center(gap);
    assert_eq!(engine.click_command_at(gap.x as f32 - 3.0, y), None);

    // The state's block toggles insert state.
    click_part(&mut engine, ModeLinePart::State, t0);
    let buffer = engine.editor().current_buffer();
    assert_eq!(
        engine.editor().evil_state_of(buffer),
        Some(EvilState::Insert)
    );
    click_part(&mut engine, ModeLinePart::State, t0);
    assert_eq!(
        engine.editor().evil_state_of(buffer),
        Some(EvilState::Normal)
    );

    // The innermost crumb: point to where `fn terminal_wheel` starts.
    click_part(&mut engine, ModeLinePart::Crumb(1), t0);
    assert_eq!(
        engine.editor().point(),
        MAIN_RS.find("fn terminal").unwrap()
    );
    // The outermost: `impl Editor`.
    click_part(&mut engine, ModeLinePart::Crumb(0), t0);
    assert_eq!(engine.editor().point(), MAIN_RS.find("impl").unwrap());

    // The mode says what the buffer is.
    click_part(&mut engine, ModeLinePart::Mode, t0);
    // In *Help*, in another window (decision 0055), which goes again.
    let message = engine.editor().help_text().unwrap_or_default();
    assert!(message.starts_with("Rust mode."), "{message}");
    let selected = engine.editor().selected_window();
    engine.editor_mut().delete_other_windows(selected).unwrap();

    // The position reads a line to go to.
    click_part(&mut engine, ModeLinePart::Position, t0);
    let prompt = engine
        .editor()
        .minibuffer()
        .expect("a prompt")
        .prompt()
        .to_owned();
    assert_eq!(prompt, "Goto line: ");
    // Nothing is highlighted and nothing is clicked while a prompt is open.
    let (x, y) = center(part(&engine, ModeLinePart::Mode));
    assert!(!engine.hover_at(x, y));
    keys(&mut engine, "4 RET", t0);
    assert_eq!(
        engine.editor().point(),
        MAIN_RS.find("        let").unwrap()
    );

    // The workspace's pill reads a workspace to go to.
    settle(&mut engine);
    click_part(&mut engine, ModeLinePart::Workspace, t0);
    let prompt = engine
        .editor()
        .minibuffer()
        .expect("a prompt")
        .prompt()
        .to_owned();
    assert_eq!(prompt, "Switch to workspace: ");
    keys(&mut engine, "C-g", t0);
    settle(&mut engine);

    // The pointer over a part highlights it; over the text it does not.
    let mode = part(&engine, ModeLinePart::Mode);
    let (x, y) = center(mode);
    assert!(engine.hover_at(x, y));
    assert!(engine.needs_redraw());
    settle(&mut engine);
    let tree = engine.renderer().chrome();
    let hovered: Vec<_> = tree
        .descendants(petra::edom_core::Tree::ROOT)
        .into_iter()
        .filter(|node| {
            tree.element(*node)
                .is_some_and(|e| e.attr("hover").is_some())
        })
        .collect();
    assert_eq!(hovered.len(), 1);
    assert!(!engine.hover_at(10.0, 10.0));
    assert!(engine.needs_redraw(), "the highlight goes");
    assert!(line.width > 0);
}
