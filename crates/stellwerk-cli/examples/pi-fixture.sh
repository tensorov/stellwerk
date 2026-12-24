#!/bin/sh
# Fixture agent for N1-05: emits EXACTLY the Pi events by which the runner
# measures run validity. This is a test input, not a simulation of success: it
# exists so the `Progress`/`verdict_for` counting is provable.
#
# Events and their sources (runner.rs):
#   tool_execution_start → tool step (GATE_REQUIRE_TOOL_STEPS threshold);
#   message_end          → turn (GATE_REQUIRE_TURNS threshold: turns must be > 1);
#   turn_end.message.stopReason == "stop" → clean stop (GATE_REQUIRE_STOP_OK).
cat <<'PI_STREAM'
{"type":"session","version":3,"id":"n1-05-fixture","timestamp":"2026-10-12T00:00:00Z"}
{"type":"tool_execution_start","toolCallId":"fixture-tool-1","toolName":"bash"}
{"type":"message_end","message":{"role":"assistant","usage":{"input":100,"output":10,"cacheRead":0,"cacheWrite":0},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":50,"output":5,"cacheRead":0,"cacheWrite":0},"stopReason":"stop"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":50,"output":5,"cacheRead":0,"cacheWrite":0},"stopReason":"stop"}}
PI_STREAM
