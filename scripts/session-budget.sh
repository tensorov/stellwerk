#!/usr/bin/env bash
# Manual measurement: how many tokens are empty sessions. Acceptance: < 9k.
# Start `opencode` in this directory, select Planner, send "ping", look at the context counter.
# Write this result for history here:
#   date | agent | model | tokens_empty_session | with_polyforge(y/n)
echo "see comment in file; manual measurement (⚠️ no stable CLI method in OpenCode)"
