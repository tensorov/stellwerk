//! Specification N2-00c: channel model — Unix socket, received only for reading.
//!
//! The network is not opened. `--unshare-net` It remains in place. The socket is in the writable tree.
//! It is rejected until the agent starts — otherwise, it would have blocked the socket by binding the working copy.
//! The absence of a socket is a separate refusal, not a silent "channel is allowed".
//! It is not a silent "channel is allowed".

use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use stellwerk_task::m5::sandbox_bwrap::{Sandbox, SandboxError};

/// The sandbox window is larger than the budget: "window is over" and "budget is over" are different refusals.
const WINDOW: Duration = Duration::from_secs(60);
/// The budget is for one run.
const BUDGET: Duration = Duration::from_secs(30);
/// The writer: the refusal comes before the start, and the marker proves it.
const TOUCH: [&str; 2] = ["/usr/bin/touch", "/bin/touch"];

/// System directories are only readable. `/lib` - for the interpreter, `/usr` - for `python3`.
fn system_dirs() -> Vec<PathBuf> {
    ["/usr", "/bin", "/lib", "/lib64", "/etc"]
        .iter()
        .map(|p| PathBuf::from(*p))
        .filter(|p| p.is_dir())
        .collect()
}

/// The Rust software project: the path outside the sandbox will not run at all.
fn in_system(names: &[&str]) -> PathBuf {
    let mut candidates = names.iter().map(|p| PathBuf::from(*p));
    let found = candidates.find(|p| p.is_file());
    found.unwrap_or_else(|| panic!("There is no one of them. {names:?}"))
}

fn str_of(path: &Path) -> &str {
    path.to_str().expect("The path from temp_dir is valid")
}

fn fixture_root(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("sw-n2c-{tag}-{}", std::process::id()))
}

fn sandbox_at(root: &Path) -> Sandbox {
    Sandbox {
        work: root.join("work"),
        tmp: root.join("tmp"),
        read_only: system_dirs(),
        window: WINDOW,
    }
}

/// Fixture catalogs: working copy, snapshot, and **hosted** socket catalog. The socket is
/// `work`/`tmp` writable, so the hosted catalog is nearby and separate.
fn fixture(tag: &str) -> (PathBuf, Sandbox, PathBuf) {
    let root = fixture_root(tag);
    let (work, tmp, host) = (root.join("work"), root.join("tmp"), root.join("host"));
    for dir in [&work, &tmp, &host] {
        fs::create_dir_all(dir).expect("The fixture directory has been created.");
    }
    (root.clone(), sandbox_at(&root), host)
}

/// socket is one. `--ro-bind` There are still two directories that can be written to.
#[test]
fn socket_seam_keeps_unshare_net_and_binds_read_only() {
    let (_root, sandbox, host) = fixture("argv");
    let socket = host.join("m.sock");
    let _listener = UnixListener::bind(&socket).expect("The host listens on a socket.");

    let cmd = sandbox
        .command_with_socket(
            &sandbox.work,
            &in_system(&["/usr/bin/true", "/bin/true"]),
            &[],
            BUDGET,
            Some(&socket),
        )
        .expect("A socket outside the writable tree is allowed to run.");
    let argv: Vec<String> = cmd
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let dump = format!("{argv:?}");
    let sock = str_of(&socket);

    // There are no networks here; beyond that, "no network" cannot be expressed.
    assert!(argv.contains(&"--unshare-net".to_owned()), "{dump}");
    // The socket is delivered by exactly one ro-bind, the source and destination are the same.
    assert!(
        argv.windows(3)
            .any(|w| w[0] == "--ro-bind" && w[1] == sock && w[2] == sock),
        "{dump}"
    );
    // It did not become a writeable socket: `--bind` There is no socket on it.
    assert!(
        !argv.windows(3).any(|w| w[0] == "--bind" && w[1] == sock),
        "{dump}"
    ); // The channel does not expand the record: still exactly two recorded directories.
    assert_eq!(argv.iter().filter(|a| *a == "--bind").count(), 2, "{dump}");
}

/// 2. The socket in `work`/`tmp` overlaps with the bind of the tree and replaced by the agent — refusal until start.
#[test]
fn a_socket_inside_the_writable_tree_is_refused_before_launch() {
    let (_root, sandbox, _host) = fixture("inside");
    for dir in [sandbox.work.clone(), sandbox.tmp.clone()] {
        let inside = dir.join("m.sock");
        // Real socket: the refusal must be checked, not for the absence of a file.
        let _listener = UnixListener::bind(&inside).expect("A socket created.");
        let marker = sandbox.work.join("marker");
        let args = [str_of(&marker)];
        let refused = sandbox.command_with_socket(
            &sandbox.work,
            &in_system(&TOUCH),
            &args,
            BUDGET,
            Some(&inside),
        );
        match refused {
            Err(SandboxError::SocketInside { path }) => assert_eq!(path, inside),
            other => panic!("A socket in the writable tree is refused, not. {other:?}"),
        }
        // Marker would create a process that didn't exist: refusal came before `spawn`.
        assert!(!marker.exists());
    }
}

/// 3 (Law 6): "not read" — not "socket is missing". The parent file gives `ENOTDIR`
/// independently of the user's permissions, so the difference is checked on any machine.
#[test]
fn an_unreadable_socket_path_is_not_reported_as_absent() {
    let (root, sandbox, _host) = fixture("unreadable");
    let blocker = root.join("host").join("blocker");
    fs::write(&blocker, b"not a directory").expect("A file-blocker is written.");
    let path = blocker.join("m.sock");
    let refused =
        sandbox.command_with_socket(&sandbox.work, &in_system(&TOUCH), &[], BUDGET, Some(&path));
    match refused {
        Err(SandboxError::SocketUnreadable {
            path: refused_path, ..
        }) => assert_eq!(refused_path, path),
        other => panic!("An unreadable path. `SocketUnreadable`, but not {other:?}"),
    }
}

/// 3 (Law 6): "socket is missing" and "this is not a socket" — different states, and neither of them `Ok`.
#[test]
fn an_absent_socket_is_absent_not_allowed() {
    let (root, sandbox, _host) = fixture("absent");
    let missing = root.join("host").join("nope.sock");
    let refused = sandbox.command_with_socket(
        &sandbox.work,
        &in_system(&TOUCH),
        &[],
        BUDGET,
        Some(&missing),
    );
    match refused {
        Err(SandboxError::SocketMissing { path }) => assert_eq!(path, missing),
        other => panic!("A missing socket. `SocketMissing`, but not {other:?}"),
    }

    // A symlink to a real socket also refuses: `symlink_metadata` sees the link, not the socket.
    let real = root.join("host").join("real.sock");
    let _listener = UnixListener::bind(&real).expect("A socket created.");
    let link = root.join("host").join("link.sock");
    std::os::unix::fs::symlink(&real, &link).expect("A link has been created.");
    let refused =
        sandbox.command_with_socket(&sandbox.work, &in_system(&TOUCH), &[], BUDGET, Some(&link));
    match refused {
        Err(SandboxError::SocketNotSocket { path }) => assert_eq!(path, link),
        other => panic!("socket link — `SocketNotSocket`, but not {other:?}"),
    }

    let plain = root.join("host").join("plain.txt");
    fs::write(&plain, b"not a socket").expect("file written");
    let refused =
        sandbox.command_with_socket(&sandbox.work, &in_system(&TOUCH), &[], BUDGET, Some(&plain));
    match refused {
        Err(SandboxError::SocketNotSocket { path }) => assert_eq!(path, plain),
        other => panic!("regular file — `SocketNotSocket`, but not {other:?}"),
    }
}

/// 4: The channel works truly and without a network. The client is inside. `bwrap` sends `PING`,
/// host responds `PONG`If the socket wasn't mounted, the client wouldn't connect.
#[test]
fn a_sandboxed_client_reaches_the_host_socket_without_network() {
    let (_root, sandbox, host) = fixture("roundtrip");
    let socket = host.join("m.sock");
    let listener = UnixListener::bind(&socket).expect("The host listens on a socket.");
    listener
        .set_nonblocking(true)
        .expect("non-blocking accept for deadline");

    let script = "import socket,sys\n\
                  s=socket.socket(socket.AF_UNIX,socket.SOCK_STREAM)\n\
                  s.connect(sys.argv[1])\n\
                  s.sendall(b'PING')\n\
                  print(s.recv(4).decode())\n";
    let mut cmd = sandbox
        .command_with_socket(
            &sandbox.work,
            &in_system(&["/usr/bin/python3", "/bin/python3"]),
            &["-c", script, str_of(&socket)],
            BUDGET,
            Some(&socket),
        )
        .expect("socket outside the recorded tree");
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let child = cmd.spawn().expect("client running in sandbox");

    let mut stream = accept_by(&listener, Duration::from_secs(20));
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read deadline");
    let mut ping = [0u8; 4];
    stream.read_exact(&mut ping).expect("client sends PING");
    assert_eq!(&ping, b"PING");
    stream.write_all(b"PONG").expect("Response recorded.");

    let out = child.wait_with_output().expect("client terminated");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stdout={stdout} stderr={stderr}");
    assert!(stdout.contains("PONG"), "stdout={stdout} stderr={stderr}");
}

/// Deadline instead of infinite `accept`: A failing test is indistinguishable from "the channel isn't working".
fn accept_by(listener: &UnixListener, limit: Duration) -> UnixStream {
    let deadline = Instant::now() + limit;
    loop {
        match listener.accept() {
            Ok((stream, _)) => return stream,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    Instant::now() < deadline,
                    "client in sandbox did not connect after {limit:?}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => panic!("accept: {e}"),
        }
    }
}
