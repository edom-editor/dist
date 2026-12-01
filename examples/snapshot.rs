//! Render a sample buffer offscreen and write it as a BMP, to look at what the renderer draws
//! without opening a window. Also prints the offscreen timing split.
//!
//! usage: cargo run -p petra --example snapshot -- out.bmp [scale] [text] [keys]
//!
//! Environment:
//!
//! - `SNAPSHOT_HTML=file.html` shows that page instead of the text, in a larger frame.
//! - `SNAPSHOT_EVIL=1` turns evil on before the keys are pressed.
//! - `SNAPSHOT_SIZE=WxH` sets the frame's size in logical pixels.
//! - `SNAPSHOT_SCENE=grid` splits the window in four with a buffer in each;
//!   `SNAPSHOT_SCENE=same` shows one long buffer in two windows at two places;
//!   `SNAPSHOT_SCENE=page` (with `SNAPSHOT_HTML`) shows the page beside a text buffer.
//!   `SNAPSHOT_SCENE=modeline` shows the mode lines (decision 0021): a Rust file in a
//!   version-controlled project with a language server, a terminal on another machine, a
//!   Typst file.
//!   `SNAPSHOT_SCENE=wrap` shows a Markdown file in visual-line-mode (EN-0007);
//!   `SNAPSHOT_SCENE=vfc` the same file in a window wider than its column of 90, which
//!   visual-fill-column-mode centres (EN-0008); give it a wide `SNAPSHOT_SIZE`.
//!   `SNAPSHOT_SCENE=rust` shows a highlighted Rust file alone.
//!   `SNAPSHOT_SCENE=themes` shows what a theme colours (decision 0033): a Rust file, a
//!   Markdown file, a terminal printing its sixteen colours, three mode lines and a
//!   prompt with candidates; give it `SNAPSHOT_SIZE=1000x600`.
//! - `SNAPSHOT_LINE_NUMBERS=t` (or `relative`, `visual`) turns line numbers on (EN-0018).
//! - `SNAPSHOT_THEME=dark` draws with the dark theme; any built-in theme's name draws with
//!   that one (`SNAPSHOT_THEME=ember`).
//! - `SNAPSHOT_FONT=Menlo` draws in that family; `SNAPSHOT_FONT_SIZE=14` at that size.
//! - `SNAPSHOT_WHICH_KEY=1` shows the which-key panel for the keys left unfinished, as the
//!   engine does once the pause is over.
//! - With `SNAPSHOT_SCENE=modeline` (decision 0022): `SNAPSHOT_WAITING=1` has the terminal
//!   ask for a desktop notification, so it waits for the owner; `SNAPSHOT_ROW=1` adds a
//!   workspace `notes` after the first frame and comes back, so the row of workspaces is
//!   shown; `SNAPSHOT_HOVER=vcs` (or another part: `state`, `name`, `position`, `mode`...)
//!   puts the pointer over that part of the selected window's mode line.

use std::sync::Arc;

use edom_api::{self, host::Host};
use edom_lsp::{self, Lsp};
use petra::edom_core::{
    Direction, FakePipeReply, FakePiped, FakeReply, FakeTerminal, MemFs, MemProcesses, Op,
    TxnSource,
};
use petra::{Editor, Frame, KeyChord, NamedKey, RenderTimings, Renderer, Theme};

const SAMPLE: &str = "edom snapshot\nfn main() { println!(\"hello\"); }\n\
    naïve café ∀x∈S λ→ 日本語 🙂\n\tindented with a tab\nlast line";

fn insert(editor: &mut Editor, buffer: u64, text: &str) -> Result<(), String> {
    let op = Op::Insert {
        pos: 0,
        text: text.to_owned(),
    };
    editor
        .apply_ops(buffer, &[op], TxnSource::Native, None)
        .map(|_| ())
        .map_err(|e| e.message)
}

/// A language server for the `modeline` scene: it answers `initialize` and, when a document
/// is opened, reports work in progress and publishes two errors and five warnings.
fn fake_server() -> FakePiped {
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
                .unwrap_or(0);
            if pending.len() < end + 4 + length {
                break;
            }
            let body: String = pending[end + 4..end + 4 + length].to_owned();
            pending.drain(..end + 4 + length);
            if body.contains("\"method\":\"initialize\"") {
                let id: String = body
                    .split("\"id\":")
                    .nth(1)
                    .unwrap_or("0")
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect();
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
                let all: Vec<String> = [1, 1, 2, 2, 2, 2, 2].into_iter().map(diagnostic).collect();
                out.push_str(&frame(&format!(
                    "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/publishDiagnostics\",\
                     \"params\":{{\"uri\":\"file:///home/me/edom/engine/src/view.rs\",\
                     \"diagnostics\":[{}]}}}}",
                    all.join(",")
                )));
                out.push_str(&frame(
                    "{\"jsonrpc\":\"2.0\",\"method\":\"$/progress\",\"params\":{\"token\":\"x\",\
                     \"value\":{\"kind\":\"begin\",\"title\":\"Indexing\",\"percentage\":62}}}",
                ));
            }
        }
        FakePipeReply {
            stdout: out.into_bytes(),
            ..FakePipeReply::default()
        }
    })
}

const VIEW_RS: &str = "use std::time::Instant;\n\nimpl Editor {\n    /// Scroll a terminal's \
    view by the wheel.\n    pub fn terminal_wheel(&mut self, lines: i64) {\n        let view = \
    self.terminal_view();\n        self.scroll(view, lines);\n    }\n}\n";

/// The `modeline` scene: a Rust file in a trusted git project with a language server, a
/// search, unsaved changes; a terminal on another machine running a build; a Typst file.
fn mode_line_scene(editor: &mut Editor) -> Result<(), String> {
    let err = |e: petra::edom_core::WireError| e.message;
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/edom");
    fs.add_dir("/home/me/edom/.git");
    fs.add_file("/home/me/edom/.git/HEAD", "ref: refs/heads/modeline\n");
    fs.add_file("/home/me/edom/engine/src/view.rs", VIEW_RS);
    fs.add_file(
        "/home/me/notes/entries/modeline.typ",
        "= Mode lines\n\n== Doom\n\nOne line per window.\n",
    );
    editor.set_file_system(fs);
    let processes = Arc::new(MemProcesses::new());
    processes.piped_program("rust-analyzer", |_| fake_server());
    let start = "\x1b]7;file://buildbox/srv/app\x07\x1b]133;A\x07$ \x1b]133;B\x07\
                 cargo build --release\r\n\x1b]133;C;cmdline_url=cargo%20build\x07\
                 \x1b[32m   Compiling\x1b[0m petra v0.1.0\r\n";
    let waiting = std::env::var_os("SNAPSHOT_WAITING").is_some();
    let start = match waiting {
        true => format!("{start}\x1b]9;Claude is waiting for your input\x07"),
        false => start.to_owned(),
    };
    processes.pty_program("remote-sh", move |_| {
        FakeTerminal::new(start.clone(), |_: &[u8]| FakeReply {
            output: Vec::new(),
            exit: None,
        })
    });
    editor.set_process_runner(processes);
    editor.set_terminal_shell("remote-sh");
    edom_api::host::register(editor, edom_lsp::package());
    editor.api().set_lsp(true);
    editor
        .trust_directory(std::path::Path::new("/home/me"), false)
        .map_err(err)?;
    editor
        .rename_workspace(editor.current_workspace(), "edom")
        .map_err(err)?;

    let first = editor.selected_window();
    let below = editor
        .split_window(first, Direction::Down, Some(0.35))
        .map_err(err)?;
    let right = editor
        .split_window(below, Direction::Right, None)
        .map_err(err)?;
    editor.select_window(right).map_err(err)?;
    editor
        .open_file("/home/me/notes/entries/modeline.typ")
        .map_err(err)?;
    editor.select_window(below).map_err(err)?;
    editor.run_command("terminal", None);
    editor.select_window(first).map_err(err)?;
    editor.open_file("engine/src/view.rs").map_err(err)?;
    let started = std::time::Instant::now();
    let buffer = editor.current_buffer();
    loop {
        editor.poll_background();
        editor.update_syntax(petra::edom_core::SYNTAX_BUDGET);
        let segments = editor.mode_line_segments(buffer);
        let shown = |name: &str| segments.iter().any(|s| s.name == name);
        let ready = shown("lsp-diagnostics")
            && shown("vc")
            && editor
                .terminals()
                .iter()
                .any(|t| editor.terminal_running_command(*t).is_some())
            && (!waiting
                || editor
                    .terminals()
                    .iter()
                    .any(|t| editor.terminal_waiting(*t).is_some()));
        if ready || started.elapsed().as_secs() > 5 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // Point in the method, on a match of a search; then a change not yet saved.
    for keys in ["/ v i e w RET", "n", "A ; ESC", "n"] {
        let keys: petra::KeySeq = keys.parse().map_err(|e| format!("{e:?}"))?;
        for chord in keys.chords() {
            editor.handle_key(*chord);
        }
    }
    // The first parse of a language is on a thread of its own.
    let started = std::time::Instant::now();
    while editor.breadcrumbs(buffer, editor.point()).is_empty() && started.elapsed().as_secs() < 5 {
        editor.poll_background();
        editor.update_syntax(petra::edom_core::SYNTAX_BUDGET);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Ok(())
}

/// Arrange the windows for `scene`.
fn arrange(editor: &mut Editor, scene: &str) -> Result<(), String> {
    let err = |e: petra::edom_core::WireError| e.message;
    let first = editor.selected_window();
    match scene {
        "grid" => {
            let right = editor
                .split_window(first, Direction::Right, None)
                .map_err(err)?;
            let below = editor
                .split_window(first, Direction::Down, None)
                .map_err(err)?;
            let corner = editor
                .split_window(right, Direction::Down, None)
                .map_err(err)?;
            let texts = [
                (
                    right,
                    "notes.txt",
                    "Notes\n\n- one window per buffer\n- a mode line each\n",
                ),
                (
                    below,
                    "todo.txt",
                    "TODO\n[ ] splits\n[ ] workspaces as a row\n[ ] which-key\n",
                ),
                (
                    corner,
                    "log",
                    "12:00 started\n12:01 split\n12:02 still here\n",
                ),
            ];
            for (window, name, text) in texts {
                let buffer = editor.create_buffer(name);
                insert(editor, buffer, text)?;
                editor.set_window_buffer(window, buffer).map_err(err)?;
            }
        }
        "same" => {
            let text: String = (1..=200).map(|i| format!("line {i} of 200\n")).collect();
            let buffer = editor.current_buffer();
            insert(editor, buffer, &text)?;
            editor.set_point(buffer, 0).map_err(err)?;
            let right = editor
                .split_window(first, Direction::Right, None)
                .map_err(err)?;
            // The right window further down: its own point and its own first line.
            let middle = editor.buffer(buffer).map_or(0, |leaf| leaf.line_start(120));
            editor.set_window_point(right, middle).map_err(err)?;
        }
        "page" => {
            let right = editor
                .split_window(first, Direction::Right, None)
                .map_err(err)?;
            let buffer = editor.create_buffer("notes.txt");
            insert(
                editor,
                buffer,
                "A text buffer beside the page.\n\nThe page on the left is laid out for the\n\
                 width of its window and scrolls on its own.\n",
            )?;
            editor.set_window_buffer(right, buffer).map_err(err)?;
        }
        "modeline" => mode_line_scene(editor)?,
        "themes" => themes_scene(editor)?,
        "wrap" | "vfc" => wrap_scene(editor)?,
        "rust" => rust_scene(editor)?,
        other => return Err(format!("unknown scene {other}")),
    }
    Ok(())
}

const THEME_RS: &str = "//! Themes as data.\n\nuse std::sync::Arc;\n\n\
    /// A colour as `0xRRGGBB`.\n#[derive(Debug, Clone, Copy)]\npub struct Rgb(pub u32);\n\n\
    impl Rgb {\n    /// Half way to `other`.\n    pub fn blend(self, other: Rgb) -> Rgb {\n        \
    let mix = |s: u32| (((self.0 >> s) & 0xFF) + ((other.0 >> s) & 0xFF)) / 2;\n        \
    Rgb(mix(16) << 16 | mix(8) << 8 | mix(0))\n    }\n}\n\nfn main() {\n    \
    let name = \"ember\\n\"; // the theme to load\n    let themes: Vec<Arc<str>> = \
    Vec::with_capacity(12);\n    if themes.is_empty() && name.len() > 3 {\n        \
    println!(\"{} themes, {:.1}%\", themes.len(), 4.5);\n    }\n    \
    let _ = Rgb(0x1c1714).blend(Rgb(0xeee0d0));\n}\n";

const THEMES_MD: &str = "# Themes\n\nA theme is a *small file*: a **palette**, the faces and \
    a stylesheet.\n\n## The ten\n\n- `ember` and `abyss` glow\n- `paper` is \
    [bookish](https://example.org/paper)\n\n> Every face at 4.5:1 or more.\n\n```rust\n\
    let theme = load(\"paper\");\n```\n\nMisspeled words get a line.\n";

/// The `themes` scene: what a theme colours, in three windows and the minibuffer.
fn themes_scene(editor: &mut Editor) -> Result<(), String> {
    let err = |e: petra::edom_core::WireError| e.message;
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/edom");
    fs.add_file("/home/me/edom/src/theme.rs", THEME_RS);
    fs.add_file("/home/me/edom/notes/themes.md", THEMES_MD);
    editor.set_file_system(fs);
    let processes = Arc::new(MemProcesses::new());
    let mut colors = String::from("$ palette\r\n");
    for row in [0u8, 8] {
        for i in 0..8u8 {
            let code = if row == 0 { 30 + i } else { 90 + i };
            colors.push_str(&format!("\x1b[{code}m {:>2} ■\x1b[0m", row + i));
        }
        colors.push_str("\r\n");
    }
    colors.push_str("\x1b[1mbold\x1b[0m \x1b[4munderlined\x1b[0m \x1b[7mreversed\x1b[0m\r\n$ ");
    processes.pty_program("palette-sh", move |_| {
        FakeTerminal::new(colors.clone(), |_: &[u8]| FakeReply {
            output: Vec::new(),
            exit: None,
        })
    });
    editor.set_process_runner(processes);
    editor.set_terminal_shell("palette-sh");
    // The terminal's colours are the theme's, as the engine gives them.
    let theme = std::env::var("SNAPSHOT_THEME")
        .ok()
        .and_then(|name| match name.as_str() {
            "dark" => Some(Theme::dark()),
            name => Theme::named(name),
        })
        .unwrap_or_default();
    let rgb = |v: u32| petra::edom_terminal::GridRgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
    editor.set_terminal_colors(petra::edom_core::TerminalColors {
        foreground: rgb(theme.foreground),
        background: rgb(theme.background),
        cursor: rgb(theme.cursor),
        ansi: theme.spec.terminal.map(rgb),
    });
    editor
        .rename_workspace(editor.current_workspace(), "themes")
        .map_err(err)?;
    let first = editor.selected_window();
    let right = editor
        .split_window(first, Direction::Right, Some(0.46))
        .map_err(err)?;
    let below = editor
        .split_window(right, Direction::Down, Some(0.42))
        .map_err(err)?;
    editor.select_window(right).map_err(err)?;
    editor.open_file("notes/themes.md").map_err(err)?;
    editor.select_window(below).map_err(err)?;
    editor.run_command("terminal", None);
    editor.select_window(first).map_err(err)?;
    editor.open_file("src/theme.rs").map_err(err)?;
    let buffer = editor.current_buffer();
    let started = std::time::Instant::now();
    loop {
        editor.poll_background();
        editor.update_syntax(petra::edom_core::SYNTAX_BUDGET);
        let ready = !editor.breadcrumbs(buffer, 400).is_empty()
            && editor
                .terminals()
                .iter()
                .any(|t| editor.terminal_generation(*t).is_some_and(|g| g > 1));
        if ready || started.elapsed().as_secs() > 5 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // In evil's visual state, two words of the method selected; then M-x with a few
    // candidates.
    editor.set_evil(true);
    for keys in ["1 1 G", "w", "v", "e", "e"] {
        let keys: petra::KeySeq = keys.parse().map_err(|e| format!("{e:?}"))?;
        for chord in keys.chords() {
            editor.handle_key(*chord);
        }
    }
    let keys: petra::KeySeq = "M-x t h e m e -".parse().map_err(|e| format!("{e:?}"))?;
    for chord in keys.chords() {
        editor.handle_key(*chord);
    }
    Ok(())
}

/// Prose in `visual-line-mode` (EN-0007): a Markdown file with long lines, a list and a
/// comment, opened as the owner would, so it is wrapped and filled by default.
const WRAP_TEXT: &str = "# Soft wrapping\n\n\
    Long lines of prose wrap at the window's edge, at the blanks between words, and the \
    text itself is not changed: a line is one line however many rows it takes, so `dd` \
    still deletes all of it while `j` and `k` move by the rows you see.\n\n\
    - A list item that runs on past the edge of the window continues on the next row, \
    under the item's first word only once the file is filled.\n\
    - Short item.\n\n\
    Averyveryverylongwordwithoutanyblanksinitatallisbrokenanywherewhenitreachestheedge.\n";

fn wrap_scene(editor: &mut Editor) -> Result<(), String> {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/notes");
    fs.add_file("/home/me/notes/wrap.md", WRAP_TEXT);
    editor.set_file_system(fs);
    editor.open_file("wrap.md").map_err(|e| e.message)?;
    Ok(())
}

/// The `rust` scene: a Rust file, highlighted, alone in the window.
fn rust_scene(editor: &mut Editor) -> Result<(), String> {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_file("/home/me/proj/theme.rs", THEME_RS);
    editor.set_file_system(fs);
    let buffer = editor.open_file("theme.rs").map_err(|e| e.message)?;
    // The first parse of a language is on a thread of its own.
    let started = std::time::Instant::now();
    while editor.breadcrumbs(buffer, 400).is_empty() && started.elapsed().as_secs() < 5 {
        editor.poll_background();
        editor.update_syntax(petra::edom_core::SYNTAX_BUDGET);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let path = args
        .next()
        .ok_or("usage: snapshot <out.bmp> [scale] [text] [keys]")?;
    let scale: f32 = args.next().map_or(Ok(2.0), |s| s.parse())?;
    let text = args.next().unwrap_or_else(|| SAMPLE.to_owned());

    let mut editor = Editor::new();
    for c in text.chars() {
        editor.handle_key(match c {
            '\n' => KeyChord::named(NamedKey::Return),
            c => KeyChord::char(c),
        });
    }
    // With SNAPSHOT_HTML naming an HTML file, show that page instead, in a larger frame.
    // SNAPSHOT_EVIL turns evil on first. The keys are then pressed on the page.
    let page = std::env::var("SNAPSHOT_HTML").ok();
    if std::env::var_os("SNAPSHOT_EVIL").is_some() {
        editor.set_evil(true);
    }
    if let Some(page) = &page {
        petra::view_html(&mut editor, page).map_err(|e| e.message)?;
    }
    let scene = std::env::var("SNAPSHOT_SCENE").ok();
    // SNAPSHOT_LINE_NUMBERS=t (relative, visual): global-display-line-numbers-mode on, of
    // that type (EN-0018).
    if let Ok(kind) = std::env::var("SNAPSHOT_LINE_NUMBERS") {
        let kind = petra::edom_core::LineNumberType::parse(&kind).ok_or("t, relative or visual")?;
        editor.set_display_line_numbers_type(kind);
        editor.set_global_display_line_numbers_mode(true);
    }
    if let Some(scene) = &scene {
        arrange(&mut editor, scene)?;
    }
    // In a wrapped buffer motions move by rows, which the first frame finds the width of:
    // the keys wait for it.
    let mut deferred = None;
    match args.next() {
        Some(keys) if matches!(scene.as_deref(), Some("wrap" | "vfc" | "rust")) => {
            deferred = Some(keys)
        }
        // Keys to press after the text, as a key sequence (`"M-x w o"`).
        Some(keys) => {
            let keys: petra::KeySeq = keys.parse().map_err(|e| format!("{e:?}"))?;
            for chord in keys.chords() {
                editor.handle_key(*chord);
            }
        }
        None if page.is_some() || scene.is_some() => {}
        // Put the cursor on a character and leave something in the echo area.
        None => {
            for _ in 0..4 {
                editor.handle_key(KeyChord::ctrl('b'));
            }
            editor.handle_key(KeyChord::ctrl('h'));
        }
    }

    let (width, height) = match std::env::var("SNAPSHOT_SIZE") {
        Ok(size) => {
            let (width, height) = size.split_once('x').ok_or("SNAPSHOT_SIZE is WxH")?;
            (width.parse()?, height.parse()?)
        }
        Err(_) if page.is_some() => (808.0, 460.0),
        Err(_) => (480.0, 200.0),
    };

    let mut renderer = Renderer::try_new()?;
    renderer.set_scale_factor(scale);
    match std::env::var("SNAPSHOT_THEME") {
        Ok(name) if name == "dark" => renderer.set_theme(Theme::dark()),
        Ok(name) => renderer.set_theme(Theme::named(&name).ok_or(format!("no theme {name}"))?),
        Err(_) => {}
    }
    if let Ok(family) = std::env::var("SNAPSHOT_FONT") {
        renderer.set_font(Some(&family), 400, 0);
    }
    if let Ok(size) = std::env::var("SNAPSHOT_FONT_SIZE") {
        renderer.set_font_size(size.parse()?);
    }
    if std::env::var_os("SNAPSHOT_WHICH_KEY").is_some() {
        renderer.set_which_key(editor.which_key());
    }
    let mut frame = Frame::new((width * scale) as u32, (height * scale) as u32);
    let mut timings = renderer.try_render(&editor, &mut frame)?;
    // The first frame finds out how many lines each window shows; the editor is told and,
    // if that moved a window's first line, the next frame shows it. A page is laid out
    // over several frames.
    for _ in 0..500 {
        let stale = renderer.after_frame(&mut editor);
        if !stale && !renderer.page_incomplete() {
            break;
        }
        timings = renderer.try_render(&editor, &mut frame)?;
    }
    // Terminals are drawn by the grid pass from what the engine gives it: give it theirs.
    if scene.as_deref() == Some("themes") {
        for buffer in editor.terminals() {
            if let Some(grid) = editor.terminal_grid(buffer) {
                let mut snapshot = petra::edom_terminal::GridSnapshot::new(
                    0,
                    0,
                    petra::edom_terminal::Rgb::default(),
                    petra::edom_terminal::Rgb::default(),
                );
                snapshot.update_from_grid(grid, 0);
                renderer.set_terminal_grid(buffer, &snapshot);
            }
        }
        renderer.try_render(&editor, &mut frame)?;
        renderer.after_frame(&mut editor);
        timings = renderer.try_render(&editor, &mut frame)?;
    }
    if let Some(keys) = deferred {
        let keys: petra::KeySeq = keys.parse().map_err(|e| format!("{e:?}"))?;
        for chord in keys.chords() {
            editor.handle_key(*chord);
        }
        timings = renderer.try_render(&editor, &mut frame)?;
        if renderer.after_frame(&mut editor) {
            timings = renderer.try_render(&editor, &mut frame)?;
        }
    }
    // The row of workspaces comes when they change after a frame.
    if std::env::var_os("SNAPSHOT_ROW").is_some() {
        editor.handle_key("s-L".parse().map_err(|e| format!("{e:?}"))?);
        let notes = editor.current_workspace();
        editor
            .rename_workspace(notes, "notes")
            .map_err(|e| e.message)?;
        editor.handle_key("s-h".parse().map_err(|e| format!("{e:?}"))?);
        timings = renderer.try_render(&editor, &mut frame)?;
    }
    // The pointer over a part of the selected window's mode line.
    if let Ok(name) = std::env::var("SNAPSHOT_HOVER") {
        let window = editor.selected_window();
        let rect = renderer
            .mode_line_parts(window)
            .into_iter()
            .find(|(part, _)| format!("{part:?}").to_lowercase().starts_with(&name))
            .map(|(_, rect)| rect)
            .ok_or_else(|| format!("no part {name} in {:?}", renderer.mode_line_parts(window)))?;
        let (x, y) = (
            rect.x as f32 + rect.width as f32 / 2.0,
            rect.y as f32 + rect.height as f32 / 2.0,
        );
        let element = renderer
            .mode_line_part_at(x, y)
            .map(|(_, _, element)| element);
        renderer.set_hover(element);
        timings = renderer.try_render(&editor, &mut frame)?;
    }
    eprintln!("{path} on {}: {timings:?}", renderer.adapter_name());
    for window in renderer.window_frames() {
        eprintln!("  {window:?}");
    }
    for surface in renderer.page_surfaces() {
        eprintln!("  {surface:?}");
    }

    // Steady state: one more character per frame, as when typing.
    let mut warm = Vec::new();
    let mut scratch_frame = Frame::new(frame.width, frame.height);
    let mut scratch = Editor::new();
    // Another editor: what the renderer kept for the first one's windows is not this one's.
    renderer.reset_scroll();
    for i in 0..100u32 {
        scratch.handle_key(KeyChord::char(char::from(b'a' + (i % 26) as u8)));
        warm.push(renderer.try_render(&scratch, &mut scratch_frame)?);
    }
    let median = |pick: fn(&RenderTimings) -> std::time::Duration| {
        let mut values: Vec<_> = warm.iter().map(pick).collect();
        values.sort();
        values[values.len() / 2]
    };
    eprintln!(
        "typing, median of {} frames: scene {:?}, submit {:?}, gpu {:?}, readback {:?}",
        warm.len(),
        median(|t| t.scene),
        median(|t| t.submit),
        median(|t| t.gpu),
        median(|t| t.readback),
    );

    std::fs::write(&path, frame.to_bmp())?;
    Ok(())
}
