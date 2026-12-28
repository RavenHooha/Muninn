#!/usr/bin/env python3
"""Every lock in the kernel is kernel/src/lock.rs's, whose waiter still
answers a shootdown. One plain spin lock anywhere is the deadlock back."""
import pathlib
import re
import sys

SOURCES = pathlib.Path(__file__).resolve().parent.parent / "kernel" / "src"
PLAIN = re.compile(r"\bspin\s*::\s*(?:\{[^}]*\b)?(?:mutex|Mutex|RwLock|rwlock|SpinMutex|TicketMutex)\b")

found = []
for path in sorted(SOURCES.rglob("*.rs")):
    if path.name == "lock.rs":
        continue
    for n, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if PLAIN.search(line.split("//")[0]):
            found.append(f"kernel/src/{path.name}:{n}: {line.strip()}")
print("\n".join(found) or "every lock is lock.rs's")
if found:
    print("use crate::lock::Mutex: see the top of kernel/src/lock.rs")
sys.exit(bool(found))
