use std::path::{Path, PathBuf};
use std::process::Command;

fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repository root resolves")
}

fn git(args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(repository_root())
        .args(args)
        .output()
        .expect("git is available");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("git output is UTF-8")
        .trim()
        .to_owned()
}

fn help_command_names() -> Vec<String> {
    let output = Command::new(env!("CARGO_BIN_EXE_stellwerk"))
        .arg("--help")
        .output()
        .expect("stellwerk --help runs");
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).expect("help is UTF-8");
    let mut names = Vec::new();
    let mut in_commands = false;
    for line in help.lines() {
        if line == "Commands:" {
            in_commands = true;
            continue;
        }
        if !in_commands {
            continue;
        }
        if line.is_empty() {
            break;
        }
        if let Some(rest) = line.strip_prefix("  ") {
            if !rest.starts_with(' ') {
                if let Some(name) = rest.split_whitespace().next() {
                    names.push(name.to_owned());
                }
            }
        }
    }
    assert!(names.contains(&"completions".to_owned()));
    names
}

#[test]
fn version_prints_package_version_and_git_sha() {
    let sha = git(&["rev-parse", "--short=12", "HEAD"]);
    let expected = format!("stellwerk {} (git {sha})", env!("CARGO_PKG_VERSION"));
    for flag in ["--version", "-V"] {
        let output = Command::new(env!("CARGO_BIN_EXE_stellwerk"))
            .arg(flag)
            .output()
            .expect("stellwerk version runs");
        assert!(output.status.success(), "{flag} failed");
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), expected);
    }
}

#[test]
fn completions_cover_every_live_command_and_hide_internal_flags() {
    let commands = help_command_names();
    let scripts = [
        ("bash", "complete -F _stellwerk stellwerk"),
        ("zsh", "#compdef stellwerk"),
        ("fish", "complete -c stellwerk"),
        (
            "powershell",
            "Register-ArgumentCompleter -Native -CommandName stellwerk",
        ),
    ];
    for (shell, marker) in scripts {
        let output = Command::new(env!("CARGO_BIN_EXE_stellwerk"))
            .args(["completions", shell])
            .output()
            .expect("stellwerk completions runs");
        assert!(
            output.status.success(),
            "completions {shell} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let script = String::from_utf8(output.stdout).expect("completion script is UTF-8");
        assert!(script.contains(marker), "{shell} marker missing");
        let version_marker = if shell == "fish" {
            "-l version"
        } else {
            "--version"
        };
        assert!(script.contains(version_marker), "{shell} omits version");
        for command in &commands {
            assert!(
                script.contains(command),
                "{shell} completion omits command {command}"
            );
        }
        assert!(
            !script.contains("run-id") && !script.contains("run-root"),
            "{shell} completion leaked hidden flags"
        );
    }
}

#[test]
fn completions_reject_an_unknown_shell() {
    let output = Command::new(env!("CARGO_BIN_EXE_stellwerk"))
        .args(["completions", "nushell"])
        .output()
        .expect("stellwerk completions runs");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("invalid value"), "{stderr}");
    assert!(stderr.contains("bash"), "{stderr}");
    assert!(stderr.contains("powershell"), "{stderr}");
}
