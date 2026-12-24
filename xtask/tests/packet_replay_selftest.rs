//! Self-tests for packet-file parsers`packet-08`).
//!
//! Each test takes an known input and checks for a known output. This is the point.
//! Tool: Three previous false positives emerged from conveyor belts assembled at a moment — they didn't catch their own bug because they didn't have a benchmark.
//! Tests don't run any acceptance commands: this package only parses.
//!
//! Tests don't run any acceptance commands: this package only parses.

use std::path::{Path, PathBuf};
use std::process::Command;

fn script() -> PathBuf {
    // `xtask` lies at the root of the repository, not in `crates/`, so
    // go up to the next level, not two: the extra `parent` led the path
    // outside the workspace, and the script was not present when a real file existed.
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("root workspace")
        .join("scripts/packet_replay.py")
}

fn run(args: &[&str]) -> (String, String, bool) {
    let out = Command::new("python3")
        .arg(script())
        .args(args)
        .output()
        .expect("The script should run.");
    (
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
        out.status.success(),
    )
}

fn fixture() -> PathBuf {
    // The directory for each test should be named after the stream name provided by Cargo.
    // The common directory would mean that tests running in parallel would delete each other's fixtures during the run.
    // As "the script works, but three tests fail", when the correct output is produced when running individually.
    // The minimum package: everything that the parser is supposed to extract.
    let tag = std::thread::current()
        .name()
        .unwrap_or("unnamed")
        .replace("::", "-");
    let dir = std::env::temp_dir().join(format!("stellwerk-replay-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    let plans = dir.join(".sisyphus/plans");
    std::fs::create_dir_all(&plans).expect("The fixture directory.");
    dir
}

/// The minimum package: everything that the parser is supposed to extract.
fn write_packet(dir: &Path, milestone: &str, name: &str, body: &str) {
    let p = dir.join(format!(".sisyphus/plans/{milestone}")).join(name);
    std::fs::create_dir_all(p.parent().unwrap()).expect("milestone dir");
    std::fs::write(&p, body).expect("The package is listed.");
}

/// 1. One-liner `test: cargo test …` is broken.
#[test]
fn single_line_test_field_is_parsed() {
    let dir = fixture();
    write_packet(
        &dir,
        "M1",
        "packet-01.md",
        "# packet-01\nplan_id: M1\nGoal: GREEN - implement X.\ntest: cargo test -p stellwerk-core --test task_lifecycle\nforbidden: [cut]\n",
    );
    let (stdout, _, ok) = run(&["inventory", "--root", dir.to_str().unwrap()]);
    assert!(ok, "The inventory should be built: {}", stdout);
    assert!(stdout.contains("PARSED"), "Expected PARSED: {}", stdout);
    assert!(
        stdout.contains("task_lifecycle"),
        "The command should be extracted: {}",
        stdout
    );
}

/// 2. Command, wrapped in backticks, is broken.
#[test]
fn backticked_command_is_parsed() {
    let dir = fixture();
    write_packet(
        &dir,
        "M1",
        "packet-02.md",
        "# packet-02\ngoal: GREEN\ntest: `cargo test -p stellwerk-store --test task_crud`\n",
    );
    let (stdout, _, ok) = run(&["inventory", "--root", dir.to_str().unwrap()]);
    assert!(ok, "{}", stdout);
    assert!(
        stdout.contains("task_crud"),
        "Backticks should be removed: {}",
        stdout
    );
    assert!(
        !stdout.contains('`'),
        "Backticks should not appear in the value."
    );
}

/// 3. Word `test` in prose and in code block is not considered.
///    This is the main protection against false triggering: search for a field by the input word.
///    "test" means to find it in any phrase like "run this test".
#[test]
fn prose_and_code_block_mentions_are_not_fields() {
    let dir = fixture();
    write_packet(
        &dir,
        "M1",
        "packet-03.md",
        "# packet-03\ngoal: GREEN\n  Run this test first, then test: not a field\n\n```text\ntest: cargo test --features x\n```\n  And again, test outside the field\n",
    );
    let (stdout, _, ok) = run(&["inventory", "--root", dir.to_str().unwrap()]);
    assert!(ok, "{}", stdout);
    assert!(
        stdout.contains("NO_COMMAND"),
        "None of the mentions should be a field — expected NO_COMMAND: {}",
        stdout
    );
    assert!(
        !stdout.contains("features"),
        "The command from the code block should not be extracted: {}",
        stdout
    );
}

/// 4. The package without `test:` → NO_COMMAND.
#[test]
fn packet_without_test_field_is_no_command() {
    let dir = fixture();
    write_packet(&dir, "M1", "packet-04.md", "# packet-04\nGoal: only goal\n");
    let (stdout, _, ok) = run(&["inventory", "--root", dir.to_str().unwrap()]);
    assert!(ok, "{}", stdout);
    assert!(
        stdout.contains("NO_COMMAND"),
        "Expected NO_COMMAND: {}",
        stdout
    );
}

/// 5. `_archive/` does not bypass.
#[test]
fn archive_is_not_scanned() {
    let dir = fixture();
    write_packet(
        &dir,
        "M1",
        "packet-05.md",
        "# packet-05\nGoal: live\ntest: cargo test -p stellwerk-core\n",
    );
    let archived = dir.join(".sisyphus/plans/M1/_archive/packet-99.md");
    std::fs::create_dir_all(archived.parent().unwrap()).unwrap();
    std::fs::write(
        &archived,
        "# packet-99\ntest: cargo test --features archived_marker\n",
    )
    .unwrap();

    let (stdout, _, ok) = run(&["inventory", "--root", dir.to_str().unwrap()]);
    assert!(ok, "{}", stdout);
    assert!(
        !stdout.contains("archived_marker"),
        "_archive must be skipped: {}",
        stdout
    );
    assert!(
        !stdout.contains("packet-99"),
        "_archive should not be included in the count: {}",
        stdout
    );
}

/// 6. `.omo/plans/` bypassing is a mirror, not the truth source.
#[test]
fn omo_mirror_is_not_scanned() {
    let dir = fixture();
    write_packet(
        &dir,
        "M1",
        "packet-06.md",
        "# packet-06\nGoal: canon\ntest: cargo test -p stellwerk-core\n",
    );
    let mirror = dir.join(".omo/plans/M1/packet-06.md");
    std::fs::create_dir_all(mirror.parent().unwrap()).unwrap();
    std::fs::write(
        &mirror,
        "# packet-06\ntest: cargo test --features omo_marker\n",
    )
    .unwrap();

    let (stdout, _, ok) = run(&["inventory", "--root", dir.to_str().unwrap()]);
    assert!(ok, "{}", stdout);
    assert!(
        !stdout.contains("omo_marker"),
        "mirror .omo/plans should be ignored: {}",
        stdout
    );
}

/// 7. The cut name is retained entirely. Exactly the case that led to the false
///    find of M1: `cut -c1:44` turned `workspace_policy` into `workspace`.
#[test]
fn long_target_name_is_not_truncated() {
    let dir = fixture();
    let long = "cargo test -p stellwerk-core --test workspace_policy_routing_extended";
    write_packet(
        &dir,
        "M1",
        "packet-07.md",
        &format!("# packet-07\ngoal: long name\ntest: {long}\n"),
    );
    let (stdout, _, ok) = run(&["inventory", "--root", dir.to_str().unwrap()]);
    assert!(ok, "{}", stdout);
    assert!(
        stdout.contains("workspace_policy_routing_extended"),
        "name should be saved completely: {}",
        stdout
    );
    assert!(
        !stdout.contains("workspace_policy\n"),
        "tail of the name should not be lost when printing: {}",
        stdout
    );
}

/// The tool does not use. `cut`Shell word splitting and zsh globbing.
///    It is checked by reading the source code, not by declaring: forbidden in the code.
///    It is caught only this way.
#[test]
fn source_uses_no_cut_and_no_shell() {
    let src = std::fs::read_to_string(script()).expect("source is read");
    for banned in ["cut ", "|cut", "| cut", "shell=True", "eval(", "os.system"] {
        assert!(
            !src.contains(banned),
            "forbidden input `{banned}` in the source, tool"
        );
    }
}

/// Numbers are printed from calculated, not substituted: the output should be the result.
///    Reflect content of fixture, not orientations of the blueprint.
#[test]
fn counts_match_fixture_not_brief_heuristics() {
    let dir = fixture();
    for i in 1..=3 {
        write_packet(
            &dir,
            "M1",
            &format!("packet-1{i}.md"),
            "# packet\ngoal: g\ntest: cargo test -p stellwerk-core\n",
        );
    }
    write_packet(
        &dir,
        "M2",
        "packet-01.md",
        "# packet\ngoal: without command\n",
    );

    let (stdout, _, ok) = run(&["inventory", "--root", dir.to_str().unwrap()]);
    assert!(ok, "{}", stdout);
    assert!(
        stdout.contains("PARSED=3"),
        "three packages with command: {}",
        stdout
    );
    assert!(
        stdout.contains("NO_COMMAND=1"),
        "one without command: {}",
        stdout
    );
    assert!(
        !stdout.contains("96") && !stdout.contains("89"),
        "The outline should not appear in the output: {}",
        stdout
    );
}

/// M1 and M3 packages are not filtered — scanned as all others.
#[test]
fn m1_and_m3_packets_are_not_filtered() {
    let dir = fixture();
    write_packet(
        &dir,
        "M1",
        "packet-05.md",
        "# packet-05\ngoal: M1 package\ntest: cargo test -p stellwerk-core --test m1_case\n",
    );
    write_packet(
        &dir,
        "M3",
        "packet-01.md",
        "# packet-01\ngoal: M3 package\ntest: cargo test -p stellwerk-store --test m3_case\n",
    );

    let (stdout, _, ok) = run(&["inventory", "--root", dir.to_str().unwrap()]);
    assert!(ok, "The inventory should be built: {}", stdout);
    assert!(
        stdout.contains("m1_case"),
        "M1/packet-05 should be in inventory: {}",
        stdout
    );
    assert!(
        stdout.contains("m3_case"),
        "M3/packet-01 should be in inventory: {}",
        stdout
    );
}
