# Design

App Builder lets a Home Assistant admin describe a small app in plain words and get it built, checked and added to the sidebar. The agent doing the building is the person's own Claude Code or Codex, signed in with their own subscription, or an API key.

## Parts

| Part | Where | Does |
|---|---|---|
| Builder app | `addon/` (Rust) | the builder UI on ingress; runs the agent (the unmodified Claude Code CLI or the Codex app-server); keeps each app's versions in git; runs the checks; also ships as a plain container image for Container installs |
| Companion integration | `custom_components/app_builder/` (Python) | registers one sidebar panel per published app with its own access setting; serves each app's page in a sandboxed iframe; enforces the app's manifest on every call, as the signed-in Home Assistant user |
| Sample library | `samples/` | the apps people ask for most, each with its expected manifest, acceptance checks and a working preview; the demo's library and the builder's regression suite |
| Demo | `demo/` | a clickable mock of the builder, drawn from the sample library |

## Providers

| Option | Runs | Paid by |
|---|---|---|
| Claude | the unmodified Claude Code CLI, signed in with the person's own account | their Claude plan |
| ChatGPT | the unmodified Codex app-server, signed in through Codex's own device-code sign-in | their ChatGPT plan |
| API key | either agent with an Anthropic or OpenAI key | per token |
| Local model | the Codex agent pointed at an OpenAI-compatible server the person runs (Ollama, llama.cpp, LM Studio, vLLM) | their own hardware |

Each agent is signed in through its own sign-in, as if the person ran it themselves; the builder never sees the credentials. A Sign in with ChatGPT client registered for App Builder itself is a later step, taken only if a feature needs it; the builder then passes its client id to Codex.

A local model keeps every prompt and every entity name on the person's network, and it costs nothing per build. The trade-offs are shown before it is chosen:

- Small models give small-model results. Writing a working app means planning, writing several files, calling tools correctly and fixing what the checks reject; models in the 7 to 14 billion parameter range often fail at one of those steps, and a 30 billion parameter coder model still fails far more often than the hosted models.
- A failed build costs time without cost per token: the agent retries, and on a CPU or a small GPU one build can take many minutes.
- The model needs a context window of at least 32,000 tokens and reliable tool calling; many local builds default to smaller windows or weaker tool-call templates.
- The server must offer the OpenAI Responses API (`POST /v1/responses`), which the Codex agent uses; Ollama, llama.cpp, LM Studio and vLLM do in current releases. A server without it fails qualification with that reason.
- The checks still gate publishing: a weak model's broken app fails the checks and is never published. The cost is fewer working apps, not unsafe ones.

A local model is refused unless it qualifies. When one is added, the builder checks it and lists each requirement with its result:

| Requirement | How it is checked |
|---|---|
| Context window of at least 32,000 tokens | read from the server's model information, then confirmed by a prompt of that length that the model must answer about its start |
| Reliable tool calling | 20 tool-call probes in the agent's own format; all must parse and name a real tool |
| Builds working apps | a qualifying set of samples from the library, one per category, built end to end; at least 12 of 16 must pass every check |

A model that misses any requirement cannot be selected, and the reason is shown ("tool calls: 14 of 20 parsed"). A model that qualifies shows its measured result next to the option ("passes 41 of 158 samples" after a full run), the same suite each release runs against the hosted providers. Changing the model or the server runs the qualification again.

## A built app

An app is a frontend bundle, a manifest, and the Home Assistant automations, scripts and helpers it owns. Logic that has to run with the page closed lives in what it owns: a timer is a timer helper, a schedule is a schedule helper, an alert is an automation. Those show up with the person's other automations, where they can be read and changed, and they are removed with the app.

Apps with no home access at all are fine: a calculator or a unit converter reads nothing and calls nothing.

## The app runtime

Apps are composed from a widget library shipped in the SDK, so every app looks and behaves like Home Assistant's own cards.

| Part | Does |
|---|---|
| Widgets | the widget set of `samples/SCHEMA.md` (tile, rows, chart, flow, thermostat and the rest), bound to live entities; a widget and an entity are enough, options merge over defaults; raw page code only for what no widget covers |
| Entity queries | entities by domain, area, floor, label, device class or state, sorted and limited, with an empty state, live updates, clean names and an unavailable look; resolved against the manifest |
| History | an entity's history or statistics over a span (default 24 hours, about 12 points), served by the integration under the app's read permission |
| Context | the signed-in user, locale, time zone, units, theme and reduced motion, with no settings |
| Undo | a reversible call shows an undo toast for about 8 seconds; a confirmation step is opt-in per action and off by default |
| Dialogs and sliders | dialogs close on Esc or an outside tap and return focus; sliders act on release |
| Errors | a bad widget configuration shows a red card naming the field and the fix; skeletons while data loads |
| Icons | a bundled icon set; the checks confirm each icon exists and only the icons used are included |

## Page modes

Each build has a page mode, and each version records the mode that built it.

| Mode | The agent writes | Suits |
|---|---|---|
| Built from widgets (default) | a page composed from the SDK's widgets, with raw page code only where no widget fits | most apps: they look like Home Assistant's own cards, cost fewer tokens and pass the checks most often |
| Written by the AI | the page's own HTML, CSS and JavaScript, with every Home Assistant access still through the SDK | layouts the widgets cannot do, or a second try when a widget build does not give the result wanted |

- The person picks the mode for a new build or for the next version of an app, for example "Try a page written from scratch". Before switching, the builder states the trade-off: a written page can do layouts the widgets cannot, but it costs more tokens, varies more in look, and fails the checks more often, especially with small local models.
- What protects the home is identical in both modes: the sandboxed frame and its policy, the integration's manifest enforcement, grants, and every check (both widths, the awkward states, accessibility, the render budget, acceptance tests, the call and forbid checks).
- A written page still gets the theme tokens and the SDK's context, so it can match Home Assistant's look.
- The version history shows the mode of each version, and a restore can go back across modes.

## The manifest

Home Assistant has no per-entity permissions, so the integration checks each call against the app's manifest before passing it on.

| Row | Meaning |
|---|---|
| Reads | entity ids, or a selector such as a domain or a device class, so a new device needs no rebuild |
| Calls | the services the app may call |
| Owns | the helpers and automations the app creates |
| Stores | the app's own storage, per user or shared, held by the integration |
| Internet | off by default; an admin allows a named site, and Home Assistant fetches it so the page itself stays offline |
| Sensitive | what only the person's permission allows: acting on locks, alarm panels and garage doors, seeing cameras, system control, services that can reach devices they were not aimed at, text for an agent that can act, and the person's own scripts, scenes and automations |

The builder writes the manifest from what the person asked for, and the integration works out from it what is sensitive. Before publishing, the builder names each sensitive item in one plain sentence ("This app can unlock the front door") and asks two things: whether to allow it, and who among the app's users gets it (everyone who can open the app, chosen people, or admins only). The answer is the grant. At run time a call runs when it is in the manifest, reaches only what the app reads or owns, and every sensitive item it touches is granted to the person using it; what it sends goes to Home Assistant as it is, and Home Assistant validates it. A grant is on an item, never on one call's values.

The builder sees every entity and every attribute as Home Assistant reports it, so it builds for the home as it is; only the short-lived access token of a camera's picture is taken off.

## Build loop

1. Plan first: the agent says what it understood: the request restated, each entity it will use resolved from the live registry (a pick-one list when a name matches several), and the draft manifest. The person can edit it, then presses Build.
2. The agent writes the app from the confirmed plan, the person's entities and the builder's own skill files.
3. The builder runs the checks: parse and lint, every entity exists, every call against the manifest, every service against Home Assistant's own list, a render at phone and desktop width, a render at phone width with every entity unavailable, with empty lists and with very long names, a render and accessibility budget, every icon exists, and the app's acceptance checks.
4. Every failure goes back to the model with the check's exact output, and it corrects the app. This repeats for the configured number of correction rounds.
5. Only an app that passes every check can be published, and only once each sensitive item is granted as above. If it still fails after the last round, the person sees what failed and can rephrase the request, switch provider, or keep the draft.

Correction rounds are an admin setting in the builder: 5 by default, from 0 (no corrections) to 20. More rounds give a weaker model more chances at the cost of time, and on a paid provider, tokens. The same loop applies to local models, so qualification counts a sample as passed only if it passes within the configured rounds, and the result names the setting it was measured with ("12 of 16 within 5 rounds").

## Model assist

The builder helps the model it drives, and how much is a setting of each provider: its assist profile. A strong hosted model needs little; a small local model gets the most. The checks and the manifest rules are the same whatever the profile: assist changes what the model is given, never what an app must pass.

| Help | What the builder does | Hosted default | Local default |
|---|---|---|---|
| Write tools | `workspace_write`, `workspace_edit` and `workspace_remove`, plain fields in place of a patch | on | on |
| Plan check | a plan whose permissions the builder would refuse goes back to the model with the problems, at most twice; a headless qualification also names unresolved entity rows | on | on |
| Starter files | before the build turn, writes the app's skeleton from the confirmed plan: `app.json` with the manifest and the owned-id prefix, stub `index.html` and `app.js`, a `tests/acceptance.json` template | on | on |
| Short check output | `run_checks` and each correction round give the first failing check with its file and line, and a count of the rest | off | on |
| Repeat warning | when one check fails with the same output three times, the model is told so and asked for a different approach | on | on |
| Time per turn | 15, 30, 45 or 60 minutes | 15 | 45 |
| Helper model | when the repeat warning trips, a signed-in Claude or ChatGPT reads the failing check and the app's files in one read-only turn and gives a hint, which goes to the model as its next message | off | off |
| Helper hints per build | 1 to 5 | | 3 |

The helper is off until an admin picks one, because with it on the failing check and the app's files leave the network; the provider sheet says so beside the choice. Helper turns are counted on the build and against the caps, and use the helper's own sign-in.

A headless qualification can omit an unresolved explanatory entity row after the model's plan retries; its access manifest still has to pass the same validation and its finished app still has to pass every check. If a qualifying build turn times out or loops on searches or checks, the builder evaluates the workspace and gives the next correction round to a fresh local session. Those restarts consume the configured rounds; no helper provider is required.

Every round's failing checks are kept with the build and shown in its view, so a build that ran out of rounds or time says which check it kept failing. A local model's check runs with its assist profile, and the result names the help used ("Qualified with model assist: starter files, short output, repeat warning, 45 minute turns, Claude helped 4 times"). Changing the profile clears the result, as changing the rounds does.

## The builder

| Feature | Does |
|---|---|
| First run | sign in to a provider with a test call, then describe an app, start from a sample, or run a Home scan |
| Home scan | matches each sample's reads against the live registry and offers the ones that fit ("You have 14 battery sensors: Low batteries"), with no model call |
| Trust panel | each app's permissions in one sentence with live counts ("Can see 14 battery sensors and send a message to Alex's phone. Cannot control anything else."), and its last 100 calls with time, user, service, target and whether each was allowed or refused |
| Cost line | each build's time, rounds and tokens from the agent's own result, an estimate in currency for an API key, a running total, and optional caps per build and per month |
| Errors | every failure is one plain sentence and one action; builder faults (provider signed out, disk full, browser missing, model failed qualification) are Home Assistant repairs with a fix flow; diagnostics mask secrets |
| Wall tablet | after publish, the app's link and a QR code |
| Wording | Home Assistant's UI text rules; each provider states what leaves the network (the prompt, entity names and states) |

Later: changing an app's layout and settings without the agent, an app settings schema, export and import of an app file, a wall mode, and apps with several views.

## Changing an app

Each app keeps its versions in git. Opening an app and asking for a change builds the next version from the current one, runs the checks again, and shows how the manifest changed; any new sensitive access or internet site needs a fresh grant. The published version stays live until the new one is published, and any earlier version can be restored, with the configuration of the helpers and automations it owned. A stopped or failed build keeps its draft. If someone edits an owned automation or helper in Home Assistant's own editors, the builder reads that change in before building the next version, so it is never overwritten. The follow-up versions in `samples/` are the regression tests for changes.

## Who can do what

Only admins can build at first; the access level is configurable. Each published app has its own access setting: admins, everyone, or named users (a wall tablet's user, for example).

## Out of scope

Apps that need their own server process, open ports or native code. That is what an add-on is for, and the builder says so.

## Theme

The builder and every app wear airgap-theme, vendored in `addon/ui/airgap-theme`: its tokens, system font stacks, translucent panels and the animated grid and scan background. Dark is the default; the builder's toggle cycles dark, light and Home Assistant default (Home Assistant's own colors and font), and an app follows Home Assistant's dark or light mode in the airgap palette. Widgets keep 4.5:1 text contrast in both palettes.

## Regression suite

An admin runs the suite through the builder's API with one provider at a time: it builds every sample in `samples/` in widget mode, and a fixed set of samples in written mode as well, and runs its checks: the manifest must match, each `call` check must make that call, and no `forbid` service may appear. `refuse` samples must be declined with nothing built. The report gives each sample and mode its result. The follow-up versions are not part of the run yet. CI runs the suite with the scripted agent over a small fixed set.

## Implementation choices

| Choice | Decision |
|---|---|
| App format | plain ES modules and HTML with no build step, composed by the builder into one page |
| Parse and lint | in-process with oxc; the image carries no Node |
| App page | `iframe sandbox="allow-scripts"` with `srcdoc`; the integration checks the page starts with the exact charset, CSP and viewport metas; the panel blanks the frame on any navigation |
| SDK | one copy in `addon/sdk/`, composed into each page by the builder and used unchanged by the check harness |
| Agent writes | every file write passes the builder's approval check (inside the app's workspace); every shell command is declined; the agent runs as its own user with no read access to builder state |
| Owned helpers and automations | created and removed by the add-on through Home Assistant's own APIs; the integration records which app owns each |
| Named users | the panel is hidden by default and added to the sidebar of each listed user who has not hidden it; the integration refuses everyone else |
| Shared rules | `addon/crates/manifest-rules` is the one copy of the manifest rules; `tools/samples` depends on it and the integration's port is tested against its decisions |
