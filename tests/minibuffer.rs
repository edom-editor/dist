//! The minibuffer end to end: a Lisp command chosen with `M-x` is dispatched to the real
//! Racket runtime exactly like a key-bound one. No window.

use edom_core::{HandlerKind, KeyOutcome, TxnSource};
use edom_integration::{lisp_session, press, press_lisp, type_text, undo};
use edom_lisp_host::SessionOutcome;

/// `M-x upcase-word-a RET`: typing a few letters and accepting the completion upcases the word, and
/// that is one undo step. The typing in the minibuffer is none.
// spec: input/minibuffer#R70
#[test]
fn m_x_runs_a_lisp_command_as_one_undo_step() {
    crate::init();
    let mut session = lisp_session();
    type_text(&mut session, "hello world");
    let steps = session.editor.undo_tree().len();

    assert_eq!(
        press(&mut session, "M-x"),
        SessionOutcome::Core(KeyOutcome::Ran {
            command: "execute-extended-command".to_owned()
        })
    );
    type_text(&mut session, "upcase-word-a");
    let prompt = session.editor.minibuffer().expect("the prompt is open");
    let chosen = prompt.selected_candidate().expect("a match is selected");
    assert_eq!(chosen.text, "upcase-word-at-point");
    // The candidate shows the key the Lisp side bound and the effect it declared.
    // (the marginalia package's annotation, decision 0058).
    let i = prompt.selected().expect("a match is selected");
    let shown = session.editor.candidate_annotation(i).expect("annotated");
    assert!(shown.starts_with("C-c u"), "{shown}");
    assert!(shown.contains("reversible"), "{shown}");
    assert_eq!(
        session.editor.command_kind("upcase-word-at-point"),
        Some(HandlerKind::Remote)
    );
    assert_eq!(session.editor.buffer(1).unwrap().text(), "hello world");
    let logged = session.editor.log().len();

    // RET is forwarded to the runtime as the invocation of upcase-word-at-point.
    press_lisp(&mut session, "RET");
    assert!(session.editor.minibuffer().is_none());
    assert_eq!(session.editor.current_buffer(), 1);
    assert_eq!(session.editor.text(), "hello WORLD");
    assert!(session.editor.log()[logged..]
        .iter()
        .all(|txn| txn.buffer == 1 && txn.source == TxnSource::Lisp));
    assert_eq!(session.editor.undo_tree().len(), steps + 1);

    undo(&mut session, 1);
    assert_eq!(session.editor.text(), "hello world", "the Lisp command");
    undo(&mut session, 1);
    assert_eq!(
        session.editor.text(),
        "hello worl",
        "the last typed character"
    );
    press(&mut session, "C-? C-?");
    assert_eq!(session.editor.text(), "hello WORLD");
}
