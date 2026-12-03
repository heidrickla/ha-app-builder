"""Put the repository root on sys.path so `custom_components` imports in tests."""

import os
import shutil
import sys
from pathlib import Path

import homeassistant.components
from pytest_homeassistant_custom_component.common import get_test_config_dir

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))


def pytest_configure() -> None:
    """Copy Home Assistant's own blueprints into the shared test config before the workers start.

    Each worker otherwise copies them on first use into the same folder, and two at once fail.
    """
    for source in Path(homeassistant.components.__file__).parent.glob("*/blueprints"):
        target = get_test_config_dir("blueprints", source.parent.name, "homeassistant")
        shutil.copytree(source, target, dirs_exist_ok=True)
