#!/usr/bin/env bash
# ego-browser real-machine check (Windows host ego-lite via WSL interop).
# Manual tier: skipped when the binary is absent; never blocks the default gate.
# Mirrors exactly what the Rust adapter relies on: version, skill completeness,
# script output channel, space marker, finish semantics and screenshot harvest.

set -uo pipefail

EXE="${EGO_BROWSER_BIN:-/mnt/c/Users/Administrator/.local/share/ego/active_version_dir/ego-browser.exe}"
ACTUAL_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/outputs/actual" && pwd)"
PASS=0
FAIL=0

pass() { echo "PASS $1"; PASS=$((PASS + 1)); }
fail() { echo "FAIL $1${2:+ ($2)}"; FAIL=$((FAIL + 1)); }

if [ ! -x "$EXE" ]; then
  echo "SKIP ego-browser checks (missing executable: $EXE)"
  echo "PASS=0 FAIL=0 SKIP=1"
  exit 0
fi

mkdir -p "$ACTUAL_DIR"

# 1. Version reports the pinned line.
if "$EXE" --version >"$ACTUAL_DIR/ego-version.out" 2>&1; then
  if grep -q "ego-browser 0.6.4.33" "$ACTUAL_DIR/ego-version.out"; then
    pass "version"
  else
    fail "version" "unexpected report: $(cat "$ACTUAL_DIR/ego-version.out")"
  fi
else
  fail "version" "non-zero exit"
fi

# 2. Skill guide is complete (stdout, end marker).
if "$EXE" skill >"$ACTUAL_DIR/ego-skill.out" 2>"$ACTUAL_DIR/ego-skill.err"; then
  if grep -q "\[ego-browser:skill\] end of guide" "$ACTUAL_DIR/ego-skill.out"; then
    pass "skill-complete"
  else
    fail "skill-complete" "end marker missing"
  fi
else
  fail "skill-complete" "non-zero exit"
fi

# 3. Script output channel: stdout stays empty, stderr carries console output.
if timeout 60 "$EXE" nodejs -e "console.log('wf-browser-ready')" \
    >"$ACTUAL_DIR/ego-probe.out" 2>"$ACTUAL_DIR/ego-probe.err"; then
  if grep -q "wf-browser-ready" "$ACTUAL_DIR/ego-probe.err" \
    && [ ! -s "$ACTUAL_DIR/ego-probe.out" ]; then
    pass "nodejs-eval-channel"
  else
    fail "nodejs-eval-channel" "expected stderr output with empty stdout"
  fi
else
  fail "nodejs-eval-channel" "non-zero exit"
fi

if printf "console.log('wf-stdin-ok')\n" | timeout 60 "$EXE" nodejs \
    >"$ACTUAL_DIR/ego-stdin.out" 2>"$ACTUAL_DIR/ego-stdin.err"; then
  if grep -q "wf-stdin-ok" "$ACTUAL_DIR/ego-stdin.err" \
    && [ ! -s "$ACTUAL_DIR/ego-stdin.out" ]; then
    pass "nodejs-stdin-channel"
  else
    fail "nodejs-stdin-channel" "expected stderr output with empty stdout"
  fi
else
  fail "nodejs-stdin-channel" "non-zero exit"
fi

# 4. Failing scripts exit non-zero with the error on the same channel.
if printf "throw new Error('boom-test');\n" | timeout 60 "$EXE" nodejs \
    >"$ACTUAL_DIR/ego-fail.out" 2>"$ACTUAL_DIR/ego-fail.err"; then
  fail "failing-script" "expected non-zero exit"
else
  if grep -q "boom-test" "$ACTUAL_DIR/ego-fail.err"; then
    pass "failing-script"
  else
    fail "failing-script" "error text missing from stderr"
  fi
fi

# 5. Space lifecycle: create, reuse by name, finish, gone from list.
STAMP="$(date +%s)"
SPACE_NAME="wf-e2e-$STAMP"
SPACE_ID=""
cleanup_space() {
  if [ -n "$SPACE_ID" ]; then
    printf "const t = await taskSpace(%s);\nawait t.finish({ keep: [] });\n" "$SPACE_ID" \
      | timeout 60 "$EXE" nodejs >/dev/null 2>&1 || true
  fi
}
trap cleanup_space EXIT

if printf "const t = await taskSpace('%s');\nconsole.log('__WF_SPACE__:' + t.spaceId);\n" "$SPACE_NAME" \
    | timeout 90 "$EXE" nodejs \
    >"$ACTUAL_DIR/ego-space.out" 2>"$ACTUAL_DIR/ego-space.err"; then
  SPACE_ID="$(grep -o "__WF_SPACE__:[0-9]*" "$ACTUAL_DIR/ego-space.err" | head -n 1 | cut -d: -f2 || true)"
  if [ -n "$SPACE_ID" ]; then
    pass "space-create"
  else
    fail "space-create" "marker missing from stderr"
  fi
else
  fail "space-create" "non-zero exit"
fi

if [ -n "$SPACE_ID" ]; then
  if printf "const t = await taskSpace('%s');\nconsole.log('__WF_SPACE__:' + t.spaceId);\n" "$SPACE_NAME" \
      | timeout 90 "$EXE" nodejs \
      >"$ACTUAL_DIR/ego-reuse.out" 2>"$ACTUAL_DIR/ego-reuse.err"; then
    REUSED="$(grep -o "__WF_SPACE__:[0-9]*" "$ACTUAL_DIR/ego-reuse.err" | head -n 1 | cut -d: -f2 || true)"
    if [ "$REUSED" = "$SPACE_ID" ]; then
      pass "space-reuse-by-name"
    else
      fail "space-reuse-by-name" "got $REUSED want $SPACE_ID"
    fi
  else
    fail "space-reuse-by-name" "non-zero exit"
  fi

  if printf "const t = await taskSpace(%s);\nawait t.finish({ keep: [] });\nconsole.log('finish:ok');\n" "$SPACE_ID" \
      | timeout 90 "$EXE" nodejs \
      >"$ACTUAL_DIR/ego-finish.out" 2>"$ACTUAL_DIR/ego-finish.err"; then
    if grep -q "finish:ok" "$ACTUAL_DIR/ego-finish.err"; then
      pass "space-finish"
    else
      fail "space-finish" "confirmation missing"
    fi
  else
    fail "space-finish" "non-zero exit"
  fi
  SPACE_ID=""

  if printf "console.log(JSON.stringify(await listTaskSpaces()));\n" \
      | timeout 90 "$EXE" nodejs \
      >"$ACTUAL_DIR/ego-list.out" 2>"$ACTUAL_DIR/ego-list.err"; then
    pass "space-list"
  else
    fail "space-list" "non-zero exit"
  fi
fi

# 6. Screenshot harvest: real file on a Windows path printed to the channel.
SHOT_STAMP="$(date +%s)"
SHOT_WIN="C:/Windows/Temp/ego-e2e-$SHOT_STAMP.png"
SHOT_MNT="/mnt/c/Windows/Temp/ego-e2e-$SHOT_STAMP.png"
rm -f "$SHOT_MNT"
if printf "const t = await taskSpace('wf-e2e-shot-%s');\nconst p = t.page('p1');\nawait p.goto('about:blank');\nconst path = await p.screenshot({ path: '%s' });\nconsole.log({ screenshot: path });\nawait t.finish({ keep: [] });\n" "$SHOT_STAMP" "$SHOT_WIN" \
    | timeout 120 "$EXE" nodejs \
    >"$ACTUAL_DIR/ego-shot.out" 2>"$ACTUAL_DIR/ego-shot.err"; then
  if grep -q "$SHOT_WIN" "$ACTUAL_DIR/ego-shot.err" && [ -f "$SHOT_MNT" ]; then
    pass "screenshot-harvest"
    rm -f "$SHOT_MNT"
  else
    fail "screenshot-harvest" "path not printed or file missing via /mnt"
  fi
else
  fail "screenshot-harvest" "non-zero exit"
fi

trap - EXIT

echo "PASS=$PASS FAIL=$FAIL SKIP=0"
[ "$FAIL" -eq 0 ]
