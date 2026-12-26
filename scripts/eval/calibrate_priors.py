#!/usr/bin/env python3
"""Fit cold-start priors for the economic compaction estimator from wf fixtures.

Reads the token-level replay fixtures (integers only, no message content) and
prints the pooled quantiles used by the compaction estimator and policy:

  reuse horizon        pooled reuseDists p50 / ln 2
  archive re-read q0   archiveRead work steps / all work steps, floored at
                       the estimator uncertainty floor and rounded to 1/20
  summary output       pooled outputTokens p75, rounded to tens
  summary ratio        per-step outputTokens / tokens p10, rounded to 0.01
  step size            positive work-step token delta p50, rounded to tens

Run from the repository root:
  python3 scripts/eval/calibrate_priors.py
"""

import glob
import json
import math
import os

FIXTURE_DIR = os.path.join(
    "crates", "engine", "wf-execution-shared", "tests", "fixtures", "compaction"
)


def nearest_rank(values, quantile):
    if not values:
        return None
    ordered = sorted(values)
    index = min(len(ordered) - 1, max(0, math.ceil(quantile * len(ordered)) - 1))
    return ordered[index]


def round_to(value, step):
    return round(value / step) * step


def main():
    paths = sorted(glob.glob(os.path.join(FIXTURE_DIR, "*.json")))
    reuse = []
    outputs = []
    output_ratios = []
    positive_deltas = []
    work_steps = 0
    archive_steps = 0
    for path in paths:
        with open(path, encoding="utf-8") as handle:
            fixture = json.load(handle)
        previous = None
        for step in fixture["steps"]:
            tokens = step["tokens"]
            if step["kind"] != "user":
                work_steps += 1
                if step.get("archiveRead"):
                    archive_steps += 1
                output = step.get("outputTokens")
                if output is not None:
                    outputs.append(output)
                    if tokens > 0:
                        output_ratios.append(output / tokens)
                if previous is not None and tokens > previous:
                    positive_deltas.append(tokens - previous)
            reuse.extend(step.get("reuseDists") or [])
            previous = tokens

    tau_p50 = nearest_rank(reuse, 0.5)
    tau = round(tau_p50 / math.log(2), 1) if tau_p50 else None
    archive_rate = archive_steps / work_steps if work_steps else 0.0
    # Effective sample cap is 20, so the uncertainty floor is 1 / (20 + 2).
    strength = 20
    floor = 1.0 / (strength + 2.0)
    q0 = round(max(archive_rate, floor) * strength) / strength
    alpha = round(q0 * strength, 1)
    beta = round((1.0 - q0) * strength, 1)
    compact_out = round_to(nearest_rank(outputs, 0.75), 10)
    summary_ratio = round(nearest_rank(output_ratios, 0.10), 2)
    step_tokens = round_to(nearest_rank(positive_deltas, 0.5), 10)

    print(f"fixtures                    {len(paths)}")
    print(f"reuse samples               {len(reuse)} (p50 {tau_p50})")
    print(f"work steps / archive reads  {work_steps} / {archive_steps}")
    print(f"INIT_REUSE_TAU              {tau}")
    print(f"INIT_OFFLOAD_ALPHA          {alpha}")
    print(f"INIT_OFFLOAD_BETA           {beta}")
    print(f"INIT_COMPACT_OUT_TOKENS     {compact_out}")
    print(f"INIT_SUMMARY_RATIO          {summary_ratio}")
    print(f"INIT_STEP_TOKENS            {step_tokens}")


if __name__ == "__main__":
    main()