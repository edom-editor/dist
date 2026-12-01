//! Remote control (decision 0070, docs/reference/remote-control.md), end to end with the real Racket
//! runtime: a client on the socket, authenticated by the token, as the principal
//! `remote-control`. Off by default; queries and local commands work; external commands
//! wait for the owner; Lisp it sends runs under its own grants; everything is logged and
//! undone like any edit; the token is new at every start.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use edom_core::{remote_control_call, remote_json as json, RemoteJson as Json, Value};
use edom_integration::{lisp_session, press, TempDir};
use edom_lisp_host::Session;

const WAIT: Duration = Duration::from_secs(60);

/// A session with Lisp, listening in a private directory below `tmp`, as remote control is
/// by default: actions only (SEC-0104).
fn listening_actions_only(tmp: &TempDir) -> (Session, PathBuf) {
    let mut session = lisp_session();
    // Where remote control's programs with no directory run: trusted (broker D47).
    session
        .editor
        .trust_directory(&std::env::current_dir().unwrap(), false)
        .unwrap();
    let dir = tmp.path().join("c");
    session.editor.set_remote_control_dir(Some(dir.clone()));
    session
        .editor
        .set_setting("remote-control-mode", Value::Bool(true))
        .unwrap();
    assert!(session.editor.remote_control_socket().is_some());
    assert!(!session.editor.remote_control_reads(), "off by default");
    (session, dir)
}

/// Send a request on a thread and pump the session until it is answered.
fn call(session: &mut Session, dir: &Path, method: &str, params: Json) -> Json {
    let answer = start_request(dir, method, params);
    wait(session, &answer)
}

fn start_request(dir: &Path, method: &str, params: Json) -> Receiver<Result<Json, String>> {
    let (send, receive) = channel();
    let dir = dir.to_owned();
    let method = method.to_owned();
    std::thread::spawn(move || {
        let _ = send.send(remote_control_call(&dir, &method, params, WAIT));
    });
    receive
}

fn wait(session: &mut Session, answer: &Receiver<Result<Json, String>>) -> Json {
    let deadline = Instant::now() + WAIT;
    loop {
        session.pump();
        if let Ok(answer) = answer.try_recv() {
            return answer.expect("an answer");
        }
        assert!(Instant::now() < deadline, "no answer");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn ok(answer: &Json) -> &Json {
    assert_eq!(answer["ok"], json!(true), "{answer}");
    &answer["result"]
}

fn error_kind(answer: &Json) -> String {
    assert_eq!(answer["ok"], json!(false), "{answer}");
    answer["error"]["kind"].as_str().unwrap_or("").to_owned()
}

/// SEC-0104: `open` shows a file at its line and column without asking, as `find-file`
/// would visit it, and answers only whether it did.
// spec: platform/remote-control#R44, platform/remote-control#R45, platform/remote-control#R46
// spec: platform/remote-control#R63
#[test]
fn open_shows_a_file_at_its_line_without_asking() {
    crate::init();
    let tmp = TempDir::new("rc-open");
    let (mut session, dir) = listening_actions_only(&tmp);
    // A window is up: were the owner asked, a question would open.
    session.editor.set_remote_control_window(true);
    let work = tmp.path().join("work");
    std::fs::create_dir_all(work.join("src")).unwrap();
    let file = work.join("src/result.txt");
    std::fs::write(&file, "one\ntwo\nthree\nfour\n").unwrap();
    let _ = session.editor.take_raise_request();

    let answer = call(
        &mut session,
        &dir,
        "open",
        json!({"path": file.to_str().unwrap(), "line": 3, "column": 2}),
    );
    assert_eq!(ok(&answer), &json!({}), "{answer}");
    assert!(session.editor.minibuffer().is_none(), "nothing was asked");
    let current = session.editor.current_buffer();
    assert_eq!(session.editor.find_file_buffer(&file), Some(current));
    let buffer = session.editor.buffer(current).unwrap();
    assert_eq!(buffer.point(), buffer.line_start(2) + 1);
    assert!(session.editor.take_raise_request(), "edom comes forward");

    // Relative to the cwd the client sends; a column past the line's end stops at it.
    let id = session.editor.create_buffer("*elsewhere*");
    session.editor.switch_to_buffer(id).unwrap();
    let answer = call(
        &mut session,
        &dir,
        "open",
        json!({"path": "src/result.txt", "cwd": work.to_str().unwrap(),
               "line": 1, "column": 99}),
    );
    ok(&answer);
    let current = session.editor.current_buffer();
    assert_eq!(session.editor.find_file_buffer(&file), Some(current));
    assert_eq!(session.editor.buffer(current).unwrap().point(), 3);

    // Relative without a cwd: refused, as is a missing file, which makes no buffer.
    let answer = call(
        &mut session,
        &dir,
        "open",
        json!({"path": "src/result.txt"}),
    );
    assert_eq!(error_kind(&answer), "bad-request");
    let missing = work.join("missing.txt");
    let answer = call(
        &mut session,
        &dir,
        "open",
        json!({"path": missing.to_str().unwrap()}),
    );
    assert_eq!(error_kind(&answer), "file-error");
    assert!(session.editor.find_file_buffer(&missing).is_none());
    // Not a regular file: refused, not read.
    let fifo = work.join("pipe");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .is_ok_and(|s| s.success());
    if made {
        let answer = call(
            &mut session,
            &dir,
            "open",
            json!({"path": fifo.to_str().unwrap()}),
        );
        assert_eq!(error_kind(&answer), "file-error", "{answer}");
    }
    // A directory opens as find-file opens one.
    let before = session.editor.current_buffer();
    let answer = call(
        &mut session,
        &dir,
        "open",
        json!({"path": work.to_str().unwrap()}),
    );
    ok(&answer);
    assert_ne!(session.editor.current_buffer(), before);

    // Not while the owner has a prompt open: the buffer it came from stays.
    press(&mut session, "M-x");
    let answer = call(
        &mut session,
        &dir,
        "open",
        json!({"path": file.to_str().unwrap()}),
    );
    assert_eq!(error_kind(&answer), "busy");
    press(&mut session, "C-g");

    // Logged, with the file, for the owner.
    let log = session.editor.remote_control_log_text();
    assert!(
        log.contains(&format!("open    {}:3  => ok", file.display())),
        "{log}"
    );
    assert!(log.contains("missing.txt  => file-error"), "{log}");
}
