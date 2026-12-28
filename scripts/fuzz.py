#!/usr/bin/env python3
"""Tries to break what reads from the network: fuzz.py <seconds>. Run by `make fuzz`.

Each file in fuzz/targets is one thing that reads what a stranger can send. They are built
once and then run side by side. What was learned is kept in fuzz/corpus for the next time, and
input that broke something is in fuzz/artifacts.

Python's standard library only.
"""

import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
# The container has Debian's C library, and cargo-fuzz would take its own.
BUILT = ["--target", "x86_64-unknown-linux-gnu", "--target-dir", "target/checks/fuzz"]


def main(seconds):
    if subprocess.run(["cargo", "fuzz", "build", *BUILT], cwd=ROOT).returncode:
        sys.exit("it does not build")
    running = {}
    for target in sorted(path.stem for path in (ROOT / "fuzz" / "targets").glob("*.rs")):
        (ROOT / "fuzz" / "corpus" / target).mkdir(parents=True, exist_ok=True)
        options = ["-dict=fuzz/words", f"-max_total_time={seconds}", "-timeout=5", "-rss_limit_mb=512"]
        log = open(ROOT / "target" / "checks" / f"{target}.log", "w+")
        command = ["cargo", "fuzz", "run", *BUILT, target, "--", *options]
        running[target] = subprocess.Popen(command, cwd=ROOT, stdout=log, stderr=log), log
    broken = []
    for target, (process, log) in running.items():
        failed = process.wait()
        log.seek(0)
        lines = log.read().splitlines()
        covered = [line for line in lines if " cov: " in line]
        print(f"{target}: {'BROKEN' if failed else 'ok'}, {lines[-1] if lines else ''}")
        print(f"    {covered[-1].strip() if covered else 'nothing ran'}")
        if failed:
            broken.append(target)
            print("\n".join(lines[-40:]))
    if broken:
        sys.exit(f"broken: {', '.join(broken)}. The input is in fuzz/artifacts")


if __name__ == "__main__":
    main(int(sys.argv[1]) if len(sys.argv) > 1 else 20)
