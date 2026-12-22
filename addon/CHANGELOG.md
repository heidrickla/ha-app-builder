# Changelog

## Unreleased

- HTTPS requests prefer the hybrid post-quantum key exchange X25519MLKEM768 and still work with servers that only have X25519 or TLS 1.2.

## 0.4.1

- Connect to Core and the Supervisor through the Supervisor Unix socket. The broker uses the socket without passing a Supervisor token to the builder.
- Keep the builder and broker in separate AppArmor profiles and cover the socket handoff with an integration test.
- Update serde_json to 1.0.157.

## 0.4.0

- A regression run keeps each sample's rounds: every round the build entered, the checks that failed in it and how it ended (passed, a correction for the checks or for the manifest, cancelled, or an error such as a provider that dropped a correction). A correction is logged only once the agent has it. Each run keeps its build events in its own folder, and a row's `log` names its own run's events (`GET /api/regression/logs/{run}/{key}`), never another run's; a row names a log only once every event is on disk, and says why otherwise. The last run's logs stay while the next run writes its own.
- A regression sample's mock home holds every entity its checks name, and the phone notify services its app calls; the plan, the static checks and the browser checks all read that one home. A check that expects a call is met by an automation the app owns that makes that call, not only by a page test; only a step that runs counts, on the target Home Assistant would use, and never a step whose target a template picks. Samples such as the laundry timer and lights left on no longer fail every round for a phone service or a light the home did not have.
- The agent can remove a file from the app's workspace (`workspace_remove`), through the same write rules, so a build that renames what the app owns no longer stays stuck on the old file. The bundle check's message for an owned file the app does not own says so.
- A build's event stream ends only after its `done` event has been sent, so a client never sees the stream close without the result.

## 0.3.5

- An app's page keeps its entity data through a brief loss of Home Assistant's connection: the page, not Home Assistant's own replay, subscribes again after a reconnect, and the states come first on the subscription's own stream, so a change right behind them is never overwritten. A first load that fails or gets no data within 10 seconds is tried again, up to three times. `ha.entities()` answers with the data, the load's error, or an error 10 seconds after the call; `ha.subscribe()` returns within 10 seconds. A view closed before its data arrived closes its subscription: one not yet sent is never sent, and one Home Assistant has not answered is closed when it answers or dropped with the socket. A view opened after the data failed to load starts it again. Pages are composed when a version is saved, so an app gets this with its next version.
- The builder's preview answers every pending request with an error when its connection closes.
- A regression or qualification build of a sample is judged in its own ownership namespace, so a person's app, such as one named `calculator-notes`, cannot change a sample's plan, checks or result.
- A sample build whose checks pass with the wrong permissions after a stopped session gets its correction in a fresh session, as every other correction does.

## 0.3.4

- An app's page shows names, areas and rooms from Home Assistant again: the SDK kept the entity facts that arrive before the panel's empty reply instead of clearing them, so tiles no longer read Unavailable. Pages are composed when a version is saved, so an app built on 0.3.3 or earlier gets the fix with its next version.
- A confirmation (remove from sidebar, delete, restore) closes when another app is opened, and acts only on the app it was opened for.
- Deleting an app holds the app lock from unpublish to removal, so a publish or restore in between cannot put back an app whose versions are then removed.
- A regression or qualification build of a sample starts fresh when a person's app has the same id, and never reads that app's versions or owned entities.
- A regression or qualification build now stops a session that repeats a search or a check without finishing, as it was meant to.

## 0.3.3

- A long card in the builder's thread, such as a plan with many rows, keeps its whole height and the thread scrolls, so the plan's confirm button is never cut off.

## 0.3.2

- An admin can run the regression suite through the builder's API with one provider: every sample of the library in widget mode, and hallway-panel, solar-flow, room-scenes and chore-chart in written mode too, built and judged as the local model's qualification judges a sample. The report gives each sample and mode its result and is kept for the next look; a run can be cancelled. The follow-up versions are not built yet.

## 0.3.1

- The builder and app pages carry airgap-theme 1.3.1: light-mode cyan reaches 4.5:1 contrast, so the SDK's light accent ink and filled buttons use the theme's cyan as it is. In the builder's Home Assistant default mode, card heading notes drop their letter-spacing and tiles their tinted gradient.

## 0.3.0

- Delete app, under the versions of an app that is not in the sidebar, removes the app with its versions and build history, so its name is free again.
- The scripted agent, used by the live test pass and CI, takes its script in the build request with every file it writes inline, and reads no file; an admin turns it on with a setting the page never shows.

## 0.2.0

- The builder's theme toggle cycles dark, light and Home Assistant default (airgap-theme 1.3.0); its icon shows the next mode. Default shows the builder in Home Assistant's colors and body font, following the Home Assistant theme around the panel. A preview keeps the airgap palette apps wear in Home Assistant, in the light or dark that default resolves to.

## 0.1.19

- App pages wear the shared airgap theme: the SDK's widget stylesheet opens with the theme's tokens from the add-on's vendored copy, and its cards, buttons, pills, bars (the theme's cyan-to-teal fill and glow), inputs, toasts, dialogs and chart colors take the theme's palette, fonts and radii, with the grid and scan background behind the page. An app follows Home Assistant's dark or light mode; the panel's Home Assistant colors are no longer applied, and Home Assistant's token names stay defined as aliases of the theme's. In the light palette, text-colored accents are darkened to keep 4.5:1 contrast.
- url is 2.5.9, which closes RUSTSEC-2026-0592.

## 0.1.18

- The builder UI wears the shared airgap theme: its tokens, buttons, cards, tabs, chips, banners and animated background, with the light and dark toggle from the theme's script. A preview gets the same palette as its Home Assistant tokens. The SDK widget stylesheet is unchanged.

## 0.1.17

- The local-model plan check explains unresolved entity rows, and headless qualification can continue with a valid access manifest when an explanatory row remains unresolved.
- Qualification checks partially written apps after a timed-out turn or repeated searches and check calls, then gives the failures to a fresh local correction turn within the configured round limit.
- Codex guidance distinguishes workspace search from Home Assistant and sample search, and asks the model to end a turn when checks repeat.
- The companion integration's integrity module now parses correctly under Python 3.

## 0.1.16

- A signed-in Claude or ChatGPT helper can read a repeated failing check and the app's files, then give one short hint in a read-only turn.
- Helper hints appear in the build and count toward its token limits. The provider sheet states when app files leave the network.

## 0.1.15

- When one check fails with the same first line three times, the next check reply or correction turn asks the model to try a different approach.

## 0.1.14

- The builder places starter files from the confirmed plan in a new workspace, and leaves existing version files alone.
- A provider can receive only the first failing check and a count of the others, in both correction turns and `run_checks`.

## 0.1.13

- Each provider has a model assist profile and a selectable turn time. The local model starts with 45-minute turns; hosted providers start with 15 minutes.
- Every build round records its failing checks, and a qualifying sample names its most repeated failure.

## 0.1.12

- The local-model check counts a file written with workspace_write or workspace_edit as written. On 0.1.11 it counted only patches, so a model that used the new tools was refused at the tool calls.

## 0.1.11

- A local model can write a whole file with workspace_write and change one place in a file with workspace_edit: two plain fields each, which a small model fills more reliably than a patch. Both go through the same write rules as every other write, and a refusal says why.
- A plan whose permissions the builder would refuse, such as one calling a service Home Assistant does not have, goes back to the model with the problems so it can fix them in the same turn. After two tries the plan goes to the person as before, with the problems shown.

## 0.1.10

- When a local model's turn runs out of time or fails, the reason names the tools the model called, how often, and the last answer it got, so a model stuck retrying one tool can be told from a slow server.
- The local-model check no longer says a timed-out sample needs a faster server; it says how to tell from the named calls.

## 0.1.9

- Codex starts again on a Supervisor install: 0.1.8 gave it a temporary directory the add-on's own start rules did not list, so every Codex sign-in, check and build was refused.

## 0.1.8

- The page checks run on a Supervisor install: Chromium's launcher could not start there, so every build that reached the browser checks failed with "Chromium ended before it said where it listens".
- Codex keeps its temporary database files in /tmp, which the agent's profile allows, instead of /var/tmp, which it refuses.
- A local-model check refused at the samples names why each sample missed, and says when the cause was App Builder's own browser checks or a server too slow to finish in time.

## 0.1.7

- The provider sheet opens on the local model while its check runs, so a check in progress no longer looks stopped.
- A check's progress catches up when the page comes back from the background, when its connection returns, when the Local model tile is picked, and every 15 seconds while the check shows, instead of showing the steps from before.
- Scrolling in a sheet, or on the dimmed area around it, no longer scrolls the page behind it.

## 0.1.6

- A local model on llama.cpp can call the builder's own tools (entities, services, areas, the workspace and the sample library): llama.cpp skipped them, so the model could only write files.
- The local-model check no longer pauses the builder while it reads the sample library.

## 0.1.5

- Checking a local model works on a Supervisor install: every tool-call probe failed there because the agent could not start.
- Codex works with llama.cpp servers and other local servers whose chat template takes one system message, and gets its file-editing tool from servers that offer only function tools.
- The local-model check keeps running when the window is closed, shows where it is when reopened, and Home Assistant notifies you when it ends.
- The check shows the step it is on and how long it has run, and says up front that it can take a long time.
- Each refusal says what to do about it, and the tool-call result names why the probes failed.
- The check's lines and result are shown once, without a doubled pass, FAIL or Refused.

## 0.1.4

- The add-on starts again after its first start: setting the mode of a directory it had already handed to the agent or the broker no longer fails.
- Stopping a build, Chromium or the broker works on a Supervisor install, where signals to them were refused.

## 0.1.3

- Owned helpers and automations can be created on a Supervisor install.
- The health check and local-model status no longer pause the builder while checking files.
- The page stops saying the integration is missing as soon as it is added, instead of at the next health check.
- With a provider signed in but none chosen, the provider button says "Choose a provider" instead of asking to sign in.

## 0.1.2

- The image cross-compiles the builder, the warden and the broker on the build machine's own platform for the target, and downloads the agent CLIs and axe-core there, so an aarch64 image built on an x86 machine no longer compiles under emulation. On a Raspberry Pi the build is native as before.

## 0.1.1

- The add-on is marked experimental in the add-on store and links to its repository.
- The add-on's configuration keeps only the keys that differ from Supervisor's defaults, and the image's base and labels are set in the Dockerfile in place of the deprecated build.yaml.
- When the integration is missing, the builder says to install it from HACS and where it then shows as discovered.
- The builder's MCP server reports the add-on version to the agent.

## 0.1.0

- The add-on image: the builder server with a health endpoint, Claude Code, Codex and Chromium, for amd64 and aarch64.
