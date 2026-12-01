//! The security rules through the boundaries an attacker uses (spec/security/principals.md
//! D28, decision SEC-0166): a guarded package's code in the real owner's runtime, and
//! remote control's socket. Each test has the principal make its request as it would in
//! edom; none names a principal inside the core. The harness is `edom_integration::boundary`.

use std::time::Duration;

use edom_core::{remote_json as json, Value};
use edom_integration::boundary::{messages, prompt, pump_until, session_with, wait, Remote};
use edom_integration::{press, type_text, TempDir};

const BUDGET: Duration = Duration::from_secs(30);

/// A helia command another principal runs in an untrusted notes tree fails and is not
/// kept: trusting the tree later runs nothing it asked for as the owner's
/// (spec/packages/helia.md item 34). Remote control runs it through its socket, allowed
/// once by the owner (remote-control R28).
// spec: packages/helia#R100, security/principals#R49
#[test]
fn a_helia_command_remote_control_ran_does_not_wait_for_trust() {
    crate::init();
    let tmp = TempDir::new("boundary-helia");
    let notes = tmp.path().join("notes");
    std::fs::create_dir_all(notes.join("entries")).unwrap();
    std::fs::write(notes.join("helia.toml"), "[project]\nid-prefix = \"me\"\n").unwrap();
    std::fs::write(notes.join("entries/me-1.hel"), "one\n").unwrap();
    let notes = notes.canonicalize().unwrap();
    let mut s = session_with(&tmp, "", &[], BUDGET);
    // A program is there, so the owner would be asked to trust the tree.
    s.editor
        .package_set("edom-helia", "executable", Value::Str("/bin/echo".into()))
        .unwrap();
    s.editor.untrust_directory(&notes).unwrap();
    s.editor.open_file(notes.join("entries/me-1.hel")).unwrap();
    s.editor.set_remote_control_window(true);
    let rc = Remote::listen(&mut s, &tmp, false);
    let pending = rc.start("run", json!({"command": "helia-notes-sync"}));
    pump_until(&mut s, "the owner's question", |s| {
        s.editor.minibuffer().is_some()
    });
    assert!(prompt(&s).contains("helia-notes-sync"), "{}", prompt(&s));
    type_text(&mut s, "yes");
    press(&mut s, "RET");
    let answer = wait(&mut s, &pending);
    assert_eq!(answer["ok"], json!(false), "{answer}");
    assert_eq!(answer["error"]["kind"], json!("not-trusted"), "{answer}");
    // Not asked about the tree on remote control's behalf, and nothing kept to run.
    assert!(s.editor.minibuffer().is_none(), "{}", prompt(&s));
    assert!(!messages(&s).contains("goes on"), "{}", messages(&s));
}

// ----- step 1 of the permission model (SEC-0168): one principal per connection -----------
