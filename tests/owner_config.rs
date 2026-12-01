//! The owner's configuration in `~/.edom` (decision 0035), with the real Lisp runtime:
//! the init file and the files it requires are loaded, an error there is said with its
//! file and line and leaves edom's own keys, `reload-init` leaves no stale keys, and files
//! that were not checked are not loaded. Each test makes its own home directory; the real
//! `~/.edom` is never read.
//!
//! With `EDOM_OWNER_CONFIG` naming a configuration directory (one with an `init.rkt`),
//! `a_real_configuration_keeps_every_key_of_keys_md` copies it to a temporary home and
//! checks that it binds every key `docs/notes/owner-keys.md` lists and the example keys
//! (`edom_example_config`, decision 0127); without it that test is skipped.

use crate::keys_md;
use edom_example_config as example_config;

use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use edom_core::evil::EVIL_LEADER_LAYER;
use edom_core::{current_uid, find_owner_init, KeySeq, MemFs};
use edom_integration::repo_root;
use edom_lisp_host::{HostConfig, Session};

/// A fresh directory standing for the home directory, removed when dropped.
struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        let dir = std::env::temp_dir().join(format!(
            "edom-owner-config-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        set_mode(&dir, 0o755);
        Home(dir)
    }

    /// Write `text` to `.edom/rel`, directories 0755, the file 0644.
    fn edom(&self, rel: &str, text: &str) {
        let path = self.0.join(".edom").join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        set_mode(path.parent().unwrap(), 0o755);
        set_mode(&self.0.join(".edom"), 0o755);
        std::fs::write(&path, text).unwrap();
        set_mode(&path, 0o644);
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// How the shell starts the runtime: edom's own Lisp, then the owner's init if found.
fn config(home: &Path) -> HostConfig {
    let mut config = HostConfig::new(repo_root());
    config.invoke_budget = Duration::from_secs(30);
    match find_owner_init(home, current_uid()).expect("the configuration passes its checks") {
        Some(owner) => config.with_owner_init(&owner),
        None => config,
    }
}

fn session(home: &Path) -> Session {
    let mut session = Session::with_lisp(&config(home), edom_dist::editor_with(crate::packages()))
        .expect(
            "the Lisp runtime starts (run inside `nix develop`, after `just build-lisp` and \
         `just fetch-elisp`)",
        );
    session.editor.set_evil(true);
    // reload-init finds the files again, as the shell's does.
    let home = home.to_owned();
    session.set_reconfigure(Box::new(move |_| Ok(config(&home))));
    session
}

/// Copy `from` to `to` with the modes the checks want: 0755 directories, 0644 files.
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    set_mode(to, 0o755);
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name.to_string_lossy().starts_with('.') || name == "compiled" {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            copy_tree(&path, &to.join(&name));
        } else {
            std::fs::copy(&path, to.join(&name)).unwrap();
            set_mode(&to.join(&name), 0o644);
        }
    }
}

/// Every key `docs/notes/owner-keys.md` says edom has, in its context, runs the same command with a
/// real configuration loaded by the Lisp runtime: nothing it had is lost. The directory
/// `EDOM_OWNER_CONFIG` names is copied into a temporary home, behind a link as
/// home-manager makes it; without the variable the test says so and passes.
#[test]
fn a_real_configuration_keeps_every_key_of_keys_md() {
    crate::init();
    let Some(source) = std::env::var_os("EDOM_OWNER_CONFIG").map(PathBuf::from) else {
        edom_test_support::skip("owner-config", "EDOM_OWNER_CONFIG is not set");
        return;
    };
    assert!(
        source.join("init.rkt").is_file(),
        "EDOM_OWNER_CONFIG={}: no init.rkt there",
        source.display()
    );
    let home = Home::new("owner");
    copy_tree(&source, &home.0.join("config/edom"));
    set_mode(&home.0.join("config"), 0o755);
    symlink(home.0.join("config/edom"), home.0.join(".edom")).unwrap();
    let s = session(&home.0);
    assert!(
        !s.editor.message_log().contains("init failed"),
        "{}",
        s.editor.message_log()
    );
    // Its settings are `setopt`s (decision 0054): each took, none was refused (a refusal
    // is said with its `init.rkt:LINE`), and the init file is where they came from.
    let log = s.editor.message_log();
    assert!(!log.contains("init.rkt:"), "{log}");
    let mut from_init = Vec::new();
    for info in s.editor.packages() {
        let package = if info.kind == edom_core::package::PackageKind::Native {
            info.name.clone()
        } else {
            continue;
        };
        for (name, _) in &info.settings {
            if s.editor
                .setting_origin(&package, name)
                .is_some_and(|o| o.is_init())
            {
                from_init.push(format!("{package}-{name}"));
            }
        }
    }
    for info in s.editor.settings() {
        if s.editor
            .setting_origin("", info.spec.name)
            .is_some_and(|o| o.is_init())
        {
            from_init.push(info.spec.name.to_owned());
        }
    }
    assert!(!from_init.is_empty(), "the init file set no setting");
    eprintln!("set by the init: {}", from_init.join(", "));

    // Every binding the Lisp-loaded editor has, to put into fresh editors per context.
    let bindings: Vec<(String, String, String)> = s
        .editor
        .layers()
        .into_iter()
        .flat_map(|layer| {
            let name = layer.name.clone();
            let keymap_name = name.clone();
            // Keys bound to keymaps by name (`C-c w` to `evil-window-map`, decision 0145).
            let keymaps = s
                .editor
                .layer_keymaps(&name)
                .unwrap()
                .into_iter()
                .filter(|(_, map)| map.ends_with("-map"))
                .map(move |(key, map)| (keymap_name.clone(), key.to_string(), map));
            s.editor
                .layer_bindings(&name)
                .unwrap()
                .into_iter()
                .map(move |(key, command)| (name.clone(), key.to_string(), command))
                .chain(keymaps)
        })
        .collect();

    // The packages the configuration enabled (some are off by default, decision 0128).
    let enabled: Vec<String> = s
        .editor
        .packages()
        .into_iter()
        .filter(|p| p.kind == edom_core::package::PackageKind::Native && p.enabled)
        .map(|p| p.name)
        .collect();

    // The table the core's tests bind is what the configuration binds.
    for (layer, key, command) in example_config::KEYS {
        assert!(
            bindings
                .iter()
                .any(|(l, k, c)| l == layer && k == key && c == command),
            "the configuration does not bind {key} in {layer} to {command}"
        );
    }
    for (key, label) in example_config::LABELS {
        assert_eq!(
            s.editor
                .prefix_label(EVIL_LEADER_LAYER, &key.parse().unwrap()),
            Some(*label),
            "{key}"
        );
    }

    let mut checked = 0;
    let mut wrong = Vec::new();
    for row in keys_md::rows() {
        let Some(command) = row.checked() else {
            continue;
        };
        let fs = Arc::new(MemFs::new());
        fs.set_home_dir("/home/me");
        fs.set_current_dir("/home/me/proj");
        let mut ed = edom_dist::editor_with(crate::packages());
        for name in &enabled {
            ed.package_enable(name).unwrap();
        }
        ed.set_file_system(fs);
        ed.set_evil(true);
        for (layer, key, command) in &bindings {
            // Layers of buffers the session has and this editor has not are left out.
            let _ = ed.bind_key_from_lisp(layer, key, command, None);
        }
        let ed = keys_md::context_in(ed, &row.place);
        let key: KeySeq = row.key.parse().unwrap();
        let got = ed.describe_key(&key).map(|d| d.command);
        let defined = ed.command(command).is_some() || s.editor.command(command).is_some();
        if got.as_deref() != Some(command) || !defined {
            wrong.push(format!(
                "keys.md:{}: {} in {}: want {command}, got {got:?} (defined: {defined})",
                row.line, row.key, row.place
            ));
        }
        checked += 1;
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(checked > 250, "{checked} keys checked");

    // The commands its files define are the init file's package's (what it requires runs
    // as the init file, SEC-0071).
    let dir = home.0.join("config/edom");
    let dir = dir.canonicalize().unwrap_or(dir);
    for spec in s.editor.commands() {
        if !Path::new(&spec.source.file).starts_with(&dir) {
            continue;
        }
        let package = s.editor.command_package(&spec.name);
        assert!(
            package.is_some_and(|p| p.ends_with("/init.rkt")),
            "{} from {}: package {package:?}",
            spec.name,
            spec.source.file
        );
    }
}

/// `setopt` in an init file (decision 0053): the core's settings and a package's, checked,
/// recorded with the file and line, a wrong value said with its line; `reload-init` puts
/// back what the init file no longer sets, and keeps what the owner set by command.
// spec: engine/faces-themes#R34, input/settings-hooks-modes#R10, lisp/runtime#R14
#[test]
fn setopt_in_the_init_file_sets_settings_that_reload_init_takes_back() {
    crate::init();
    use edom_core::{RowLimit, SettingOrigin, Value};
    let home = Home::new("setopt");
    home.edom(
        "init.rkt",
        "#lang control\n\
         (setopt font \"JuliaMono\")\n\
         (setopt fill-column 72)\n\
         (setopt candidate-rows \"30%\")\n\
         (setopt theme-cycle '(paper ember))\n\
         (setopt edom-helia-author \"me\")\n\
         (setopt font \"Menlo\")\n\
         (setopt font-size 13)\n",
    );
    let mut s = session(&home.0);
    // Where a setting was set: `.edom/init.rkt:LINE`, as the runtime names the file
    // (temporary directories may be named through a symbolic link).
    let at = |origin: Option<SettingOrigin>| match origin {
        Some(SettingOrigin::Init(Some(place))) if place.contains("/.edom/init.rkt:") => {
            Some(place.rsplit('/').next().unwrap().to_owned())
        }
        other => panic!("not set by the init file: {other:?}"),
    };
    assert_eq!(
        s.editor.setting_value("font"),
        Some(Value::Str("Menlo".into()))
    );
    assert_eq!(s.editor.font().points, 13.0);
    assert_eq!(
        at(s.editor.setting_origin("", "font")).as_deref(),
        Some("init.rkt:7")
    );
    assert_eq!(
        at(s.editor.setting_origin("", "fill-column")).as_deref(),
        Some("init.rkt:3")
    );
    assert_eq!(s.editor.fill_column(s.editor.current_buffer()), 72);
    assert_eq!(s.editor.candidate_rows(), RowLimit::Percent(30));
    assert_eq!(
        s.editor.setting_value("theme-cycle"),
        Some(Value::List(vec![
            Value::Str("paper".into()),
            Value::Str("ember".into())
        ]))
    );
    assert_eq!(
        s.editor.package_setting("edom-helia", "author"),
        Some(Value::Str("me".into()))
    );
    assert_eq!(
        at(s.editor.setting_origin("edom-helia", "author")).as_deref(),
        Some("init.rkt:6")
    );
    // describe-variable says it, with where it was set.
    s.editor.run_command_with_args(
        "describe-variable",
        None,
        vec![Value::Str("fill-column".into())],
    );
    let said = s.editor.help_text().unwrap_or_default();
    assert!(said.contains("Value: 72\nDefault: 70\n"), "{said}");
    assert!(said.contains("Set by: "), "{said}");
    assert!(said.contains("init.rkt:3"), "{said}");

    // The owner sets the candidate rows by command; the init file loses its fill column
    // and the package's setting, and gets a wrong value.
    s.editor
        .run_command_with_args("set-candidate-rows", None, vec![Value::Int(12)]);
    home.edom(
        "init.rkt",
        "#lang control\n\
         (setopt font \"JuliaMono\")\n\
         (setopt candidate-rows \"30%\")\n\
         (setopt font-size \"big\")\n",
    );
    s.run_command("reload-init", None);
    assert!(s.lisp_alive(), "{:?}", s.editor.message());
    assert_eq!(
        s.editor.setting_value("font"),
        Some(Value::Str("JuliaMono".into()))
    );
    assert_eq!(
        at(s.editor.setting_origin("", "font")).as_deref(),
        Some("init.rkt:2")
    );
    assert_eq!(s.editor.fill_column(s.editor.current_buffer()), 70, "reset");
    assert_eq!(s.editor.setting_origin("", "fill-column"), None);
    assert_eq!(
        s.editor.setting_value("theme-cycle"),
        s.editor.setting_spec("theme-cycle").map(|s| s.default)
    );
    assert_eq!(
        s.editor.package_setting("edom-helia", "author"),
        s.editor
            .package_setting_spec("edom-helia", "author")
            .map(|s| s.default),
        "reset"
    );
    assert_eq!(s.editor.setting_origin("edom-helia", "author"), None);
    // The init file set the rows again, after the owner's command: the init file's.
    assert_eq!(s.editor.candidate_rows(), RowLimit::Percent(30));
    // The font size was not set: the old one is reset, and the error says the line.
    assert_eq!(s.editor.font().points, edom_core::DEFAULT_FONT_POINTS);
    let log = s.editor.message_log();
    assert!(log.contains("init.rkt:4"), "{log}");
    assert!(
        log.contains("font-size takes a number, not \"big\""),
        "{log}"
    );
}

/// Block and linewise inserts with the Lisp runtime in the loop, as the app runs them: the
/// owner's configuration when `EDOM_OWNER_CONFIG` names one, else edom's own Lisp, a file
/// of each kind he edits, keys one at a time with the runtime pumped between them.
/// What is typed reaches every line, deletions before the column included (EV-0039).
// spec: input/evil#R157
#[test]
fn block_and_linewise_inserts_reach_every_line_with_the_runtime() {
    crate::init();
    let home = Home::new("block-insert");
    if let Some(source) = std::env::var_os("EDOM_OWNER_CONFIG").map(PathBuf::from) {
        copy_tree(&source, &home.0.join("config/edom"));
        set_mode(&home.0.join("config"), 0o755);
        symlink(home.0.join("config/edom"), home.0.join(".edom")).unwrap();
    }
    let mut s = session(&home.0);
    let dir = home.0.join("files");
    std::fs::create_dir_all(&dir).unwrap();
    let cases: &[(&str, &str, &str)] = &[
        (
            "C-v j j I x y ESC",
            "abcd\nabcd\nabcd\n",
            "xyabcd\nxyabcd\nxyabcd\n",
        ),
        (
            "l C-v j j A x ESC",
            "abcd\nabcd\nabcd\n",
            "abxcd\nabxcd\nabxcd\n",
        ),
        ("C-v j j $ A ; ESC", "a\nbc\nd\n", "a;\nbc;\nd;\n"),
        ("V j j I - ESC", "  a\n  b\n  c\n", "  -a\n  -b\n  -c\n"),
        ("V j j A . ESC", "a\nb\nc\n", "a.\nb.\nc.\n"),
        (
            "4 l C-v j j I DEL DEL ESC",
            "    a\n    b\n    c\n",
            "  a\n  b\n  c\n",
        ),
        (
            "V j j I DEL DEL ESC",
            "    a\n    b\n    c\n",
            "  a\n  b\n  c\n",
        ),
    ];
    let mut failed = Vec::new();
    for ext in ["txt", "md", "rs", "typ", "el", "rkt"] {
        for (n, (keys, before, after)) in cases.iter().enumerate() {
            let path = dir.join(format!("case{n}.{ext}"));
            std::fs::write(&path, before).unwrap();
            // A question the configuration asked at start (or a file's mode asked).
            if let Some(m) = s.editor.minibuffer() {
                eprintln!("a prompt was open: {}", m.prompt());
                s.editor.abort_prompt();
            }
            let buffer = s.editor.open_file(&path).unwrap();
            for _ in 0..3 {
                s.pump();
            }
            s.editor.set_point(buffer, 0).unwrap();
            let seq: KeySeq = keys.parse().unwrap();
            for chord in seq.chords() {
                s.key(*chord);
                for _ in 0..3 {
                    s.pump();
                }
            }
            let text = s.editor.buffer(buffer).unwrap().text();
            if text != *after {
                failed.push(format!("{keys} in a .{ext} file: {text:?}, not {after:?}"));
            }
        }
    }
    assert!(
        failed.is_empty(),
        "{}\nmessages:\n{}",
        failed.join("\n"),
        s.editor.message_log()
    );
}
