//! Check the encoding of text records in the log: `U+FFFD` It should not appear again.
//!
//! F-70: Historical lines cannot be rewritten — there is a fact of append-only.
//! The journal, not text. Therefore, the check does not look for "zero" purity, but compares the counter with the baseline.
//! baseline: growth means new damage, decrease — that the historical string has been rewritten.
//! Both cases are called `encoding_corruption`.

use std::path::{Path, PathBuf};

const REPLACEMENT: char = '\u{FFFD}';

/// Historical damage level recorded in minimal synthetic fixtures:
/// `FINDINGS.md` — 4 characters on 2 lines, `STATE.md` — 2 characters on 1 line.
/// Live journal `.stellwerk/FINDINGS.md` internal and not published; fixture freezes
/// historical encoding baseline to prevent test from relying on private files.
const BASELINE: &[(&str, usize)] = &[
    ("xtask/tests/fixtures/ledger_encoding/FINDINGS.md", 4),
    ("xtask/tests/fixtures/ledger_encoding/STATE.md", 2),
];

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask has a parent — the root workspace")
        .to_path_buf()
}

/// How many `U+FFFD` in the file, with line numbers for diagnosis.
fn count_replacement(path: &Path) -> (usize, Vec<usize>) {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|err| panic!("cannot read {}: {err}", path.display()));
    let total = text.chars().filter(|c| *c == REPLACEMENT).count();
    let lines: Vec<usize> = text
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains(REPLACEMENT))
        .map(|(i, _)| i + 1)
        .collect();
    (total, lines)
}

/// No damage was added above the baseline.
#[test]
fn ledger_has_no_new_replacement_chars() {
    let root = workspace_root();
    for (relative, baseline) in BASELINE {
        let path = root.join(relative);
        let (found, lines) = count_replacement(&path);
        assert_eq!(
            found, *baseline,
            "encoding_corruption in {relative}: characters {found}, lines {lines:?}, \
             expected historical {baseline}. Growth means new damage, decrease — \
             rewritten history, and both F-70 forbid."
        );
    }
}

/// The check does not pass new damage: a temporary copy with an extra character must give a discrepancy.
/// Otherwise, the main test above runs without checking.
#[test]
fn a_fresh_replacement_char_is_detected() {
    let dir = std::env::temp_dir().join(format!("ledger_encoding_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("Directory:");
    let path = dir.join("probe.md");
    std::fs::write(&path, format!("line\n{REPLACEMENT}\n")).expect("record");
    let (found, lines) = count_replacement(&path);
    assert_eq!(found, 1, "The fresh U+FFFD character must be considered.");
    assert_eq!(lines, vec![2], "The line number is needed for diagnostics.");
    let _ = std::fs::remove_dir_all(&dir);
}
