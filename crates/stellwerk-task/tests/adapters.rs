//! F-03: worker adapter boundary — declared capabilities and explicit refusal states.
//!
//! Pi adapter wraps the existing engine surface; fake adapter works offline without
//! spawning. Unoffered capabilities are `Unsupported`, and an unselected adapter is
//! `Unclassified` rather than a silently allowed default.

use std::process::Command;
use std::time::Duration;

use stellwerk_task::m5::worker_adapter::{
    AdapterSelection, AdapterState, FakeAdapter, PiAdapter, WorkerAdapter, CAPABILITY_PROBE,
    CAPABILITY_SESSION, FAKE_ADAPTER, PI_ADAPTER,
};
use stellwerk_task::m5::FixtureEngine;

fn pi() -> PiAdapter<FixtureEngine> {
    PiAdapter::new(FixtureEngine::new("/bin/true"))
}

#[test]
fn pi_adapter_declares_only_the_existing_probe_and_session_surface() {
    let adapter = pi();
    assert_eq!(adapter.name(), PI_ADAPTER);
    assert_eq!(
        adapter.capabilities(),
        &[CAPABILITY_PROBE, CAPABILITY_SESSION]
    );
    assert_eq!(
        adapter.capability(CAPABILITY_PROBE),
        AdapterState::Supported
    );
    assert_eq!(
        adapter.capability(CAPABILITY_SESSION),
        AdapterState::Supported
    );
}

#[test]
fn fake_adapter_is_offline_and_runs_a_job_without_spawning() {
    let marker = std::env::temp_dir().join(format!(
        "stellwerk-fake-adapter-{}.marker",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&marker);
    let adapter = FakeAdapter::new();
    assert_eq!(adapter.name(), FAKE_ADAPTER);
    assert_eq!(
        adapter.capabilities(),
        &[CAPABILITY_PROBE, CAPABILITY_SESSION]
    );
    let report = adapter.probe().expect("fake probe");
    assert!(report.is_available());
    assert!(report.reason().contains("offline"));

    let mut launch = Command::new("/bin/touch");
    launch.arg(&marker);
    launch.arg("job");
    let outcome = adapter
        .session(launch, Duration::from_millis(50))
        .expect("fake session");
    assert_eq!(outcome.code, Some(0));
    assert!(outcome.stdout.contains(FAKE_ADAPTER));
    assert!(outcome.stdout.contains("/bin/touch"));
    assert!(outcome.stdout.contains("job"));
    assert!(outcome.stderr.is_empty());
    assert!(!marker.exists(), "fake adapter must not spawn the command");
}

#[test]
fn unsupported_capability_is_named_by_its_adapter() {
    let adapter = pi();
    let state = adapter.capability("cancel");
    assert_eq!(
        state,
        AdapterState::Unsupported {
            adapter: PI_ADAPTER,
            capability: "cancel".to_owned(),
        }
    );
    let fake = FakeAdapter::new();
    assert!(matches!(
        fake.capability("attach-plugin"),
        AdapterState::Unsupported {
            adapter: FAKE_ADAPTER,
            ..
        }
    ));
}

#[test]
fn no_adapter_selected_is_unclassified_not_supported() {
    let state = AdapterSelection::Unclassified.capability(CAPABILITY_PROBE);
    assert_eq!(state, AdapterState::Unclassified);
    let selected = AdapterSelection::Selected(&FakeAdapter::new());
    assert_eq!(selected.capability("not-offered"), {
        AdapterState::Unsupported {
            adapter: FAKE_ADAPTER,
            capability: "not-offered".to_owned(),
        }
    });
}
