//! Hooks and minor modes as Emacs's (decisions 0121 to 0126), end to end with the real
//! Racket runtime and `fixtures/hooks-modes.rkt`, loaded as an init file: a hook's functions
//! run with its buffer current and may edit and run commands (a command named in a hook
//! runs as one), post-command-hook does not hear what they run, a minor mode's body runs in
//! the command that toggles it, its hooks and `:after-hook` follow, its keymap has a layer
//! for each evil state above evil's keys, Emacs's names of keymaps bind, and a refused
//! registration is said in *Messages* with its file and line.

use std::time::{Duration, Instant};

use edom_integration::repo_root;
use edom_lisp_host::{HostConfig, Session};

const FILE: &str = "tests/integration/fixtures/hooks-modes.rkt";

fn session() -> Session {
    let root = repo_root();
    let mut config = HostConfig::new(&root);
    config.invoke_budget = Duration::from_secs(30);
    config
        .init_files
        .push(root.join(edom_lisp_host::DEFAULT_INIT));
    config.init_files.push(root.join(FILE));
    let mut s = Session::with_lisp(&config, edom_dist::editor_with(crate::packages())).expect(
        "the Lisp runtime starts (run inside `nix develop`, after `just build-lisp` and \
         `just fetch-elisp`)",
    );
    s.pump();
    s
}

/// Send the events queued outside a command and serve what the runtime does with them,
/// until `done` holds; panic after 20 seconds.
fn settle(s: &mut Session, what: &str, done: impl Fn(&Session) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done(s) {
        assert!(
            Instant::now() < deadline,
            "never: {what}\n{}",
            s.editor.message_log()
        );
        s.send_events();
        s.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
}

// spec: input/keymaps#R15, input/keymaps#R16, input/settings-hooks-modes#R22, lisp/runtime#R19
#[test]
fn emacs_names_of_keymaps_bind_and_refused_registrations_are_said() {
    crate::init();
    let mut s = session();
    // dired-mode-map is the dired package's layer `dired`.
    assert_eq!(s.editor.resolve_layer("dired-mode-map"), "dired");
    assert_eq!(
        s.editor.resolve_layer("dired-mode-map/normal"),
        "dired/normal"
    );
    let keys: Vec<(String, String)> = s
        .editor
        .layer_bindings("dired")
        .unwrap()
        .into_iter()
        .map(|(k, c)| (k.to_string(), c))
        .collect();
    assert!(
        keys.contains(&("C-c e".to_owned(), "tidy-events".to_owned())),
        "{keys:?}"
    );
    // The refused binding, with its file and line.
    settle(&mut s, "the refusal said", |s| {
        s.editor.message_log().contains("rejected")
    });
    let log = s.editor.message_log();
    assert!(
        log.contains(&format!(
            "{FILE}:73: bind-key \"C-c x\" in layer \"no-such-layer-map\" rejected: unknown-layer"
        )),
        "{log}"
    );
}
