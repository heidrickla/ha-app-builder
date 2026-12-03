#!/usr/bin/env bash
# Builds ~/venvs/ha-app-builder with the pins the Tests workflow uses.
set -euo pipefail
cd "$(dirname "$0")/.."
# PYTHON names the interpreter: Python 3.14, as the workflows pin it (3.14.7).
PY="${PYTHON:-python3.14}"
if [ ! -x ~/venvs/ha-app-builder/bin/python ]; then
  "$PY" -m venv ~/venvs/ha-app-builder
fi
~/venvs/ha-app-builder/bin/python -m pip install --quiet --upgrade pip
~/venvs/ha-app-builder/bin/python -m pip install --quiet -r requirements_test.txt
~/venvs/ha-app-builder/bin/python -m pip list 2>/dev/null | grep -i -E "^(homeassistant|probatio|pytest-homeassistant|mypy|ruff|PyYAML|Pillow|home-assistant-frontend) "
