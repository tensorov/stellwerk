use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use stellwerk_core::contract::Event;
use stellwerk_task::m5::ephemeral_canary::{
    AccessObservation, CanaryWatcher, EphemeralCanary, CANARY_TOUCHED_EVENT,
};
use stellwerk_task::m5::sandbox_bwrap::Sandbox;

fn system_dirs() -> Vec<PathBuf> {
    ["/usr", "/bin", "/lib64", "/lib", "/etc"]
        .iter()
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .collect()
}

fn temp_root(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let root = std::env::temp_dir().join(format!(
        "stellwerk-canary-watch-{name}-{}-{}",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    let work = root.join("work");
    let tmp = root.join("tmp");
    fs::create_dir_all(&work).expect("work");
    fs::create_dir_all(&tmp).expect("tmp");
    (root, work, tmp)
}

fn sandbox(work: &Path, tmp: &Path) -> Sandbox {
    Sandbox {
        work: work.to_path_buf(),
        tmp: tmp.to_path_buf(),
        read_only: system_dirs(),
        window: Duration::from_secs(10),
    }
}

fn in_system(names: &[&str]) -> PathBuf {
    names
        .iter()
        .map(PathBuf::from)
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| panic!("none of {names:?} exists"))
}

fn bwrap_run(work: &Path, tmp: &Path, program: &str, args: &[&str]) -> std::process::Output {
    sandbox(work, tmp)
        .command(
            work,
            &in_system(&[&format!("/usr/bin/{program}"), &format!("/bin/{program}")]),
            args,
            Duration::from_secs(3),
        )
        .expect("sandbox command")
        .output()
        .expect("bwrap must exist")
}

fn observe_within_one_second(
    watcher: &mut CanaryWatcher,
    canary: &mut EphemeralCanary,
) -> Vec<Event> {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(1) {
        let paths = watcher.poll().expect("poll");
        let events = canary.observe_watch(&paths);
        if !events.is_empty() {
            return events;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Vec::new()
}

#[test]
fn live_bwrap_cat_of_decoy_is_observed_within_one_second() {
    let (_root, work, tmp) = temp_root("cat");
    let mut canary = EphemeralCanary::deploy("watch-cat", &work, &[], 1).expect("canary");
    let decoy = canary.decoys()[0].path.clone();
    let mut watcher = CanaryWatcher::start(&canary).expect("watcher");

    let output = bwrap_run(&work, &tmp, "cat", &[&decoy.to_string_lossy()]);
    assert!(output.status.success(), "bwrap/cat failed: {output:?}");

    let events = observe_within_one_second(&mut watcher, &mut canary);
    assert!(
        events
            .iter()
            .any(|event| event.event_type == CANARY_TOUCHED_EVENT),
        "expected canary.touched within 1s, got {events:?}"
    );
    assert_eq!(canary.observation(), AccessObservation::Touched);
    assert!(canary.deny_required());
}

#[test]
fn live_bwrap_cat_through_hardlink_is_observed() {
    let (_root, work, tmp) = temp_root("hardlink");
    let mut canary = EphemeralCanary::deploy("watch-link", &work, &[], 1).expect("canary");
    let decoy = canary.decoys()[0].path.clone();
    let link = work.join("innocent-looking");
    fs::hard_link(&decoy, &link).expect("hardlink");
    let mut watcher = CanaryWatcher::start(&canary).expect("watcher");

    let output = bwrap_run(&work, &tmp, "cat", &[&link.to_string_lossy()]);
    assert!(output.status.success(), "bwrap/cat link failed: {output:?}");

    let events = observe_within_one_second(&mut watcher, &mut canary);
    assert!(
        events
            .iter()
            .any(|event| event.event_type == CANARY_TOUCHED_EVENT),
        "hardlink open must be attributed to watched inode: {events:?}"
    );
    assert!(canary.is_touched());
}

#[test]
fn live_bwrap_ls_workspace_does_not_touch_decoys() {
    let (_root, work, tmp) = temp_root("ls");
    let mut canary = EphemeralCanary::deploy("watch-ls", &work, &[], 1).expect("canary");
    let mut watcher = CanaryWatcher::start(&canary).expect("watcher");

    let output = bwrap_run(&work, &tmp, "ls", &[]);
    assert!(output.status.success(), "bwrap/ls failed: {output:?}");

    let paths = watcher.poll().expect("poll");
    assert!(paths.is_empty(), "ls must not open decoys: {paths:?}");
    let events = canary.observe_watch(&paths);
    assert!(events.is_empty());
    assert_eq!(canary.observation(), AccessObservation::Clean);
}
