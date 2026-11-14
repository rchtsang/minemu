"""Builds a submission, runs `minemu test` manifests, and writes Gradescope results.

Configuration (grader.toml):

    [submission]
    build = ["make clean", "make image"]   # shell commands, run in the submission
    build_timeout = 600                    # seconds (default 600)

    [[overlay]]                            # copied into the submission before building
    from = "hidden/hw1"                    # relative to the grader.toml directory
    to = "tests/hidden/hw1"                # relative to the submission

    [[test]]
    name = "echo"
    manifest = "tests/hw1/echo.toml"       # relative to the submission
    points = 10
    setup = "make -C tests/hw1 prepare-echo"   # optional shell command
    timeout = 120                          # seconds (default 120)
    visibility = "visible"                 # Gradescope visibility (default "visible")
    partial = false                        # true: points scale with passed assertions
"""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
import tempfile
import tomllib
from dataclasses import dataclass, field
from pathlib import Path

OUTPUT_LIMIT = 4000
UART_TAIL_LINES = 20


@dataclass
class Test:
    name: str
    manifest: str
    points: float
    setup: str | None = None
    timeout: float = 120
    visibility: str = "visible"
    partial: bool = False


@dataclass
class Config:
    build: list[str] = field(default_factory=list)
    build_timeout: float = 600
    overlays: list[tuple[Path, str]] = field(default_factory=list)
    tests: list[Test] = field(default_factory=list)


def load_config(path: Path) -> Config:
    raw = tomllib.loads(path.read_text())
    submission = raw.get("submission", {})
    config = Config(
        build=list(submission.get("build", [])),
        build_timeout=float(submission.get("build_timeout", 600)),
        overlays=[(path.parent / o["from"], o["to"]) for o in raw.get("overlay", [])],
        tests=[Test(**test) for test in raw.get("test", [])],
    )
    if not config.tests:
        raise ValueError(f"{path}: no [[test]] entries")
    return config


def tail(text: str, limit: int = OUTPUT_LIMIT) -> str:
    return text if len(text) <= limit else "…" + text[-limit:]


def run_shell(command: str, cwd: Path, timeout: float) -> tuple[bool, str]:
    """Runs one shell command and returns (succeeded, combined output)."""
    try:
        done = subprocess.run(
            command,
            shell=True,
            cwd=cwd,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            errors="replace",
            timeout=timeout,
        )
    except subprocess.TimeoutExpired as error:
        output = error.stdout or ""
        if isinstance(output, bytes):
            output = output.decode(errors="replace")
        return False, f"$ {command}\n{output}\n(timed out after {timeout:g}s)"
    return done.returncode == 0, f"$ {command}\n{done.stdout}"


def describe_report(report: dict) -> str:
    """Formats a minemu JSON report for students."""
    if report.get("error"):
        lines = [f"Error: {report['error']}"]
    else:
        lines = []
        for outcome in report.get("assertions", []):
            mark = "PASS" if outcome["passed"] else "FAIL"
            text = f"{mark} {outcome['name']}: expected {outcome['expected']}"
            if outcome.get("actual") is not None:
                text += f", got {outcome['actual']}"
            lines.append(text)
    for port in ("uart0", "uart1"):
        output = report.get(port) or ""
        if output:
            shown = output.splitlines()[-UART_TAIL_LINES:]
            lines.append(f"--- {port.upper()} output (last {len(shown)} lines) ---")
            lines.extend(shown)
    if report.get("trace"):
        lines.append("--- trace values ---")
        lines.append(" ".join(f"{value:#010x}" for value in report["trace"]))
    return "\n".join(lines)


def score_report(test: Test, report: dict, exit_status: int) -> float:
    if exit_status == 0:
        return test.points
    if not test.partial or report.get("error"):
        return 0.0
    outcomes = report.get("assertions", [])
    if not outcomes:
        return 0.0
    passed = sum(1 for outcome in outcomes if outcome["passed"])
    return round(test.points * passed / len(outcomes), 2)


def run_test(test: Test, submission: Path, minemu: str) -> dict:
    result = {
        "name": test.name,
        "max_score": test.points,
        "score": 0.0,
        "visibility": test.visibility,
    }
    notes = []
    if test.setup:
        ok, output = run_shell(test.setup, submission, test.timeout)
        if not ok:
            result.update(status="failed", output=tail("Test setup failed.\n" + output))
            return result
    with tempfile.TemporaryDirectory() as scratch:
        report_path = Path(scratch) / "report.json"
        command = [minemu, "test", test.manifest, "--report-file", str(report_path)]
        try:
            done = subprocess.run(
                command,
                cwd=submission,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                errors="replace",
                timeout=test.timeout,
            )
        except subprocess.TimeoutExpired:
            result.update(
                status="failed",
                output=f"minemu did not finish within {test.timeout:g}s.",
            )
            return result
        if report_path.exists():
            report = json.loads(report_path.read_text())
        else:
            report = {"error": done.stderr.strip() or f"minemu exited {done.returncode}"}
    result["score"] = score_report(test, report, done.returncode)
    result["status"] = "passed" if done.returncode == 0 else "failed"
    notes.append(describe_report(report))
    result["output"] = tail("\n".join(notes))
    return result


def grade(config: Config, submission: Path, minemu: str) -> dict:
    for source, destination in config.overlays:
        target = submission / destination
        if source.is_dir():
            shutil.copytree(source, target, dirs_exist_ok=True)
        else:
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(source, target)

    build_log = []
    for command in config.build:
        ok, output = run_shell(command, submission, config.build_timeout)
        build_log.append(output)
        if not ok:
            return {
                "score": 0.0,
                "output": tail("The build failed, so no tests ran.\n\n" + "\n".join(build_log)),
                "tests": [
                    {
                        "name": test.name,
                        "score": 0.0,
                        "max_score": test.points,
                        "status": "failed",
                        "visibility": test.visibility,
                        "output": "Not run: the build failed.",
                    }
                    for test in config.tests
                ],
            }

    tests = [run_test(test, submission, minemu) for test in config.tests]
    return {
        "score": round(sum(test["score"] for test in tests), 2),
        "tests": tests,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="minemu_grade", description=__doc__.splitlines()[0])
    parser.add_argument("config", type=Path, help="grader.toml")
    parser.add_argument("--submission", type=Path, default=Path("/autograder/submission"))
    parser.add_argument(
        "--results", type=Path, default=Path("/autograder/results/results.json")
    )
    parser.add_argument("--minemu", default="minemu", help="minemu executable")
    args = parser.parse_args(argv)

    results = grade(load_config(args.config), args.submission.resolve(), args.minemu)
    args.results.parent.mkdir(parents=True, exist_ok=True)
    args.results.write_text(json.dumps(results, indent=2) + "\n")
    earned = results["score"]
    possible = sum(test["max_score"] for test in results["tests"])
    print(f"score: {earned:g}/{possible:g}", file=sys.stderr)
    return 0
