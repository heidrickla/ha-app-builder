"""Constants for the App Builder integration."""

from __future__ import annotations

from typing import Final

DOMAIN: Final = "app_builder"
# Kept equal to manifest.json and pyproject.toml; tools/validate_local.py checks.
INTEGRATION_VERSION: Final = "0.1.4"

CONF_BUILDER_URL: Final = "builder_url"
CONF_ADVANCED: Final = "advanced"

# The add-on's slug in its config.yaml; Supervisor prefixes the repository hash.
ADDON_SLUG: Final = "app_builder"
ADD_REPOSITORY_URL: Final = (
    "https://my.home-assistant.io/redirect/supervisor_add_addon_repository/"
    "?repository_url=https%3A%2F%2Fgithub.com%2Fheidrickla%2Fha-app-builder"
)

STORAGE_VERSION: Final = 1
STORAGE_KEY: Final = f"{DOMAIN}.apps"

TITLE: Final = "App Builder"
