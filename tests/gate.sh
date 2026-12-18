#!/usr/bin/env bash
# Runs one gate inside the test venv: pytest, mypy, ruff or validate.
# Usage, from a checkout on a Linux file system: bash tests/gate.sh <gate>
set -euo pipefail
cd "$(dirname "$0")/.."
VENV="$HOME/venvs/ha-app-builder/bin"
case "${1:?gate name}" in
  pytest)
    # One xdist worker per CPU the cgroup quota allows (a CI job has 4 while nproc says 16), else per CPU.
    workers=$(nproc)
    if read -r quota period < /sys/fs/cgroup/cpu.max 2>/dev/null && [ "$quota" != max ]; then
      workers=$(( (quota + period - 1) / period ))
    fi
    # config_flow.py must be at 100 percent; the package gate is in pyproject.
    "$VENV/python" -m pytest tests -n "$workers" --cov --cov-report=term-missing \
      --cov-report=json:"${TMPDIR:-/tmp}/ha-app-builder-cov.json"
    "$VENV/python" - <<'PY'
import json, sys
import os
files = json.load(open(os.path.join(os.environ.get("TMPDIR") or "/tmp", "ha-app-builder-cov.json")))["files"]
cf = files["custom_components/app_builder/config_flow.py"]["summary"]
print("config_flow.py coverage:", cf["percent_covered_display"], "percent")
sys.exit(0 if cf["percent_covered"] == 100 else 1)
PY
    rm -f "${TMPDIR:-/tmp}/ha-app-builder-cov.json"
    ;;
  mypy) "$VENV/python" -m mypy custom_components/app_builder ;;
  ruff)
    "$VENV/python" -m ruff check .
    "$VENV/python" -m ruff format --check .
    ;;
  validate) "$VENV/python" tools/validate_local.py ;;
  *) echo "unknown gate: $1" >&2; exit 2 ;;
esac
