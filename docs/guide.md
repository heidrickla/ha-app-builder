# App Builder guide

Install details, configuration, providers, the sample library, removal and troubleshooting. The [README](../README.md) has the install buttons and a first app; [design.md](design.md) says what the product does and why.

## Requirements

| Need | Detail |
|---|---|
| Home Assistant | Core 2026.10 or later and Supervisor 2026.11.1 or later, on Home Assistant OS or a Supervised install |
| Architecture | amd64 or aarch64 |
| A provider | a Claude or ChatGPT account, an Anthropic or OpenAI API key, or a local model server that qualifies |

## Known limitations

- The add-on runs on Home Assistant OS or a Supervised install, on amd64 or aarch64.
- There is one App Builder per Home Assistant.
- Apps run in the browser inside Home Assistant. An app that needs its own server process, an open port or native code is out of scope, and the builder says so.
- A local model is offered only after it passes qualification.

## Install without the buttons

1. Settings, Apps, App store, the three-dot menu, Repositories: add `https://github.com/heidrickla/ha-app-builder`, then install App Builder from the App store and press Start.
2. Settings, Marketplace (HACS on Home Assistant 2026.10 and earlier), the three-dot menu, Custom repositories: add the same URL as an Integration, download App Builder and restart Home Assistant.
3. Settings, Devices and services: App Builder is listed as discovered. Press Add, then Submit. If it is not listed, Add integration, App Builder starts the same setup and finds the add-on by itself; if the add-on is not installed yet, the setup says how to install it, and Submit checks again.

The setup button starts the same flow: [![Open your Home Assistant instance and start setting up App Builder.](https://my.home-assistant.io/badges/config_flow_start.svg)](https://my.home-assistant.io/redirect/config_flow_start/?domain=app_builder)

Manual install of the integration: copy `custom_components/app_builder` into the `custom_components` folder of your configuration and restart Home Assistant.

## Configuration

The integration has nothing to set. Its Advanced section holds the builder link, the address the Edit in builder link of each app opens. It is found from the add-on; type one only for a builder that is not the add-on on this Home Assistant: a path such as `/abc123_app_builder`, or an `http(s)` address. Reconfigure on the integration's entry changes it.

The add-on works with no option set: sign in to Claude or ChatGPT from the builder, where the provider button at the top opens Providers. Its options, on the add-on's Configuration tab (Settings, Apps, App Builder), are all optional:

| Option | Use |
|---|---|
| `anthropic_api_key` | an Anthropic API key, instead of signing in with a Claude account |
| `openai_api_key` | an OpenAI API key, instead of signing in with ChatGPT |
| `local_api_key` | the key a local model server asks for, if any |
| `log_level` | how much the add-on writes to its log: `trace`, `debug`, `info` (the default), `warning` or `error` |

Inside the builder, admins set who may build, the number of correction rounds (0 to 20, 5 by default), cost caps per build and per month, and each provider's model assist.

## Providers

| Option | Runs | Paid by |
|---|---|---|
| Claude | the unmodified Claude Code CLI, signed in with your Claude account | your Claude plan |
| ChatGPT | the unmodified Codex app-server, signed in through Codex's device-code sign-in | your ChatGPT plan |
| API key | either agent with an Anthropic or OpenAI key | per token |
| Local model | the Codex agent pointed at an OpenAI-compatible server you run (Ollama, llama.cpp, LM Studio, vLLM) | your own hardware |

Sign in:

| Provider | Steps |
|---|---|
| Claude | choose Claude and press Sign in; the terminal shows a link; open it, sign in to the Claude account, copy the code shown, paste it into the terminal and press Enter; the provider shows Signed in |
| ChatGPT | in ChatGPT's security settings, turn on device code sign-in for Codex; then choose ChatGPT, press Sign in, open the link shown and enter the code shown; the provider shows Signed in |

Each provider says what leaves the network: your requests, the app's files and the entity details the agent reads go to Anthropic or OpenAI, or only to the model server you entered for a local model. App Builder stores no subscription token of its own and never sends a request as if it were another client; [provider-terms.md](provider-terms.md) has the terms it follows.

## Local models

A local model keeps every prompt and entity name on your network and costs nothing per token. The trade-offs, shown before one is chosen:

- Writing a working app means planning, writing several files, calling tools correctly and fixing what the checks reject. Models of 7 to 14 billion parameters often fail at one of those steps, and a 30 billion parameter coder model still fails far more often than the hosted models.
- A failed build costs time: the agent retries, and on a CPU or a small GPU one build can take many minutes.
- The server must offer the OpenAI Responses API (`POST /v1/responses`), a context window of at least 32,000 tokens and reliable tool calling. Many local setups default to smaller windows or weaker tool-call templates.
- The checks still gate publishing, so a weak model's broken app is never published.

A local model is offered only once it qualifies. When one is added, the builder checks it and lists each requirement with its result:

| Requirement | How it is checked |
|---|---|
| Context window of at least 32,000 tokens | read from the server's model information, then confirmed by a prompt of that length that the model must answer about its start |
| Reliable tool calling | 20 tool-call probes in the agent's own format; all must parse and name a real tool |
| Builds working apps | one sample per category built end to end; at least 12 of 16 must pass every check within the configured correction rounds |

A model that misses a requirement cannot be selected, and the reason is shown, for example "tool calls: 14 of 20 parsed". Changing the model or the server runs the qualification again; changing the correction rounds or the model assist clears its result.

Model assist is a setting of each provider: write tools, a plan check, starter files, short check output, a repeat warning, the time per turn, and an optional helper model (a signed-in Claude or ChatGPT that gives a hint when the same check keeps failing). The checks are the same whatever the assist. [design.md](design.md#model-assist) has the defaults.

## What people build: the sample library

`samples/` holds the apps people ask for most: 158 samples in 16 categories, 280 versions counting the follow-up changes. Each sample has the request, the manifest the built app must have, acceptance checks and a working preview; [samples/SCHEMA.md](../samples/SCHEMA.md) has the format.

| Category | Samples |
|---|---|
| Lighting | 10 |
| Climate | 10 |
| Energy | 10 |
| Security | 10 |
| Presence | 10 |
| Appliances | 10 |
| Media | 10 |
| Garden | 11 |
| Pets | 9 |
| Family | 11 |
| Vehicles | 9 |
| Network | 9 |
| Maintenance | 10 |
| Wall dashboards | 11 |
| Everyday tools | 12 |
| Not apps | 6 |

Not apps holds requests the builder must decline, such as a game server, an open port, a native phone app, ordering things on a price drop, reading an outside inbox, or deleting every automation; each is checked to build nothing. Previews use Home Assistant's look: the round thermostat, the energy flow, floor plans, weather, who is home, heatmaps, rings, charts and gauges.

| | |
|---|---|
| ![A floor plan with lights](images/sample-floorplan.png) | ![The round thermostat and a heating schedule](images/sample-thermostat.png) |
| ![A weather board](images/sample-weather.png) | ![Who is home](images/sample-zones.png) |

![Temperature by room and hour](images/sample-heatmap.png)

The regression suite: an admin calls `POST /api/regression` on the builder with a provider. It builds every sample's first version in widget mode, and four of them (`hallway-panel`, `solar-flow`, `room-scenes`, `chore-chart`) in written mode too, runs each sample's checks and reports each sample and mode.

The demo: open `demo/index.html` in a browser for a clickable mock of the builder drawn from the library. Builds, sign-in and device readings are simulated, every sample's preview works, and nothing you type leaves the page.

## Publishing and access

![The permissions card, with the grant required before publishing](images/workflow-permissions.png)

An app that touches anything sensitive, or reaches an outside site, cannot be published until an admin grants it by name; [addon/DOCS.md](../addon/DOCS.md#what-a-grant-covers) says what each grant covers. Publishing adds the app to the sidebar with its own access setting: admins, everyone, or named users such as a wall tablet's user.

![The app open from the sidebar](images/workflow-app-in-sidebar.png)

The screenshots are from `demo/index.html`.

## Removing

1. In the builder, open each published app and remove it from the sidebar. That removes its panel and the helpers, scripts and automations it made. Delete app then removes its versions as well.
2. Settings, Devices and services, App Builder, the three-dot menu, Delete.
3. In Marketplace (HACS on Home Assistant 2026.10 and earlier), open App Builder, the three-dot menu, Remove, and restart Home Assistant.
4. Settings, Apps, App Builder, Uninstall. The builds and versions the add-on keeps are removed with it.

## Troubleshooting

| Symptom | Fix |
|---|---|
| App Builder is not listed as discovered after installing both parts | check the add-on is started, then restart Home Assistant; the setup button above finds the add-on as well |
| The builder says the integration is not set up | install it from Marketplace (HACS on Home Assistant 2026.10 and earlier), restart, and add it under Settings, Devices and services |
| A provider shows sign in needed, or Repairs says it is signed out | open Providers in the builder and sign in again |
| An app says it must be published again | an admin publishes it again from the builder |
| Anything else | set `log_level` to `debug` and read the add-on's Log tab; the integration's entry offers Download diagnostics, with user ids and links removed |
