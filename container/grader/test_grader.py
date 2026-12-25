"""Unit tests for minemu_grade file/metadata checks and read-only grading."""

from __future__ import annotations

import os
import tempfile
import unittest
from pathlib import Path

from minemu_grade.grader import grade, load_config

PNG_BYTES = b"\x89PNG\r\n\x1a\n" + b"\x00" * 16
JPG_BYTES = b"\xff\xd8\xff\xe0" + b"\x00" * 16

VALID_METADATA = """\
hw: 0
name: Jane Doe
email: jdoe@stevens.edu
collaborators: []
ai:
- opencode-free:
  - debugging build errors

pledge: I pledge on my honor that I have abided by the Stevens Honor System.
"""

HW0_TOML = """\
[files]
name = "file_check"
points = 0
required = ["metadata.yml"]
one_of = [
  ["host.png", "host.jpg", "host.jpeg"],
  ["build.png", "build.jpg", "build.jpeg"],
  ["run.png", "run.jpg", "run.jpeg"],
]

[files.metadata]
path = "metadata.yml"
hw = 0
"""


class GraderFileCheckTests(unittest.TestCase):
    def _grade_hw0(self, files: dict[str, bytes | str]) -> dict:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cfg_path = root / "grader.toml"
            cfg_path.write_text(HW0_TOML)
            sub = root / "submission"
            sub.mkdir()
            for name, content in files.items():
                target = sub / name
                target.parent.mkdir(parents=True, exist_ok=True)
                if isinstance(content, bytes):
                    target.write_bytes(content)
                else:
                    target.write_text(content)
            return grade(load_config(cfg_path), sub, minemu="minemu")

    def test_valid_hw0_submission(self) -> None:
        result = self._grade_hw0(
            {
                "metadata.yml": VALID_METADATA,
                "host.png": PNG_BYTES,
                "build.jpg": JPG_BYTES,
                "run.jpeg": JPG_BYTES,
            }
        )
        self.assertEqual(len(result["tests"]), 1)
        check = result["tests"][0]
        self.assertEqual(check["name"], "file_check")
        self.assertEqual(check["status"], "passed")
        self.assertIn("metadata.yml", check["output"])
        self.assertIn("host.png", check["output"])

    def test_missing_screenshot_and_wrong_hw(self) -> None:
        bad_meta = VALID_METADATA.replace("hw: 0", "hw: 1")
        result = self._grade_hw0(
            {
                "metadata.yml": bad_meta,
                "host.png": PNG_BYTES,
                "build.png": PNG_BYTES,
            }
        )
        check = result["tests"][0]
        self.assertEqual(check["status"], "failed")
        self.assertIn("Missing one of: run.png, run.jpg, run.jpeg", check["output"])
        self.assertIn("expected hw: 0, got 1", check["output"])

    def test_rejects_placeholders_and_bad_png_header(self) -> None:
        placeholder_meta = VALID_METADATA.replace("Jane Doe", "<your name>")
        result = self._grade_hw0(
            {
                "metadata.yml": placeholder_meta,
                "host.png": b"not actually a png",
                "build.png": PNG_BYTES,
                "run.png": PNG_BYTES,
            }
        )
        check = result["tests"][0]
        self.assertEqual(check["status"], "failed")
        self.assertIn("valid PNG image", check["output"])
        self.assertIn("'name'", check["output"])

    def test_rejects_non_list_collaborators(self) -> None:
        bad_meta = VALID_METADATA.replace("collaborators: []", "collaborators: none")
        result = self._grade_hw0(
            {
                "metadata.yml": bad_meta,
                "host.png": PNG_BYTES,
                "build.png": PNG_BYTES,
                "run.png": PNG_BYTES,
            }
        )
        check = result["tests"][0]
        self.assertEqual(check["status"], "failed")
        self.assertIn("'collaborators' must be a YAML list", check["output"])

    def test_does_not_mutate_submission_with_overlay(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            hidden = root / "hidden"
            hidden.mkdir()
            (hidden / "secret.txt").write_text("hidden")
            cfg_path = root / "grader.toml"
            cfg_path.write_text(
                """\
[submission]
build = ["test -f overlaid/secret.txt"]

[[overlay]]
from = "hidden"
to = "overlaid"

[[test]]
name = "dummy"
manifest = "missing.toml"
points = 5
"""
            )
            sub = root / "submission"
            sub.mkdir()
            (sub / "Makefile").write_text("all:\n\t@true\n")
            os.chmod(sub, 0o555)
            try:
                result = grade(load_config(cfg_path), sub, minemu="false")
            finally:
                os.chmod(sub, 0o755)
            self.assertFalse((sub / "overlaid").exists())
            # Build passed because overlay landed in the scratch copy; test ran.
            self.assertEqual(result["tests"][0]["name"], "dummy")
            self.assertNotIn("Not run: the build failed.", result["tests"][0]["output"])


if __name__ == "__main__":
    unittest.main()
