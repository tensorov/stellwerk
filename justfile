set shell := ["bash", "-euo", "pipefail", "-c"]

default: check

fmt:
    cargo fmt --all -- --check

lint:
    cargo clippy --workspace --all-targets -- -D warnings

# ─── GATE: strict checks, fail on any error ────────────────────────
# Strict test gate runs the entire workspace, not just closed milestone:
# new workspace member cannot be removed from just check due to manual list.

test-workspace:
    cargo test --workspace --locked --no-fail-fast

test-registry:
    cargo test -p stellwerk-registry --locked --no-fail-fast

test-core:
    cargo test -p stellwerk-core --locked --no-fail-fast

test-store:
    cargo test -p stellwerk-store --locked --no-fail-fast

check-gate: fmt lint test-workspace

# ─── STATUS: informative checks, DO NOT fall ─────────────────────────────
# Only crates of ACTIVE milestones: M2 (stellwerk-task), M3 (stellwerk-gateway).
# Print counters GREEN/RED to see "how much specification remains"
# log without reading report. It is impossible to list all crates in workspace: silent
# Reporting on a crate that is not here lowers the remaining work (F-06).
# --no-fail-fast is mandatory: without it, cargo stops after the first failure
# Counters GREEN/RED per active milestone. Does not drop.
# Receipt C7: the documented table risk_class must match
# the actual matrix in contract.rs.
#
# Point 3 F-2026-09-27-07: code changes must update the tables with the same
# commit. Previously it was written in FINDINGS, but nothing checked it.
# Now the divergence is losing the gate, so it is impossible to forget to update the table.
#
# Only C7 is going into the gate. C1-C6 remain informational: for M0 there are 16 historical
# violations, and if they affected the return code, the gate would always be red,
# and the table matching — would never be executed.
check-risk-tables:
    cargo test --locked -p stellwerk-core --test risk_level_policy
    cargo test --locked -p stellwerk-gateway --test permission --test gate --test gate_ask

test-status:
    @for c in stellwerk-task stellwerk-gateway; do \
        out=$(cargo test -p "$c" --no-fail-fast 2>&1 || true); \
        failed=$(printf '%s' "$out" | grep -E "^test .* \.\.\. FAILED" | awk '{print $2}' | sort -u | wc -l || true); \
        passed=$(printf '%s' "$out" | grep -E "^test .* \.\.\. ok" | awk '{print $2}' | sort -u | wc -l || true); \
        failed=${failed:-0}; passed=${passed:-0}; \
        total=$(( passed + failed )); \
        echo "$c: $passed/$total ($failed RED, expected — active milestone)"; \
    done

# Informational RED report on active milestones. Does not enter strict gate
# and does not drop it code-wise: test-status counts counters, not verdict.
status: test-status
    @echo "test-status: informational RED report — does not fail the gate"

# Backward compatibility: previous pseudonym now leads to informational summary.
check-status: status

# Strict publication checks: history, script sets and public tree.
history:
    bash scripts/scan-history.sh

scripts:
    for f in scripts/tests/*.sh; do bash "$f"; done
    for f in scripts/tests/*.py; do python3 "$f"; done

worker-tests:
    bash scripts/worker/tests/run.sh

public-tree:
    cargo test --locked -p stellwerk-registry --test repo_hygiene

# Main entry point. Only strict gate; RED report is called separately.
check: check-gate check-risk-tables history scripts worker-tests public-tree

# Full run of everything, including falling sets. Falling - for manual debugging.
test-all:
    cargo test --workspace --no-fail-fast

# Receipt of Prometheus plan before calling Momus/Metis
plan-lint:
    ./scripts/plan-lint.sh

# Receipt of dev-station (level 0)
doctor:
    @sh scripts/doctor.sh
