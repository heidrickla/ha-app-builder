"""Put the repository root on sys.path so `custom_components` imports in tests."""

import os
import shutil
import sys
from pathlib import Path

import homeassistant.components
from pytest_homeassistant_custom_component.common import get_test_config_dir

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))


def pytest_configure() -> None:
    """Prepare shared Home Assistant directories before xdist starts its workers."""
    # Core checks for the speech cache and then calls mkdir. A racing worker can miss tts.speak.
    Path(get_test_config_dir("tts")).mkdir(exist_ok=True)
    for source in Path(homeassistant.components.__file__).parent.glob("*/blueprints"):
        target = get_test_config_dir("blueprints", source.parent.name, "homeassistant")
        shutil.copytree(source, target, dirs_exist_ok=True)
