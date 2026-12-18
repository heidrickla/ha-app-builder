# Changelog

Changes to the App Builder integration (`custom_components/app_builder`). The add-on's changes are in [addon/CHANGELOG.md](addon/CHANGELOG.md).

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.5] - 2026-12-17

### Changed

- The README leads with the builder overview screenshot and states the Supervisor version the App Builder add-on needs (2026.11.1 or later). The integration's code is unchanged; the add-on's changes since 0.1.4 are in add-on 0.4.1 ([addon/CHANGELOG.md](addon/CHANGELOG.md)).

## [0.1.4] - 2026-12-03

### Fixed

- An app's panel ends each subscription once, whatever ends it: the page releasing it, a reload, the connection closing, or Home Assistant refusing it. A subscription Home Assistant refuses ends there: the page gets the error, its events stop, and nothing is closed. One released while Home Assistant still owes its answer is answered `cancelled` at once and closed once when the answer lands.
- The integration declares `diagnostics` and `repairs`, which it imports, as after-dependencies: when they are in use, Home Assistant sets them up before App Builder.

## [0.1.3] - 2026-12-03

### Fixed

- An app's panel closes a subscription the page dropped, or a page reload tore down, at once or when Home Assistant answers. A dropped subscription whose open was still pending is answered `cancelled`; one already open was answered `ok` then. A reload closes the old page's port, so it hears nothing more. An answer for an earlier load never reaches the next one.
- An app's page is told when Home Assistant's connection comes back, so it subscribes again; `app_builder/app/subscribe` with `snapshot: true` sends the readable states as the subscription's first event, and the panel passes them to the page before its reply.
- An app's subscriptions end with Home Assistant's socket instead of being replayed by the frontend: the page subscribes again itself, so a view closed while the connection was down no longer comes back as a subscription nobody holds. A subscription waiting when the socket closes is answered with `connection_lost`.

## [0.1.2] - 2026-12-03

### Fixed

- An app's page fills the window again. Home Assistant gives a custom panel no height of its own, so the app's frame had shrunk to 150 px.

## [0.1.1] - 2026-10-30

### Changed

- Adding the integration by hand asks for nothing to be typed: it finds the App Builder add-on through Supervisor and uses its sidebar path as the builder link. The link for a builder elsewhere moved into a collapsed Advanced section.
- When the add-on is not installed, setup shows how to install it and checks again on Submit.

### Removed

- `render_readme` from `hacs.json`, which HACS no longer reads.

## [0.1.0] - 2026-10-26

### Added

- Panels for published apps, the app page check, manifest enforcement on every call, Supervisor discovery from the add-on, repairs and diagnostics.
