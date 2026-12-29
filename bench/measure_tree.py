#!/usr/bin/env python3
"""Measure peak proportional (PSS) and resident (RSS) memory of a process tree.

Samples /proc/<pid>/smaps_rollup for the launched process and all of its
descendants for a fixed window after launch, then prints the peak PSS sample,
the peak summed RSS, and a per-process breakdown. Linux only (requires
smaps_rollup, Linux 4.14+).

Usage:
    python3 measure_tree.py [--wait SECONDS] [--interval SECONDS] [--json] -- CMD...

The whole process group is terminated when the measurement window ends.
This is a quick comparative tool, not a precision benchmark: software GL under
Xvfb, cache warm-up, and background services all affect the result.
"""

from __future__ import annotations

import argparse
import json
import os
import signal
import subprocess
import sys
import time
from dataclasses import dataclass, field


@dataclass
class ProcessMemory:
    """Memory snapshot of one process, in KiB."""

    pid: int
    comm: str
    pss_kib: int
    rss_kib: int


@dataclass
class Sample:
    """A point-in-time snapshot of a process tree."""

    processes: list[ProcessMemory] = field(default_factory=list)

    @property
    def total_pss_kib(self) -> int:
        """Sum of PSS across all sampled processes."""
        return sum(p.pss_kib for p in self.processes)

    @property
    def total_rss_kib(self) -> int:
        """Sum of RSS across all sampled processes (overcounts shared pages)."""
        return sum(p.rss_kib for p in self.processes)


def read_comm(pid: int) -> str:
    """Return the process command name, or '?' if the process is gone."""
    try:
        with open(f"/proc/{pid}/comm", encoding="utf-8", errors="replace") as f:
            return f.read().strip()
    except OSError:
        return "?"


def read_smaps_rollup(pid: int) -> tuple[int, int] | None:
    """Return (PSS, RSS) in KiB for a pid, or None if unavailable."""
    pss: int | None = None
    rss: int | None = None
    try:
        with open(f"/proc/{pid}/smaps_rollup", encoding="utf-8") as f:
            for line in f:
                key, _, value = line.partition(":")
                if key == "Pss":
                    pss = int(value.split()[0])
                elif key == "Rss":
                    rss = int(value.split()[0])
                if pss is not None and rss is not None:
                    break
    except (OSError, ValueError):
        return None
    if pss is None or rss is None:
        return None
    return pss, rss


def descendant_pids(root_pid: int) -> set[int]:
    """Return root_pid plus all of its live descendants."""
    children: dict[int, list[int]] = {}
    try:
        entries = os.listdir("/proc")
    except OSError:
        return {root_pid}
    for entry in entries:
        if not entry.isdigit():
            continue
        pid = int(entry)
        try:
            with open(f"/proc/{pid}/stat", encoding="utf-8", errors="replace") as f:
                data = f.read()
            # Fields after the last ')' start with: state ppid pgrp ...
            fields = data.rsplit(")", 1)[1].split()
            ppid = int(fields[1])
        except (OSError, ValueError, IndexError):
            continue
        children.setdefault(ppid, []).append(pid)

    pids: set[int] = set()
    stack = [root_pid]
    while stack:
        current = stack.pop()
        if current in pids:
            continue
        pids.add(current)
        stack.extend(children.get(current, []))
    return pids


def snapshot_tree(root_pid: int) -> Sample:
    """Snapshot memory for root_pid and all of its descendants."""
    processes: list[ProcessMemory] = []
    for pid in descendant_pids(root_pid):
        memory = read_smaps_rollup(pid)
        if memory is None:
            continue
        pss_kib, rss_kib = memory
        processes.append(ProcessMemory(pid, read_comm(pid), pss_kib, rss_kib))
    return Sample(processes)


def measure(command: list[str], wait_seconds: float, interval_seconds: float) -> dict:
    """Run command for wait_seconds and return peak memory statistics."""
    if not command:
        raise ValueError("no command supplied")
    if wait_seconds <= 0 or interval_seconds <= 0:
        raise ValueError("wait and interval must be positive")

    try:
        proc = subprocess.Popen(
            command,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
    except OSError as error:
        raise RuntimeError(f"failed to launch {command[0]!r}: {error}") from error

    start = time.monotonic()
    peak_pss_sample = Sample()
    peak_rss_kib = 0
    peak_processes = 0
    samples = 0
    exited_early = False

    def consider(sample: Sample) -> None:
        nonlocal peak_pss_sample, peak_rss_kib, peak_processes, samples
        if not sample.processes:
            return
        samples += 1
        peak_processes = max(peak_processes, len(sample.processes))
        peak_rss_kib = max(peak_rss_kib, sample.total_rss_kib)
        if sample.total_pss_kib >= peak_pss_sample.total_pss_kib:
            peak_pss_sample = sample

    try:
        while time.monotonic() - start < wait_seconds:
            time.sleep(interval_seconds)
            if proc.poll() is not None:
                exited_early = True
                break
            consider(snapshot_tree(proc.pid))
        if proc.poll() is None:
            consider(snapshot_tree(proc.pid))
    finally:
        try:
            os.killpg(proc.pid, signal.SIGTERM)
        except OSError:
            pass
        try:
            proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except OSError:
                pass
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                pass

    return {
        "command": command,
        "window_seconds": round(time.monotonic() - start, 2),
        "samples": samples,
        "exited_early": exited_early,
        "exit_code": proc.returncode if exited_early else None,
        "peak_pss_mib": round(peak_pss_sample.total_pss_kib / 1024, 1),
        "peak_rss_mib": round(peak_rss_kib / 1024, 1),
        "peak_processes": peak_processes,
        "peak_pss_sample": [
            {
                "pid": p.pid,
                "comm": p.comm,
                "pss_mib": round(p.pss_kib / 1024, 1),
                "rss_mib": round(p.rss_kib / 1024, 1),
            }
            for p in sorted(peak_pss_sample.processes, key=lambda item: item.pss_kib, reverse=True)
        ],
    }


def parse_args(argv: list[str]) -> argparse.Namespace:
    """Parse command line arguments (everything after '--' is the command)."""
    if "--" in argv:
        split = argv.index("--")
        own_args, command = argv[:split], argv[split + 1 :]
    else:
        own_args, command = argv, []
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--wait", type=float, default=12.0, help="measurement window in seconds")
    parser.add_argument("--interval", type=float, default=0.25, help="sampling interval in seconds")
    parser.add_argument("--json", action="store_true", help="print the result as JSON")
    parser.add_argument("command", nargs=argparse.REMAINDER, help="command to run (after --)")
    args = parser.parse_args(own_args)
    args.command = command or args.command
    if args.command and args.command[0] == "--":
        args.command = args.command[1:]
    return args


def main(argv: list[str] | None = None) -> int:
    """Entry point."""
    args = parse_args(list(sys.argv[1:] if argv is None else argv))
    if not args.command:
        print("error: no command supplied (use: measure_tree.py [options] -- CMD...)", file=sys.stderr)
        return 2
    try:
        result = measure(args.command, args.wait, args.interval)
    except (RuntimeError, ValueError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1

    if args.json:
        print(json.dumps(result, indent=2))
        return 0

    print(f"command: {' '.join(args.command[:2])} ...")
    print(f"window: {result['window_seconds']}s ({result['samples']} samples)")
    if result["exited_early"]:
        print(f"warning: command exited early with code {result['exit_code']}")
    print(
        f"peak PSS: {result['peak_pss_mib']} MiB across {result['peak_processes']} processes "
        f"(peak summed RSS: {result['peak_rss_mib']} MiB)"
    )
    for proc in result["peak_pss_sample"]:
        print(
            f"  pid={proc['pid']:7d} pss={proc['pss_mib']:7.1f} MiB "
            f"rss={proc['rss_mib']:7.1f} MiB {proc['comm']}"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
