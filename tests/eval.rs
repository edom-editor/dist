//! Evaluating control Lisp from a buffer and describe-variable (decision 0040), end to end
//! with the real Racket runtime: what is evaluated takes effect at once, the result or the
//! error with its line is said, its edits are one undo step, and only the owner's keys can
//! ask for it.

use std::time::{Duration, Instant};

use edom_core::{KeyOutcome, Value};
use edom_integration::{lisp_session, press, type_text};
use edom_lisp_host::{InvokeOutcome, Session, SessionOutcome};

/// Wait for a Lisp command an outcome started; its error, if it failed.
fn finish(session: &mut Session, outcome: SessionOutcome) -> Result<(), String> {
    match outcome {
        SessionOutcome::Lisp {
            outcome: InvokeOutcome::Done,
            ..
        } => Ok(()),
        SessionOutcome::Lisp {
            outcome: InvokeOutcome::Failed(error),
            ..
        } => Err(error.to_string()),
        // It waits for the owner's answer at the prompt it opened (decision 0075).
        SessionOutcome::Lisp {
            outcome: InvokeOutcome::Prompting(_),
            ..
        } => Ok(()),
        SessionOutcome::Lisp {
            outcome: InvokeOutcome::Background(id),
            command,
        } => {
            let deadline = Instant::now() + Duration::from_secs(30);
            loop {
                if let Some((_, result)) = session.pump().into_iter().find(|(done, _)| *done == id)
                {
                    return result.map_err(|e| e.to_string());
                }
                assert!(Instant::now() < deadline, "{command} never finished");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        SessionOutcome::Core(KeyOutcome::Failed { error, .. }) => Err(error.to_string()),
        // A key that answered a Lisp prompt: the command that asked went on (decision 0075).
        SessionOutcome::Core(KeyOutcome::Ran { .. }) => Ok(()),
        other => panic!("not a Lisp command: {other:?}"),
    }
}

/// Run a command by name as `M-x` does, and wait for the Lisp it hands on.
fn run(session: &mut Session, name: &str) -> Result<(), String> {
    let outcome = session.run_command(name, None);
    finish(session, outcome)
}

fn message(session: &Session) -> String {
    session.editor.message().unwrap_or_default().to_owned()
}

/// What `*Help*` shows (decision 0055).
fn help(session: &Session) -> String {
    session.editor.help_text().unwrap_or_default()
}

fn scratch(session: &mut Session, text: &str) {
    let id = session.editor.create_buffer("*eval*");
    session.editor.switch_to_buffer(id).unwrap();
    type_text(session, text);
}

#[test]
fn describe_variable_reads_a_name_and_says_its_value_and_place() {
    crate::init();
    let mut s = lisp_session();
    scratch(
        &mut s,
        "(define my-width 80)\n(define (not-a-variable) 1)\n(define my-doc 3 \"Three.\")\n",
    );
    run(&mut s, "eval-buffer").unwrap();

    let outcome = press(&mut s, "C-h v");
    finish(&mut s, outcome).unwrap();
    let candidates: Vec<String> = s
        .editor
        .minibuffer()
        .expect("a prompt is open")
        .candidates()
        .iter()
        .map(|c| c.text.clone())
        .collect();
    assert!(
        candidates.contains(&"my-width".to_owned()),
        "{candidates:?}"
    );
    assert!(!candidates.contains(&"not-a-variable".to_owned()));
    assert!(
        candidates.contains(&"envrc-global-mode".to_owned()),
        "{candidates:?}"
    );
    // The core's settings too (decision 0053).
    for setting in ["font", "fill-column", "candidate-rows", "theme"] {
        assert!(
            candidates.contains(&setting.to_owned()),
            "{setting}: {candidates:?}"
        );
    }
    type_text(&mut s, "my-width");
    let outcome = press(&mut s, "RET");
    finish(&mut s, outcome).unwrap();
    // In *Help* (decision 0055).
    assert_eq!(
        help(&s),
        "my-width is a variable of the control Lisp.\n\nValue: 80\nDefined at *eval*:1\n\
         Package: lisp/init/main.rkt\n\nNot documented.\n"
    );
    // With a docstring.
    let outcome = press(&mut s, "C-h v");
    finish(&mut s, outcome).unwrap();
    type_text(&mut s, "my-doc");
    let outcome = press(&mut s, "RET");
    finish(&mut s, outcome).unwrap();
    assert!(help(&s).contains("Value: 3\n"), "{}", help(&s));
    assert!(help(&s).ends_with("\nThree.\n"), "{}", help(&s));

    // A package's setting.
    let outcome = s.editor.run_command_with_args(
        "describe-package-setting",
        None,
        vec![
            Value::Str("edom-jinx".into()),
            Value::Str("languages".into()),
        ],
    );
    assert!(matches!(outcome, KeyOutcome::Ran { .. }), "{outcome:?}");
    assert!(
        help(&s).starts_with(
            "edom-jinx-languages is a setting of the package edom-jinx.\n\nType: string (a string)"
        ),
        "{}",
        help(&s)
    );

    // A core setting, picked from the prompt: described by the core, with its type, value,
    // default and docstring.
    let outcome = press(&mut s, "C-h v");
    finish(&mut s, outcome).unwrap();
    type_text(&mut s, "candidate-rows");
    press(&mut s, "RET");
    assert!(
        help(&s).starts_with(
            "candidate-rows is a setting of edom.\n\nType: size (a number of rows or a \
             percentage (\"40%\"))\nValue: \"40%\"\nDefault: \"40%\"\n"
        ),
        "{}",
        help(&s)
    );
    assert!(
        help(&s).contains("\nHow many candidate rows"),
        "{}",
        help(&s)
    );
}

/// `(packages)` asks the core (protocol 7); the runtime's encoder had refused the query.
#[test]
fn the_packages_query_answers() {
    crate::init();
    let mut s = lisp_session();
    press(&mut s, "M-:");
    type_text(&mut s, "(map car (packages))");
    let outcome = press(&mut s, "RET");
    finish(&mut s, outcome).unwrap();
    assert_eq!(
        message(&s),
        "=> '(\"edom-agda\" \"edom-bookmark\" \"edom-dired\" \"edom-envrc\" \"edom-helia\" \"edom-jinx\" \"edom-lsp\" \"edom-magit\" \"edom-majutsu\" \"edom-marginalia\" \"edom-vc\" \"edom-wgrep\" \"remote-control\")"
    );
}

/// A package's function of the registry, called by its upstream name from the owner's control
/// Lisp (edom decision 0184; edom-dired's R47): `M-:` in a dired buffer reaches edom-dired's
/// `dired-current-directory` through the core.
#[test]
fn the_control_lisp_calls_a_packages_function_by_its_upstream_name() {
    use edom_api::host::Host as _;
    use edom_dired::Dired;
    crate::init();
    let mut s = lisp_session();
    let tmp = edom_integration::TempDir::new("eval-dired-function");
    let dir = std::fs::canonicalize(tmp.path()).unwrap();
    std::fs::write(dir.join("only.txt"), "x").unwrap();
    s.editor.api().dired(&dir).unwrap();
    press(&mut s, "M-:");
    type_text(&mut s, "(dired-current-directory)");
    let outcome = press(&mut s, "RET");
    finish(&mut s, outcome).unwrap();
    assert_eq!(message(&s), format!("=> \"{}/\"", dir.display()));
}
