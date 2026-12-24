#!/usr/bin/env python3
import importlib.util
import os
import sys
import tempfile
import unittest
from pathlib import Path


SCRIPTS_DIR = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(SCRIPTS_DIR))

spec = importlib.util.spec_from_file_location("plan_lint", SCRIPTS_DIR / "plan-lint.py")
plan_lint = importlib.util.module_from_spec(spec)
sys.modules["plan_lint"] = plan_lint
spec.loader.exec_module(plan_lint)


def write_packet(root: Path, name: str, content: str) -> Path:
    path = root / name
    path.write_text(content, encoding="utf-8")
    return path


FRONT_MATTER_PACKET = """---
id: M1/01
milestone: M1
title: Build lifecycle
depends_on: []
allowed_changes:
  - crates/stellwerk-cli/src/build_runner.rs
  - crates/stellwerk-cli/tests/build_runner.rs
---

# M1/01

## Why

Build lifecycle test.

## Receipt
```
16 passed
```
"""

LEGACY_PACKET = """# M1-01 — vertical slice

**label:** — · **mutation_gate:** no
**depends_on:** []

## files_allowed

- `Cargo.toml`
- `crates/stellwerk-cli/Cargo.toml`
- `crates/stellwerk-cli/src/main.rs`
- `crates/stellwerk-cli/tests/run.rs`
- `crates/stellwerk-cli/examples/n1-smoke.toml`

## Acceptance
```
exit 0
```
"""

CONTRACT_PACKET = """# M1-01 — dependency contract

**label:** contract-change · **mutation_gate:** no
**depends_on:** [M1-00] · **ADR:** required

## files_allowed

- `Cargo.toml`
- `crates/stellwerk-cli/Cargo.toml`
- `Cargo.lock`
- `crates/stellwerk-cli/tests/tui.rs`
"""

MUTATION_PACKET = """# M1-02 — authorization before effect

**label:** — · **mutation_gate:** yes
**depends_on:** [M1-01]

## files_allowed

- `crates/stellwerk-task/src/runner.rs`
- `crates/stellwerk-task/tests/gated_loop.rs`
"""


class TestPlanLintFrontMatterFormats(unittest.TestCase):
    def test_parse_front_matter_packet(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = write_packet(Path(tmp), "packet-00j1.md", FRONT_MATTER_PACKET)
            parsed = plan_lint.parse(str(path))
        self.assertIsNotNone(parsed)
        self.assertEqual(parsed.get("depends_on"), "[]")
        allowed = plan_lint.split_list(parsed.get("allowed_changes", ""))
        self.assertEqual(len(allowed), 2)
        self.assertIn("crates/stellwerk-cli/src/build_runner.rs", allowed)
        self.assertIn("crates/stellwerk-cli/tests/build_runner.rs", allowed)
        self.assertFalse(plan_lint.is_red(parsed))
        self.assertIn("16 passed", parsed.get("acceptance", ""))


class TestPlanLintBoldFormats(unittest.TestCase):
    def test_parse_n1_packet_01(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = write_packet(Path(tmp), "packet-01.md", LEGACY_PACKET)
            parsed = plan_lint.parse(str(path))
        self.assertIsNotNone(parsed)
        files = plan_lint.split_list(parsed.get("files_allowed", ""))
        self.assertEqual(len(files), 5)
        self.assertIn("Cargo.toml", files)
        self.assertIn("crates/stellwerk-cli/src/main.rs", files)
        self.assertFalse(plan_lint.is_red(parsed))

    def test_parse_tui_packet_01(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = write_packet(Path(tmp), "packet-01.md", CONTRACT_PACKET)
            parsed = plan_lint.parse(str(path))
        self.assertIsNotNone(parsed)
        files = plan_lint.split_list(parsed.get("files_allowed", ""))
        self.assertEqual(len(files), 4)
        self.assertIn("Cargo.lock", files)
        deps = plan_lint.split_list(parsed.get("depends_on", ""))
        self.assertIn("M1-00", deps)
        self.assertFalse(plan_lint.is_red(parsed))

    def test_parse_mutation_packet(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            path = write_packet(Path(tmp), "packet-00b.md", MUTATION_PACKET)
            parsed = plan_lint.parse(str(path))
        self.assertIsNotNone(parsed)
        files = plan_lint.split_list(parsed.get("files_allowed", ""))
        self.assertEqual(len(files), 2)
        self.assertIn("crates/stellwerk-task/src/runner.rs", files)

    def test_c9_cross_milestone_m1_h1(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            first = root / ".sisyphus" / "plans" / "M1"
            h1 = root / ".sisyphus" / "plans" / "H1"
            first.mkdir(parents=True)
            h1.mkdir(parents=True)
            (first / "packet-01.md").write_text(
                "---\n"
                "id: M1/01\n"
                "milestone: M1\n"
                "title: t\n"
                "depends_on: []\n"
                "allowed_changes:\n"
                "  - crates/x/src/tool.py\n"
                "---\n\n"
                "# t\n\n"
                "## Purpose\n"
                "x\n\n"
                "## Acceptance\n"
                "```\n"
                "exit 0\n"
                "```\n",
                encoding="utf-8",
            )
            h1_packet = h1 / "packet-01.md"
            h1_packet.write_text(
                "# H1/01\n"
                "plan_id: H1/01\n"
                "goal: t\n"
                "files_allowed: [crates/x/src/tool.py]\n"
                "depends_on: []\n"
                "acceptance: exit 0\n",
                encoding="utf-8",
            )
            bad = plan_lint.check_cross_milestone_overlap(str(root))
            self.assertTrue(any(code == "C9" for code, _, _ in bad))
            h1_packet.write_text(
                "# H1/01\n"
                "plan_id: H1/01\n"
                "goal: t\n"
                "files_allowed: [crates/x/src/tool.py]\n"
                "depends_on: [M1/01]\n"
                "acceptance: exit 0\n",
                encoding="utf-8",
            )
            bad2 = plan_lint.check_cross_milestone_overlap(str(root))
            self.assertFalse(bad2)

    def test_is_red_goal_with_red_in_text_not_leading(self) -> None:
        p = {
            "goal": "accept.sh reads canonical schema and RED/GREEN sections",
            "acceptance": "exit 0",
        }
        self.assertFalse(plan_lint.is_red(p))
        bad = plan_lint.check("T", [("packet-x", p)], [])
        self.assertFalse(any(code == "C3" for code, _, _ in bad))

    def test_is_red_goal_leading_red_still_c3(self) -> None:
        p = {
            "goal": "RED: specification",
            "acceptance": "cargo test -p x -> 11 passed",
        }
        self.assertTrue(plan_lint.is_red(p))
        bad = plan_lint.check("T", [("packet-x", p)], [])
        self.assertTrue(any(code == "C3" for code, _, _ in bad))


if __name__ == "__main__":
    unittest.main()
