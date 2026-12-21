#!/usr/bin/env python3
"""Fail if a Rust test file under core/contracts/*/src is not wired into
its crate root.

A test file (`test_*.rs` or `*_test.rs`) that is not declared with
`mod <name>;` in the crate's `lib.rs` is never compiled or run by
`cargo test`, which gives a false sense of coverage. This check keeps
that from regressing (issues #546, #547, #548).

Pre-existing escrow test modules that are explicitly commented out in
`lib.rs` are listed in KNOWN_DISABLED with the reason; anything else
orphaned fails the check. Remove an entry when its module is wired in.
"""

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CONTRACTS = ROOT / "core" / "contracts"

# Explicitly disabled in escrow/src/lib.rs (commented-out `mod` lines)
# before issues #546-#549; wiring them is separate work.
KNOWN_DISABLED = {
    "core/contracts/escrow/src/collateral_test.rs",
    "core/contracts/escrow/src/dispute_appeal_test.rs",
    "core/contracts/escrow/src/test.rs",
    "core/contracts/escrow/src/timelock_test.rs",
}

MOD_RE = re.compile(r"^\s*(?:pub\s+)?mod\s+(\w+)\s*;", re.M)


def main() -> int:
    orphans = []
    for crate in sorted(p for p in CONTRACTS.iterdir() if p.is_dir()):
        src = crate / "src"
        lib = src / "lib.rs"
        if not lib.exists():
            continue
        declared = set(MOD_RE.findall(lib.read_text(encoding="utf-8")))
        for path in sorted(src.glob("*.rs")):
            name = path.stem
            if not (name.startswith("test_") or name.endswith("_test") or name == "test"):
                continue
            if name in declared:
                continue
            rel = path.relative_to(ROOT).as_posix()
            if rel in KNOWN_DISABLED:
                continue
            orphans.append(rel)

    if orphans:
        for rel in orphans:
            print(
                f"error: {rel} is not declared as a module in its crate lib.rs; "
                "cargo test will never compile or run it",
                file=sys.stderr,
            )
        return 1
    print("No orphaned test modules.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
