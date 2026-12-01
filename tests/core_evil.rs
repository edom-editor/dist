//! Evil (vim-style modal editing) driven through `Editor::handle_key`.
//!
//! The tests of edom's `core/tests/evil.rs` that need this package's code, moved here when
//! the packages left the edom repository (decision 0182).

use edom_example_config as example_config;

use edom_core::evil::{
    EVIL_INSERT_LAYER, EVIL_LEADER_LAYER, EVIL_MOTION_LAYER, EVIL_NORMAL_LAYER,
    EVIL_OPERATOR_LAYER, EVIL_VISUAL_LAYER,
};
use edom_core::{Editor, KeyChord, KeyOutcome, KeySeq, Op, TxnSource};

const EVIL_LAYERS: [&str; 6] = [
    EVIL_MOTION_LAYER,
    EVIL_NORMAL_LAYER,
    EVIL_VISUAL_LAYER,
    EVIL_OPERATOR_LAYER,
    EVIL_INSERT_LAYER,
    EVIL_LEADER_LAYER,
];

/// An editor in evil normal state whose buffer holds `text`, with point at `point`.
fn evil(text: &str, point: usize) -> Editor {
    let mut ed = example_config::editor_with(crate::packages());
    if !text.is_empty() {
        let insert = Op::Insert {
            pos: 0,
            text: text.to_owned(),
        };
        ed.apply_ops(1, &[insert], TxnSource::Native, None).unwrap();
    }
    ed.set_point(1, point).unwrap();
    ed.set_evil(true);
    ed
}

/// Parse test key notation: each character is a key, a space is `SPC`, and `<...>` holds a
/// chord in protocol syntax (`<ESC>`, `<C-r>`, `<next>`). `<lt>` is the `<` key.
fn chords(keys: &str) -> Vec<KeyChord> {
    let mut out = Vec::new();
    let mut rest = keys;
    while let Some(c) = rest.chars().next() {
        if c == '<' {
            if let Some(close) = rest.find('>') {
                let inner = &rest[1..close];
                let chord = if inner == "lt" {
                    Some(KeyChord::char('<'))
                } else {
                    inner
                        .parse()
                        .ok()
                        .or_else(|| format!("<{inner}>").parse().ok())
                };
                if let Some(chord) = chord {
                    out.push(chord);
                    rest = &rest[close + 1..];
                    continue;
                }
            }
        }
        out.push(match c {
            '\n' => "RET".parse().unwrap(),
            c => KeyChord::char(c),
        });
        rest = &rest[c.len_utf8()..];
    }
    out
}

fn feed(ed: &mut Editor, keys: &str) -> KeyOutcome {
    let mut last = KeyOutcome::Pending;
    for chord in chords(keys) {
        last = ed.handle_key(chord);
    }
    last
}

fn seq(text: &str) -> KeySeq {
    text.parse().unwrap()
}

// ----- states and layers -------------------------------------------------------------------

// ----- entering insert state ---------------------------------------------------------------

// ----- leader ------------------------------------------------------------------------------

// spec: input/keymaps#R37, input/keymaps#R38
#[test]
fn the_leader_map_reaches_existing_commands() {
    crate::init();
    let mut ed = evil("abcdefgh", 0);
    for (key, command) in [
        ("SPC u", "universal-argument"),
        ("SPC c t v", "visual-line-mode"),
        ("SPC c t f", "auto-fill-mode"),
        ("SPC h k", "describe-key"),
        ("SPC x", "scratch-buffer"),
        ("SPC b ]", "next-buffer"),
        ("SPC b [", "previous-buffer"),
        ("SPC q q", "save-buffers-kill-terminal"),
        ("SPC d", "dired-jump"),
        ("SPC g g", "magit-status"),
        ("SPC g j", "majutsu-log"),
        ("SPC g J", "majutsu-dispatch-global"),
        ("SPC g b", "magit-blame-addition"),
        ("SPC g l", "magit-log-buffer-file"),
    ] {
        let description = ed
            .describe_key(&seq(key))
            .unwrap_or_else(|| panic!("{key}"));
        assert_eq!(description.command, command);
        assert_eq!(description.layer, EVIL_LEADER_LAYER);
        assert!(description.spec.is_some(), "{command} is defined");
    }
    let mut bound: Vec<String> = ed
        .layer_bindings(EVIL_LEADER_LAYER)
        .unwrap()
        .iter()
        .map(|(key, _)| key.to_string())
        // The window map under `SPC w` is checked in tests/windows.rs.
        .filter(|key| !key.starts_with("SPC w "))
        // The terminal keys under `SPC t` are checked in tests/terminal.rs.
        .filter(|key| !key.starts_with("SPC t "))
        // The notes keys under `SPC r` are checked in tests/helia.rs.
        .filter(|key| !key.starts_with("SPC r "))
        .collect();
    bound.sort();
    assert_eq!(
        bound,
        [
            "SPC ,",
            "SPC .",
            "SPC :",
            "SPC ;",
            "SPC >",
            "SPC ?",
            "SPC RET",
            "SPC S-SPC",
            "SPC SPC",
            "SPC TAB 1",
            "SPC TAB 2",
            "SPC TAB 3",
            "SPC TAB 4",
            "SPC TAB 5",
            "SPC TAB 6",
            "SPC TAB 7",
            "SPC TAB 8",
            "SPC TAB 9",
            "SPC TAB TAB",
            "SPC TAB [",
            "SPC TAB ]",
            "SPC TAB b",
            "SPC TAB d",
            "SPC TAB k",
            "SPC TAB m",
            "SPC TAB n",
            "SPC TAB p",
            "SPC TAB r",
            "SPC b B",
            "SPC b C-k",
            "SPC b K",
            "SPC b L",
            "SPC b M",
            "SPC b R",
            "SPC b [",
            "SPC b ]",
            "SPC b b",
            "SPC b d",
            "SPC b e",
            "SPC b k",
            "SPC b l",
            "SPC b m",
            "SPC b r",
            "SPC b y",
            "SPC c e p",
            "SPC c t B",
            "SPC c t b",
            "SPC c t f",
            "SPC c t n",
            "SPC c t p",
            "SPC c t s",
            "SPC c t v",
            "SPC d",
            "SPC e b",
            "SPC e r",
            "SPC f C",
            "SPC f D",
            "SPC f R",
            "SPC f S",
            "SPC f r",
            "SPC f s",
            "SPC f y",
            "SPC g J",
            "SPC g b",
            "SPC g g",
            "SPC g j",
            "SPC g l",
            "SPC h b",
            "SPC h c",
            "SPC h e",
            "SPC h f",
            "SPC h k",
            "SPC h m",
            "SPC h o",
            "SPC h t",
            "SPC h v",
            "SPC h w",
            "SPC o a",
            "SPC o s",
            "SPC o u",
            "SPC p e R",
            "SPC p e a",
            "SPC p e d",
            "SPC p e l",
            "SPC p e r",
            "SPC p f",
            "SPC p p",
            "SPC q R",
            "SPC q f",
            "SPC q q",
            "SPC q r",
            "SPC s d",
            "SPC s g",
            "SPC s i",
            "SPC s l",
            "SPC s o",
            "SPC s p",
            "SPC s s",
            "SPC u",
            "SPC x"
        ]
    );

    // SPC u is the universal argument: 4, then 16, or digits.
    feed(&mut ed, " ux");
    assert_eq!(ed.text(), "efgh");
    feed(&mut ed, " u u");
    assert_eq!(ed.prefix_arg(), Some(16));
    feed(&mut ed, "<ESC> u2x");
    assert_eq!(ed.text(), "gh");

    // The leader works in visual state and not in insert state.
    feed(&mut ed, "v u");
    assert_eq!(ed.prefix_arg(), Some(4));
    feed(&mut ed, "<ESC><ESC>i u<ESC>");
    assert_eq!(ed.text(), " ugh");
}

// ----- describe-key ------------------------------------------------------------------------

#[test]
fn every_evil_command_is_documented_and_bound() {
    crate::init();
    let ed = evil("", 0);
    let evil_commands: Vec<_> = ed
        .commands()
        .into_iter()
        .filter(|spec| spec.source.file.ends_with("evil/commands.rs"))
        .cloned()
        .collect();
    assert!(evil_commands.len() > 60, "{}", evil_commands.len());
    for spec in &evil_commands {
        assert!(!spec.doc.is_empty(), "{} has no docstring", spec.name);
        assert!(spec.source.line > 0);
        if spec.name != "evil-char-argument" {
            assert!(
                !ed.where_is(&spec.name).is_empty(),
                "{} is unbound",
                spec.name
            );
        }
    }
    // Every binding in an evil layer names a defined command.
    for layer in EVIL_LAYERS {
        for (key, command) in ed.layer_bindings(layer).unwrap() {
            assert!(
                ed.command(&command).is_some(),
                "{layer}: {key} -> {command}"
            );
        }
    }
}
