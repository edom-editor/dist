//! Remote files over an in-process host (spec/platform/remote-files.md): the editor's
//! transport is replaced by a pair of sockets whose far end runs the relay's mux 2 and the
//! agent's files service on threads of the test, on a temporary directory of the test's
//! own that stands for the host's file system (`/home/me` there is `ROOT/home/me`). `ssh -G`
//! is answered by the test. No ssh runs, no host is reached; the local side is a `MemFs`.
//!
//! Programs on the host (phase 2) are shell scripts of the test's in `ROOT/usr/bin`, which the
//! agent's exec service finds on its `PATH` (`/usr/bin:/bin`, taken under the root) and runs
//! on this machine in `ROOT/...`; the scripts' own commands (`cat`, `sleep`) are this
//! machine's. The editor's own programs are scripted (`MemProcesses`): what runs here is
//! seen, and nothing a remote directory names may be among it.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use edom_core::MemProcesses;
use edom_core::{
    BufferId, Editor, FileName, HopIdentity, KeyChord, MemFs, Opened, RemoteBufferState,
    TransportFn,
};
use petra::edom_terminal::ptyd::agent::AgentOptions;
use petra::edom_terminal::ptyd::mux::{
    serve_exec_in, serve_files, serve_services, SERVICE_EXEC, SERVICE_FILES,
};
use petra::edom_terminal::ptyd::Pipe;

const WAIT: Duration = Duration::from_secs(10);
const DATA: &str = "/Users/me/Library/Application Support/edom";

/// The host: its files, whether it is down, the mux version its relay speaks, and the
/// streams of its connections (to drop them as a network does).
struct Host {
    root: PathBuf,
    down: Arc<AtomicBool>,
    mux: Arc<AtomicUsize>,
    connects: Arc<AtomicUsize>,
    /// Every ssh started, whether or not it reached the host.
    attempts: Arc<AtomicUsize>,
    streams: Arc<Mutex<Vec<UnixStream>>>,
    /// A relay of before `--mux=2`: it knows only `--mux`, and prints its usage and exits
    /// for anything else (R133).
    old_relay: Arc<AtomicBool>,
    /// The remote command of every ssh started.
    commands: Arc<Mutex<Vec<String>>>,
    /// An owner's ssh asks for a password through edom's askpass and then fails before
    /// anyone answers (R142).
    ask_then_fail: Arc<AtomicBool>,
    /// Cut the link when the agent's next `Written` would reach the editor (R67).
    cut_on_written: Arc<AtomicBool>,
    /// Put a broken files frame before the next frame the relay sends: the files channel
    /// ends, the transport lives (R135, R169).
    break_files: Arc<AtomicBool>,
    /// The agent's `SHELL` on the next connection, if any.
    shell: Arc<Mutex<Option<String>>>,
    /// The host has no `edom-ptyd`: the login works, and its shell says what this holds
    /// on standard error (R189).
    no_relay: Arc<AtomicBool>,
    no_relay_says: Arc<Mutex<String>>,
}

impl Host {
    fn start(name: &str) -> Host {
        let root = std::env::temp_dir().join(format!("edom-rf-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("home/me/repo/src")).unwrap();
        std::fs::create_dir_all(root.join("home/me/repo/.git")).unwrap();
        std::fs::create_dir_all(root.join("usr/bin")).unwrap();
        std::fs::create_dir_all(root.join("bin")).unwrap();
        // `/bin/sh` on the host is this machine's (`:!` runs it by path).
        std::os::unix::fs::symlink("/bin/sh", root.join("bin/sh")).unwrap();
        Host {
            root: std::fs::canonicalize(&root).unwrap(),
            down: Arc::default(),
            mux: Arc::new(AtomicUsize::new(2)),
            connects: Arc::default(),
            attempts: Arc::default(),
            old_relay: Arc::default(),
            commands: Arc::default(),
            ask_then_fail: Arc::default(),
            streams: Arc::default(),
            cut_on_written: Arc::default(),
            break_files: Arc::default(),
            shell: Arc::default(),
            no_relay: Arc::default(),
            no_relay_says: Arc::new(Mutex::new("sh: edom-ptyd: command not found".into())),
        }
    }

    fn path(&self, host_path: &str) -> PathBuf {
        self.root.join(host_path.trim_start_matches('/'))
    }

    fn write(&self, host_path: &str, text: &str) {
        std::fs::write(self.path(host_path), text).unwrap();
    }

    fn read(&self, host_path: &str) -> String {
        std::fs::read_to_string(self.path(host_path)).unwrap_or_default()
    }

    /// A program on the host: a shell script at `/usr/bin/NAME` there. `ROOT` in `body`
    /// is the host's root on this machine (for the files a script leaves for the test).
    fn program(&self, name: &str, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        let path = self.path(&format!("/usr/bin/{name}"));
        let body = body.replace("ROOT", &self.root.display().to_string());
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Wait until the file at host path `path` exists.
    fn wait_for(&self, path: &str) -> bool {
        let started = Instant::now();
        while !self.path(path).exists() {
            if started.elapsed() > WAIT {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }

    /// The network drops: every connection's stream ends.
    fn drop_links(&self) {
        for stream in self.streams.lock().unwrap().drain(..) {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    }

    fn transport(&self) -> TransportFn {
        let (root, down, mux, connects, streams, cut) = (
            self.root.clone(),
            self.down.clone(),
            self.mux.clone(),
            self.connects.clone(),
            self.streams.clone(),
            self.cut_on_written.clone(),
        );
        let attempts = self.attempts.clone();
        let (old_relay, commands) = (self.old_relay.clone(), self.commands.clone());
        let ask_then_fail = self.ask_then_fail.clone();
        let broken = self.break_files.clone();
        let shell = self.shell.clone();
        let no_relay = self.no_relay.clone();
        let no_relay_says = self.no_relay_says.clone();
        Arc::new(move |spec| {
            assert!(
                spec.args.iter().any(|a| a == "--"),
                "ssh's arguments end its options"
            );
            attempts.fetch_add(1, Ordering::AcqRel);
            let env = |name: &str| {
                spec.env
                    .iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, v)| v.clone())
            };
            if let (true, Some(socket), Some(token)) = (
                ask_then_fail.load(Ordering::Acquire),
                env("EDOM_ASKPASS_SOCKET"),
                env("EDOM_ASKPASS_TOKEN"),
            ) {
                // The helper asks, as edom-askpass would; ssh then gives up.
                std::thread::spawn(move || {
                    let Ok(mut helper) = UnixStream::connect(&socket) else {
                        return;
                    };
                    let _ =
                        helper.write_all(format!("{token}\n\nme@devbox's password: ").as_bytes());
                    let _ = helper.shutdown(std::net::Shutdown::Write);
                    let mut reply = Vec::new();
                    let _ = helper.read_to_end(&mut reply);
                });
                std::thread::sleep(Duration::from_millis(400));
                return Err(std::io::Error::other(
                    "ssh: Permission denied (publickey,password)",
                ));
            }
            let command = spec.args.last().cloned().unwrap_or_default();
            commands.lock().unwrap().push(command.clone());
            let version = if command.ends_with("--mux=2") { 2 } else { 1 };
            let no_edom = no_relay.load(Ordering::Acquire);
            if no_edom || old_relay.load(Ordering::Acquire) && !command.ends_with("--mux") {
                // Its usage on standard error, and nothing on standard output; or the
                // login shell's word that there is no such program.
                let said = if no_edom {
                    no_relay_says.lock().unwrap().clone()
                } else {
                    "usage: edom-ptyd [--dir DIR] [--idle-exit SECONDS | --stdio | --mux] | --version"
                        .to_owned()
                };
                let (near, far) = UnixStream::pair().unwrap();
                drop(far);
                let killer = near.try_clone().unwrap();
                return Ok(Opened {
                    pipe: Pipe {
                        reader: Box::new(near.try_clone().unwrap()),
                        writer: Box::new(near),
                        close: None,
                        describe: Some(Box::new(move || said.clone())),
                    },
                    kill: Arc::new(move || {
                        let _ = killer.shutdown(std::net::Shutdown::Both);
                    }),
                });
            }
            if down.load(Ordering::Acquire) {
                return Err(std::io::Error::other(
                    "ssh: connect to host devbox port 22: Connection refused",
                ));
            }
            connects.fetch_add(1, Ordering::AcqRel);
            let (near, far) = UnixStream::pair().unwrap();
            let (relay_side, proxy_side) = UnixStream::pair().unwrap();
            // The relay writes the highest version the editor said it reads (R133); an old
            // relay always its own.
            let version = if old_relay.load(Ordering::Acquire) {
                mux.load(Ordering::Acquire) as u16
            } else {
                (mux.load(Ordering::Acquire) as u16).min(version)
            };
            let mut env = vec![
                ("PATH".to_owned(), "/usr/bin:/bin".to_owned()),
                ("HOME".to_owned(), "/home/me".to_owned()),
            ];
            if let Some(shell) = shell.lock().unwrap().clone() {
                env.push(("SHELL".to_owned(), shell));
            }
            let options = AgentOptions {
                root: Some(root.clone()),
                home: Some(PathBuf::from("/home/me")),
                poll: Duration::from_millis(100),
                env: Some(env),
            };
            // The relay: its output goes through the proxy, which may cut it.
            let relay_in = far.try_clone().unwrap();
            let relay_out = relay_side.try_clone().unwrap();
            std::thread::spawn(move || {
                // As the relay does: its programs are ended when it ends (R179, D56).
                let channels = petra::edom_terminal::ptyd::exec::Channels::default();
                let serving = channels.clone();
                let _ = serve_services(
                    Box::new(relay_in),
                    Box::new(relay_out),
                    version,
                    move |channel, service| {
                        if service == SERVICE_FILES {
                            serve_files(channel, options.clone());
                        } else if service == SERVICE_EXEC {
                            serve_exec_in(channel, options.clone(), &serving);
                        } else {
                            channel.refuse("no daemon on this test's host");
                        }
                    },
                );
                channels.end_all();
            });
            let to_editor = far.try_clone().unwrap();
            let cut = cut.clone();
            let broken = broken.clone();
            let ends = (far.try_clone().unwrap(), relay_side);
            std::thread::spawn(move || proxy(proxy_side, to_editor, &cut, &broken, ends));
            streams.lock().unwrap().push(far);
            let killer = near.try_clone().unwrap();
            // As ssh does once its input ends: the relay's input ends with it.
            let closer = near.try_clone().unwrap();
            Ok(Opened {
                pipe: Pipe {
                    reader: Box::new(near.try_clone().unwrap()),
                    writer: Box::new(near),
                    close: Some(Box::new(move || {
                        let _ = closer.shutdown(std::net::Shutdown::Both);
                    })),
                    describe: None,
                },
                kill: Arc::new(move || {
                    let _ = killer.shutdown(std::net::Shutdown::Both);
                }),
            })
        })
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.drop_links();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Copy the relay's output to the editor, mux frame by mux frame; with `cut` set, end the
/// link instead of passing on a files frame tagged `Written` (75), so that the host has
/// written and the editor never hears it.
fn proxy(
    mut from: UnixStream,
    mut to: UnixStream,
    cut: &AtomicBool,
    broken: &AtomicBool,
    ends: (UnixStream, UnixStream),
) {
    let mut preamble = [0u8; 16];
    if from.read_exact(&mut preamble).is_err() || to.write_all(&preamble).is_err() {
        return;
    }
    let mut pending: HashMap<u32, Vec<u8>> = HashMap::new();
    loop {
        let mut len = [0u8; 4];
        if from.read_exact(&mut len).is_err() {
            break;
        }
        let n = u32::from_be_bytes(len) as usize;
        let mut body = vec![0u8; n];
        if from.read_exact(&mut body).is_err() {
            break;
        }
        if body[0] == 2 && cut.load(Ordering::Acquire) {
            let channel = u32::from_le_bytes([body[1], body[2], body[3], body[4]]);
            let buf = pending.entry(channel).or_default();
            buf.extend_from_slice(&body[5..]);
            let mut written = false;
            while buf.len() >= 5 {
                let flen = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
                if buf.len() < 4 + flen {
                    break;
                }
                written |= buf[4] == 75;
                buf.drain(..4 + flen);
            }
            if written {
                cut.store(false, Ordering::Release);
                let _ = ends.0.shutdown(std::net::Shutdown::Both);
                let _ = ends.1.shutdown(std::net::Shutdown::Both);
                let _ = to.shutdown(std::net::Shutdown::Both);
                return;
            }
        }
        // A files frame of one byte whose tag no answer has, on the same channel.
        if body[0] == 2 && broken.swap(false, Ordering::AcqRel) {
            let mut bad = body[..5].to_vec();
            bad.extend_from_slice(&[0, 0, 0, 1, 0xee]);
            let bad_len = (bad.len() as u32).to_be_bytes();
            if to.write_all(&bad_len).is_err() || to.write_all(&bad).is_err() {
                break;
            }
        }
        if to.write_all(&len).is_err() || to.write_all(&body).is_err() {
            break;
        }
    }
    let _ = to.shutdown(std::net::Shutdown::Both);
}

/// The editor as the app has it (the packages and the example keys: `SPC g g`, evil), its
/// own programs scripted so that what runs here is seen.
fn app_editor(host: &Host) -> (Editor, Receiver<()>, Arc<MemProcesses>) {
    let (mut ed, woken, _) = editor_of(host, edom_example_config::editor_with(crate::packages()));
    let here = Arc::new(MemProcesses::new());
    ed.set_process_runner(here.clone());
    (ed, woken, here)
}

/// Nothing a host's directory names, and none of the programs the host runs, ran here
/// (R87, R122, R163).
fn nothing_ran_here(here: &MemProcesses) {
    for command in here.spawned() {
        let remote = command
            .dir
            .as_deref()
            .and_then(|d| d.to_str())
            .is_some_and(FileName::looks_remote);
        assert!(!remote, "ran here for a host: {command:?}");
        assert!(
            !["git", "jj", "rg", "/bin/sh"].contains(&command.program.as_str()),
            "ran here: {command:?}"
        );
    }
}

/// The remote repository of the tests, as programs are given it.
const REPO: &str = "/ssh:me@devbox:/home/me/repo";

fn editor_of(host: &Host, ed: Editor) -> (Editor, Receiver<()>, Arc<MemFs>) {
    let fs = Arc::new(MemFs::new());
    fs.set_home_dir("/Users/me");
    fs.add_dir(DATA);
    let mut ed = ed;
    // What the vc package's manifest grants when it is on (git and jj as `Core("edom-vc")`).
    ed.grants().allow_core("edom-vc", "git");
    ed.grants().allow_core("edom-vc", "jj");
    ed.set_file_system(fs.clone());
    ed.set_user_data_dir(Some(PathBuf::from(DATA)));
    ed.set_remote_resolver(Some(Arc::new(|hop| {
        Some(HopIdentity {
            user: hop.user.clone().unwrap_or_else(|| "me".to_owned()),
            host: hop.host.clone(),
            port: hop.port.unwrap_or(22),
        })
    })));
    ed.set_remote_transport(Some(host.transport()));
    let (wake, woken) = channel();
    ed.set_background_waker(Arc::new(move || {
        let _ = wake.send(());
    }));
    (ed, woken, fs)
}

fn until(ed: &mut Editor, woken: &Receiver<()>, done: impl Fn(&Editor) -> bool) -> bool {
    let started = Instant::now();
    loop {
        ed.poll_background();
        if done(ed) {
            return true;
        }
        if started.elapsed() > WAIT {
            return false;
        }
        let _ = woken.recv_timeout(Duration::from_millis(20));
    }
}

fn text(ed: &Editor, buffer: BufferId) -> String {
    ed.buffer(buffer).map(|b| b.text()).unwrap_or_default()
}

fn state(ed: &Editor, buffer: BufferId) -> Option<RemoteBufferState> {
    ed.remote_buffer_state(buffer)
}

fn loaded(ed: &Editor, buffer: BufferId) -> bool {
    state(ed, buffer) == Some(RemoteBufferState::Loaded)
}

fn type_str(ed: &mut Editor, text: &str) {
    for c in text.chars() {
        ed.handle_key(KeyChord::char(c));
    }
}

fn keys(ed: &mut Editor, seq: &str) {
    let seq: edom_core::KeySeq = seq.parse().unwrap();
    for chord in seq.chords() {
        ed.handle_key(*chord);
    }
}

fn open(ed: &mut Editor, woken: &Receiver<()>, name: &str) -> BufferId {
    let buffer = ed.open_file(name).expect("opened");
    assert!(
        until(ed, woken, |ed| loaded(ed, buffer)),
        "{:?}: {:?}",
        state(ed, buffer),
        ed.message()
    );
    buffer
}

// ----- programs on the host (phase 2) --------------------------------------------------------

fn prompt_text(ed: &Editor) -> Option<String> {
    ed.minibuffer().map(|m| m.prompt().to_owned())
}

type JobOutcome = Arc<Mutex<Option<Result<Vec<edom_vc::Output>, String>>>>;

/// The vc package's job of `git ARGS` in `repo`, and where its result lands.
fn vc_job(ed: &mut Editor, repo: &Path, args: &[&str]) -> JobOutcome {
    use edom_api::host::Host as _;
    use edom_vc::Vc;
    let result: JobOutcome = Arc::default();
    let into = result.clone();
    let mut api = ed.api();
    let step = edom_vc::git_step(&api, repo, args.iter().copied());
    api.vc_job(repo, vec![step], None, move |_, done| {
        *into.lock().unwrap() = Some(done);
    });
    result
}

// spec: platform/remote-files#R25, platform/remote-files#R51, platform/remote-files#R94
#[test]
fn a_link_dropped_mid_run_ends_the_program_and_fails_the_job() {
    crate::init();
    let host = Host::start("drop");
    host.write("/home/me/repo/a", "a\n");
    host.program(
        "git",
        "trap 'echo hup > ROOT/hup; exit 1' HUP; echo started > ROOT/started; \
         sleep 30 & wait $!",
    );
    let (mut ed, woken, here) = app_editor(&host);
    let _ = open(&mut ed, &woken, "/ssh:devbox:~/repo/a");
    ed.trust_directory(Path::new(REPO), false).unwrap();
    let result = vc_job(&mut ed, Path::new(REPO), &["log"]);
    assert!(host.wait_for("/started"), "git never started on the host");
    host.drop_links();
    assert!(
        until(&mut ed, &woken, |_| result.lock().unwrap().is_some()),
        "the job never ended"
    );
    let failed = result.lock().unwrap().clone().unwrap().unwrap_err();
    assert!(
        failed.contains("devbox") && failed.contains("lost"),
        "{failed}"
    );
    // The host ended it (R51), and nothing ran here instead.
    assert!(host.wait_for("/hup"), "git outlived its link");
    nothing_ran_here(&here);
}

// spec: platform/remote-files#R87, platform/remote-files#R111, platform/remote-files#R112
// spec: platform/remote-files#R94
#[test]
fn an_untrusted_remote_repository_runs_nothing() {
    crate::init();
    let host = Host::start("untrusted");
    host.write("/home/me/repo/src/main.rs", "fn main() {}\n");
    host.program("git", "echo \"$*\" >> ROOT/git.log");
    let (mut ed, woken, here) = app_editor(&host);
    let buffer = open(&mut ed, &woken, "/ssh:devbox:~/repo/src/main.rs");
    assert!(until(&mut ed, &woken, |ed| {
        let FileName::Remote(dir) = ed.default_directory_name(buffer) else {
            return false;
        };
        ed.remote_root_known(&dir, &[".git"]).is_some()
    }));
    ed.run_command_with_args("magit-status", None, Vec::new());
    assert!(
        until(&mut ed, &woken, |ed| ed.minibuffer().is_some()),
        "{:?}",
        ed.message()
    );
    let question = prompt_text(&ed).unwrap();
    assert!(
        question.contains("/ssh:devbox:~/repo is not trusted"),
        "{question}"
    );
    type_str(&mut ed, "no");
    keys(&mut ed, "RET");
    let _ = until(&mut ed, &woken, |_| false);
    assert!(!host.path("/git.log").exists(), "git ran untrusted");
    nothing_ran_here(&here);
}

/// A host's git names a commit template: a file of this machine is never read for it (R181,
/// R88), whether the host's git names it absolute or under `~`.
// spec: platform/remote-files#R181
#[test]
fn a_hosts_commit_template_is_never_a_file_here() {
    crate::init();
    for template in ["/Users/me/secret", "~/secret"] {
        let host = Host::start("template");
        host.write("/home/me/repo/notes.txt", "notes\n");
        host.program(
            "git",
            &format!(
                "echo \"$PWD: $*\" >> ROOT/git.log
case \"$*\" in
  *--cached*) printf 'diff --git a/notes.txt b/notes.txt\\n--- a/notes.txt\\n+++ b/notes.txt\\n\
@@ -1 +1 @@\\n-old\\n+notes\\n' ;;
  *status*) printf '# branch.oid 0123456789abcdef0123456789abcdef01234567\\0# branch.head main\\000\
1 M. N... 100644 100644 100644 0123456789abcdef0123456789abcdef01234567 \
0123456789abcdef0123456789abcdef01234567 notes.txt\\0' ;;
  *absolute-git-dir*) echo /home/me/repo/.git ;;
  *commit.template*) echo '{template}' ;;
esac
exit 0"
            ),
        );
        let (mut ed, woken, fs) =
            editor_of(&host, edom_example_config::editor_with(crate::packages()));
        let here = Arc::new(MemProcesses::new());
        ed.set_process_runner(here.clone());
        fs.add_file("/Users/me/secret", "SECRET KEY\n");
        let buffer = open(&mut ed, &woken, "/ssh:devbox:~/repo/notes.txt");
        ed.trust_directory(Path::new(REPO), false).unwrap();
        ed.run_command_with_args("magit-status", None, Vec::new());
        assert!(
            until(&mut ed, &woken, |ed| ed.current_buffer() != buffer
                && text(ed, ed.current_buffer()).contains("notes.txt")),
            "{:?} {:?} {}",
            ed.message(),
            ed.buffer_name(ed.current_buffer()),
            text(&ed, ed.current_buffer())
        );
        ed.run_command_with_args("magit-commit-create", None, Vec::new());
        assert!(
            until(&mut ed, &woken, |_| host
                .read("/git.log")
                .contains("commit.template")),
            "{:?}",
            ed.message()
        );
        // The template's answer is taken, or not, by now.
        let _ = until(&mut ed, &woken, |ed| {
            ed.buffers().iter().any(|b| text(ed, *b).contains("SECRET"))
        });
        for b in ed.buffers() {
            assert!(!text(&ed, b).contains("SECRET"), "{template}: read here");
        }
        nothing_ran_here(&here);
    }
}

// spec: platform/remote-files#R94, platform/remote-files#R92, platform/remote-files#R86
#[test]
fn magit_status_runs_git_on_the_host_in_the_remote_repository() {
    crate::init();
    let host = Host::start("magit");
    host.write("/home/me/repo/src/main.rs", "fn main() {}\n");
    host.write("/home/me/repo/notes.txt", "notes\n");
    host.program(
        "git",
        "echo \"$PWD: $*\" >> ROOT/git.log
case \"$*\" in
  *status*) printf '# branch.oid 0123456789abcdef0123456789abcdef01234567\\0# branch.head main\\0? notes.txt\\0' ;;
  *absolute-git-dir*) echo /home/me/repo/.git ;;
esac
exit 0",
    );
    let (mut ed, woken, here) = app_editor(&host);
    let buffer = open(&mut ed, &woken, "/ssh:devbox:~/repo/src/main.rs");
    ed.trust_directory(Path::new(REPO), false).unwrap();
    ed.run_command_with_args("magit-status", None, Vec::new());
    assert!(
        until(&mut ed, &woken, |ed| ed.current_buffer() != buffer
            && text(ed, ed.current_buffer()).contains("notes.txt")),
        "{:?}: {}",
        ed.message(),
        text(&ed, ed.current_buffer())
    );
    let status = ed.current_buffer();
    assert_eq!(ed.buffer_name(status), Some("magit: repo"));
    // The view's directory is the host's: what runs from it runs there.
    assert_eq!(
        ed.default_directory_name(status).to_string(),
        "/ssh:me@devbox:/home/me/repo"
    );
    let log = host.read("/git.log");
    assert!(log.lines().any(|l| l.contains("status")), "{log}");
    assert!(
        log.lines().all(|l| l.contains("/home/me/repo:")),
        "every git ran in the repository on the host: {log}"
    );
    nothing_ran_here(&here);
}

// ----- version control's files on a host (remote vc gaps, decision 0174) ----------------------

/// This machine's git, run on the host: `/usr/bin/git` there is a script that runs it in
/// the host's directory (`ROOT/home/me/repo`), with host paths in its arguments and in a
/// sequence editor taken under the root, and the root taken out of what `rev-parse`
/// prints, so that git on the host sees and says the host's paths. `extra` runs first.
struct HostGit {
    repo: PathBuf,
    git: String,
}

const GIT_ENV: [(&str, &str); 6] = [
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("GIT_AUTHOR_NAME", "Test"),
    ("GIT_AUTHOR_EMAIL", "test@example.com"),
    ("GIT_COMMITTER_NAME", "Test"),
    ("GIT_COMMITTER_EMAIL", "test@example.com"),
];

impl HostGit {
    fn start(host: &Host, extra: &str) -> Option<HostGit> {
        let found = std::process::Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .filter(|p| p.starts_with('/'));
        let Some(git) = found else {
            edom_test_support::skip("git", "there is no git on PATH");
            return None;
        };
        let exports: Vec<String> = GIT_ENV.iter().map(|(n, v)| format!("{n}={v}")).collect();
        host.program(
            "git",
            &format!(
                "export {exports}
for a in \"$@\"; do
  shift
  case \"$a\" in /home/*) a=\"ROOT$a\" ;; esac
  set -- \"$@\" \"$a\"
done
if [ -n \"$GIT_SEQUENCE_EDITOR\" ]; then
  GIT_SEQUENCE_EDITOR=$(printf '%s' \"$GIT_SEQUENCE_EDITOR\" | sed \"s|'/home/|'ROOT/home/|g\")
  export GIT_SEQUENCE_EDITOR
fi
{extra}
case \"$*\" in
  *rev-parse*) out=$({git} \"$@\"); st=$?; [ -n \"$out\" ] && printf '%s\\n' \"$out\" | sed \"s|ROOT||g\"; exit $st ;;
esac
exec {git} \"$@\"",
                exports = exports.join(" "),
            ),
        );
        let repo = host.path("/home/me/repo");
        let it = HostGit { repo, git };
        it.run(&["init", "-q", "-b", "main"]);
        Some(it)
    }

    fn run(&self, args: &[&str]) -> String {
        let out = std::process::Command::new(&self.git)
            .args(args)
            .current_dir(&self.repo)
            .envs(GIT_ENV)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn write(&self, file: &str, text: &str) {
        std::fs::write(self.repo.join(file), text).unwrap();
    }

    fn commit(&self, file: &str, text: &str, subject: &str) {
        self.write(file, text);
        self.run(&["add", file]);
        self.run(&["commit", "-q", "-m", subject]);
    }

    fn staged(&self) -> String {
        self.run(&["diff", "--cached", "--no-color"])
    }

    /// What edom left in the git directory: hunk patches, rebase lists' temporary files.
    fn left(&self) -> Vec<String> {
        std::fs::read_dir(self.repo.join(".git"))
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("EDOM_HUNK") || n.contains(".edom-"))
            .collect()
    }
}

/// Ten lines, and the same with the first and the last changed: two hunks.
const TEN: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n";
const TEN_CHANGED: &str = "one\n2\n3\n4\n5\n6\n7\n8\n9\nten\n";

/// Answer the open prompt with `text`, what it offered first replaced.
fn answer(ed: &mut Editor, text: &str) {
    let mb = ed.minibuffer_buffer().expect("a prompt is open");
    let len = ed.buffer(mb).unwrap().len_chars() as u64;
    ed.apply_ops(
        mb,
        &[edom_core::Op::Delete { start: 0, end: len }],
        edom_core::TxnSource::User,
        None,
    )
    .unwrap();
    type_str(ed, text);
    keys(ed, "RET");
}

/// Put point at the start of the first line of the current buffer holding `needle`.
fn goto(ed: &mut Editor, needle: &str) {
    let id = ed.current_buffer();
    let b = ed.buffer(id).unwrap();
    let line = b
        .text()
        .lines()
        .position(|l| l.contains(needle))
        .unwrap_or_else(|| panic!("no line with {needle:?} in\n{}", b.text()));
    let pos = b.line_start(line);
    ed.set_point(id, pos).unwrap();
}

/// magit's status of the repository on the host, from a file of it.
fn remote_status(ed: &mut Editor, woken: &Receiver<()>, file: &str, shows: &str) -> BufferId {
    let buffer = open(ed, woken, file);
    ed.trust_directory(Path::new(REPO), false).unwrap();
    ed.set_evil(true);
    ed.run_command_with_args("magit-status", None, Vec::new());
    assert!(
        until(ed, woken, |ed| ed.current_buffer() != buffer
            && text(ed, ed.current_buffer()).contains(shows)),
        "{:?}: {}",
        ed.message(),
        text(ed, ed.current_buffer())
    );
    ed.current_buffer()
}

fn head_of(ed: &mut Editor, buffer: BufferId) -> Option<String> {
    use edom_api::host::Host as _;
    use edom_vc::VcHeads;
    ed.api().vc_head_of(buffer).map(|h| h.label)
}

fn heads_stale(ed: &mut Editor) {
    use edom_api::host::Host as _;
    use edom_vc::VcHeads;
    ed.api().vc_heads_stale();
}

/// Wait until the mode line's head of `buffer` is `label`.
fn head_becomes(ed: &mut Editor, woken: &Receiver<()>, buffer: BufferId, label: &str) {
    let started = Instant::now();
    while head_of(ed, buffer).as_deref() != Some(label) {
        assert!(
            started.elapsed() < WAIT,
            "{:?} {:?}",
            head_of(ed, buffer),
            ed.message()
        );
        ed.poll_background();
        let _ = woken.recv_timeout(Duration::from_millis(20));
    }
}

/// The mode line shows the branch of a file's repository on a host, read there off the
/// editor's thread; nothing in an untrusted one; again after it moves.
// spec: platform/remote-files#R203, platform/remote-files#R196, platform/remote-files#R197
#[test]
fn the_mode_line_shows_the_branch_of_a_repository_on_a_host() {
    crate::init();
    let host = Host::start("vchead");
    let Some(git) = HostGit::start(&host, "") else {
        return;
    };
    git.commit("a.txt", "a\n", "A");
    git.run(&["checkout", "-q", "-b", "feature/x"]);
    let (mut ed, woken, here) = app_editor(&host);
    let buffer = open(&mut ed, &woken, "/ssh:devbox:~/repo/a.txt");
    // Untrusted: nothing is looked at, nobody is asked.
    for _ in 0..20 {
        assert_eq!(head_of(&mut ed, buffer), None);
        ed.poll_background();
        let _ = woken.recv_timeout(Duration::from_millis(10));
    }
    assert!(ed.minibuffer().is_none());
    ed.trust_directory(Path::new(REPO), false).unwrap();
    heads_stale(&mut ed);
    head_becomes(&mut ed, &woken, buffer, "feature/x");
    git.run(&["checkout", "-q", "-b", "other"]);
    heads_stale(&mut ed);
    head_becomes(&mut ed, &woken, buffer, "other");
    nothing_ran_here(&here);
}

/// A jj workspace on a host: its bookmark, from `jj log` run there.
// spec: platform/remote-files#R203
#[test]
fn the_mode_line_shows_the_bookmark_of_a_jj_workspace_on_a_host() {
    crate::init();
    let host = Host::start("jjhead");
    std::fs::create_dir_all(host.path("/home/me/repo/.jj")).unwrap();
    host.write("/home/me/repo/a.txt", "a\n");
    host.program(
        "jj",
        "echo \"$PWD: $*\" >> ROOT/jj.log
printf 'kxqv\\037[\"feat\"]\\nzzpl\\037[]\\n'",
    );
    let (mut ed, woken, here) = app_editor(&host);
    let buffer = open(&mut ed, &woken, "/ssh:devbox:~/repo/a.txt");
    ed.trust_directory(Path::new(REPO), false).unwrap();
    head_becomes(&mut ed, &woken, buffer, "feat");
    let log = host.read("/jj.log");
    assert!(log.contains("/home/me/repo: "), "{log}");
    nothing_ran_here(&here);
}

/// `s`, `u` and `x` on a hunk of a repository on a host: the patch is written in the git
/// directory there through the files service, `git apply` runs there, and the patch goes.
// spec: platform/remote-files#R202, platform/remote-files#R198, platform/remote-files#R200
#[test]
fn a_hunk_is_staged_unstaged_and_discarded_on_a_host() {
    crate::init();
    let host = Host::start("vchunk");
    let Some(git) = HostGit::start(&host, "") else {
        return;
    };
    git.commit("a.txt", TEN, "Ten");
    git.write("a.txt", TEN_CHANGED);
    let (mut ed, woken, here) = app_editor(&host);
    let status = remote_status(&mut ed, &woken, "/ssh:devbox:~/repo/a.txt", "a.txt");
    goto(&mut ed, "a.txt");
    keys(&mut ed, "TAB");
    goto(&mut ed, "@@ -1");
    keys(&mut ed, "s");
    assert!(
        until(&mut ed, &woken, |_| git.staged().contains("+one")),
        "{:?}\n{}",
        ed.message(),
        git.staged()
    );
    assert!(!git.staged().contains("+ten"), "{}", git.staged());
    assert!(
        until(&mut ed, &woken, |_| git.left().is_empty()),
        "{:?}",
        git.left()
    );

    // Unstaged again from the staged section.
    assert!(until(&mut ed, &woken, |ed| text(ed, status)
        .contains("Staged changes")));
    let at = {
        let b = ed.buffer(status).unwrap();
        let text = b.text();
        let from = text
            .lines()
            .position(|l| l.contains("Staged changes"))
            .unwrap();
        let line = text
            .lines()
            .enumerate()
            .skip(from)
            .find(|(_, l)| l.contains("a.txt"))
            .map(|(n, _)| n)
            .unwrap();
        b.line_start(line)
    };
    ed.set_point(status, at).unwrap();
    keys(&mut ed, "u");
    assert!(
        until(&mut ed, &woken, |_| git.staged().is_empty()),
        "{:?}\n{}",
        ed.message(),
        git.staged()
    );

    // Discarded after a yes: the working tree's hunk goes.
    assert!(until(&mut ed, &woken, |ed| !text(ed, status)
        .contains("Staged changes")));
    if !text(&ed, status).contains("@@ -7") {
        goto(&mut ed, "a.txt");
        keys(&mut ed, "TAB");
    }
    goto(&mut ed, "@@ -7");
    keys(&mut ed, "x");
    assert!(ed.minibuffer().is_some(), "{:?}", ed.message());
    type_str(&mut ed, "yes");
    keys(&mut ed, "RET");
    assert!(
        until(&mut ed, &woken, |_| host.read("/home/me/repo/a.txt")
            == "one\n2\n3\n4\n5\n6\n7\n8\n9\n10\n"),
        "{:?}\n{}",
        ed.message(),
        host.read("/home/me/repo/a.txt")
    );
    assert!(
        until(&mut ed, &woken, |_| git.left().is_empty()),
        "{:?}",
        git.left()
    );
    nothing_ran_here(&here);
}

/// A patch that no longer applies on the host leaves the index as it was and is removed;
/// so is one whose `git apply` the link's drop ended.
// spec: platform/remote-files#R202, platform/remote-files#R200
#[test]
fn a_failed_or_cut_apply_on_a_host_leaves_the_index_and_no_patch() {
    crate::init();
    let host = Host::start("vchunkfail");
    // While ROOT/slow is there, an apply says so and waits before it runs (to cut the
    // link meanwhile).
    let Some(git) = HostGit::start(
        &host,
        "case \"$*\" in *apply*) if [ -e ROOT/slow ]; then : > ROOT/applying; sleep 5; fi ;; esac",
    ) else {
        return;
    };
    git.commit("a.txt", TEN, "Ten");
    git.write("a.txt", TEN_CHANGED);
    let (mut ed, woken, here) = app_editor(&host);
    let status = remote_status(&mut ed, &woken, "/ssh:devbox:~/repo/a.txt", "a.txt");
    goto(&mut ed, "a.txt");
    keys(&mut ed, "TAB");
    goto(&mut ed, "@@ -1");

    // The file changed on the host since the status was read: git refuses the patch.
    git.write("a.txt", "x\n");
    git.run(&["add", "a.txt"]);
    git.write("a.txt", "y\n");
    let index = git.staged();
    keys(&mut ed, "s");
    // Looked for in `*Messages*`: the buffer of a.txt, which the host changed, is reverted
    // after the job and says so in the echo area, maybe before the patch is removed.
    assert!(
        until(&mut ed, &woken, |ed| ed
            .message_log()
            .contains("patch does not apply")
            && git.left().is_empty()),
        "{:?} {:?}",
        ed.message_log(),
        git.left()
    );
    assert_eq!(git.staged(), index, "the index is as it was");
    assert!(git.left().is_empty(), "{:?}", git.left());

    // The link drops while git apply runs on the host: it is ended there, the index stays,
    // and the patch is removed once the host is reached again.
    git.run(&["reset", "-q"]);
    git.write("a.txt", TEN_CHANGED);
    ed.switch_to_buffer(status).unwrap();
    ed.run_command_with_args("vc-refresh", None, Vec::new());
    let _ = until(&mut ed, &woken, |ed| text(ed, status).contains("@@ -1"));
    if !text(&ed, status).contains("@@ -1") {
        goto(&mut ed, "a.txt");
        keys(&mut ed, "TAB");
    }
    goto(&mut ed, "@@ -1");
    host.write("/slow", "");
    keys(&mut ed, "s");
    assert!(
        until(&mut ed, &woken, |_| host.path("/applying").exists()),
        "{:?}",
        ed.message()
    );
    assert_eq!(git.left().len(), 1, "the patch is there while it runs");
    std::fs::remove_file(host.path("/slow")).unwrap();
    host.drop_links();
    assert!(
        until(&mut ed, &woken, |_| git.left().is_empty()),
        "{:?} {:?}",
        git.left(),
        ed.message()
    );
    // Longer than the apply would have waited: it never ran.
    std::thread::sleep(Duration::from_secs(6));
    assert_eq!(git.staged(), "", "the index is as it was");
    nothing_ran_here(&here);
}

/// `r i` on a host: the list is written there atomically through the files service and
/// `git rebase -i` runs there with it; a link at the list's name is not written through.
// spec: platform/remote-files#R202, platform/remote-files#R199
#[test]
fn an_interactive_rebase_on_a_host_writes_its_list_there() {
    crate::init();
    let host = Host::start("vcrebase");
    let Some(git) = HostGit::start(&host, "") else {
        return;
    };
    git.commit("a.txt", "a\n", "Base");
    git.commit("b.txt", "b\n", "Add b");
    git.commit("c.txt", "c\n", "Add c");
    // From "Add b": it and "Add c" are listed, onto "Base".
    let from = git.run(&["rev-parse", "HEAD~1"]).trim().to_owned();
    let (mut ed, woken, here) = app_editor(&host);
    let _status = remote_status(&mut ed, &woken, "/ssh:devbox:~/repo/a.txt", "Head:");
    goto(&mut ed, "Head:");
    keys(&mut ed, "r i");
    assert!(ed.minibuffer().is_some(), "{:?}", ed.message());
    answer(&mut ed, &from);
    assert!(
        until(&mut ed, &woken, |ed| ed
            .buffer_name(ed.current_buffer())
            .is_some_and(|n| n.starts_with("git-rebase-todo"))),
        "{:?}",
        ed.message()
    );
    let list = ed.current_buffer();
    assert!(text(&ed, list).contains("Add b"), "{}", text(&ed, list));

    // A link planted at the list's name: refused, the list stays open.
    std::os::unix::fs::symlink("/tmp/elsewhere", git.repo.join(".git/EDOM_REBASE_TODO")).unwrap();
    goto(&mut ed, "Add b");
    keys(&mut ed, "d");
    keys(&mut ed, "Z Z");
    assert!(
        until(&mut ed, &woken, |ed| ed
            .message()
            .is_some_and(|m| m.contains("is a link"))),
        "{:?}",
        ed.message()
    );
    assert!(ed.buffer(list).is_some(), "the list stays open");
    std::fs::remove_file(git.repo.join(".git/EDOM_REBASE_TODO")).unwrap();

    keys(&mut ed, "Z Z");
    assert!(
        until(&mut ed, &woken, |_| git.run(&["log", "--format=%s"])
            == "Add c\nBase\n"),
        "{:?}\n{}",
        ed.message(),
        git.run(&["log", "--format=%s"])
    );
    assert_eq!(
        git.run(&["log", "--format=%s"]),
        "Add c\nBase\n",
        "{}",
        git.run(&["status"])
    );
    assert!(ed.buffer(list).is_none());
    assert!(git.left().is_empty(), "{:?}", git.left());
    nothing_ran_here(&here);
}

/// A rebase stopped on the host is seen there (the status says so), and `r e` reads the
/// rest of its list there and writes it back there.
// spec: platform/remote-files#R202
#[test]
fn a_running_rebase_on_a_host_is_seen_and_its_list_edited_there() {
    crate::init();
    let host = Host::start("vcrebasing");
    let Some(git) = HostGit::start(&host, "") else {
        return;
    };
    git.commit("a.txt", "a\n", "Base");
    git.commit("b.txt", "b\n", "Add b");
    git.commit("c.txt", "c\n", "Add c");
    // Stopped at the first commit, `edit`, with `pick` of the second left.
    let editor = host.path("/seq.sh");
    std::fs::write(
        &editor,
        "#!/bin/sh\nsed '1s/^pick/edit/' \"$1\" > \"$1.new\" && mv \"$1.new\" \"$1\"\n",
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&editor, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let out = std::process::Command::new(&git.git)
        .args(["rebase", "-i", "HEAD~2"])
        .current_dir(&git.repo)
        .envs(GIT_ENV)
        .env("GIT_SEQUENCE_EDITOR", &editor)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(git.repo.join(".git/rebase-merge").is_dir());
    let (mut ed, woken, here) = app_editor(&host);
    let status = remote_status(&mut ed, &woken, "/ssh:devbox:~/repo/a.txt", "Head:");
    assert!(
        until(&mut ed, &woken, |ed| text(ed, status).contains("Rebasing")
            && text(ed, status).contains("Add c")),
        "{}",
        text(&ed, status)
    );
    ed.run_command_with_args("magit-rebase-edit", None, Vec::new());
    assert!(
        until(&mut ed, &woken, |ed| ed
            .buffer_name(ed.current_buffer())
            .is_some_and(|n| n.starts_with("git-rebase-todo"))),
        "{:?}",
        ed.message()
    );
    let list = ed.current_buffer();
    assert!(text(&ed, list).contains("Add c"), "{}", text(&ed, list));
    goto(&mut ed, "Add c");
    keys(&mut ed, "d");
    keys(&mut ed, "Z Z");
    let todo = git.repo.join(".git/rebase-merge/git-rebase-todo");
    assert!(
        until(&mut ed, &woken, |_| std::fs::read_to_string(&todo)
            .unwrap_or_default()
            .starts_with("drop ")),
        "{:?}\n{}",
        ed.message(),
        std::fs::read_to_string(&todo).unwrap_or_default()
    );
    assert!(git.left().is_empty(), "{:?}", git.left());
    nothing_ran_here(&here);
}

/// `RET` on a hunk's line of a repository on a host visits the file there at that line,
/// once its text has come.
// spec: platform/remote-files#R201, packages/vc#R80
#[test]
fn ret_on_a_hunk_visits_a_hosts_file_at_its_line() {
    crate::init();
    let host = Host::start("vcvisit");
    let Some(git) = HostGit::start(&host, "") else {
        return;
    };
    git.commit("a.txt", TEN, "Ten");
    git.commit("README", "read me\n", "Readme");
    git.write("a.txt", TEN_CHANGED);
    let (mut ed, woken, here) = app_editor(&host);
    let status = remote_status(&mut ed, &woken, "/ssh:devbox:~/repo/README", "a.txt");
    goto(&mut ed, "a.txt");
    keys(&mut ed, "TAB");
    goto(&mut ed, "+ten");
    keys(&mut ed, "RET");
    assert!(
        until(&mut ed, &woken, |ed| ed.current_buffer() != status
            && loaded(ed, ed.current_buffer())),
        "{:?}",
        ed.message()
    );
    let file = ed.current_buffer();
    assert_eq!(text(&ed, file), TEN_CHANGED);
    let b = ed.buffer(file).unwrap();
    assert_eq!(b.line_of(b.point()), 9, "point on the tenth line");
    nothing_ran_here(&here);
}

/// majutsu's ignore in a workspace on a host appends to the `.gitignore` there.
// spec: platform/remote-files#R202
#[test]
fn majutsus_ignore_on_a_host_writes_the_hosts_gitignore() {
    crate::init();
    let host = Host::start("jjignore");
    std::fs::create_dir_all(host.path("/home/me/repo/.jj")).unwrap();
    host.write("/home/me/repo/a.txt", "a\n");
    host.write("/home/me/repo/.gitignore", "target\n");
    host.program("jj", "exit 0");
    let (mut ed, woken, here) = app_editor(&host);
    let buffer = open(&mut ed, &woken, "/ssh:devbox:~/repo/a.txt");
    ed.trust_directory(Path::new(REPO), false).unwrap();
    ed.run_command_with_args("majutsu-log", None, Vec::new());
    assert!(
        until(&mut ed, &woken, |ed| ed.current_buffer() != buffer),
        "{:?}",
        ed.message()
    );
    ed.run_command_with_args("majutsu-ignore", None, Vec::new());
    assert!(ed.minibuffer().is_some(), "{:?}", ed.message());
    answer(&mut ed, "*.log");
    assert!(
        until(&mut ed, &woken, |_| host.read("/home/me/repo/.gitignore")
            == "target\n*.log\n"),
        "{:?} {:?}",
        ed.message(),
        host.read("/home/me/repo/.gitignore")
    );
    nothing_ran_here(&here);
}
