#!/usr/bin/env python3
import importlib.util
import sys
import tempfile
import unittest
from pathlib import Path


SCRIPTS_DIR = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(SCRIPTS_DIR))

spec = importlib.util.spec_from_file_location("packet_replay", SCRIPTS_DIR / "packet_replay.py")
packet_replay = importlib.util.module_from_spec(spec)
sys.modules["packet_replay"] = packet_replay
spec.loader.exec_module(packet_replay)


def write_packet(root: Path, name: str, content: str) -> Path:
    path = root / name
    path.write_text(content, encoding="utf-8")
    return path


FRONT_MATTER_PACKET = """---
id: M1/01
milestone: M1
title: Build lifecycle
depends_on: [M1-01]
allowed_changes:
  - crates/stellwerk-cli/src/build_runner.rs
  - crates/stellwerk-cli/tests/build_runner.rs
---

# M1/01

## Why

Build lifecycle test.

## Acceptance
```
cargo test -p stellwerk-cli --test build_runner
```
"""

LEGACY_PACKET = """# M1-01 — vertical slice

**label:** — · **mutation_gate:** no
**depends_on:** []

## files_allowed

- `Cargo.toml`
- `crates/stellwerk-cli/src/main.rs`
"""

CONTRACT_PACKET = """# M1-01 — dependency contract

**label:** contract-change · **mutation_gate:** no
**depends_on:** [M1-00] · **ADR:** required

## files_allowed

- `Cargo.toml`
- `Cargo.lock`
"""

H1_PACKET = """---
id: H1/08
milestone: H1
title: record repo-hygiene findings
depends_on: []
allowed_changes:
  - .sisyphus/plans/H1/FINDINGS.md
---

# H1/08

## RED

- `findings file is absent`

test -s .sisyphus/plans/H1/FINDINGS.md
"""

NO_COMMAND_PACKET = """---
id: M1/02
milestone: M1
title: gate frame path
depends_on: [M1/01]
allowed_changes:
  - crates/stellwerk-task/src/m5/gate_channel.rs
---

# M1/02

## RED

- `a_policy_that_did_not_opt_into_paths_refuses_them`
"""


class TestPacketReplayFormats(unittest.TestCase):
    def test_read_frontmatter(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = write_packet(Path(tmp), "packet-00j1.md", FRONT_MATTER_PACKET)
            fields, _ = packet_replay.read_fields(path)
        self.assertEqual(fields.get("id"), "M1/01")
        self.assertEqual(fields.get("milestone"), "M1")
        self.assertIn("allowed_changes", fields)

    def test_read_legacy_bold_fields(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = write_packet(Path(tmp), "packet-01.md", LEGACY_PACKET)
            fields, _ = packet_replay.read_fields(path)
        self.assertIn("depends_on", fields)
        self.assertIn("files_allowed", fields)

    def test_read_contract_bold_fields(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = write_packet(Path(tmp), "packet-01.md", CONTRACT_PACKET)
            fields, _ = packet_replay.read_fields(path)
        self.assertIn("depends_on", fields)
        self.assertIn("files_allowed", fields)

    def test_red_fallback_to_priemka(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = write_packet(Path(tmp), "packet-00j1.md", FRONT_MATTER_PACKET)
            cmd = packet_replay.extract_command(path)
        self.assertTrue(cmd.startswith("cargo test"))

    def test_test_s_recognition(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = write_packet(Path(tmp), "packet-08.md", H1_PACKET)
            cmd = packet_replay.extract_command(path)
        self.assertTrue(cmd.startswith("test "))

    def test_n2_00i1_remains_no_command(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = write_packet(Path(tmp), "packet-00i1.md", NO_COMMAND_PACKET)
            cmd = packet_replay.extract_command(path)
        self.assertEqual(cmd, "")


if __name__ == "__main__":
    unittest.main()
