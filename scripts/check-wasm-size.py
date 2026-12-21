#!/usr/bin/env python3
"""Fail if any optimized WASM exceeds its budget; write a Markdown table.

Usage: check-wasm-size.py <budget.json> <wasm-dir-or-file>... [--baseline sizes.json] [--out sizes.json]
Exit code 1 on any breach or invalid input. Appends the table to
$GITHUB_STEP_SUMMARY when set.

The budget file (`.github/wasm-size-budget.json`) is the single source of
truth for WASM size limits (issue #561): CI and `core/Makefile`'s
`check-size` target both delegate here instead of hardcoding their own
limits. Schema:

    {
      "default_bytes": 65536,
      "overrides": {
        "payment.wasm": {"bytes": 73728, "reason": "...",
                         "review_date": "2027-01-01"}
      }
    }

An override may also be a bare integer byte count (legacy form). Object
overrides must carry a non-empty `reason` and `review_date` so temporary
budget raises cannot silently become permanent.
"""
import json
import os
import pathlib
import sys


def fail(message):
    print(f"::error::{message}", file=sys.stderr)
    sys.exit(1)


def parse_args(argv):
    baseline_path = out_path = None
    args = list(argv)
    for flag in ("--baseline", "--out"):
        if flag in args:
            i = args.index(flag)
            if i + 1 >= len(args):
                fail(f"{flag} requires a path argument")
            val = args[i + 1]
            del args[i:i + 2]
            if flag == "--baseline":
                baseline_path = val
            else:
                out_path = val
    unknown = [a for a in args if a.startswith("--")]
    if unknown:
        fail(f"unknown option(s): {', '.join(unknown)}")
    if len(args) < 2:
        fail("usage: check-wasm-size.py <budget.json> <wasm-dir-or-file>... "
             "[--baseline sizes.json] [--out sizes.json]")
    return args[0], args[1:], baseline_path, out_path


def load_budget(path):
    try:
        with open(path, encoding="utf-8") as fh:
            budget = json.load(fh)
    except (OSError, json.JSONDecodeError) as exc:
        fail(f"cannot read budget file {path!r}: {exc}")
    if not isinstance(budget, dict):
        fail(f"budget file {path!r} must contain a JSON object")
    default = budget.get("default_bytes")
    if not isinstance(default, int) or isinstance(default, bool) or default <= 0:
        fail("budget 'default_bytes' must be a positive integer")
    overrides = budget.get("overrides", {})
    if not isinstance(overrides, dict):
        fail("budget 'overrides' must be an object keyed by wasm file name")
    limits = {}
    for name, override in overrides.items():
        if isinstance(override, int) and not isinstance(override, bool):
            limit = override
        elif isinstance(override, dict):
            limit = override.get("bytes")
            if not str(override.get("reason", "")).strip():
                fail(f"override for {name!r} must document a 'reason'")
            if not str(override.get("review_date", "")).strip():
                fail(f"override for {name!r} must document a 'review_date'")
        else:
            fail(f"override for {name!r} must be an integer or an object "
                 "with bytes/reason/review_date")
        if not isinstance(limit, int) or isinstance(limit, bool) or limit <= 0:
            fail(f"override for {name!r} must be a positive integer byte count")
        limits[name] = limit
    return default, limits


def collect_wasms(paths):
    wasms = []
    for raw in paths:
        p = pathlib.Path(raw)
        if p.is_dir():
            wasms += sorted(p.glob("*.wasm"))
        elif p.is_file():
            wasms.append(p)
        else:
            fail(f"wasm path does not exist: {raw!r}")
    if not wasms:
        fail("no .wasm files found to check")
    return wasms


def main(argv):
    budget_path, wasm_paths, baseline_path, out_path = parse_args(argv)
    default, overrides = load_budget(budget_path)
    baseline = {}
    if baseline_path and os.path.exists(baseline_path):
        try:
            with open(baseline_path, encoding="utf-8") as fh:
                baseline = json.load(fh)
        except (OSError, json.JSONDecodeError) as exc:
            fail(f"cannot read baseline file {baseline_path!r}: {exc}")

    rows, sizes, failed = [], {}, False
    for w in collect_wasms(wasm_paths):
        size = w.stat().st_size
        limit = overrides.get(w.name, default)
        sizes[w.name] = size
        delta = f"{size - baseline[w.name]:+d}" if w.name in baseline else "n/a"
        ok = size <= limit
        failed |= not ok
        rows.append(f"| {w.name} | {size} | {limit} | {delta} | "
                    f"{'OK' if ok else 'OVER BUDGET'} |")

    table = ("| Contract | Size (bytes) | Budget (bytes) | Delta vs base | Status |\n"
             "|---|---|---|---|---|\n" + "\n".join(rows))
    print(table)
    if os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as f:
            f.write("### WASM size budget\n\n" + table + "\n")
    if out_path:
        with open(out_path, "w", encoding="utf-8") as f:
            json.dump(sizes, f, indent=2)
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main(sys.argv[1:])
