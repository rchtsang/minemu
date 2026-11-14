#!/bin/sh
# Grades a scratch copy of conformance/ and checks the Gradescope results.
# Usage: smoke.sh [MINEMU]   (defaults to minemu on PATH)
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=${MINEMU_REPO:-$(cd "$here/../.." && pwd)}
export MINEMU="${1:-minemu}"
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
cp -r "$repo/conformance" "$scratch/submission"
PYTHONPATH="$here" python3 -m minemu_grade "$here/smoke/grader.toml" \
  --submission "$scratch/submission" --results "$scratch/results.json" --minemu "$MINEMU"
python3 - "$scratch/results.json" <<'PY'
import json, sys
results = json.load(open(sys.argv[1]))
scores = [(t["name"], t["score"], t["status"]) for t in results["tests"]]
assert scores[0][1:] == (10, "passed"), scores
assert scores[1][1:] == (10, "passed"), scores
assert scores[2][1:] == (6.0, "failed"), scores
assert results["score"] == 26.0, results["score"]
assert "FAIL uart0_not_contains" in results["tests"][2]["output"], results["tests"][2]["output"]
print("grader smoke: ok", scores)
PY
