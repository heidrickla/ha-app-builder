# App Builder

Describe a small app in plain words and get it built, checked and added to the Home Assistant sidebar.

The builder and every app wear the airgap theme, dark by default. An app follows Home Assistant's dark or light mode; the builder has its own toggle, which cycles dark, light and Home Assistant default.

## Install

App Builder requires Supervisor 2026.11.1 or later. If App Builder reports that Supervisor did not supply its API socket, update Supervisor and restart App Builder.

1. Add the repository: [![Add the repository to Home Assistant.](https://my.home-assistant.io/badges/supervisor_add_addon_repository.svg)](https://my.home-assistant.io/redirect/supervisor_add_addon_repository/?repository_url=https%3A%2F%2Fgithub.com%2Fheidrickla%2Fha-app-builder)
2. Install App Builder, start it, and open App builder in the sidebar: [![Show the App Builder add-on.](https://my.home-assistant.io/badges/supervisor_addon.svg)](https://my.home-assistant.io/redirect/supervisor_addon/?addon=f5e61df7_app_builder&repository_url=https%3A%2F%2Fgithub.com%2Fheidrickla%2Fha-app-builder)
3. Install the App Builder integration from Settings, Marketplace and restart Home Assistant (use HACS on Home Assistant 2026.10 and earlier): [![Open this repository in Marketplace.](https://my.home-assistant.io/badges/hacs_repository.svg)](https://my.home-assistant.io/redirect/hacs_repository/?owner=heidrickla&repository=ha-app-builder&category=integration)
4. The add-on announces the integration, so Settings, Devices and services lists App Builder as discovered. Press Add, then Submit.

Without the buttons: Settings, Apps, App store, the menu at the top right, Repositories, add `https://github.com/heidrickla/ha-app-builder`, and install App Builder from the list; add the same URL to Marketplace (HACS on Home Assistant 2026.10 and earlier) as a custom Integration repository.

Until the integration is set up, the builder says so and links to Settings, Devices and services.

## Options

Every option is optional: sign in to Claude or ChatGPT from the builder's Providers instead of setting a key.

| Option | Use |
|---|---|
| `anthropic_api_key` | an Anthropic API key, instead of signing in with a Claude account |
| `openai_api_key` | an OpenAI API key, instead of Sign in with ChatGPT |
| `local_api_key` | the key a local model server asks for, if any |
| `log_level` | how much the add-on writes to its log |

## What a grant covers

An app does what you ask it to. When you describe it, the builder writes down what it reads, what it calls, what it creates, what it stores and which websites it fetches from. Some of that is sensitive, and the builder names each sensitive item in one sentence and asks you before the app is published:

- acting on a lock, an alarm panel, or a garage door, gate or door, and on anything wired to one (a switch on a lock's device, a helper that acts on one);
- seeing a camera, or anything that shows one;
- a system service: restarting or stopping Home Assistant, installing updates, backups and add-ons;
- a service that can reach devices it was not aimed at, such as `scene.apply`, which can set any device, locks included, or `remote.send_command`, which sends whatever codes a remote was taught;
- a service that does more than act on the devices it names: a notification to a phone, which can show any camera, open a link or run an action on the phone; playing media or an announcement, which can play a camera too; a camera or image snapshot, which writes a file; and an integration's own service, such as setting a Z-Wave lock's user code, which does whatever the integration does with what it is given;
- handing text to a conversation agent that can act, such as `conversation.process`, since "open the garage door" is an instruction;
- running a script, scene or automation the app did not make;
- reading every entity while also calling services aimed at entities;
- a website the app fetches from;
- what an app's own automation does beyond its calls: starting on a spoken sentence, firing events, device actions, and a step whose service or target a template picks when it runs.

For each one you say whether to allow it and who among the app's users gets it: everyone who can open the app, people you choose, or admins only. Your answer is the grant. The app then does exactly that: a call runs when the app lists its service, the devices it reaches are ones the app reads or owns, and every sensitive item it touches is granted to the person using it. What the app sends with a call goes to Home Assistant as it is, and Home Assistant checks it. A grant is on the item, such as the front door lock or `scene.apply`, never on one call's values, so a granted `scene.apply` runs with whatever devices it sets.

What stays refused, with the reason: a call the app did not list (the builder adds it, and asks you if it is sensitive), a sensitive item you have not granted to that person, a target that names nothing or that Home Assistant would not accept (`entity_id: all` is refused too: the app names the devices), a call of the add-on's own service, and anything Home Assistant itself rejects.

A helper such as a template switch or a group is followed to the entities its actions act on, and those are judged as if the app had called them. A helper is followed when every step is a service call that needs no grant of its own, aimed at named entities, or a step that only tests, waits or holds other steps; its other values may be anything, and a template among them counts as reading what it reads. Any other step makes the helper's entities need a grant of their own.

Reading follows what a state shows. Reading a camera needs a grant, and so does reading anything that shows one: a group that holds a camera, or a template sensor whose template reads one. Reading a lock, a garage door or the alarm needs no grant; acting on them does. A grant on an entity read, such as a group, covers everything it shows, however many entities that is. Reading every state needs a grant when the app also calls a service aimed at entities, since those calls could then reach anything it reads. A grant may name the users it covers; one that names none covers everyone who may open the app. When a grant covers fewer people than an owned script or automation acts for, the publish asks for it again for all of them.

An owned script or automation runs for everyone who may open the app, so it is judged for all of them, when the app is published, when its owned entities change, and again whenever something it rests on changes: the app's access, a user, a group's members, an entity's area, device, floor or labels, a device class, a helper's options, a custom template. Until it is judged it does not run; a run already under way stops before its next step; and one that is refused stays held with a repair that names the reason. What its triggers, conditions and templates read is judged by the reading rule above, and every call it makes as the app's own call. A conversation trigger, an event it fires, a device action, a step whose service name or target is rendered from a template and a read of every state each need a grant. A name it sets, such as a variable called `trigger`, is read as what it is set to. A call whose values are rendered from a template runs as the call it makes; an `app_builder.call` step has its rendered target checked each time it runs, and needs no grant for it. The owner's own automations and scripts run on the owner's authority and are not part of an app's reach.

Each owned helper, script and automation is judged once more just before the publish writes it. One that needs a grant stops the publish with what to grant (the reads and calls to list, the sensitive items to grant and the users each grant must cover); after that grant the same publish goes through. One that no grant would let run stops it with the reason.

An app changes only what it owns: the helpers, scripts and automations it made. A publish that would write over, remove or rename anything else, such as an automation of your own or a lock, stops with what to grant: that item, judged by what it does now and what it would do after. If a publish fails partway, what it changed goes back to the version that was live.

An item is the app's only while it is the very item the add-on made. The add-on makes each one under a random name or id it picks (`App Builder <code>` for a helper until it is renamed, `ab_<code>` for an automation or script, which keeps it), and writes that down before it asks Home Assistant to make it, so an item made while the add-on stopped is still found to be the app's, and one of yours with a similar name or the same configuration never is. A helper, script or automation you make later under the same name or id, after the app's was deleted, is yours, and the app needs a grant to change it. However many items an app has, the ones it made stay its own; the limit on the add-on's record applies only to making new ones. If the add-on cannot keep that record (its storage is not writable or the record is damaged), publishing and unpublishing stop with an error that says so, rather than asking for a grant; reading and the app's other work go on.

The HA broker runs as its own user and handles each Home Assistant read or change on the builder's behalf. Supervisor identifies the app by its Unix socket. When App Builder runs standalone, the broker holds the configured Home Assistant token. The builder sees every entity and attribute Home Assistant reports, with short-lived camera and image access tokens removed.

## What the image contains

| Part | Version |
|---|---|
| Base image | Alpine 3.24, pinned by digest `sha256:be2656061b536c1883c4034790e21d0a09c5aaaf51968b89368a3c0371ea2c9a` |
| Chromium (page checks) | 155.0.8059.84-r0, the version in Alpine 3.24's community repository on 2026-10-26; the image takes whatever that repository holds when it is built |
| Claude Code | 2.1.308, checked against a pinned SHA-256 |
| Codex | 0.164.0, checked against a pinned SHA-256 |
| axe-core | 4.14.0, checked against a pinned SHA-256 |

Claude Code and Codex run with their shell, web access and every tool but the builder's switched off. Codex's feature list is read from the binary at the start of each session and everything outside a reviewed allowlist is turned off; the session does not start if one stays on.
