#!/usr/bin/env python3
"""Extract token-level replay fixtures from pi session logs.

Reads pi JSONL session files and writes fixtures in the same schema as
the penro-loop traces: ``{"baseTokens": N, "steps": [...]}`` where each
work step is one model invocation and user steps are raw user turns.
Only integer token counts leave the session files; no message content,
path, or session identifier is written into the fixture.

Token counting mirrors the default local estimator scale (roughly four
characters per token, per text block). The base token count is derived
from the first assistant call's reported input usage minus the
estimated tokens that preceded it, clamped to a sane range, so the
constant system/tool overhead is measured rather than guessed.

Traces stop at the first pi compaction entry: everything after it was
shaped by pi's own compaction and is not a clean exogenous workload.

Usage:
    python3 extract_pi_fixtures.py [sessions-root] [output-dir]

Selection is deterministic for a fixed corpus: files in the size
window are scanned largest-first; the first qualifying trace from a
wf-agent project directory and the first qualifying trace from any
other directory are written as pi-wfagent.json / pi-coding.json.
"""

import json
import os
import sys

SIZE_MIN = 600_000
SIZE_MAX = 6_000_000
MIN_WORK_STEPS = 150
MIN_TOTAL_TOKENS = 180_000


def est_tokens(content) -> int:
    """Approximate token count of one message content payload."""
    if isinstance(content, str):
        return max(1, (len(content) + 3) // 4)
    total = 0
    if isinstance(content, list):
        for block in content:
            if not isinstance(block, dict):
                continue
            if "text" in block:
                total += (len(str(block["text"])) + 3) // 4
            elif block.get("type") == "toolCall" or "arguments" in block:
                total += (len(json.dumps(block.get("arguments", {}))) + 3) // 4
            elif block.get("type") == "thinking":
                total += (len(str(block.get("thinking", ""))) + 3) // 4
    return max(1, total)


def extract(path):
    """Return (base_tokens, steps) for one session file, or None."""
    steps = []
    pending_work = 0  # tool-result tokens waiting for the closing call
    pre_tokens = 0  # estimated tokens before the first assistant call
    base_tokens = None
    total = 0
    with open(path, encoding="utf-8", errors="ignore") as handle:
        for line in handle:
            line = line.strip()
            if not line:
                continue
            try:
                entry = json.loads(line)
            except ValueError:
                continue
            if entry.get("type") == "compaction":
                break
            message = entry.get("message")
            if not message:
                continue
            role = message.get("role")
            tokens = est_tokens(message.get("content"))
            if role == "user":
                steps.append({"kind": "user", "tokens": tokens})
                if base_tokens is None:
                    pre_tokens += tokens
                total += tokens
            elif role == "toolResult":
                pending_work += tokens
                if base_tokens is None:
                    pre_tokens += tokens
                total += tokens
            elif role == "assistant":
                usage = message.get("usage") or {}
                if base_tokens is None:
                    reported = usage.get("input") or 0
                    derived = reported - pre_tokens
                    base_tokens = min(20_000, max(500, derived)) if reported > 1000 else 2_500
                call_tokens = pending_work + tokens
                pending_work = 0
                steps.append(
                    {
                        "kind": "work",
                        "tokens": call_tokens,
                        "outputTokens": int(usage.get("output") or 350),
                    }
                )
                total += call_tokens
            # system messages fold into the derived base count.
    work_steps = sum(1 for s in steps if s["kind"] == "work")
    if base_tokens is None or work_steps < MIN_WORK_STEPS or total < MIN_TOTAL_TOKENS:
        return None
    return base_tokens, steps


def candidates(root):
    found = []
    for dirpath, _dirs, files in os.walk(root):
        for name in files:
            if not name.endswith(".jsonl"):
                continue
            path = os.path.join(dirpath, name)
            try:
                size = os.path.getsize(path)
            except OSError:
                continue
            if SIZE_MIN <= size <= SIZE_MAX:
                found.append((size, path))
    found.sort(reverse=True)
    return found


def main():
    root = sys.argv[1] if len(sys.argv) > 1 else os.path.expanduser("~/.pi/agent/sessions")
    out_dir = (
        sys.argv[2]
        if len(sys.argv) > 2
        else "crates/engine/wf-execution-shared/tests/fixtures/compaction"
    )
    os.makedirs(out_dir, exist_ok=True)
    chosen = {}
    for _size, path in candidates(root):
        project = os.path.basename(os.path.dirname(path))
        slot = "pi-wfagent.json" if "wf-agent" in project else "pi-coding.json"
        if slot in chosen:
            continue
        result = extract(path)
        if result is None:
            continue
        base_tokens, steps = result
        chosen[slot] = path
        out_path = os.path.join(out_dir, slot)
        with open(out_path, "w", encoding="utf-8") as handle:
            json.dump({"baseTokens": base_tokens, "steps": steps}, handle)
            handle.write("\n")
        work = sum(1 for s in steps if s["kind"] == "work")
        total = sum(s["tokens"] for s in steps)
        print(f"{slot}: from {path} base={base_tokens} work_steps={work} total_tokens={total}")
        if len(chosen) == 2:
            break
    if len(chosen) < 2:
        print(f"warning: only {len(chosen)} qualifying trace(s) found", file=sys.stderr)


if __name__ == "__main__":
    main()
