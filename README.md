# App Builder for Home Assistant

Describe a small app in plain words, and App Builder has your own Claude Code or Codex build it, checks it against your home, and adds it to the Home Assistant sidebar.

![Builder conversation, validation checks, and app preview](docs/images/workflow-build.png)

The App Builder add-on runs the builder and the coding agent; the App Builder integration serves each published app in the sidebar and checks every call it makes.

## Install

Requirements: Home Assistant OS or a Supervised install on amd64 or aarch64, with Home Assistant Core 2026.10 or later and Supervisor 2026.11.1 or later.

1. Add the add-on repository and install App Builder, then press Start. App builder appears in the sidebar.

   [![Open your Home Assistant instance and show the add app repository dialog with this repository URL pre-filled.](https://my.home-assistant.io/badges/supervisor_add_addon_repository.svg)](https://my.home-assistant.io/redirect/supervisor_add_addon_repository/?repository_url=https%3A%2F%2Fgithub.com%2Fheidrickla%2Fha-app-builder)

2. Install the integration from Settings, Marketplace (HACS on Home Assistant 2026.10 and earlier), then restart Home Assistant.

   [![Open your Home Assistant instance and open this repository in Marketplace.](https://my.home-assistant.io/badges/hacs_repository.svg)](https://my.home-assistant.io/redirect/hacs_repository/?owner=heidrickla&repository=ha-app-builder&category=integration)

3. The add-on announces the integration, so Settings, Devices and services lists App Builder as discovered. Press Add, then Submit; you type nothing.

The [guide](docs/guide.md#install-without-the-buttons) covers installing without the buttons and the first likely failure.

## A first app

1. Open App builder in the sidebar and sign in to a provider: the provider button at the top opens Providers.
2. Type a request, for example "Show whether the attic lights are on, with a button to turn them off".
3. The agent plans first: the request restated, each entity resolved (a pick-one list when a name matches several) and the draft permissions. Edit it if needed, then press Build.
4. The builder runs its checks; a failure goes back to the agent with the exact output, for 5 correction rounds by default.
5. Press Publish to sidebar and choose who can open the app: admins, everyone, or named users.

## Features

- Checks: lint, entities and services against your Home Assistant, calls against the app's permissions, renders at phone and desktop width and in awkward states, an accessibility budget, icons, and the app's acceptance checks. Correction rounds are an admin setting from 0 to 20.
- Permissions per app: what it reads, calls, owns and stores, and the websites Home Assistant fetches for it. The integration checks every call as the signed-in user.
- Grants: each sensitive item (a lock, an alarm panel, a garage door, a camera, a system service) is named in one sentence, and an admin grants it to everyone who can open the app, chosen people, or admins only.
- Owned helpers and automations: logic that runs with the page closed lives in a timer, schedule, script or automation the app owns, visible in Home Assistant's editors and removed with the app. Edits made there are read back before the next build.
- Versions in git, with the permission diff of each change and restore of any earlier version.
- Page modes: built from the SDK's widgets (the default) or written by the AI, under the same checks.
- Home scan: offers the samples that fit your devices, with no model call.
- Trust panel: each app's permissions in one sentence and its last 100 calls, allowed or refused.
- Cost line: time, rounds and tokens per build, and optional caps per build and per month.
- Model assist: starter files, short check output, a repeat warning, longer turns and an optional helper model for weaker models.
- A link and a QR code for wall tablets, Home Assistant repairs for builder faults, and diagnostics with secrets masked.
- Dark and light themes, and Home Assistant's own colors in the builder.

## What the integration changes in Home Assistant

- While its entry is loaded, the integration wraps Home Assistant's automation and script run path: `AutomationEntity.async_trigger`, `ScriptEntity._async_start_run` and the private `_ScriptRun._async_step`. An app's own automations and scripts run with no person behind them, for everyone the app serves, and can be edited in Home Assistant's editors, so each runs only while the configuration loaded now has been checked against the app's permissions; otherwise the run is skipped, and a run in progress stops before its next step. Only an app's automations and scripts are checked, those an app's record owns and those the add-on made for an app (id `ab_` and 32 hex digits); every other one runs untouched, whatever its id. Unloading or removing the integration puts Home Assistant's own methods back.
- Each helper, automation and script the add-on makes for an app carries a random mark in its entity registry options (`options["app_builder"]`), which tells it from a later item of the same id. No other registry entry is written, and a mark an earlier version put on one is taken off at setup.
- For an app open to named users, the integration adds the app's panel to each listed user's sidebar, unless that user has hidden it.

## Providers

| Option | Runs | Paid by |
|---|---|---|
| Claude | the unmodified Claude Code CLI, signed in with your Claude account | your Claude plan |
| ChatGPT | the Codex app-server, signed in with Codex's device-code sign-in | your ChatGPT plan |
| API key | either agent with an Anthropic or OpenAI key | per token |
| Local model | the Codex agent pointed at an OpenAI-compatible server you run (Ollama, llama.cpp, LM Studio, vLLM) | your own hardware |

A local model is offered only once it qualifies: a 32,000-token context window, 20 of 20 tool-call probes, and 12 of 16 qualifying samples built within the configured correction rounds. App Builder stores no subscription token of its own; the [provider terms](docs/provider-terms.md) say what each provider allows.

## Sample library

`samples/` holds 158 apps people ask for, in 16 categories, with 280 versions counting follow-up changes: each with its request, expected manifest, acceptance checks and a working preview. One category holds requests the builder must decline. The samples are the regression suite an admin runs against a provider, and the library of `demo/index.html`, a clickable mock of the builder that runs in a browser.

![The sample library in the builder demo](docs/images/workflow-library.png)

![Solar, grid and battery flow](docs/images/sample-solar-flow.png)

## Documentation

| Document | Holds |
|---|---|
| [docs/guide.md](docs/guide.md) | install details, configuration, providers, local models, samples, removal, troubleshooting |
| [addon/DOCS.md](addon/DOCS.md) | add-on options, what a grant covers, the image's contents |
| [docs/design.md](docs/design.md) | what the product does and why |
| [docs/architecture.md](docs/architecture.md) | the contracts between the parts |
| [samples/SCHEMA.md](samples/SCHEMA.md) | the sample format |
| [docs/development.md](docs/development.md) | contributing: setup, gates, tests, commit style |

## License

MIT. See [LICENSE](LICENSE).
