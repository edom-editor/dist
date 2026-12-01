//! Everyday cases, measured through the engine with no window (docs/performance.md): a key
//! is handled, background work is pumped, and a frame is built, submitted and waited for,
//! as the window does, without reading anything back. Prints one table row a case.
//!
//! usage: cargo run --release -p petra --example perf_bench -- [case ...] [--keys N]
//!
//! Cases (all without arguments): `plain`, `large` (50,000 lines), `rust` (a Rust file with
//! tree-sitter, a language server's diagnostics, spell checking, breadcrumbs and a git
//! mode line), `prose` (Markdown in visual-line-mode), `splits4`, `splits8` (typing in one
//! of 4 or 8 windows, each on a Rust file), `which-key` (the panel shown and taken away),
//! `picker` (typing into `SPC SPC` over 10,000 files), `idle` (frames with nothing
//! changed).
//!
//! Per key: `key` is `Engine::key` and the pump after it; `cpu` is that plus the frame's
//! scene and submission; `gpu` is the wait for the GPU after that; `total` is both.
//! `extra` counts frames drawn after the key's frame, within 50 ms, because background work
//! (a parse, the spell checker, a language server) changed what is shown; their CPU is not
//! in the key's numbers. `shaped` is the buffer lines shaped per key frame (p50 / max).
//!
//! `PERF_LINE_NUMBERS=t`, `relative` or `visual` runs every case with line numbers.

use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_api::{self, host::Host};
use edom_lsp::{self, Lsp};
use petra::edom_core::{
    Direction, FakePipeReply, FakePiped, FakeRun, MemFs, MemProcesses, SpellChecker,
};
use petra::{Editor, Engine, KeyChord, KeySeq, NamedKey, Session};

const SIZE: (u32, u32) = (2400, 1800);

#[derive(Default)]
struct Samples {
    key: Vec<Duration>,
    cpu: Vec<Duration>,
    gpu: Vec<Duration>,
    total: Vec<Duration>,
    shaped: Vec<u64>,
    extra: usize,
    /// With `PERF_DETAIL=1`: the key alone, the pump, the scene and the submission.
    handle: Vec<Duration>,
    pump: Vec<Duration>,
    scene: Vec<Duration>,
    submit: Vec<Duration>,
    /// The part of the frame vello drew again, per key frame, in per cent (EN-0022).
    damaged: Vec<f64>,
}

fn pct(sorted: &[Duration], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((p * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
    sorted[rank - 1].as_secs_f64() * 1e3
}

fn row(case: &str, mut s: Samples) {
    for v in [&mut s.key, &mut s.cpu, &mut s.gpu, &mut s.total] {
        v.sort_unstable();
    }
    s.shaped.sort_unstable();
    let shaped_p50 = s.shaped.get(s.shaped.len() / 2).copied().unwrap_or(0);
    let shaped_max = s.shaped.last().copied().unwrap_or(0);
    println!(
        "| {case} | {} | {:.3} / {:.3} | {:.3} / {:.3} | {:.3} / {:.3} | {:.3} / {:.3} / {:.2} | {} | {shaped_p50} / {shaped_max} |",
        s.key.len(),
        pct(&s.key, 0.5),
        pct(&s.key, 0.99),
        pct(&s.cpu, 0.5),
        pct(&s.cpu, 0.99),
        pct(&s.gpu, 0.5),
        pct(&s.gpu, 0.99),
        pct(&s.total, 0.5),
        pct(&s.total, 0.99),
        s.total.last().map_or(0.0, |d| d.as_secs_f64() * 1e3),
        s.extra,
    );
    if std::env::var_os("PERF_DETAIL").is_some() {
        let mut parts = Vec::new();
        for (name, v) in [
            ("handle", &mut s.handle),
            ("pump", &mut s.pump),
            ("scene", &mut s.scene),
            ("submit", &mut s.submit),
        ] {
            v.sort_unstable();
            parts.push(format!(
                "{name} {:.3} / {:.3} / {:.2}",
                pct(v, 0.5),
                pct(v, 0.99),
                v.last().map_or(0.0, |d| d.as_secs_f64() * 1e3)
            ));
        }
        s.damaged.sort_by(f64::total_cmp);
        let at = |p: f64| {
            let n = s.damaged.len();
            if n == 0 {
                return 0.0;
            }
            s.damaged[((p * n as f64).ceil() as usize).clamp(1, n) - 1]
        };
        parts.push(format!(
            "vello redrew {:.1}% / {:.1}% of the frame (p50 / p99)",
            at(0.5),
            at(0.99)
        ));
        println!("|   ... p50 / p99 / max ms: {} |", parts.join("; "));
    }
}

fn engine(mut session: Session) -> Engine {
    // PERF_LINE_NUMBERS=t (or relative, visual) turns global-display-line-numbers-mode on
    // with that type (EN-0018), to compare with the numbers off.
    if let Ok(kind) = std::env::var("PERF_LINE_NUMBERS") {
        let kind = petra::edom_core::LineNumberType::parse(&kind).unwrap_or_default();
        session.editor.set_display_line_numbers_type(kind);
        session.editor.set_global_display_line_numbers_mode(true);
    }
    let mut engine = match Engine::new(session) {
        Ok(engine) => engine,
        Err(error) => {
            eprintln!("no GPU: {error}");
            std::process::exit(0);
        }
    };
    engine.resize(SIZE.0, SIZE.1, 2.0);
    // PERF_FONT=Menlo draws in that family, PERF_THEME=abyss in that theme (decisions 0032
    // and 0033), to compare them with the defaults.
    if let Ok(family) = std::env::var("PERF_FONT") {
        let font = petra::edom_core::FontSetting {
            family: Some(family),
            ..engine.editor().font().clone()
        };
        engine.editor_mut().set_font(font);
    }
    if let Ok(theme) = std::env::var("PERF_THEME") {
        engine.editor_mut().load_theme(&theme).expect("a theme");
    }
    engine
}

fn frame(engine: &mut Engine) {
    engine.submit_offscreen().expect("a frame");
    engine.wait_for_gpu().expect("the GPU");
}

/// Pump and draw until nothing more is due or `wait` has passed: what background threads
/// send in reply to the last change. Returns how many frames that drew.
fn settle(engine: &mut Engine, wait: Duration) -> usize {
    let until = Instant::now() + wait;
    let mut frames = 0;
    while Instant::now() < until {
        engine.pump();
        if engine.needs_redraw() {
            frame(engine);
            frames += 1;
        } else {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    frames
}

/// Feed `chords`, a frame after each, as the window does.
fn keys(engine: &mut Engine, chords: &[KeyChord], s: &mut Samples, follow: Duration) {
    for chord in chords {
        let start = Instant::now();
        engine.key(*chord);
        let handled = start.elapsed();
        engine.pump();
        let key = start.elapsed();
        let drawn = engine.submit_offscreen().expect("a frame");
        let cpu = start.elapsed();
        let gpu = Instant::now();
        engine.wait_for_gpu().expect("the GPU");
        let gpu = gpu.elapsed();
        s.handle.push(handled);
        s.pump.push(key - handled);
        s.scene.push(drawn.render.scene);
        s.submit.push(drawn.render.submit);
        s.key.push(key);
        s.cpu.push(cpu);
        s.gpu.push(gpu);
        s.total.push(cpu + gpu);
        s.shaped.push(drawn.render.lines_shaped);
        let damaged = engine.renderer().last_damage().map_or(0.0, |(_, _, w, h)| {
            f64::from(w) * f64::from(h) * 100.0 / (f64::from(SIZE.0) * f64::from(SIZE.1))
        });
        s.damaged.push(damaged);
        if !follow.is_zero() {
            s.extra += settle(engine, follow);
        }
    }
}

fn parse(keys: &str) -> Vec<KeyChord> {
    let seq: KeySeq = keys.parse().expect("key syntax");
    seq.chords().to_vec()
}

fn typing(text: &str, n: usize) -> Vec<KeyChord> {
    text.chars()
        .cycle()
        .take(n)
        .map(|c| match c {
            '\n' => KeyChord::named(NamedKey::Return),
            ' ' => KeyChord::named(NamedKey::Space),
            c => KeyChord::char(c),
        })
        .collect()
}

fn repo_file(path: &str) -> String {
    let root = edom_test_support::edom_root();
    std::fs::read_to_string(root.join(path)).expect("a file of the repository")
}

/// Text in a buffer, point in the middle, the first frames drawn.
fn prepared(mut session: Session, name: &str, text: &str) -> Engine {
    session.editor.set_evil(true);
    let id = session.editor.create_buffer(name);
    session
        .editor
        .set_window_buffer(session.editor.selected_window(), id)
        .unwrap();
    let op = petra::edom_core::Op::Insert {
        pos: 0,
        text: text.to_owned(),
    };
    session
        .editor
        .apply_ops(id, &[op], petra::edom_core::TxnSource::Native, None)
        .unwrap();
    let mut engine = engine(session);
    middle(engine.editor_mut());
    frame(&mut engine);
    frame(&mut engine);
    engine
}

fn middle(editor: &mut Editor) {
    let id = editor.current_buffer();
    let at = {
        let b = editor.buffer(id).unwrap();
        b.line_start(b.len_lines() / 2)
    };
    editor.set_point(id, at).unwrap();
}

const TYPED: &str = "let total = items.iter().map(|x| x.len() * 2).sum::<usize>(); // sum\n";

fn insert_and_move(engine: &mut Engine, n: usize, follow: Duration) -> (Samples, Samples) {
    let mut typed = Samples::default();
    keys(engine, &parse("i"), &mut Samples::default(), Duration::ZERO);
    keys(engine, &typing(TYPED, n), &mut typed, follow);
    keys(
        engine,
        &parse("ESC"),
        &mut Samples::default(),
        Duration::ZERO,
    );
    let mut moved = Samples::default();
    let mut js = parse("j").repeat(n / 2);
    js.extend(parse("k").repeat(n / 2));
    keys(engine, &js, &mut moved, follow);
    (typed, moved)
}

fn plain(n: usize) {
    let mut engine = prepared(
        Session::headless(edom_dist::editor_with(packages())),
        "plain",
        "",
    );
    let (t, m) = insert_and_move(&mut engine, n, Duration::ZERO);
    row("plain buffer: typing", t);
    row("plain buffer: j/k", m);
}

fn large(n: usize) {
    let mut text = String::new();
    for i in 0..50_000 {
        text.push_str(&format!(
            "line {i}: the quick brown fox jumps over the lazy dog {}\n",
            i * 7 % 1000
        ));
    }
    let mut engine = prepared(
        Session::headless(edom_dist::editor_with(packages())),
        "large.txt",
        &text,
    );
    let (t, m) = insert_and_move(&mut engine, n, Duration::ZERO);
    row("50,000 lines: typing", t);
    row("50,000 lines: j/k", m);
}

/// Words with "zq" in them are misspelled.
struct FakeSpell;

impl SpellChecker for FakeSpell {
    fn misspelled(&self, words: &[String], _language: &str) -> Vec<usize> {
        words
            .iter()
            .enumerate()
            .filter(|(_, w)| w.contains("zq"))
            .map(|(i, _)| i)
            .collect()
    }
    fn suggestions(&self, _word: &str, _language: &str) -> Vec<String> {
        Vec::new()
    }
}

/// A language server that answers `initialize` (incremental sync, as rust-analyzer) and
/// publishes forty diagnostics spread over the file each time the document is opened or
/// changed.
fn fake_server(uri: &'static str) -> FakePiped {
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
                    "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"capabilities\":\
                     {{\"textDocumentSync\":2}}}}}}"
                )));
            }
            if body.contains("textDocument/didOpen") || body.contains("textDocument/didChange") {
                let all: Vec<String> = (0..40)
                    .map(|i| {
                        format!(
                            "{{\"range\":{{\"start\":{{\"line\":{l},\"character\":4}},\
                             \"end\":{{\"line\":{l},\"character\":9}}}},\
                             \"severity\":{s},\"message\":\"m\"}}",
                            l = i * 70,
                            s = 1 + i % 2
                        )
                    })
                    .collect();
                out.push_str(&frame(&format!(
                    "{{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/publishDiagnostics\",\
                     \"params\":{{\"uri\":\"{uri}\",\"diagnostics\":[{}]}}}}",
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

/// A project in memory: a git repository with `files`, a language server and rg.
fn project(editor: &mut Editor, files: &[(&str, String)], listed: Option<&'static str>) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/proj");
    fs.add_dir("/home/me/proj/.git");
    fs.add_file("/home/me/proj/.git/HEAD", "ref: refs/heads/perf\n");
    for (path, text) in files {
        fs.add_file(format!("/home/me/proj/{path}"), text);
    }
    editor.set_file_system(fs);
    let processes = Arc::new(MemProcesses::new());
    processes.piped_program("rust-analyzer", |_| {
        fake_server("file:///home/me/proj/src/editor.rs")
    });
    if let Some(listed) = listed {
        processes.program("rg", move |command| {
            if command.args.first().map(String::as_str) == Some("--files") {
                FakeRun::prints(listed)
            } else {
                FakeRun::prints("")
            }
        });
    }
    editor.set_process_runner(processes);
    edom_api::host::register(editor, edom_lsp::package());
    editor.api().set_lsp(true);
    editor
        .trust_directory(std::path::Path::new("/home/me"), false)
        .unwrap();
}

fn wait_for(engine: &mut Engine, what: &str, ready: impl Fn(&Editor) -> bool) {
    let started = Instant::now();
    while !ready(engine.editor()) {
        engine.pump();
        if engine.needs_redraw() {
            frame(engine);
        }
        if started.elapsed() > Duration::from_secs(10) {
            eprintln!("perf_bench: gave up waiting for {what}");
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A comment line with words to check, one misspelled.
const COMMENT: &str = "// the parser keeps a zqword of spans for each line it shows\n";

fn rust(n: usize, follow: Duration) {
    let mut session = Session::headless(edom_dist::editor_with(packages()));
    session.editor.set_evil(true);
    session.editor.set_spell_checker(Some(Arc::new(FakeSpell)));
    project(
        &mut session.editor,
        &[("src/editor.rs", repo_file("core/src/editor.rs"))],
        None,
    );
    session
        .editor
        .open_file("/home/me/proj/src/editor.rs")
        .unwrap();
    let mut engine = engine(session);
    middle(engine.editor_mut());
    let buffer = engine.editor().current_buffer();
    wait_for(&mut engine, "diagnostics, vc and crumbs", |ed| {
        let segments = ed.mode_line_segments(buffer);
        let shown = |name: &str| segments.iter().any(|s| s.name == name);
        shown("lsp-diagnostics") && shown("vc") && !ed.breadcrumbs(buffer, ed.point()).is_empty()
    });
    settle(&mut engine, Duration::from_millis(100));
    let mut typed = Samples::default();
    keys(&mut engine, &parse("O"), &mut Samples::default(), follow);
    keys(&mut engine, &typing(COMMENT, n), &mut typed, follow);
    keys(&mut engine, &parse("ESC"), &mut Samples::default(), follow);
    let mut moved = Samples::default();
    let mut js = parse("j").repeat(n / 2);
    js.extend(parse("k").repeat(n / 2));
    keys(&mut engine, &js, &mut moved, follow);
    row("Rust file, full mode line: typing a comment", typed);
    row("Rust file, full mode line: j/k", moved);
}

fn prose(n: usize) {
    let mut text = String::new();
    for i in 0..2_000 {
        text.push_str(&format!(
            "Paragraph {i}. A line of prose that goes on well past the edge of the window, \
             as notes do when each paragraph is one line, and the editor wraps it at the \
             spaces between words so that it reads as a paragraph on the screen.\n\n"
        ));
    }
    let mut session = Session::headless(edom_dist::editor_with(packages()));
    session.editor.set_evil(true);
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me/notes");
    fs.add_file("/home/me/notes/prose.md", &text);
    session.editor.set_file_system(fs);
    session.editor.open_file("/home/me/notes/prose.md").unwrap();
    let id = session.editor.current_buffer();
    session.editor.set_visual_line_mode(id, true).unwrap();
    let mut engine = engine(session);
    middle(engine.editor_mut());
    frame(&mut engine);
    frame(&mut engine);
    let (t, m) = insert_and_move(&mut engine, n, Duration::ZERO);
    row("prose, visual-line-mode: typing", t);
    row("prose, visual-line-mode: j/k", m);
}

fn splits(panes: usize, n: usize) {
    let mut session = Session::headless(edom_dist::editor_with(packages()));
    session.editor.set_evil(true);
    let files = [
        "core/src/editor.rs",
        "engine/src/view.rs",
        "engine/src/render.rs",
        "core/src/tree.rs",
    ];
    let texts: Vec<(&str, String)> = files.iter().map(|f| (*f, repo_file(f))).collect();
    project(&mut session.editor, &texts, None);
    session.editor.api().set_lsp(false);
    let ed = &mut session.editor;
    let mut windows = vec![ed.selected_window()];
    while windows.len() < panes {
        let i = windows.len();
        let from = windows[(i - 1) / 2];
        let dir = if i % 2 == 1 {
            Direction::Right
        } else {
            Direction::Down
        };
        windows.push(ed.split_window(from, dir, None).unwrap());
    }
    for (i, w) in windows.iter().enumerate() {
        ed.select_window(*w).unwrap();
        ed.open_file(format!("/home/me/proj/{}", files[i % files.len()]))
            .unwrap();
        middle(ed);
    }
    ed.select_window(windows[0]).unwrap();
    let mut engine = engine(session);
    settle(&mut engine, Duration::from_millis(300));
    let (t, m) = insert_and_move(&mut engine, n, Duration::ZERO);
    row(&format!("{panes} windows: typing"), t);
    row(&format!("{panes} windows: j/k"), m);
}

fn which_key(n: usize) {
    let mut engine = prepared(
        Session::headless(edom_dist::editor_with(packages())),
        "wk",
        &repo_file("core/src/tree.rs"),
    );
    let mut shown = Samples::default();
    let mut gone = Samples::default();
    for _ in 0..n / 2 {
        engine.key(KeyChord::named(NamedKey::Space));
        frame(&mut engine);
        let due = engine.next_deadline().expect("the panel's deadline");
        let start = Instant::now();
        engine.tick(due);
        let key = start.elapsed();
        let drawn = engine.submit_offscreen().expect("a frame");
        let cpu = start.elapsed();
        let g = Instant::now();
        engine.wait_for_gpu().unwrap();
        let gpu = g.elapsed();
        shown.key.push(key);
        shown.cpu.push(cpu);
        shown.gpu.push(gpu);
        shown.total.push(cpu + gpu);
        shown.shaped.push(drawn.render.lines_shaped);
        keys(&mut engine, &parse("ESC"), &mut gone, Duration::ZERO);
    }
    row("which-key: the panel shown", shown);
    row("which-key: ESC, the panel gone", gone);
}

fn picker(n: usize) {
    let mut listed = String::new();
    for i in 0..10_000 {
        listed.push_str(&format!(
            "crate{:02}/src/module{}/file_{i:05}_{}.rs\n",
            i % 40,
            i % 7,
            i % 113
        ));
    }
    let listed: &'static str = Box::leak(listed.into_boxed_str());
    let mut session = Session::headless(edom_dist::editor_with(packages()));
    session.editor.set_evil(true);
    project(
        &mut session.editor,
        &[("src/lib.rs", String::new())],
        Some(listed),
    );
    session.editor.api().set_lsp(false);
    session
        .editor
        .open_file("/home/me/proj/src/lib.rs")
        .unwrap();
    let mut engine = engine(session);
    frame(&mut engine);
    let mut opened = Samples::default();
    let mut filtered = Samples::default();
    let rounds = (n / 10).max(3);
    for _ in 0..rounds {
        keys(&mut engine, &parse("SPC SPC"), &mut opened, Duration::ZERO);
        wait_for(&mut engine, "the listing", Editor::picker_settled);
        settle(&mut engine, Duration::from_millis(5));
        // Each key: the frame right after it, then the frames until the matches are in.
        for chord in typing("mod3file", 8) {
            let start = Instant::now();
            engine.key(chord);
            engine.pump();
            let key = start.elapsed();
            let drawn = engine.submit_offscreen().unwrap();
            let cpu = start.elapsed();
            let g = Instant::now();
            engine.wait_for_gpu().unwrap();
            let gpu = g.elapsed();
            filtered.key.push(key);
            filtered.cpu.push(cpu);
            filtered.gpu.push(gpu);
            filtered.total.push(cpu + gpu);
            filtered.shaped.push(drawn.render.lines_shaped);
            let until = Instant::now() + Duration::from_secs(2);
            while !engine.editor().picker_settled() && Instant::now() < until {
                engine.pump();
                if engine.needs_redraw() {
                    frame(&mut engine);
                    filtered.extra += 1;
                }
                std::thread::sleep(Duration::from_micros(200));
            }
            engine.pump();
            if engine.needs_redraw() {
                frame(&mut engine);
                filtered.extra += 1;
            }
        }
        keys(
            &mut engine,
            &parse("ESC ESC"),
            &mut Samples::default(),
            Duration::ZERO,
        );
        settle(&mut engine, Duration::from_millis(5));
    }
    row("picker, 10,000 files: SPC SPC", opened);
    row("picker, 10,000 files: typing a filter", filtered);
}

/// A long session for its memory (run under `/usr/bin/time -l`): the Rust files of
/// `core/src` and `engine/src` open, four windows, a terminal that printed 100,000 lines,
/// `n` keys typed in each of eight files, scrolled through, to the end and back.
fn session(n: usize) {
    let root = edom_test_support::edom_root();
    let mut files: Vec<std::path::PathBuf> = ["core/src", "engine/src"]
        .iter()
        .flat_map(|dir| std::fs::read_dir(root.join(dir)).expect("a directory"))
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "rs"))
        .collect();
    files.sort();
    let mut session = Session::headless(edom_dist::editor_with(packages()));
    session.editor.set_evil(true);
    session.editor.set_terminal_shell("/bin/sh");
    let ed = &mut session.editor;
    let first = ed.selected_window();
    let right = ed.split_window(first, Direction::Right, None).unwrap();
    ed.split_window(first, Direction::Down, None).unwrap();
    ed.split_window(right, Direction::Down, None).unwrap();
    for file in &files {
        ed.open_file(file).unwrap();
    }
    let mut engine = engine(session);
    frame(&mut engine);
    engine.session_mut().run_command("terminal", None);
    for c in "seq 1 100000".chars() {
        engine.key(KeyChord::char(c));
    }
    engine.key(KeyChord::named(NamedKey::Return));
    let term = engine.editor().current_buffer();
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(60) {
        engine.pump();
        if engine.needs_redraw() {
            frame(&mut engine);
        }
        let done = engine
            .editor()
            .buffer(term)
            .is_some_and(|b| b.text().contains("\n100000"));
        if done {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut s = Samples::default();
    for file in files.iter().take(8) {
        engine.editor_mut().open_file(file).unwrap();
        middle(engine.editor_mut());
        keys(
            &mut engine,
            &parse("i"),
            &mut Samples::default(),
            Duration::ZERO,
        );
        keys(&mut engine, &typing(TYPED, n), &mut s, Duration::ZERO);
        let mut moves = parse("ESC G g g");
        moves.extend(parse("C-d").repeat(20));
        keys(&mut engine, &moves, &mut s, Duration::ZERO);
    }
    println!(
        "| a session: {} files, 4 windows, a terminal of 100,000 lines | {} | | | | | | |",
        files.len(),
        s.key.len()
    );
}

fn idle(n: usize) {
    let mut engine = prepared(
        Session::headless(edom_dist::editor_with(packages())),
        "idle",
        &repo_file("core/src/tree.rs"),
    );
    let mut s = Samples::default();
    for _ in 0..n {
        let start = Instant::now();
        engine.pump();
        let key = start.elapsed();
        let drawn = engine.submit_offscreen().unwrap();
        let cpu = start.elapsed();
        let g = Instant::now();
        engine.wait_for_gpu().unwrap();
        let gpu = g.elapsed();
        s.key.push(key);
        s.cpu.push(cpu);
        s.gpu.push(gpu);
        s.total.push(cpu + gpu);
        s.shaped.push(drawn.render.lines_shaped);
    }
    row("a frame with nothing changed (expose)", s);
}

/// The distribution's packages (`src/main.rs`).
fn packages() -> Vec<edom_api::package::NativePackage> {
    vec![
        edom_vc::package(),
        edom_magit::package(),
        edom_majutsu::package(),
        edom_lsp::package(),
        edom_envrc::package(),
        edom_dired::package(),
        edom_jinx::package(),
        edom_bookmark::package(),
        edom_helia::package(),
        edom_agda::package(),
        edom_marginalia::package(),
        edom_wgrep::package(),
    ]
}

fn main() {
    let mut cases = Vec::new();
    let mut n = 300;
    // How long the Rust case waits after each key for background work to come back.
    let follow = std::env::var("PERF_FOLLOW_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map_or(Duration::from_millis(20), Duration::from_millis);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--keys" => n = args.next().and_then(|v| v.parse().ok()).unwrap_or(n),
            other => cases.push(other.to_owned()),
        }
    }
    let all = [
        "plain",
        "large",
        "rust",
        "prose",
        "splits4",
        "splits8",
        "which-key",
        "picker",
        "idle",
    ];
    if cases.is_empty() {
        cases = all.iter().map(|c| (*c).to_owned()).collect();
    }
    println!(
        "| case | keys | key p50 / p99 ms | cpu p50 / p99 ms | gpu p50 / p99 ms \
         | total p50 / p99 / max ms | extra frames | lines shaped p50 / max |"
    );
    println!("|---|---:|---:|---:|---:|---:|---:|---:|");
    for case in &cases {
        match case.as_str() {
            "plain" => plain(n),
            "large" => large(n),
            "rust" => rust(n, follow),
            "prose" => prose(n),
            "splits4" => splits(4, n),
            "splits8" => splits(8, n),
            "which-key" => which_key(n.min(100)),
            "picker" => picker(n),
            "idle" => idle(n),
            // Not in `all`: for memory, under `/usr/bin/time -l`.
            "session" => session(n),
            other => eprintln!("perf_bench: no case {other:?}; cases: {}", all.join(" ")),
        }
    }
}
