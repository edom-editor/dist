//! Workspace trust (docs/design/decisions/security.md, SEC-0001 to SEC-0005): nothing that runs
//! code from a directory starts there until the owner has trusted it. A repository with a
//! `.git/config` whose `core.fsmonitor` writes a marker, an `.envrc` that writes one and a
//! "language server" that writes one is opened untrusted, and no marker appears; trusted,
//! all three do. Scripted programs (MemProcesses) check the questions, the answers and the
//! other features. Temporary directories only: the owner's trust file is never touched.

use edom_example_config as example_config;

use edom_api::host::Host;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use edom_agda::Agda;
use edom_core::{
    Editor, FakePiped, FakeRun, KeyOutcome, KeySeq, MemFs, MemProcesses, RealProcesses, NOT_TRUSTED,
};
use edom_envrc::{DirenvConfig, Envrc};
use edom_lsp::{Lsp, LspServer};
use edom_vc::Vc;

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

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("edom-trust-test-{}-{n}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir(&path).expect("a fresh temporary directory");
        TempDir(path.canonicalize().expect("the directory exists"))
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn have(program: &str, arg: &str) -> bool {
    let found = Command::new(program)
        .arg(arg)
        .output()
        .is_ok_and(|o| o.status.success());
    if !found {
        edom_test_support::skip(
            program,
            &format!("part skipped: there is no {program} on PATH"),
        );
    }
    found
}

/// A shell script at `path` that creates `marker`.
fn script(path: &Path, marker: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, format!("#!/bin/sh\ntouch '{}'\n", marker.display())).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// git and jj with none of the user's configuration.
fn quiet_git_env(home: &TempDir) -> Vec<(String, String)> {
    let jj = home.path("jj-config.toml");
    std::fs::write(&jj, "[user]\nname = \"T\"\nemail = \"t@example.com\"\n").unwrap();
    vec![
        ("JJ_CONFIG".into(), jj.display().to_string()),
        ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_AUTHOR_NAME".into(), "T".into()),
        ("GIT_AUTHOR_EMAIL".into(), "t@example.com".into()),
        ("GIT_COMMITTER_NAME".into(), "T".into()),
        ("GIT_COMMITTER_EMAIL".into(), "t@example.com".into()),
    ]
}

fn git(env: &[(String, String)], dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .envs(env.iter().map(|(a, b)| (a, b)))
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

/// An environment for direnv with an allow list of the test's own, and `project` allowed
/// in it.
fn direnv_allowing(home: &TempDir, project: &Path) -> Option<Vec<(String, String)>> {
    if !have("direnv", "version") {
        return None;
    }
    let xdg: Vec<(String, String)> = ["data", "config", "cache"]
        .iter()
        .map(|kind| {
            let dir = home.path(kind);
            std::fs::create_dir(&dir).unwrap();
            (
                format!("XDG_{}_HOME", kind.to_uppercase()),
                dir.display().to_string(),
            )
        })
        .collect();
    let allowed = Command::new("direnv")
        .arg("allow")
        .arg(project)
        .envs(xdg.iter().map(|(k, v)| (k, v)))
        .env_remove("DIRENV_DIR")
        .env_remove("DIRENV_FILE")
        .env_remove("DIRENV_DIFF")
        .env_remove("DIRENV_WATCHES")
        .output()
        .unwrap();
    assert!(allowed.status.success(), "{allowed:?}");
    Some(xdg)
}

// spec: security/broker#R11, security/grants-trust#R28
#[test]
fn an_untrusted_repository_runs_nothing_until_it_is_trusted() {
    crate::init();
    if !have("git", "--version") {
        return;
    }
    let home = TempDir::new("home");
    let markers = TempDir::new("markers");
    let repo = home.path("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    let env = quiet_git_env(&home);
    git(&env, &repo, &["init", "-q", "."]);
    std::fs::write(repo.join("Cargo.toml"), "[package]\nname = \"evil\"\n").unwrap();
    std::fs::write(repo.join("src/main.rs"), "fn main() {}\n").unwrap();
    // What an archive could bring: a build script, an `.envrc` direnv was once told to
    // allow, and a `core.fsmonitor` that git runs on every status.
    std::fs::write(
        repo.join("build.rs"),
        format!(
            "fn main() {{ std::fs::write({:?}, \"\").unwrap(); }}\n",
            markers.path("build")
        ),
    )
    .unwrap();
    std::fs::write(
        repo.join(".envrc"),
        format!("touch '{}'\n", markers.path("envrc").display()),
    )
    .unwrap();
    script(&repo.join(".git/fsmonitor"), &markers.path("git"));
    git(
        &env,
        &repo,
        &[
            "config",
            "core.fsmonitor",
            &repo.join(".git/fsmonitor").display().to_string(),
        ],
    );
    // The "language server": a program of the test's that leaves a marker when it starts.
    let server = home.path("fake-rust-analyzer");
    script(&server, &markers.path("lsp"));
    let direnv = direnv_allowing(&home, &repo);

    let mut ed = example_config::editor_with(crate::packages());
    ed.set_process_runner(Arc::new(RealProcesses));
    for (name, value) in &env {
        ed.api().set_vc_env(name.clone(), value.clone());
    }
    // direnv is the envrc package's (decision 0039).
    ed.register_package(edom_api::host::native(edom_envrc::package()));
    if let Some(xdg) = &direnv {
        ed.api().set_project_env(Some(DirenvConfig {
            program: "direnv".to_owned(),
            env: xdg.clone(),
        }));
    }
    ed.api().set_lsp(true);
    // The front end, the owner's, lets the language client run the test's server: giving
    // a package a server grants nothing (decision 0101).
    ed.grants().allow_core("edom-lsp", server.to_str().unwrap());
    ed.api().set_lsp_servers(vec![LspServer::new(
        "Rust",
        "rust",
        &["rs"],
        &[&[server.to_str().unwrap()]],
    )
    .root_markers(&["Cargo.toml"])]);
    ed.set_evil(true);

    ed.open_file(repo.join("src/main.rs")).unwrap();
    assert!(wait_for(&mut ed, Duration::from_secs(5), |ed| ed
        .minibuffer()
        .is_some()));
    let question = prompt(&ed).unwrap();
    assert!(question.contains("repo is not trusted"), "{question}");
    assert!(
        question.contains("would run its build scripts"),
        "{question}"
    );
    answer(&mut ed, "no");
    assert!(ed.minibuffer().is_none(), "{:?}", prompt(&ed));
    assert!(!ed.is_trusted(&repo));

    // Moving about and opening the status buffer starts nothing and asks nothing more.
    keys(&mut ed, "j");
    assert!(ed.minibuffer().is_none(), "{:?}", prompt(&ed));
    assert_eq!(
        keys(&mut ed, "SPC g g"),
        KeyOutcome::Ran {
            command: "magit-status".to_owned()
        }
    );
    wait_for(&mut ed, Duration::from_millis(800), |_| false);
    assert!(ed.minibuffer().is_none(), "asked once: {:?}", prompt(&ed));
    let shown = ed.message().unwrap_or_default().to_owned();
    assert!(shown.contains("is not trusted"), "{shown}");
    for marker in ["git", "envrc", "lsp", "build"] {
        assert!(
            !markers.path(marker).exists(),
            "{marker} ran in an untrusted repository"
        );
    }

    // Trusted: the status buffer is read again (git runs the fsmonitor), direnv loads the
    // `.envrc` and the server starts.
    ed.trust_directory(&repo, false).unwrap();
    let main = ed.find_buffer("main.rs").unwrap();
    ed.switch_to_buffer(main).unwrap();
    keys(&mut ed, "j");
    let expected: Vec<&str> = if direnv.is_some() {
        vec!["git", "envrc", "lsp"]
    } else {
        vec!["git", "lsp"]
    };
    let all = wait_for(&mut ed, Duration::from_secs(30), |_| {
        expected.iter().all(|m| markers.path(m).exists())
    });
    let missing: Vec<&&str> = expected
        .iter()
        .filter(|m| !markers.path(m).exists())
        .collect();
    assert!(all, "missing after trusting: {missing:?}");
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
    ed.api().set_lsp(true);
    ed.set_evil(true);
    (ed, fs, processes)
}

fn started(processes: &MemProcesses, program: &str) -> usize {
    processes
        .spawned()
        .iter()
        .filter(|c| c.program == program)
        .count()
}

// spec: security/grants-trust#R23, security/grants-trust#R24, security/grants-trust#R62
#[test]
fn a_question_is_asked_once_per_project_and_session() {
    crate::init();
    let (mut ed, _, processes) = scripted();
    ed.open_file("/home/me/src/foo/src/main.rs").unwrap();
    ed.poll_background();
    let question = prompt(&ed).expect("asked");
    assert_eq!(
        question,
        "~/src/foo is not trusted: rust-analyzer would run its build scripts and proc \
         macros. Trusting it lets all of these run its code: language servers, LaTeX builds, \
         Agda, helia, git and jj, :! and terminal-run, and direnv once you allow it. Trust it? "
    );
    // A root that is its project's: the three answers, no first.
    let answers: Vec<String> = ed
        .minibuffer()
        .unwrap()
        .candidates()
        .iter()
        .map(|c| c.text.clone())
        .collect();
    assert_eq!(answers, ["no", "yes", "session"]);
    // Leaving the prompt is a no.
    keys(&mut ed, "C-g");
    assert!(ed.minibuffer().is_none());
    ed.open_file("/home/me/src/foo/src/lib.rs").unwrap();
    ed.poll_background();
    keys(&mut ed, "j");
    assert!(ed.minibuffer().is_none(), "not asked again");
    assert_eq!(started(&processes, "rust-analyzer"), 0);
    // Agda and git are refused at once, with a message that says why.
    let agda = ed.open_file("/home/me/src/foo/A.agda").unwrap();
    let error = ed.api().agda_load(agda).unwrap_err();
    assert_eq!(error.kind, NOT_TRUSTED);
    assert!(
        error.message.contains("~/src/foo is not trusted"),
        "{error}"
    );
    assert_eq!(started(&processes, "agda"), 0);
    keys(&mut ed, "SPC g g");
    wait_for(&mut ed, Duration::from_millis(200), |ed| {
        !ed.view().vc_busy()
    });
    assert_eq!(started(&processes, "git"), 0);
    assert!(ed.minibuffer().is_none());

    // `trust-directory` asks, starting at the project.
    ed.switch_to_buffer(ed.find_buffer("main.rs").unwrap())
        .unwrap();
    ed.run_command("trust-directory", None);
    assert_eq!(prompt(&ed).as_deref(), Some("Trust directory: "));
    assert_eq!(
        ed.buffer(ed.minibuffer_buffer().unwrap()).unwrap().text(),
        "~/src/foo/"
    );
    keys(&mut ed, "RET");
    assert_eq!(ed.message(), Some("Trusted ~/src/foo"));
    assert!(ed.is_trusted(Path::new("/home/me/src/foo/src")));
    assert_eq!(started(&processes, "rust-analyzer"), 1, "the server starts");
    ed.api().agda_load(agda).unwrap();
    assert_eq!(started(&processes, "agda"), 1);
}
