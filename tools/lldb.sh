#!/usr/bin/env bash
# Debug `port-runner` (or another running process) with lldb by ATTACHING by PID.
#
#   tools/lldb.sh [options] [-- runner args...]   start port-runner, attach by PID
#   tools/lldb.sh -p <pid> [options]              attach to a running port-runner
#
#     -x <file>          extra lldb commands (sourced after attaching)
#     -w, --windowed     windowed (default: PORT_HEADLESS=1 when launching)
#     -t <secs>          watchdog: kill lldb + runner after this long (default 1800, 0 = off)
#     --runner <path>    port-runner binary (default: $PORT_RUNNER, port-runner on PATH, or out/port-runner)
#     --batch            lldb -b: run -x commands, then `process kill` + quit (scripted use)
#     --keep             leave the runner alive when lldb exits (default: kill if launched here)
#     --lldb <path>      lldb binary (default: Xcode's via xcrun, else /usr/bin/lldb)
#
# NEVER launch a Rosetta x86_64 binary directly under lldb (`process launch`, especially
# --stop-at-entry): that can wedge Rosetta's oahd machine-wide (every new x86_64 binary
# hangs in state U until `sudo killall -9 oahd`). This script always attaches by PID,
# and on exit cleans up lldb's debugserver (and the launched runner unless --keep).
#
# SIGSEGV/SIGBUS/SIGILL/SIGFPE/SIGTRAP (SEH) and SIGUSR2 (crash-report snapshots) are
# passed through without stopping.
# Build port-runner first with:
#   scripts/build_port_runner.sh --release --db <isolated-dir> -o out/port-runner
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PID=""
RUNNER="${PORT_RUNNER:-}"
HEADLESS=1
EXTRA=""
LLDB=""
BATCH=0
KEEP=0
TIMEOUT=1800
while [[ $# -gt 0 ]]; do
    case "$1" in
        -p) PID="$2"; shift 2 ;;
        -w|--windowed) HEADLESS=0; shift ;;
        -x) EXTRA="$2"; shift 2 ;;
        -t) TIMEOUT="$2"; shift 2 ;;
        --runner) RUNNER="$2"; shift 2 ;;
        --batch) BATCH=1; shift ;;
        --keep) KEEP=1; shift ;;
        --lldb) LLDB="$2"; shift 2 ;;
        -h|--help) sed -n '2,23p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        --) shift; break ;;
        *) break ;;
    esac
done

if [[ -z "$PID" ]]; then
    if [[ -z "$RUNNER" ]]; then
        if command -v port-runner >/dev/null 2>&1; then
            RUNNER="$(command -v port-runner)"
        elif [[ -x "$ROOT/out/port-runner" ]]; then
            RUNNER="$ROOT/out/port-runner"
        fi
    fi
    if [[ -z "$RUNNER" || ! -x "$RUNNER" ]]; then
        echo "missing port-runner (set PORT_RUNNER, pass --runner, or run scripts/build_port_runner.sh --release --db <isolated-dir> -o out/port-runner)" >&2
        exit 1
    fi
fi

if [[ -z "$LLDB" ]]; then
    LLDB="$(xcrun -f lldb 2>/dev/null || echo /usr/bin/lldb)"
fi

# Kill a process and all its descendants (debugserver is lldb's child).
kill_tree() {
    local p="$1" c
    for c in $(pgrep -P "$p" 2>/dev/null || true); do kill_tree "$c"; done
    kill -9 "$p" 2>/dev/null || true
}

STARTED=0
LOG=""
if [[ -z "$PID" ]]; then
    mkdir -p "$ROOT/out/debug"
    LOG="$ROOT/out/debug/port-runner-$$.log"
    if [[ $HEADLESS -eq 1 ]]; then
        PORT_HEADLESS=1 "$RUNNER" "$@" > "$LOG" 2>&1 &
    else
        "$RUNNER" "$@" > "$LOG" 2>&1 &
    fi
    PID=$!
    STARTED=1
    echo "port-runner pid $PID, log $LOG" >&2
    sleep 0.2
    if ! kill -0 "$PID" 2>/dev/null; then
        echo "port-runner exited before lldb could attach:" >&2
        tail -20 "$LOG" >&2
        exit 1
    fi
fi

CMDS="$(mktemp -t aspf-lldb)"
LLDB_PID=""
WATCHDOG=""
cleanup() {
    rm -f "$CMDS"
    [[ -n "$WATCHDOG" ]] && kill "$WATCHDOG" 2>/dev/null || true
    if [[ -n "$LLDB_PID" ]]; then
        for c in $(pgrep -P "$LLDB_PID" 2>/dev/null || true); do kill_tree "$c"; done
        kill -9 "$LLDB_PID" 2>/dev/null || true
    fi
    for d in $(pgrep -f "oah/debugserver" 2>/dev/null || true); do
        [[ "$(ps -o ppid= -p "$d" 2>/dev/null | tr -d ' ')" == 1 ]] && kill -9 "$d" 2>/dev/null || true
    done
    if [[ $STARTED -eq 1 && $KEEP -eq 0 ]]; then
        kill_tree "$PID"
    fi
}
trap cleanup EXIT INT TERM HUP

{
    echo "process handle SIGSEGV SIGBUS SIGILL SIGFPE SIGTRAP SIGUSR2 -n false -p true -s false"
    echo "process attach --pid $PID"
    echo "process handle SIGSEGV SIGBUS SIGILL SIGFPE SIGTRAP SIGUSR2 -n false -p true -s false"
    [[ -n "$EXTRA" ]] && echo "command source '$EXTRA'"
    if [[ $BATCH -eq 1 ]]; then
        echo "process kill"
        echo "quit"
    fi
} > "$CMDS"

ARGS=(-s "$CMDS")
[[ $BATCH -eq 1 ]] && ARGS=(-b "${ARGS[@]}")
"$LLDB" "${ARGS[@]}" <&0 &
LLDB_PID=$!
if [[ "$TIMEOUT" != 0 ]]; then
    ( sleep "$TIMEOUT"; echo "tools/lldb.sh: watchdog ($TIMEOUT s) - killing lldb and the runner" >&2; kill -TERM $$ ) &
    WATCHDOG=$!
fi
wait "$LLDB_PID" || true
[[ -n "$LOG" ]] && echo "runner log: $LOG" >&2
exit 0
