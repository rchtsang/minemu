"""Builds a submission, runs `minemu test` manifests, and writes Gradescope results.

Configuration (grader.toml):

    [files]                                # optional file/metadata check (runs first)
    name = "file_check"                    # Gradescope test name (default "file_check")
    points = 0                             # optional points (default 0)
    visibility = "visible"                 # Gradescope visibility (default "visible")
    required = ["metadata.yml"]            # required non-empty regular files
    one_of = [                             # each group requires >= 1 matching file
      ["host.png", "host.jpg", "host.jpeg"],
    ]

    [files.metadata]                       # optional YAML metadata validation
    path = "metadata.yml"                  # relative to submission (default "metadata.yml")
    hw = 0                                 # expected integer hw number (optional)

    [submission]
    build = ["make clean", "make image"]   # shell commands, run in the project root
    build_timeout = 600                    # seconds (default 600)

    [[overlay]]                            # copied into the scratch project before building
    from = "hidden/hw1"                    # relative to the grader.toml directory
    to = "tests/hidden/hw1"                # relative to the project root

    [[test]]
    name = "echo"
    manifest = "tests/hw1/echo.toml"       # relative to the project root
    points = 10
    setup = "make -C tests/hw1 prepare-echo"   # optional shell command
    timeout = 120                          # seconds (default 120)
    visibility = "visible"                 # Gradescope visibility (default "visible")
    partial = false                        # true: points scale with passed assertions
"""

from __future__ import annotations

import argparse
import json
import re
import shutil
import subprocess
import sys
import tempfile
try:
    import tomllib
except ModuleNotFoundError:  # Python 3.10 (Ubuntu 22.04 gradescope base)
    import tomli as tomllib
from dataclasses import dataclass, field
from pathlib import Path

OUTPUT_LIMIT = 4000
UART_TAIL_LINES = 20
PLACEHOLDER_RE = re.compile(r"<[^>\s][^>]*>")
IMAGE_MAGIC: dict[str, tuple[bytes, str]] = {
    ".png": (b"\x89PNG\r\n\x1a\n", "PNG"),
    ".jpg": (b"\xff\xd8\xff", "JPEG"),
    ".jpeg": (b"\xff\xd8\xff", "JPEG"),
}


@dataclass
class MetadataSpec:
    path: str = "metadata.yml"
    hw: int | None = None


@dataclass
class FilesConfig:
    name: str = "file_check"
    points: float = 0.0
    visibility: str = "visible"
    required: list[str] = field(default_factory=list)
    one_of: list[list[str]] = field(default_factory=list)
    metadata: MetadataSpec | None = None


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
    files: FilesConfig | None = None
    build: list[str] = field(default_factory=list)
    build_timeout: float = 600
    overlays: list[tuple[Path, str]] = field(default_factory=list)
    tests: list[Test] = field(default_factory=list)


def load_config(path: Path) -> Config:
    raw = tomllib.loads(path.read_text())
    submission = raw.get("submission", {})
    files_raw = raw.get("files")
    files_cfg: FilesConfig | None = None
    if files_raw is not None:
        meta_raw = files_raw.get("metadata")
        meta_spec = (
            MetadataSpec(
                path=str(meta_raw.get("path", "metadata.yml")),
                hw=meta_raw.get("hw"),
            )
            if meta_raw is not None
            else None
        )
        files_cfg = FilesConfig(
            name=str(files_raw.get("name", "file_check")),
            points=float(files_raw.get("points", 0.0)),
            visibility=str(files_raw.get("visibility", "visible")),
            required=[str(item) for item in files_raw.get("required", [])],
            one_of=[
                [str(option) for option in group]
                for group in files_raw.get("one_of", [])
            ],
            metadata=meta_spec,
        )
    config = Config(
        files=files_cfg,
        build=list(submission.get("build", [])),
        build_timeout=float(submission.get("build_timeout", 600)),
        overlays=[(path.parent / o["from"], o["to"]) for o in raw.get("overlay", [])],
        tests=[Test(**test) for test in raw.get("test", [])],
    )
    if not config.tests and config.files is None:
        raise ValueError(f"{path}: expected [files] or at least one [[test]] entry")
    return config


def tail(text: str, limit: int = OUTPUT_LIMIT) -> str:
    return text if len(text) <= limit else "…" + text[-limit:]


def resolve_project_root(root: Path) -> Path:
    """Returns the project directory inside a submission (root or single subdir with Makefile)."""
    if (root / "Makefile").is_file():
        return root
    subdirs = [
        entry
        for entry in root.iterdir()
        if entry.is_dir() and not entry.is_symlink() and (entry / "Makefile").is_file()
    ]
    if len(subdirs) == 1:
        return subdirs[0]
    return root


def _is_valid_regular_file(path: Path) -> tuple[bool, str | None]:
    if path.is_symlink():
        return False, f"{path.name}: symbolic links are not allowed"
    if not path.is_file():
        return False, None
    if path.stat().st_size == 0:
        return False, f"{path.name}: file is empty"
    magic_info = IMAGE_MAGIC.get(path.suffix.lower())
    if magic_info is not None:
        magic, label = magic_info
        with path.open("rb") as handle:
            head = handle.read(len(magic))
        if not head.startswith(magic):
            return False, f"{path.name}: file does not appear to be a valid {label} image"
    return True, None


def _find_submission_file(rel: str, submission: Path, project_root: Path) -> Path | None:
    candidate = submission / rel
    if candidate.exists() or candidate.is_symlink():
        return candidate
    if project_root != submission:
        nested = project_root / rel
        if nested.exists() or nested.is_symlink():
            return nested
    return None


def _contains_placeholder(value: object) -> bool:
    if isinstance(value, str):
        return bool(PLACEHOLDER_RE.search(value))
    if isinstance(value, list):
        return any(_contains_placeholder(item) for item in value)
    if isinstance(value, dict):
        return any(
            _contains_placeholder(k) or _contains_placeholder(v)
            for k, v in value.items()
        )
    return False


def _validate_metadata(spec: MetadataSpec, submission: Path) -> list[str]:
    meta_path = submission / spec.path
    ok, problem = _is_valid_regular_file(meta_path)
    if not ok:
        return [problem or f"Missing required metadata file: {spec.path}"]

    import yaml

    try:
        data = yaml.safe_load(meta_path.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, yaml.YAMLError) as exc:
        return [f"{spec.path}: invalid YAML ({exc})"]

    if not isinstance(data, dict):
        return [f"{spec.path}: top-level YAML value must be a mapping"]

    errors: list[str] = []
    required_keys = ("hw", "name", "email", "collaborators", "ai", "pledge")
    for key in required_keys:
        if key not in data:
            errors.append(f"{spec.path}: missing required key '{key}'")
    if errors:
        return errors

    hw_val = data["hw"]
    if isinstance(hw_val, bool) or not isinstance(hw_val, int):
        errors.append(f"{spec.path}: 'hw' must be an integer")
    elif spec.hw is not None and hw_val != spec.hw:
        errors.append(f"{spec.path}: expected hw: {spec.hw}, got {hw_val}")

    name = data["name"]
    if not isinstance(name, str) or not name.strip() or _contains_placeholder(name):
        errors.append(f"{spec.path}: 'name' must be a non-empty string with placeholders replaced")

    email = data["email"]
    if (
        not isinstance(email, str)
        or "@" not in email
        or not email.strip()
        or _contains_placeholder(email)
    ):
        errors.append(f"{spec.path}: 'email' must be a valid email address with placeholders replaced")

    collaborators = data["collaborators"]
    if not isinstance(collaborators, list):
        errors.append(
            f"{spec.path}: 'collaborators' must be a YAML list (use [] if none)"
        )
    elif _contains_placeholder(collaborators) or any(
        not isinstance(item, str) or not item.strip() for item in collaborators
    ):
        errors.append(
            f"{spec.path}: each 'collaborators' entry must be a non-empty string without placeholders"
        )

    ai = data["ai"]
    if not isinstance(ai, list):
        errors.append(f"{spec.path}: 'ai' must be a YAML list (use [] if none)")
    elif _contains_placeholder(ai):
        errors.append(f"{spec.path}: replace placeholder values in 'ai'")
    else:
        for entry in ai:
            if isinstance(entry, str):
                if not entry.strip():
                    errors.append(f"{spec.path}: 'ai' entries must be non-empty")
                    break
            elif isinstance(entry, dict):
                if not entry:
                    errors.append(f"{spec.path}: 'ai' mapping entries must be non-empty")
                    break
            else:
                errors.append(f"{spec.path}: invalid entry in 'ai'")
                break

    pledge = data["pledge"]
    if (
        not isinstance(pledge, str)
        or "stevens honor system" not in pledge.lower()
        or _contains_placeholder(pledge)
    ):
        errors.append(
            f"{spec.path}: 'pledge' must include the Stevens Honor System pledge"
        )

    return errors


def check_files(files_cfg: FilesConfig, submission: Path) -> dict:
    project_root = resolve_project_root(submission)
    problems: list[str] = []
    found: list[str] = []

    for rel in files_cfg.required:
        candidate = _find_submission_file(rel, submission, project_root)
        if candidate is None:
            problems.append(f"Missing required file: {rel}")
            continue
        ok, problem = _is_valid_regular_file(candidate)
        if not ok:
            problems.append(problem or f"Invalid file: {rel}")
        else:
            found.append(rel)

    for group in files_cfg.one_of:
        matched: str | None = None
        group_errors: list[str] = []
        for rel in group:
            candidate = _find_submission_file(rel, submission, project_root)
            if candidate is None:
                continue
            ok, problem = _is_valid_regular_file(candidate)
            if ok:
                matched = rel
                break
            if problem:
                group_errors.append(problem)
        if matched is not None:
            found.append(matched)
        elif group_errors:
            problems.extend(group_errors)
        else:
            problems.append("Missing one of: " + ", ".join(group))

    if files_cfg.metadata is not None:
        meta_errors = _validate_metadata(files_cfg.metadata, submission)
        if meta_errors:
            problems.extend(meta_errors)
        elif files_cfg.metadata.path not in found:
            found.append(files_cfg.metadata.path)

    passed = not problems
    if passed:
        output = "All required submission files verified: " + ", ".join(found)
    else:
        output = "\n".join(problems)

    return {
        "name": files_cfg.name,
        "max_score": files_cfg.points,
        "score": files_cfg.points if passed else 0.0,
        "status": "passed" if passed else "failed",
        "visibility": files_cfg.visibility,
        "output": tail(output),
    }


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


def run_test(test: Test, project_root: Path, minemu: str) -> dict:
    result = {
        "name": test.name,
        "max_score": test.points,
        "score": 0.0,
        "visibility": test.visibility,
    }
    notes = []
    if test.setup:
        ok, output = run_shell(test.setup, project_root, test.timeout)
        if not ok:
            result.update(status="failed", output=tail("Test setup failed.\n" + output))
            return result
    with tempfile.TemporaryDirectory() as scratch:
        report_path = Path(scratch) / "report.json"
        command = [minemu, "test", test.manifest, "--report-file", str(report_path)]
        try:
            done = subprocess.run(
                command,
                cwd=project_root,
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
    results: list[dict] = []
    if config.files is not None:
        results.append(check_files(config.files, submission))

    if not config.tests and not config.build:
        return {
            "score": round(sum(test["score"] for test in results), 2),
            "tests": results,
        }

    # Grade inside a writable scratch copy so /autograder/submission stays read-only.
    with tempfile.TemporaryDirectory() as scratch:
        work_sub = Path(scratch) / "submission"
        shutil.copytree(
            submission,
            work_sub,
            symlinks=False,
            ignore=shutil.ignore_patterns(".git"),
        )
        # Ensure owner write bits on the scratch copy even if submission was 0555/0444.
        work_sub.chmod(work_sub.stat().st_mode | 0o700)
        for entry in work_sub.rglob("*"):
            mode = entry.stat().st_mode
            entry.chmod(mode | (0o700 if entry.is_dir() else 0o600))
        project_root = resolve_project_root(work_sub)

        for source, destination in config.overlays:
            target = project_root / destination
            if source.is_dir():
                shutil.copytree(source, target, dirs_exist_ok=True)
            else:
                target.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy2(source, target)

        build_log = []
        for command in config.build:
            ok, output = run_shell(command, project_root, config.build_timeout)
            build_log.append(output)
            if not ok:
                failed_tests = [
                    {
                        "name": test.name,
                        "score": 0.0,
                        "max_score": test.points,
                        "status": "failed",
                        "visibility": test.visibility,
                        "output": "Not run: the build failed.",
                    }
                    for test in config.tests
                ]
                all_tests = results + failed_tests
                return {
                    "score": round(sum(test["score"] for test in all_tests), 2),
                    "output": tail(
                        "The build failed, so no tests ran.\n\n" + "\n".join(build_log)
                    ),
                    "tests": all_tests,
                }

        results.extend(run_test(test, project_root, minemu) for test in config.tests)

    return {
        "score": round(sum(test["score"] for test in results), 2),
        "tests": results,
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
