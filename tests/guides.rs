//! The guides (`docs/guide/`) checked against edom, so that they cannot rot.
//!
//! - Every code block of a guide tagged `racket` or `elisp` is, line for line, part of a
//!   fixture under `tests/integration/fixtures/guide/`, and every `rust` block part of the
//!   example package in `packages/tally/`, its tests, or this file. Every cell of a table column headed
//!   `edom` that is Lisp code (a code span starting with `(`) is in a fixture too. Blocks of
//!   other languages (`emacs-lisp`, `lua`, `sh`, `text`) are someone else's code or shell
//!   commands, and are not checked.
//! - The fixtures are loaded here, with the real Racket runtime, and what each guide says
//!   they do is checked. The key tables of the guides are checked in
//!   `core/tests/guide_keys.rs`, and the native package in `packages/api/tests/guide.rs`.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use edom_core::{current_uid, find_owner_init, KeySeq, Value};
use edom_integration::{press, press_lisp, repo_root, type_text, TempDir};
use edom_lisp_host::{HostConfig, Session};

// ----- the guides' code --------------------------------------------------------------------

fn fixtures() -> PathBuf {
    repo_root().join("tests/integration/fixtures/guide")
}

// ----- sessions ----------------------------------------------------------------------------

/// A fresh directory standing for the home directory.
struct Home(TempDir);

impl Home {
    fn new(tag: &str) -> Home {
        let dir = TempDir::new(tag);
        set_mode(dir.path(), 0o755);
        Home(dir)
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    /// Copy the fixture directory `from` (under the guide's fixtures) to `.edom`, as the
    /// owner's configuration: directories 0755, files 0644.
    fn edom_from(&self, from: &str) {
        let dest = self.path().join(".edom");
        copy_dir(&fixtures().join(from), &dest);
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    set_mode(to, 0o755);
    for entry in std::fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let target = to.join(path.file_name().unwrap());
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n != "compiled") {
                copy_dir(&path, &target);
            }
        } else {
            std::fs::copy(&path, &target).unwrap();
            set_mode(&target, 0o644);
        }
    }
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// How the app starts the runtime: edom's own Lisp, then the init in `home`.
fn owner_config(home: &Path) -> HostConfig {
    let mut config = HostConfig::new(repo_root());
    config.invoke_budget = Duration::from_secs(30);
    match find_owner_init(home, current_uid()).expect("the configuration passes its checks") {
        Some(owner) => config.with_owner_init(&owner),
        None => panic!("no init file in {}", home.display()),
    }
}

fn start(config: &HostConfig, evil: bool) -> Session {
    let mut s = Session::with_lisp(config, edom_dist::editor_with(crate::packages())).expect(
        "the Lisp runtime starts (run inside `nix develop`, after `just build-lisp` and \
         `just fetch-elisp`)",
    );
    s.editor.set_evil(evil);
    s.pump();
    s
}

/// Serve the runtime until `done` holds; panic after 20 seconds.
fn settle(s: &mut Session, what: &str, done: impl Fn(&Session) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(s) {
        assert!(Instant::now() < deadline, "never: {what}\n{}", messages(s));
        s.send_events();
        s.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn bound(s: &Session, key: &str) -> Option<String> {
    let key: KeySeq = key.parse().unwrap();
    s.editor.describe_key(&key).map(|d| d.command)
}

fn prompt(s: &Session) -> Option<String> {
    s.editor.minibuffer().map(|m| m.prompt().to_owned())
}

fn messages(s: &Session) -> String {
    s.editor.message_log()
}

// ----- 02: configuring edom ----------------------------------------------------------------

#[test]
fn the_worked_configuration_loads_and_does_what_the_guide_says() {
    crate::init();
    let home = Home::new("guide-config");
    home.edom_from("config");
    let mut s = start(&owner_config(home.path()), false);
    let log = messages(&s);
    assert!(!log.contains("failed"), "{log}");

    // envrc is on: in a directory with an .envrc (the repository has one) it asks whether
    // to trust it, as the guide says.
    s.run_command("ignore", None);
    if let Some(asked) = prompt(&s) {
        assert!(asked.contains("direnv would load its .envrc"), "{asked}");
        type_text(&mut s, "no");
        press(&mut s, "RET");
    }
    assert_eq!(prompt(&s), None, "{}", messages(&s));

    // Settings.
    assert_eq!(s.editor.setting::<String>("font").as_deref(), Some("Menlo"));
    assert_eq!(s.editor.setting::<i64>("fill-column"), Some(90));
    assert_eq!(s.editor.setting::<bool>("envrc-global-mode"), Some(true));
    assert!(!s.editor.package_enabled("edom-magit"));

    // Keys.
    assert_eq!(bound(&s, "C-c d").as_deref(), Some("duplicate-line"));
    assert_eq!(bound(&s, "C-x C-b").as_deref(), Some("switch-to-buffer"));
    assert_eq!(bound(&s, "s-]").as_deref(), Some("next-buffer"));

    // duplicate-line.
    let b = s.editor.current_buffer();
    s.editor
        .apply_batch(
            b,
            &[edom_core::Op::Insert {
                pos: 0,
                text: "one\ntwo".into(),
            }],
            edom_core::TxnSource::Native,
            None,
            None,
        )
        .unwrap();
    s.editor.set_point(b, 1).unwrap();
    press_lisp(&mut s, "C-c d");
    assert_eq!(s.editor.text(), "one\none\ntwo");

    // The hook, on a save.
    let dir = TempDir::new("guide-config-files");
    let file = dir.path().join("plan.notes");
    std::fs::write(&file, "x\n").unwrap();
    let id = s.editor.open_file(&file).unwrap();
    assert_eq!(s.editor.major_mode(id), Some("text-mode"));
    // text-mode-hook's function set the buffer's own fill-column.
    settle(&mut s, "fill-column 72 in prose", |s| {
        s.editor.setting_in("fill-column", id) == Some(Value::Int(72))
    });
    // prog-mode-hook turned line numbers on in a buffer of code.
    let code = dir.path().join("main.rs");
    std::fs::write(&code, "fn main() {}\n").unwrap();
    let rs = s.editor.open_file(&code).unwrap();
    settle(&mut s, "line numbers from prog-mode-hook", |s| {
        s.editor.mode_on("display-line-numbers-mode", rs) == Some(true)
    });
    s.editor
        .apply_batch(
            id,
            &[edom_core::Op::Insert {
                pos: 0,
                text: "y".into(),
            }],
            edom_core::TxnSource::Native,
            None,
            None,
        )
        .unwrap();
    s.editor.switch_to_buffer(id).unwrap();
    s.run_command("save-buffer", None);
    assert!(
        std::fs::read_to_string(&file).unwrap().starts_with('y'),
        "{}",
        messages(&s)
    );
    settle(&mut s, "the hook said so", |s| {
        messages(s).contains("Saved plan.notes")
    });

    // The remap: a key that ran kill-current-buffer asks first.
    let doomed = s.editor.create_buffer("*doomed*");
    s.editor.switch_to_buffer(doomed).unwrap();
    let remapped = s.editor.command_remapping("kill-current-buffer", doomed);
    assert_eq!(
        remapped.map(|(to, _)| to).as_deref(),
        Some("kill-buffer-ask")
    );
}

/// A session with edom's own Lisp and `files` (under the guide's fixtures) as init files.
fn session_with(files: &[&str], evil: bool) -> Session {
    let root = repo_root();
    let mut config = HostConfig::new(&root);
    config.invoke_budget = Duration::from_secs(30);
    config
        .init_files
        .push(root.join(edom_lisp_host::DEFAULT_INIT));
    for file in files {
        config.init_files.push(fixtures().join(file));
    }
    start(&config, evil)
}

/// Run `command` as M-x does: typed into its prompt.
fn mx(s: &mut Session, command: &str) {
    press(s, "M-x");
    type_text(s, command);
    press(s, "RET");
}

/// Answer the open prompt.
fn answer(s: &mut Session, text: &str) {
    assert!(prompt(s).is_some(), "a prompt is open");
    type_text(s, text);
    press(s, "RET");
}

#[test]
fn the_configuring_examples_do_what_the_guide_says() {
    crate::init();
    let mut s = session_with(&["configuring.rkt"], false);
    let log = messages(&s);
    assert!(!log.contains("failed"), "{log}");

    assert_eq!(s.editor.setting::<i64>("candidate-rows"), Some(12));
    assert_eq!(
        s.editor.setting::<String>("edom-helia-author").as_deref(),
        Some("Ada")
    );

    // greet reads the setting each time.
    press_lisp(&mut s, "C-c g");
    assert_eq!(s.editor.text(), "Hello");
    s.editor
        .set_setting("greeting", Value::Str("Hi".into()))
        .unwrap();
    press_lisp(&mut s, "C-c g");
    assert_eq!(s.editor.text(), "HelloHi");

    // setq-local: this buffer's own.
    let b = s.editor.current_buffer();
    press_lisp(&mut s, "C-c f");
    assert_eq!(s.editor.setting_in("fill-column", b), Some(Value::Int(60)));
    let other = s.editor.create_buffer("*other*");
    assert_ne!(
        s.editor.setting_in("fill-column", other),
        Some(Value::Int(60))
    );

    // A variable.
    press_lisp(&mut s, "C-c s");
    assert!(s.editor.text().ends_with("-- Ada"), "{}", s.editor.text());

    // An interactive argument.
    press(&mut s, "C-c 2");
    settle(&mut s, "the prompt", |s| {
        prompt(s).as_deref() == Some("Text: ")
    });
    answer(&mut s, "ab");
    settle(&mut s, "insert-twice ran", |s| {
        s.editor.text().ends_with("abab")
    });

    // find-file-hook counts.
    let dir = TempDir::new("guide-configuring");
    let rs = dir.path().join("main.rs");
    std::fs::write(&rs, "fn main() {}\n").unwrap();
    let id = s.editor.open_file(&rs).unwrap();
    s.editor.switch_to_buffer(id).unwrap();
    press_lisp(&mut s, "C-c o");
    settle(&mut s, "the count", |s| {
        messages(s).contains("1 files opened")
    });

    // The minor mode: its body in its command, its keymap and its keys for normal state.
    s.run_command("writing-mode", None);
    settle(&mut s, "writing-mode on", |s| {
        s.editor.mode_on("writing-mode", id) == Some(true)
    });
    settle(&mut s, "the body set fill-column", |s| {
        s.editor.setting_in("fill-column", id) == Some(Value::Int(60))
    });
    assert_eq!(bound(&s, "C-c w").as_deref(), Some("fill-paragraph"));
    s.editor.set_evil(true);
    assert_eq!(bound(&s, "g q").as_deref(), Some("fill-paragraph"));
    s.editor.set_evil(false);
    s.run_command("writing-mode", None);
    settle(&mut s, "writing-mode off, fill-column back", |s| {
        s.editor.setting_in("fill-column", id) != Some(Value::Int(60))
    });

    // The advice asks before kill-current-buffer runs.
    let scratch = s.editor.create_buffer("*kill me*");
    s.editor.switch_to_buffer(scratch).unwrap();
    assert_eq!(s.editor.advice_of("kill-current-buffer").len(), 1);
    mx(&mut s, "kill-current-buffer");
    settle(&mut s, "the question", |s| {
        prompt(s).is_some_and(|p| p.starts_with("Kill this buffer? "))
    });
    press(&mut s, "n");
    settle(&mut s, "no prompt", |s| prompt(s).is_none());
    assert!(s.editor.find_buffer("*kill me*").is_some());
    mx(&mut s, "kill-current-buffer");
    settle(&mut s, "the question", |s| prompt(s).is_some());
    press(&mut s, "y");
    settle(&mut s, "killed", |s| {
        s.editor.find_buffer("*kill me*").is_none()
    });

    // Declared packages: their commands and keys are stubs until they load.
    assert!(s.editor.is_lazy_stub("rainbow-mode"));
    assert_eq!(bound(&s, "C-c p").as_deref(), Some("scratchpad-open"));
    assert!(s.editor.fetched_info("rainbow").is_some());
    assert!(s.editor.fetched_info("my-tools").is_some());
}

// ----- 03: coming from Emacs ---------------------------------------------------------------

#[test]
fn the_emacs_translations_and_the_elisp_library_work() {
    crate::init();
    let s_el = repo_root().join("third_party/s/s.el");
    assert!(
        s_el.exists(),
        "s.el is fetched: run `nix develop -c just fetch-elisp`"
    );
    let home = Home::new("guide-emacs");
    home.edom_from("emacs");
    let target = home.path().join(".edom/elisp/s.el");
    std::fs::copy(&s_el, &target).unwrap();
    set_mode(&target, 0o644);
    let mut s = start(&owner_config(home.path()), false);
    // Each library the init loads runs as the owner once he has approved its content
    // (spec/security/principals.md#R72): asked once each, s.el first.
    for library in ["s", "snake"] {
        settle(&mut s, "the approval question", |s| {
            s.editor.minibuffer().is_some_and(|m| {
                m.prompt()
                    .starts_with(&format!("Run the Elisp library {library} "))
            })
        });
        type_text(&mut s, "yes");
        press(&mut s, "RET");
    }
    // The init files go on from there, and are loaded.
    settle(&mut s, "the init files loaded", |s| {
        s.host_ref().is_some_and(|h| h.is_ready())
    });
    let log = messages(&s);
    assert!(
        !log.contains("failed") && !log.contains("not loaded"),
        "{log}"
    );
    settle(&mut s, "wgrep's #:config", |s| {
        messages(s).contains("wgrep is ready")
    });

    assert_eq!(
        s.editor.setting::<String>("theme").as_deref(),
        Some("paper")
    );
    assert_eq!(bound(&s, "C-c d").as_deref(), Some("duplicate-line"));
    assert_eq!(
        bound(&s, "C-c _").as_deref(),
        Some("snake-case-word"),
        "{}",
        messages(&s)
    );

    // The Elisp command, through s.el, from its key.
    insert_at(&mut s, 0, "helloWorld");
    let b = s.editor.current_buffer();
    s.editor.set_point(b, 10).unwrap();
    press_lisp(&mut s, "C-c _");
    assert_eq!(s.editor.text(), "hello_world");

    // Its defcustom is a setting of its package.
    s.editor
        .set_setting("snake-upcase", Value::Bool(true))
        .unwrap();
    insert_at(&mut s, 11, " fooBar");
    s.editor.set_point(b, 18).unwrap();
    press_lisp(&mut s, "C-c _");
    assert_eq!(s.editor.text(), "hello_world FOO_BAR");

    // The advice: C-f goes twice as far.
    s.editor.set_point(b, 0).unwrap();
    press(&mut s, "C-f");
    settle(&mut s, "C-f ran twice", |s| s.editor.point() == 2);

    // describe-key says where the binding came from.
    let key: KeySeq = "C-c d".parse().unwrap();
    let d = s.editor.describe_key(&key).unwrap();
    assert!(format!("{d:?}").contains("init.rkt"), "{d:?}");

    // evil-define-key with Emacs's name of dired's keymap binds in its layer for normal state.
    let dired: Vec<String> = s
        .editor
        .layer_bindings("dired/normal")
        .unwrap()
        .into_iter()
        .map(|(k, c)| format!("{k} {c}"))
        .collect();
    assert!(
        dired.contains(&"h dired-up-directory".to_owned()),
        "{dired:?}"
    );
    // The hooks name commands and functions with #'.
    assert!(s
        .editor
        .hook_functions("text-mode-hook")
        .iter()
        .any(|f| f.starts_with("jinx-mode")));
    // The minor mode: its body in its command, its after-hook, its key in normal state.
    s.run_command("tidy-mode", None);
    settle(&mut s, "tidy-mode's after-hook", |s| {
        messages(s).contains("tidy-mode is on")
    });
    assert_eq!(s.editor.setting_in("fill-column", b), Some(Value::Int(72)));
    s.editor.set_evil(true);
    assert_eq!(bound(&s, "g =").as_deref(), Some("fill-paragraph"));
    s.editor.set_evil(false);
}

/// Insert `text` at `pos` of the current buffer, as typing would.
fn insert_at(s: &mut Session, pos: u64, text: &str) {
    let b = s.editor.current_buffer();
    s.editor
        .apply_batch(
            b,
            &[edom_core::Op::Insert {
                pos,
                text: text.into(),
            }],
            edom_core::TxnSource::Native,
            None,
            None,
        )
        .unwrap();
}

// ----- 04: coming from Neovim --------------------------------------------------------------

/// What `key` runs in evil's `state` ("normal", "insert", ...) of a text buffer.
fn bound_in(s: &mut Session, state: &str, key: &str) -> Option<String> {
    s.editor.set_evil(true);
    match state {
        "insert" => {
            press(s, "i");
        }
        "visual" => {
            press(s, "v");
        }
        _ => {}
    }
    let found = bound(s, key);
    s.editor.set_evil(true);
    found
}

#[test]
fn the_neovim_habits_bind_what_the_guide_says() {
    crate::init();
    let mut s = session_with(&["nvim.rkt"], true);
    let log = messages(&s);
    assert!(!log.contains("failed"), "{log}");
    assert_eq!(s.editor.setting::<i64>("fill-column"), Some(100));

    for (state, key, command) in [
        ("normal", "C-c y", Some("copy-whole-buffer-to-clipboard")),
        ("visual", "C-c y", Some("copy-whole-buffer-to-clipboard")),
        ("insert", "C-c .", Some("find-file")),
        // Bound and then unbound: what is under it applies, nothing here.
        ("normal", "g h", None),
        ("normal", "SPC t t", Some("terminal")),
        ("normal", "SPC g j", Some("majutsu-log")),
        ("normal", "SPC l r", Some("lsp-rename")),
        ("normal", "SPC e", Some("dired-jump")),
    ] {
        assert_eq!(
            bound_in(&mut s, state, key).as_deref(),
            command,
            "{key} in {state}"
        );
    }
    let seq: KeySeq = "SPC l".parse().unwrap();
    assert_eq!(
        s.editor
            .prefix_label(edom_core::evil::EVIL_LEADER_LAYER, &seq),
        Some("LSP")
    );

    // Keys of one mode in one state.
    let dired = s.editor.create_buffer("*dired-ish*");
    s.editor.switch_to_buffer(dired).unwrap();
    s.editor
        .set_layer_enabled_in("dired/normal", dired, true)
        .unwrap();
    assert_eq!(bound(&s, "-").as_deref(), Some("dired-up-directory"));

    // Language servers: the init's entries go in front of the defaults, and the package may
    // run their programs, not their arguments.
    let Some(Value::List(servers)) = s.editor.package_setting("edom-lsp", "server-programs") else {
        panic!("lsp-server-programs is a list");
    };
    let words =
        |ws: &[&str]| -> Vec<Value> { ws.iter().map(|w| Value::Str((*w).into())).collect() };
    assert_eq!(
        servers[0],
        Value::List(vec![
            Value::List(words(&["c-mode", "c++-mode"])),
            Value::List(words(&["clangd", "--background-index"])),
            Value::List(words(&["ccls"])),
        ])
    );
    assert_eq!(
        servers[1],
        Value::List(words(&[
            "python-mode",
            "basedpyright-langserver",
            "--stdio"
        ]))
    );
    assert!(servers.len() > 10, "the defaults follow: {servers:?}");
    let may_run = |program: &str| {
        s.editor
            .broker()
            .processes()
            .check(
                &edom_core::ProcessCommand::new(program),
                &edom_core::Principal::Core("edom-lsp"),
            )
            .is_ok()
    };
    assert!(may_run("basedpyright-langserver") && may_run("ccls") && may_run("gopls"));
    assert!(!may_run("--stdio"));

    // The autocmd's equivalent, on a write.
    let dir = TempDir::new("guide-nvim");
    let file = dir.path().join("a.txt");
    std::fs::write(&file, "a\n").unwrap();
    let id = s.editor.open_file(&file).unwrap();
    s.editor.switch_to_buffer(id).unwrap();
    insert_at(&mut s, 0, "b");
    s.run_command("save-buffer", None);
    settle(&mut s, "the hook", |s| messages(s).contains("wrote a.txt"));

    // FileType: the markdown buffer's own fill-column.
    let md = dir.path().join("notes.md");
    std::fs::write(&md, "# Notes\n").unwrap();
    let md = s.editor.open_file(&md).unwrap();
    assert_eq!(s.editor.major_mode(md), Some("markdown-mode"));
    settle(&mut s, "markdown-mode-hook", |s| {
        s.editor.setting_in("fill-column", md) == Some(Value::Int(72))
    });
}

// ----- 05: writing a package in Lisp -------------------------------------------------------

// ----- 03: LaTeX ------------------------------------------------------------------------------
//
// The guide's LaTeX lines declare edom-latex, a Lisp package of its own repository since
// edom decision 0191: its tests load them (`the_guide_s_latex_lines_configure_the_package_
// and_its_localleader` in edom-latex's tests/latex.rs).
