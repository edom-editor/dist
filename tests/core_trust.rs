//! Workspace trust (docs/design/decisions/security.md, SEC-0001 to SEC-0005): nothing that runs
//! code from a directory starts there until the owner has trusted it. A repository with a
//! `.git/config` whose `core.fsmonitor` writes a marker, an `.envrc` that writes one and a
//! "language server" that writes one is opened untrusted, and no marker appears; trusted,
//! all three do. Scripted programs (MemProcesses) check the questions, the answers and the
//! other features. Temporary directories only: the owner's trust file is never touched.
//!
//! The tests of edom's `core/tests/trust.rs` that need this package's code, moved here when
//! the packages left the edom repository (decision 0182).

use edom_example_config as example_config;

use std::path::{Path, PathBuf};

use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_core::{Editor, FakePiped, FakeRun, KeyOutcome, KeySeq, MemFs, MemProcesses};

fn keys(ed: &mut Editor, seq: &str) -> KeyOutcome {
    let seq: KeySeq = seq.parse().unwrap();
    let mut last = KeyOutcome::Pending;
    for chord in seq.chords() {
        last = ed.handle_key(*chord);
    }
    last
}

fn type_str(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(edom_core::KeyChord::char(c));
    }
}

fn answer(ed: &mut Editor, answer: &str) {
    assert!(ed.minibuffer().is_some(), "a prompt is open");
    type_str(ed, answer);
    keys(ed, "RET");
}

fn prompt(ed: &Editor) -> Option<String> {
    ed.minibuffer().map(|m| m.prompt().to_owned())
}

/// Poll for `time`, then say whether `done` held at some point.
fn wait_for(ed: &mut Editor, time: Duration, done: impl Fn(&Editor) -> bool) -> bool {
    let start = Instant::now();
    loop {
        ed.poll_background();
        if done(ed) {
            return true;
        }
        if start.elapsed() > time {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn scripted() -> (Editor, Arc<MemFs>, Arc<MemProcesses>) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/home/me");
    fs.set_current_dir("/home/me");
    fs.add_dir("/home/me/src/foo/.git");
    fs.add_file("/home/me/src/foo/Cargo.toml", "[package]\n");
    fs.add_file("/home/me/src/foo/src/main.rs", "fn main() {}\n");
    fs.add_file("/home/me/src/foo/src/lib.rs", "\n");
    fs.add_file("/home/me/src/foo/A.agda", "module A where\n");
    let processes = Arc::new(MemProcesses::new());
    processes.piped_program("rust-analyzer", |_| FakePiped::new(|_| Default::default()));
    processes.piped_program("agda", |_| FakePiped::new(|_| Default::default()));
    processes.program("git", |_| FakeRun::prints(""));
    let mut ed = example_config::editor_with(crate::packages());
    ed.set_file_system(fs.clone());
    ed.set_process_runner(processes.clone());
    {
        use edom_api::host::Host;
        use edom_lsp::Lsp;
        ed.api().set_lsp(true);
    }
    ed.set_evil(true);
    (ed, fs, processes)
}

/// Whether the trust file's text keeps `dir`: a line of it, its time after a tab
/// (spec/security/grants-trust.md#R64).
fn kept(text: &str, dir: &str) -> bool {
    text.lines().any(|line| {
        line.rsplit_once('\t')
            .is_some_and(|(name, time)| name == dir && time.parse::<i64>().is_ok())
    })
}

fn started(processes: &MemProcesses, program: &str) -> usize {
    processes
        .spawned()
        .iter()
        .filter(|c| c.program == program)
        .count()
}

#[test]
// spec: security/grants-trust#R24, security/grants-trust#R25
fn yes_is_kept_in_the_trust_file_and_session_only_until_quit() {
    let (mut ed, fs, processes) = scripted();
    fs.add_dir("/home/me/src/bar/.git");
    fs.add_file("/home/me/src/bar/Cargo.toml", "[package]\n");
    fs.add_file("/home/me/src/bar/main.rs", "fn main() {}\n");
    let file = PathBuf::from("/home/me/Library/Application Support/edom/trust");
    // A run with a key: one without reads and writes no trust file (R43).
    let seal = Arc::new(KeptSeal::default());
    ed.web_files_wait_for_seal();
    ed.set_trust_file(Some(file.clone())).unwrap();
    ed.set_web_file_seal(Ok(seal.clone() as Arc<dyn edom_core::FileSeal>));
    assert!(ed.trust().roots().is_empty(), "nothing is trusted at first");

    ed.open_file("/home/me/src/foo/src/main.rs").unwrap();
    ed.poll_background();
    answer(&mut ed, "yes");
    assert_eq!(ed.message(), Some("Trusted ~/src/foo"));
    assert_eq!(started(&processes, "rust-analyzer"), 1);
    let saved = String::from_utf8(fs.file(&file).unwrap()).unwrap();
    assert!(kept(&saved, "/home/me/src/foo"), "{saved}");
    assert_eq!(fs.mode(&file), Some(0o600));

    ed.open_file("/home/me/src/bar/main.rs").unwrap();
    ed.poll_background();
    answer(&mut ed, "session");
    assert!(ed.is_trusted(Path::new("/home/me/src/bar")));
    let saved = String::from_utf8(fs.file(&file).unwrap()).unwrap();
    assert!(!saved.contains("bar"), "{saved}");

    // A new run reads the file: foo is trusted, bar is not.
    let mut again = example_config::editor_with(crate::packages());
    again.set_file_system(fs.clone());
    again.web_files_wait_for_seal();
    again.set_trust_file(Some(file.clone())).unwrap();
    again.set_web_file_seal(Ok(seal.clone() as Arc<dyn edom_core::FileSeal>));
    assert!(again.is_trusted(Path::new("/home/me/src/foo/src")));
    assert!(!again.is_trusted(Path::new("/home/me/src/bar")));
    assert!(!again.is_trusted(Path::new("/home/me/src")));

    // untrust-directory chooses from the trusted ones and saves.
    again.run_command("untrust-directory", None);
    answer(&mut again, "/home/me/src/foo");
    assert!(!again.is_trusted(Path::new("/home/me/src/foo")));
    let saved = String::from_utf8(fs.file(&file).unwrap()).unwrap();
    assert!(!saved.contains("/home/me/src/foo"), "{saved}");

    // The list of trusted directories.
    ed.run_command("list-trusted-directories", None);
    assert_eq!(
        ed.buffer_name(ed.current_buffer()),
        Some("*trusted directories*")
    );
    let listed = ed.text();
    assert!(listed.contains("~/src/foo\n"), "{listed}");
    assert!(listed.contains("~/src/bar  (until edom quits)"), "{listed}");
}

/// A seal with generations kept across runs, as the app's (`Vault`) keeps them in the
/// Keychain: a file with no tag opens with `open` only while none of its purpose was ever
/// written (a file of an older build), never with `open_new`.
#[derive(Default)]
struct KeptSeal {
    newest: std::sync::Mutex<std::collections::HashMap<String, u64>>,
}

impl KeptSeal {
    fn newest(&self, purpose: &str) -> u64 {
        *self.newest.lock().unwrap().get(purpose).unwrap_or(&0)
    }

    fn open_tagged(&self, purpose: &str, bytes: &[u8], untagged: bool) -> Result<Vec<u8>, String> {
        let text = std::str::from_utf8(bytes).map_err(|_| "not text".to_owned())?;
        let body_end = text
            .trim_end_matches('\n')
            .rfind('\n')
            .map_or(0, |at| at + 1);
        let fields: Vec<&str> = text[body_end..].trim_end().split('\t').collect();
        let ["tag", tagged, generation, len] = fields[..] else {
            return if untagged && self.newest(purpose) == 0 {
                Ok(bytes.to_vec())
            } else {
                Err("it has no tag, and edom wrote it with one".to_owned())
            };
        };
        if tagged != purpose || len != body_end.to_string() {
            return Err("its tag does not match".to_owned());
        }
        let generation: u64 = generation.parse().map_err(|_| "bad tag".to_owned())?;
        if generation < self.newest(purpose) {
            return Err("it is an older copy".to_owned());
        }
        Ok(bytes[..body_end].to_vec())
    }
}

impl edom_core::FileSeal for KeptSeal {
    fn seal(&self, purpose: &str, body: &[u8]) -> (Vec<u8>, u64) {
        let generation = self.newest(purpose) + 1;
        let mut out = body.to_vec();
        out.extend_from_slice(format!("tag\t{purpose}\t{generation}\t{}\n", body.len()).as_bytes());
        (out, generation)
    }

    fn written(&self, purpose: &str, generation: u64) {
        let mut newest = self.newest.lock().unwrap();
        let have = newest.entry(purpose.to_owned()).or_insert(0);
        *have = (*have).max(generation);
    }

    fn open(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.open_tagged(purpose, bytes, true)
    }

    fn open_new(&self, purpose: &str, bytes: &[u8]) -> Result<Vec<u8>, String> {
        self.open_tagged(purpose, bytes, false)
    }
}

/// One start of the app's: the trust file named once the seal is known to be coming, read
/// once it is in.
fn sealed_start(fs: &Arc<MemFs>, seal: &Arc<KeptSeal>, file: &Path) -> Editor {
    let (mut ed, _, _) = scripted();
    ed.set_file_system(fs.clone());
    ed.wait_for_trust_file();
    ed.web_files_wait_for_seal();
    ed.set_trust_file(Some(file.to_owned())).unwrap();
    assert!(ed.trust_file_unread());
    ed.set_web_file_seal(Ok(seal.clone() as Arc<dyn edom_core::FileSeal>));
    assert!(!ed.trust_file_unread());
    ed
}

/// The trust file is sealed like the grants (SEC-0109): one an older edom wrote plain is
/// taken once, sealed at once and shown to the owner; from then on, and from the first
/// start when there was none, a plain or changed one is not taken, is moved aside rather
/// than written over, and trusts nothing (spec/security/grants-trust.md#R25).
#[test]
// spec: security/grants-trust#R25, security/grants-trust#R31, core/session#R27
fn the_trust_file_is_sealed_and_a_plain_one_is_taken_only_once() {
    let file = PathBuf::from("/home/me/Library/Application Support/edom/trust");
    let (mut ed, fs, processes) = scripted();
    fs.add_file(
        &file,
        "# edom: directories whose code may run (trust-directory). One absolute path per \
         line.\n/home/me/src/foo\n",
    );
    let seal = Arc::new(KeptSeal::default());

    // Before the file is read, nothing saved is trusted and nothing is asked: the language
    // server waits, and starts once the file is read.
    ed.wait_for_trust_file();
    ed.open_file("/home/me/src/foo/src/main.rs").unwrap();
    ed.poll_background();
    assert_eq!(prompt(&ed), None, "nothing asked before the file is read");
    assert_eq!(started(&processes, "rust-analyzer"), 0);
    assert!(ed.untrust_directory(Path::new("/home/me/src/foo")).is_err());
    ed.web_files_wait_for_seal();
    ed.set_trust_file(Some(file.clone())).unwrap();
    assert!(
        !ed.is_trusted(Path::new("/home/me/src/foo")),
        "not before the seal"
    );
    ed.set_web_file_seal(Ok(seal.clone() as Arc<dyn edom_core::FileSeal>));
    assert!(ed.is_trusted(Path::new("/home/me/src/foo/src")));
    let log = ed.message_log();
    assert!(log.contains("are sealed now"), "{log}");
    assert!(log.contains("~/src/foo"), "{log}");
    ed.poll_background();
    assert_eq!(
        prompt(&ed),
        None,
        "a question for a trusted root is dropped"
    );
    assert_eq!(started(&processes, "rust-analyzer"), 1, "the server starts");
    let saved = String::from_utf8(fs.file(&file).unwrap()).unwrap();
    assert!(saved.contains("tag\ttrusted-directories\t"), "{saved}");
    assert_eq!(fs.mode(&file), Some(0o600));

    // The next start takes the sealed file and says nothing about it.
    let next = sealed_start(&fs, &seal, &file);
    assert!(next.is_trusted(Path::new("/home/me/src/foo")));
    assert!(!next.message_log().contains("sealed now"));

    // A plain file put there by another process is not taken now, and not written over.
    fs.add_file(&file, "/home/me/src/foo\n/home/me\n");
    let mut tampered = sealed_start(&fs, &seal, &file);
    assert!(!tampered.is_trusted(Path::new("/home/me")));
    assert!(!tampered.is_trusted(Path::new("/home/me/src/foo")));
    let log = tampered.message_log();
    assert!(log.contains("Cannot read the trusted directories"), "{log}");
    assert!(log.contains("moved to"), "{log}");
    assert!(fs.file(&file).is_none(), "moved aside");
    assert!(
        fs.files()
            .iter()
            .any(|path| path.to_string_lossy().contains("edom/trust.broken-")),
        "kept aside"
    );
    // What is trusted next is sealed again, with a backup of nothing lost.
    tampered
        .trust_directory(Path::new("/home/me/src/foo"), true)
        .unwrap();
    let again = sealed_start(&fs, &seal, &file);
    assert!(again.is_trusted(Path::new("/home/me/src/foo")));

    // A first start with no file writes a sealed empty one, so that a plain one put there
    // before edom ever trusted anything is not taken either.
    let fresh_fs = scripted().1;
    let fresh = Arc::new(KeptSeal::default());
    let _first = sealed_start(&fresh_fs, &fresh, &file);
    let written = String::from_utf8(fresh_fs.file(&file).unwrap()).unwrap();
    assert!(
        written.contains("tag\ttrusted-directories\t1\t"),
        "{written}"
    );
    fresh_fs.add_file(&file, "/home/me\n");
    let later = sealed_start(&fresh_fs, &fresh, &file);
    assert!(!later.is_trusted(Path::new("/home/me")));
}

/// One yes is every feature: the question says so whatever reason asked, and a feature the
/// owner was not asked about says once, the first time it runs there in the session, that
/// it runs under that trust (spec/security/grants-trust.md#R62, D28). Seen failing first:
/// the question named only "jj and git would run what its configuration names", and
/// rust-analyzer then started with nothing said.
// spec: security/grants-trust#R62
#[test]
fn a_yes_given_for_one_feature_says_it_is_every_feature() {
    crate::init();
    let (mut ed, fs, processes) = scripted();
    fs.add_dir("/home/me/src/clone/.git");
    fs.add_file("/home/me/src/clone/README", "read me\n");
    ed.open_file("/home/me/src/clone/README").unwrap();
    keys(&mut ed, "SPC g g");
    assert!(wait_for(&mut ed, Duration::from_secs(5), |ed| ed
        .minibuffer()
        .is_some()));
    let question = prompt(&ed).unwrap();
    assert!(
        question.starts_with(
            "~/src/clone is not trusted: jj and git would run what its configuration names."
        ),
        "{question}"
    );
    for feature in [
        "language servers",
        "LaTeX builds",
        "Agda",
        "helia",
        "direnv",
        ":!",
    ] {
        assert!(question.contains(feature), "{feature}: {question}");
    }
    answer(&mut ed, "yes");
    assert_eq!(ed.message(), Some("Trusted ~/src/clone"));

    // A Rust project arrives in it: the server starts, and says so once.
    fs.add_file("/home/me/src/clone/Cargo.toml", "[package]\n");
    fs.add_file("/home/me/src/clone/src/main.rs", "fn main() {}\n");
    fs.add_file("/home/me/src/clone/src/lib.rs", "\n");
    ed.open_file("/home/me/src/clone/src/main.rs").unwrap();
    assert!(wait_for(&mut ed, Duration::from_secs(5), |_| started(
        &processes,
        "rust-analyzer"
    ) == 1));
    let told = "~/src/clone is trusted, so rust-analyzer can run its build scripts and proc macros";
    assert!(ed.message_log().contains(told), "{}", ed.message_log());
    ed.open_file("/home/me/src/clone/src/lib.rs").unwrap();
    wait_for(&mut ed, Duration::from_millis(100), |_| false);
    assert_eq!(ed.message_log().matches(told).count(), 1, "said once");
    // What the owner was asked about is not said again: git runs with nothing more.
    assert!(!ed.message_log().contains("so jj and git can run"));
}

/// A root wider than the file's project (the home folder, a dotfiles repository) is said to
/// be so, and `project` (only the project) is the first answer; the old answers still work
/// (spec/security/grants-trust.md#R63, D29). Seen failing first: the question was "~ is not
/// trusted: ... Trust it?" with `no`, `yes` and `session` only.
// spec: security/grants-trust#R63
#[test]
fn a_wide_root_is_said_and_the_project_alone_is_offered_first() {
    crate::init();
    let (mut ed, fs, processes) = scripted();
    // The home folder is a repository (dotfiles); a project is unpacked in Downloads.
    fs.add_dir("/home/me/.git");
    fs.add_file("/home/me/Downloads/x/Cargo.toml", "[package]\n");
    fs.add_file("/home/me/Downloads/x/src/main.rs", "fn main() {}\n");
    fs.add_file("/home/me/Downloads/y/Cargo.toml", "[package]\n");
    fs.add_file("/home/me/Downloads/y/src/main.rs", "fn main() {}\n");
    ed.open_file("/home/me/Downloads/x/src/main.rs").unwrap();
    ed.poll_background();
    let question = prompt(&ed).expect("asked");
    assert!(
        question.starts_with("~ is not trusted: rust-analyzer"),
        "{question}"
    );
    assert!(
        question.contains(
            "~ is your home folder: trusting it trusts every project in it. project trusts \
             only ~/Downloads/x."
        ),
        "{question}"
    );
    assert!(question.contains("language servers"), "{question}");
    let answers: Vec<String> = ed
        .minibuffer()
        .unwrap()
        .candidates()
        .iter()
        .map(|c| c.text.clone())
        .collect();
    assert_eq!(answers, ["project", "no", "yes", "session"]);
    // The first answer, taken with RET alone.
    keys(&mut ed, "RET");
    assert!(ed.minibuffer().is_none(), "{:?}", prompt(&ed));
    assert!(ed.is_trusted(Path::new("/home/me/Downloads/x/src")));
    assert!(!ed.is_trusted(Path::new("/home/me")));
    assert!(!ed.is_trusted(Path::new("/home/me/Downloads/y")));
    assert_eq!(ed.message(), Some("Trusted ~/Downloads/x"));
    assert_eq!(started(&processes, "rust-analyzer"), 1);

    // Another project there is asked about on its own, and `yes` still trusts the root.
    ed.open_file("/home/me/Downloads/y/src/main.rs").unwrap();
    ed.poll_background();
    let question = prompt(&ed).expect("asked again for another project");
    assert!(
        question.contains("project trusts only ~/Downloads/y"),
        "{question}"
    );
    answer(&mut ed, "yes");
    assert!(ed.is_trusted(Path::new("/home/me")));
}
