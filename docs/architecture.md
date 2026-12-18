# Architecture

The contracts between the builder add-on (`addon/`, Rust), the companion integration (`custom_components/app_builder/`, Python), the app page and its SDK, the agent CLIs and the sample library. [design.md](design.md) says what the product does; [development.md](development.md) has the repository layout, setup and gates. Every external mechanism below names the source it was read from on 2026-10-26.

Versions read: Home Assistant Core 2026.10.4, Supervisor 2026.10.4, frontend 20260930.5, aiohttp 3.14.5, probatio 0.13.0; Claude Code 2.1.302 (installed CLI and code.claude.com docs), pinned 2.1.308; Codex CLI 0.163.0 (installed, schema generated from it), source and assets rust-v0.164.0, pinned 0.164.0; Ollama v0.40.11, llama.cpp server README at tag v0.7.0, LM Studio docs (v1 REST API), vLLM v0.32.0; axe-core 4.14.0 (npm, MPL-2.0); crate `qrcode` 0.14.1; developers.home-assistant.io `docs/documenting/general-style-guide.md` (master).

## 1. Parts and data flow

| From | To | Over | Credential |
|---|---|---|---|
| Person's browser | Builder UI | Supervisor ingress (HTTP, SSE, WebSocket) to `:8099` | HA session; Supervisor adds identity headers (section 2) |
| Builder | HA broker (`ab-broker`, uid 1004) | the channel the warden made, typed operations only (section 2, Processes) | none; the builder holds no Home Assistant credential |
| HA broker | HA Core REST | HTTP on the Supervisor Unix socket, `/core/api/...` | Supervisor identifies the app from its socket and proxies as its Core system user |
| HA broker | HA Core websocket | WebSocket on the Supervisor Unix socket, `/core/websocket` | Supervisor identifies the app from its socket. The broker sends a tokenless `auth` message |
| HA broker | Integration (admin commands) | the same Core websocket, `app_builder/admin/*`; `app_builder/admin/judge` before each owned write and each publish's owned records | the acting admin is the `acting_user_id` field |
| HA broker | Supervisor | HTTP on the Supervisor Unix socket, `POST /discovery` and `GET /addons/self/info` | Supervisor identifies the app from its socket |
| Supervisor | HA Core | discovery push to `/api/hassio_push/discovery/{uuid}` | Supervisor's own |
| Builder | Agent CLI | child process, stdio: stream-json (Claude Code) or JSONL JSON-RPC (Codex app-server); runs as uid 1001 | none passed; the CLI reads its own sign-in from its config dir, or an API key env var |
| Agent CLI | Provider | HTTPS | the CLI's stored sign-in or API key |
| Agent CLI (Codex, local) | Person's model server | HTTP(S), OpenAI Responses API | optional bearer from builder settings, via `env_key` |
| Agent CLI | Builder MCP server | Streamable HTTP `http://127.0.0.1:8100/mcp` | per-run bearer token |
| Builder | Chromium | CDP over a pipe; Chromium runs as uid 1002 | none |
| HA frontend (panel element) | Integration (app commands) | the frontend's own HA websocket, `app_builder/app/*` | the signed-in user's HA token, held by the frontend |
| App frame | Panel element | `MessagePort` handed over by `postMessage` | none; the frame holds no token |
| Integration | Allowed internet host | HTTPS through HA's shared aiohttp session | none forwarded |
| Container mode: browser | Builder UI | direct HTTP `:8099` | builder session cookie after HA's OAuth login (section 2) |
| Container mode: HA broker | HA Core | `<ha_url>/api/...`, `<ha_url>/api/websocket`, and `/auth/token` for a person's sign-in | long-lived access token of an admin user |

## 2. Add-on runtime

### config.yaml

```yaml
name: App Builder
version: "0.1.1"
slug: app_builder
description: Describe a small app in plain words and get it built, checked and added to the sidebar.
url: https://github.com/heidrickla/ha-app-builder
arch: [aarch64, amd64]
stage: experimental
homeassistant: "2026.10.0"
ingress: true
panel_title: App builder
panel_icon: mdi:view-grid-plus
panel_admin: false
homeassistant_api: true
discovery: [app_builder]
backup_exclude: ["work/*", "cache/*"]
options:
  anthropic_api_key: ""
  openai_api_key: ""
  local_api_key: ""
  log_level: info
schema:
  anthropic_api_key: password?
  openai_api_key: password?
  local_api_key: password?
  log_level: list(trace|debug|info|warning|error)?
```

| Key | Why |
|---|---|
| `stage: experimental` | the add-on store shows the add-on as experimental |
| `arch` | Supervisor 2026.10 lists only `aarch64` and `amd64` as current; `armhf`, `armv7`, `i386` are deprecated |
| `init` (default, on) | the image is plain `alpine:3.24`, pinned by digest, without s6; Docker's init runs the warden (`ab-warden`, section 2, Processes), which starts the builder and holds and reaps every child |
| `panel_admin: false` | build access is a builder setting (admins by default); Supervisor enforces `panel_admin` for ingress sessions since 2026.10, so `true` would make the setting unreachable. The builder refuses every non-`/api/session` request from a user the setting excludes |
| `hassio_api` (default, off) | `/discovery*` and `/addons/self/*` are in Supervisor's API bypass list and need no role |
| `supervisor_api_tcp: false` | Supervisor omits its bearer tokens. Core API calls keep using the Supervisor proxy over the Unix socket |
| `map` (default, none) | the builder writes nothing into `/config`; owned automations and helpers go through HA's APIs; `/data` is always mounted. Legacy map names (`addons`, `addon_config`) are deprecated in favour of `local_apps`, `app_config` |
| `apparmor` (default, on) | `addon/apparmor.txt` holds the warden's `app_builder` profile and four child profiles entered with `Cx`: `builder`, `agent`, `chromium` and `broker`. Only the warden profile can open the mounted Supervisor socket. The broker, agent and Chromium profiles can write to their own directories, and their processes have no capabilities. The builder profile grants `chown` and `dac_override` for its own file operations under `/data`. The broker's state and the options file are private to their respective profiles. The program table in `crates/programs` ties each start to its exec rule. The warden starts each child as its designated user and ends uid 1002 processes after each Chromium run and at builder startup |

Keys at Supervisor's default are left out, as frenck's app linter requires (`init`, `startup`, `ingress_port`, `hassio_api`, `apparmor`, `map`). The base image is the Dockerfile's `ARG BUILD_FROM` default; `build.yaml` is deprecated and Supervisor no longer passes `BUILD_FROM`.

Source: supervisor `supervisor/apps/validate.py`, `supervisor/const.py`, `supervisor/api/middleware/security.py` (2026.10.4); developers.home-assistant.io `docs/apps/configuration.md`, `presentation.md`; contributors.home-assistant.io `apps/reference/configuration`, `apps/guides/dockerfile` (2026-10-30).

### Ingress identity

The builder listens on `0.0.0.0:8099` and refuses any peer other than `172.30.32.2`. Supervisor sets the id, name and display-name headers, overwriting what the client sent. It neither sets nor strips `X-Remote-User-Groups` (checked against 2026.10.3), and Core's ingress forwards every `X-Remote-User-*` header, so a client can send that one itself and it is never trusted to grant anything:

| Header | Value |
|---|---|
| `X-Remote-User-Id` | HA user id |
| `X-Remote-User-Name` | username, when the user has one |
| `X-Remote-User-Display-Name` | display name |
| `X-Remote-User-Groups` | comma-separated group ids when a Supervisor new enough sets it; client-controllable, so it can only narrow |
| `X-Ingress-Path` | `/api/hassio_ingress/<token>`, the base path for every URL the UI emits |

Admin decision, per request:

1. `X-Remote-User-Groups` present without `system-admin`: not admin. The header never grants; it can only narrow the decision in step 2.
2. Websocket `{"type": "config/auth/list"}`, which the HA broker sends through the Supervisor Core proxy as its system administrator (`Op::Users`), cached 30 s; admin when the user's entry has `is_owner: true`, or `is_active: true` and `group_ids` contains `system-admin`. An unknown or inactive id is refused.
3. Every mutating request also needs the header `X-Requested-With: app-builder`.

Each recorded action stores `{user_id, name, at}`.

Source: supervisor `supervisor/api/ingress.py` `_init_header`, `supervisor/const.py` `HomeAssistantUser.effective_group_ids` (PR #7398, 2026-10-21); core `homeassistant/components/config/auth.py`, `homeassistant/auth/models.py` `User.is_admin`, `homeassistant/components/hassio/__init__.py` (Supervisor user created with `GROUP_ID_ADMIN`).

### /data layout

| Path | Owner, mode | Holds |
|---|---|---|
| `/data/options.json` | Supervisor | add-on options (API keys; in container mode `ha_url` and `ha_token`). The warden's first step reads it, gives the broker `ha_url` and `ha_token` and the builder the rest; the builder never reads the file |
| `/data/broker/` | broker 1004, 0700 | `owned.json`, the HA broker's notes of the items it made for each app (The HA broker, below). The warden's first step makes the directory and gives it to the broker through its descriptor; root never opens what is in it |
| `/data/builder/` | root, 0700 | `settings.json`, `audit.jsonl`, `qualification.json`, `regression.json` (the last regression run's report, section 15), `usage.jsonl` (one line per build: `{build_id, app_id, at, provider, model, input_tokens, output_tokens, cost, currency}`) |
| `/data/builder/apps/<app_id>/repo.git` | root, 0700 | the app's bare git repository (section 13) |
| `/data/builder/apps/<app_id>/state.json` | root, 0700 | live version, grants, access, users, owned records, read-back baselines |
| `/data/builder/builds/<build_id>/` | root, 0700 | `events.jsonl`, check outputs, screenshots |
| `/data/agent/home/` | agent 1001, 0700 | `HOME` for the agent CLIs |
| `/data/agent/claude/` | agent 1001, 0700 | `CLAUDE_CONFIG_DIR`; Claude Code keeps `.credentials.json` (0600) here |
| `/data/agent/codex/` | root:agent, 01770 | `CODEX_HOME`; Codex keeps `auth.json` here (the agent's own file). `config.toml` is root-owned 0444: Codex can start programs from its config, and the sticky bit keeps the agent from replacing or removing it. The builder writes it through the open directory (`Tree::write`): a new file under a random name (`create_new`, which never opens an existing entry or follows a link) renamed over `config.toml`, with a directory or link the agent left at the name removed, so nothing the agent prepared in this directory is ever written through. Codex 0.164.0 reads its user configuration only from `$CODEX_HOME/config.toml` (and the system layer `/etc/codex/`, which the agent cannot write) |
| `/data/agent/run/` | root:agent, 0750 | root writes, the agent reads, and the agent cannot create, replace or remove an entry. Holds `models.json` (the model catalog Codex gets through `model_catalog_json`, written the same way as `config.toml`, mode 0644; the local route's catalog, which adds the local model, is `models-local-<hash of model and context window>.json`), and per run the `mcp.json` and, for Claude Code, the run's skill text (base plus the page mode's fragment) |
| `/data/work/` | root, 0755 | the parent of the agents' workspaces |
| `/data/work/w-<random>/` | agent 1001, 0755 | the agent's workspace, one place per build (Processes, Places): a checkout of the base version, written by the place's worker as uid 1001 |
| `/data/cache/qualify/` | root, 0755 | per tool-call probe of a qualification (section 14), a root-owned `probe-<n>-<random>/` holding `run/`, and three places of the agent, `q-<random>/`: the probe's workspace, `HOME` and `CODEX_HOME` |
| `/data/cache/chromium/` | root, 0711 | one place of uid 1002 per check run, `r-<random>/` (0700), holding `home/`, `profile/` and `tmp/`; the run's place is emptied and removed when the run closes. The browser's user can pass through the base but not list or write it |

Chromium is the `chromium` row of the warden's table (section 2, Processes). The warden starts `/usr/bin/chromium` as uid 1002 in `/` with only `PATH`, `LANG`, `HOME` and `TMPDIR`, built from the row, so the builder's environment (the API keys) never reaches the browser; the row takes switches only, so no argument names a page or a file. When the warden is root it vets the browser first: the file and every directory above it belong to root and are writable by no one else. The base directory must belong to root and not be writable by others (the harness and the warden refuse it otherwise). A builder that is not root (a development run) makes its run directories itself, in `rootfs::local::private_dir()`, and builds in `/data/work/<app_id>/<build_id>/` of its own.

The builder never opens a file under `/data/agent/claude/` or `/data/agent/codex/`. It learns sign-in state from `claude auth status` and Codex `account/read`.

### Root and lower users

Three uids share `/data`: the builder (root), the agent (1001) and Chromium (1002). The HA broker (1004) reaches only `/data/broker/`, its own. The invariant: root never opens, reads, writes, renames, changes the owner of, deletes or runs anything by a path whose directory a lower user can write, or that lies below such a directory. A check of the path before the use cannot hold it, because the lower user can change the entry in between; the use itself has to be unable to leave the tree.

One crate, `rootfs`, is the only code that does it:

- `Tree` holds an open directory and does every operation relative to it with `openat2` and `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS | RESOLVE_NO_MAGICLINKS`. Where the kernel or the container's seccomp profile refuses `openat2`, a walk that opens each name with `O_NOFOLLOW` stands in; both run under the same tests. Files root reads are checked on the open descriptor: a regular file with one link. A name replaced after the open (the builder's own atomic writes do it) leaves the descriptor with no link at all, which is never accepted, since the file may have had two names when it was opened: the open is made again by the same name up to four times, and a name that keeps being replaced is refused as replaced during open. A write creates a new file under a random name and renames it over the target, and a directory in the way is removed, not followed. Ownership and mode changes go through the descriptor.
- `rootfs::local` is the path-based API for the builder's own private files (`/data/builder`, the add-on options, the image). Every call first walks the path from `/` name by name, following the links root made, and refuses it when a directory on the way is owned by anyone but root or when group or others can write it. There is no exception for a sticky directory such as `/tmp`: a lower user can put a name there before root does, so nothing of root's is created or reached through one. A call that acts on an inode (`read`, `read_to_string`, `open`, `open_append`, `create`, `set_mode`, `chown`) opens it without following a link and requires a regular file with one link, checked on the open descriptor as `Tree` does, so a hard link in a lower user's directory to a private file is refused; `create` opens without truncating, checks, and only then truncates. `write` goes through `Tree`, so its scratch file is created with `O_EXCL` beneath the directory descriptor under a random name, and every file the crate creates is made that way or is named by its caller. A call that acts on a name (`create_dir`, `create_new`, `remove_file`, a listing and the rest) cannot be pointed through a link, because the walk refuses what a lower user could have put on the way. Nothing is declared beforehand, so a directory a lower user comes to own, such as a Chromium run directory, is refused without being listed anywhere. For a development run and for tests, root keeps one directory of its own, `local::private_dir()`: `/run/abt` made 0711 by root (a non-root user gets `$XDG_RUNTIME_DIR/abt`); the Chromium run directories and the tests' scratch directories are made in it, and `cargo nextest` creates it and sets `TMPDIR` to it (`addon/.config/nextest.toml`), so a refusal of the system temp directory says to run under nextest. `crates/rootfs/tests/ancestors.rs` builds each shape of ancestor (root's or not, sticky or not, mode 755, 775, 757 and 777) and of entry owner for every call that walks ancestors and accepts only a closed parent; it also builds a real sticky directory in which root's files stand beside a lower user's symlinks, hard links, files and directories at the names a scratch file used to be given, and every call must refuse them and leave the secret, the victim and root's files as they were. `tests/hardlink.rs` classifies every `local` function from the surface scan as acting on an inode or on a name and calls each inode one on a file with a second name; `tests/scratch_names.rs` scans the source for any creation without `O_EXCL` that the caller did not name. Its `write` replaces the file whole (a new file beside it, renamed over), so a request on another thread never reads half a record.
- `rootfs::trusted_program` vets a program before root runs it: every directory from `/` down and the file are owned by root (or this process) and writable by no one else. The warden calls it for every program it runs when it is root, and `supervise` calls it for the private warden it starts (section 2, Processes).
- `rootfs::File` is the only file type the crate gives out (`Tree::open_file` and the opening calls of `local` return it, and `local::read_dir` returns entries of its own, not `std::fs::DirEntry`). It holds a standard file no caller can reach, and its `Read`, `Write` and `Seek` methods and `sync_all` and `sync_data` call `blocking::check` on every call, so a file opened on the blocking pool and read on the executor is caught as an open is.
- `local::open_repository` and `local::init_bare_repository` walk the path with the same guard and then open or create the git repository; the `gix` calls that take a path are refused everywhere else.

Clippy and a source scan enforce the single door, and both are on by default. Clippy: `disallowed_methods` and `disallowed_types` are at deny in `[workspace.lints.clippy]`, `addon/clippy.toml` lists the methods and functions on types that open, read, write, rename, change the owner of or delete a path, make a socket file or a temporary directory, or start a process (the standard library's, and the third-party calls that take a path: `gix` open, init, discover, clone, configuration and worktree calls, chromiumoxide's `save_screenshot` and `save_pdf` and its process launcher, and the file parts of `reqwest`'s multipart forms), and `rootfs`, `protocol`, `supervise` and `warden` carry their own `[lints]` tables that differ from the workspace's in those two lints and nothing else. A source scan: no shipping source of any other crate may name a module by prefix (`std::fs`, `std::os::unix::fs`, `std::os::unix::net`, `std::process`, `std::env::set_current_dir`, `tokio::fs`, `tokio::process`, `tokio::net::Unix*`, `nix`, `rustix`, `libc`, `tempfile`, `portable_pty`, `filedescriptor`), so a function added to one of them later is covered without a list. Only those four crates depend on `nix`, `rustix` or `libc`, and `tempfile` is a dev-dependency elsewhere. `crates/programs/tests/root_paths.rs` keeps this whole from `cargo metadata` and the sources: it reads every package's lints table and fails if one differs from the workspace's in anything but those two lints in the four crates; it fails on any attribute that allows `clippy::all`, `clippy::style` or `warnings`, and on an allow of the two lints outside the test targets, a unit-test crate root (`#![cfg_attr(test, allow(...))]`) and the four crates; it fails on a second clippy configuration, or a `CLIPPY_CONF_DIR`, `clippy.toml` or `disallowed_*` in a cargo config or a CI workflow; it scans the lib, bin and build-script roots of every package, wherever the file lies, following `mod` declarations and skipping what only a unit-test build compiles, for a `use` or a path (also in macro arguments, and through a `use` alias of a parent module) that starts with a refused prefix; it fails if `spawn_blocking` is called outside `rootfs` or the list stops matching the table in the test; and it runs clippy over a generated crate that makes each listed call, standard and third-party (`gix` and `chromiumoxide`, at the locked versions), and checks that every one is refused; an entry in `clippy.toml` that names a path that does not exist is otherwise ignored, so the generated crate is what shows an entry works. The scanner has its own cases for each way round it. It reads a path wherever it stands (an expression, a type alias, a field, a bound, the self-type of a qualified path), and two text checks that need no parsing close the rest: no `.rs` file of the add-on or `tools/` may allow, expect or warn on a refusing lint (singular or plural, with or without `clippy::`, inside `cfg_attr` or a `macro_rules!` body) outside test targets, the unit-test crate-root line and the four crates, and nothing but the gate script and the CI workflows may name the environment variable that points clippy at another configuration, a build script and a cargo config included.

Dependencies are inventoried the same way. `crates/programs/tests/dependency_paths.rs` takes the closure of normal dependencies of the shipping crates from `cargo metadata` (for three target platforms, skipping procedural macros), parses the source of each crate, and lists every public function that takes a `Path`, `PathBuf`, `OsStr` or `OsString` (or a generic bounded by one). Each is a row of `dependency_paths.txt` keyed by crate, version and function, with a fate: `refused` (clippy or a refused module prefix covers it, which the test checks against `clippy.toml` and `root_paths.rs`), `unreachable` (no workspace crate can name it, which the test checks through the `pub use` chains), `named` (reachable only through a crate whose whole name is refused), `private` or `pure` (it does not touch the disk). A new crate, a new version or a new function has no row and fails the test until someone classifies it; a row whose fate no longer holds, such as a `named` crate that becomes a direct dependency, fails too. `AB_PRINT_PATH_FUNCTIONS=1` prints suggested rows.

Creation order for the agent's directories: each is made root-owned and mode 0700 and closed, root fills it through a `Tree`, and it is given to its user last, so the agent never owns a directory root is still working in. The Codex home is never given to the agent: it stays root's with the agent's group. The trees a lower user owns while root works on them (the agent's workspaces, the qualification probes' workspace and homes, and the Chromium run directories) are places instead (Processes, Places): root never opens them, and every operation in one is done by a process of its owner.

The attack suite is generated, not listed: `crates/rootfs/tests/attack.rs` runs each operation kind (read, list, write, rename, create a directory, change owner or mode, remove, vet a program, and every path-based call of `rootfs::local`, which must be refused below the attacker's directory) against each swap variant (a file swapped for a link to a private file, for a hard link to it, for a pipe, for a directory, a directory renamed for a link, a link below a directory) for both strategies, with an attacker process looping as a stand-in uid (a block of 4096 taken from the test process id, or from `AB_STAND_IN_FIRST` when it is set) while root repeats the operation. It fails if anything outside the tree is touched or returned, an operation blocks, or a program the attacker owns part of is approved. A syn scan of the whole public surface of the crate (`tests/support/surface.rs`) fails when anything public has neither an attack case nor a reviewed line: every `pub fn` wherever it lies, every method of every `impl` whatever path names the self type (`impl crate::Tree` included), trait methods and impls, every `pub use` of something the crate does not define, every macro, and every public function that returns or takes a standard file, directory entry or socket type. The scan has its own cases for each of these ways to add to the surface.

The add-on is Linux-only: `rootfs`, which every add-on crate but `manifest-rules` depends on, stops a build for any other target with `compile_error!`, and no crate keeps a stub for one. Build and test the add-on workspace on Linux, from a checkout on a Linux file system: a Windows drive mounted into WSL is writable by every user, so the root-path checks refuse its files.

### Blocking work

The runtime serves requests on a few threads; a handler that waits on the disk or a child on one of them stops every request behind it. The rule: file and process calls run through `rootfs::blocking::run` (or a helper built on it, such as the `Core` helpers for state, settings and usage), never on an async task. `rootfs::blocking::check` is called first by every blocking operation and panics in a debug build, and logs once per call site in a release build, when one runs on a task, so a missed conversion fails the tests that reach it. `crates/rootfs/tests/stall.rs` holds a table of every operation the surface scan classifies as blocking, including each method of `rootfs::File`, calls each on a task (it must panic with the check's message) and through `blocking::run` (it must not). Settings are held in the store's memory and replaced on save, so the request path reads them without the disk. `crates/builder/tests/blocking.rs` makes every file the builder keeps a pipe that nothing writes to (its data, the git repositories, the image's library and skills), runs a runtime with one worker thread, calls each row of the route table (section 15) with a body its handler accepts, as the person it is for, and fails when a health check beside it does not answer or the check above fired. The provider rows that take an id run once per provider; the Claude program does not exist in the test and the Codex one is a stand-in, so a sign-in that starts fails at once. A watchdog frees the pipes after a moment so a server stopped for good by a row still ends the test. The run is made a second time with the builder configured to run the agent as a lower user (`run_as`), as it is in service, so the paths a row reaches as a lower user (the terminal sign-in, the vetting, the wait for a swept user's lock, the workspace's place) are taken on a task with the check live; the test runs as root with a stand-in uid for the agent, and only the places' workers run as it.

Starting a process is blocking work, and the warden does it: `supervise::spawn` and `supervise::spawn_pty` send the request and await the answer on the task, and the warden does the vetting of the program and the wait for the lock of a swept user (which a sweep holds for up to 5 s) on a thread of its own for each request. In a stand-in build, the first request of a process that no warden started starts one, through `rootfs::blocking::run`. `PtyChild::end_blocking` and `sweep_uid` block for the warden's answer and call `blocking::check` first. Nothing in `supervise` switches the check off on a task (`allow_here` is named only by the thread that owns an events file; `crates/programs/tests/root_paths.rs` lists the files).

### Processes

Every program the add-on starts is a row of `programs::SPAWNED` (path, who starts it, the user it runs as and is swept with, why). `supervise::spawn` is the only door, and clippy refuses `Command::new` elsewhere. A spec for a row is made by `Spec::for_row` (or `Spec::for_user` for the agent runner and the browser): the row's user (the agent 1001 or Chromium 1002) sets the child's user and the sweep of that user. Every field of `Spec` is private, with read-only accessors and setters for the arguments, the environment, the directory and the standard streams only (the program is named when the spec is made), so no caller can start a lower user's process without the sweep of that user. A cargo feature, `stand-in`, adds the doors that exist for tests: constructors for a stand-in uid, a stand-in in place of a program, `sweep_table_users`, and the private warden (below). Tests that run as root never sweep the real uids 1001 and 1002 of the host unless they call it, so the crates whose tests start such a spec take the feature in their dev-dependencies; the add-on build has none of it. A child starts as the warden starts it (below).

#### The warden

`ab-warden` (`crates/warden`) is the add-on's first process under Docker's init, and root. It is the only process that starts the add-on's children. Before it makes any thread it reads its effective and bounding capability sets and refuses to run as root without `CAP_CHOWN`, `CAP_SETUID`, `CAP_SETGID`, `CAP_KILL` and `CAP_FSETID` (`warden::KEEP`). It then cuts the bounding set to those five and `CAP_DAC_OVERRIDE` (`warden::BOUND`), for the builder, root until it has a user of its own; clears the inheritable and ambient sets; and keeps the five alone in its effective and permitted sets. Capabilities are a thread's, and a new thread copies its maker's, so this comes first. The builder gets the bounding set at its exec. The set the builder needs was measured: its suites, run under each smaller bounding set, pass with `CAP_DAC_OVERRIDE` and fail without it. The warden vets itself, the builder and the HA broker with `rootfs::trusted_program`, starts the builder in a process group of its own with one end of an `AF_UNIX` `SOCK_SEQPACKET` socket pair as its standard input, and serves the builder's requests on the other end. The builder takes the channel off its standard input before it does anything else (`supervise::connect`) and exits when the warden is gone. The table rows for these starts are the warden's (`programs::Spawner::Warden`, under the `app_builder` profile): the builder, the HA broker (below), and the warden itself as the sweep and terminal helper.

The warden starts in two steps so it can discard the standalone token. The first step (`ab-warden`, `crates/warden/src/handoff.rs`) checks `SUPERVISOR_SOCKET` against the mounted socket path in Supervisor mode. In standalone mode it reads `AB_HA_URL` and `AB_HA_TOKEN`, then checks the options file for `ha_url` and `ha_token`. It writes the connection settings as the broker's handoff (JSON, at most 64 KiB) into a close-on-exec pipe, and the options file without `ha_url` and `ha_token` (at most 64 KiB) into a second one, as the builder's options; each is refused, with the reason, before anything is written when it is over its limit, and the write end is non-blocking, so a pipe that takes less is refused instead of waited on. It sends both read ends as one message on a `SOCK_SEQPACKET` socket pair, closes its own copies, and execs itself as `ab-warden held` with the other end of the pair as its standard input and an environment from which every variable whose value holds a secret is gone. A fingerprint of each secret (its length, a rolling hash and a SHA-256) takes their place in `AB_WARDEN_SECRETS`, so the second step can still refuse a start whose argument or value holds one without holding it, and `AB_HA_MODE` says the mode. A process's `/proc/<pid>/environ` is what its exec gave it, so the first step's environment leaves with it. The second step refuses to start when `SUPERVISOR_SOCKET`, `SUPERVISOR_TOKEN`, `HASSIO_TOKEN` or `AB_HA_TOKEN` is set, or when its standard input is not a channel holding the two pipes, each a pipe read end of its own uid; it reads neither, hands the handoff to the broker as the broker's standard output and closes its own copy before it starts the builder, and gives the builder the options pipe once, as the answer to `protocol::Op::Options` (`supervise::options()`); a second ask is refused.

#### The HA broker

`ab-broker` (`crates/broker`, the `ha::broker` module) holds the standalone Core URL and token or receives connections to Supervisor. It runs as uid and gid 1004 (`programs::BROKER_ID`, user `broker`), with no groups, no capability and the `broker` AppArmor profile. 1001 and 1002 are the agent and Chromium, and 1003 is kept for the builder's own user, so 1004 is the next free id and shares a user with none of them. The warden execs it from its table row with an empty environment, `/` as its directory, a process group of its own, its end of a `SOCK_SEQPACKET` channel as standard input and the handoff pipe as standard output. Before it reads anything it checks that it holds no other descriptor, that its uids and gids are 1004 four times with no groups, no capability and an empty environment, that it is not root, that its channel is a channel and that the pipe is a pipe of the warden's uid; it makes itself not dumpable, so neither the builder nor another process of its user can read its environ, memory or descriptors, reads the handoff to its end and says it is ready with an empty piece 0. The warden holds the builder's end of the channel until then and gives it to the builder once, as the answer to `protocol::Op::Broker` (`supervise::broker()`); a second ask is refused. The builder takes it only as a `SOCK_SEQPACKET` socket of the warden's uid. If the broker exits, the warden ends the builder and exits 1, so the add-on restarts.

Supervisor mounts `/run/supervisor/api/supervisor.sock` read-only with mode 0600. The warden receives the validated socket choice in its startup packet and offers the broker a second `SOCK_SEQPACKET` channel before the builder starts. Only the broker receives that channel. Each dial message carries no arguments. The warden opens the fixed socket and sends back one connected stream. The broker sends discovery, Core REST and Core WebSocket requests over those streams. If the socket is missing, Home Assistant operations return a connection or configuration error.

The builder starts with `env_clear` and only the keys of `programs::BUILDER_ENV`, a value of which is dropped when it holds a secret, and reads its options from the pipe the warden gives it, so the standalone token stays in the broker. Every call it made to Home Assistant is a typed operation (`ha::broker::Op`, externally tagged, unknown fields refused): the state and registry reads, the integration's admin commands, the registry wait, the helper list, the automation and script read, the owned writes (below), the configuration check, the notifications, the Supervisor announce and, in container mode, a person's sign-in (the broker trades the code at `/auth/token`, reads the user and revokes the refresh token, and keeps neither token). Every state the broker answers with holds every attribute Home Assistant reports, with the access token taken off: the `token` query parameter of `entity_picture` and `entity_picture_local`, and the `access_token` attribute of a camera's and an image's state, which holds the same token (`homeassistant/components/camera/__init__.py` `state_attributes`, `image/__init__.py`). `ha::strip_tokens` does it, and the agent's tools use the same function, so the builder builds for the home as Home Assistant shows it. There is no passthrough: no URL, method or websocket message crosses the channel, and a message that is not an operation is refused with `not a typed operation`. The broker checks each operation's arguments (an entity id, a plain id that becomes a path segment, a notification code, a bounded wait, the builder's own address as a sign-in client id) before it runs it. A request is JSON in pieces of at most 64 KiB, reassembled in order up to 4 MiB, with at most 8 MiB of unfinished requests held at once; at most 32 run at once, and their answers wait for one sending thread in a queue of at most 64 answers and 128 MiB; answers are serialized one at a time, each once the one before has its room, so at most one serialized answer waits outside that budget. The builder gives each operation a deadline: 90 s, twice that for an owned write, a sign-in and the connect, four times for a publish, the wait for a registry entry its own timeout and 30 s, and 5 s for `Op::Address`, which answers the mode and Home Assistant's URL without connecting, for the sign-in redirect and the QR code. The builder binds its listener before that answer comes, and asks again in the background until one comes, after 250 ms and then twice as long each time up to 30 s.

An owned write is a helper created, updated or deleted, an automation or script configuration created, set or deleted, or an entity renamed (`ha::OwnedWrite`). The broker reads what it touches first and decides whether that is the app's: an item the broker made for the app, or one the integration's record of the app holds, and in either case only while the item's registry entry carries the mark the broker noted when it made it (below). The builder cannot add to either alone: the notes are the broker's own, and the broker checks every record a publish names the same way before the publish runs, and reads the live record at each publish so what the version before owned stays the app's for the removals after it. An item the integration's record names, bound and with its live mark, is the app's whatever the notes hold, with no cap on how many. A create is its own operation (`HelperCreate`, `ConfigCreate`) and the broker picks the id it is made under; a write or delete that names an item Home Assistant does not have is refused as `not_found`, so no configuration is made under an id the builder chose. A write to the app's own item is judged by its configuration (`owned`); a write over or a delete of any other item, and a rename of any entity outside the helper, automation and script domains or not the app's, goes to the judge as `foreign`, with what the item does now, and needs a grant on what it names. Each is judged before it runs by the integration, through `app_builder/admin/judge` (section 4), with `owned`, the app's items as the broker holds them; the broker keeps no copy of the policy. A publish that fails is undone under the scope of the version that is live, so the undo is judged as that version's own writes; a first publish that fails removes only what it made. An operation the judge flags comes back as `grant_needed` with what a grant would cover (the reads and calls to list and the sensitive items to list and grant); the same operation for the app with those listed and granted runs. When no grant would let it run, it comes back as `judged` with the problems. The builder answers these as HTTP 409 `grant_needed` and 400 `judged`.

The broker's notes live in `/data/broker/owned.json` (`{version: 3, apps: {<app>: {made: [{kind, id, instance}], intents: [{helper: {domain, nonce}} | {config: {kind, nonce}}]}}}`), written whole through `rootfs::Tree` each time they change: a new file, fsynced, renamed over the old, then the directory fsynced, and only while the directory at the path is still the one the broker opened. They outlast a restart: an item a failed removal left behind is still the app's, and the next publish or unpublish removes it. The warden's first step names the directory in the handoff (`state`), and the broker opens it only when it is the broker's and closed to group and others. Notes of the first form are moved aside to `owned.v1.json` and not adopted, since they hold no marks. Notes of the second form are copied to `owned.v2.json` and rewritten in the third: each made note is kept (its mark binds it), each helper's intent is kept with the nonce its name carries, and each automation or script intent, which named an id the builder chose, is dropped and named in the log; such an item, if Home Assistant made it, is no one's, and its removal asks for a grant.

A create is written down as an intent before Home Assistant is asked, with a nonce of 128 random bits the item is made under: a helper under the name `App Builder <32 hex>`, given its configuration by an update after, and an automation or script under the id `ab_<32 hex>` (`broker::config_id`), which it keeps; a script is run by its entity through `script.turn_on`. Once the registry entry is there, its mark becomes the made note and the intent goes; an entry with no mark is removed again and the create is an error. On each owned write and publish, under one turn at a time, the broker first settles the notes against Home Assistant: an intent whose item, the one that carries its nonce, is there with a marked entry becomes a made note, so a person's item of the same name, id or configuration is never adopted; one whose item is not there two minutes after it was written is dropped, and a made note whose entry now carries another mark, or whose item is gone, is forgotten. So an item made just before the broker stopped is still found, and none is made that the notes do not hold first. The notes hold at most 16384 items and intents across apps, checked only before a new create, and at most 16 MiB; past either the create is an error and Home Assistant is not asked. The cap never decides what an app owns: an item the notes or the integration's record hold with its live mark is the app's past it, and when the record's items must be noted before a publish and the notes cannot hold them, the publish fails with `ha::Error::Ledger`, never with a grant asked for the app's own items. A delete forgets its item when it ran or found the item gone, and an unpublish forgets the app.

When the notes cannot be kept (no directory in the handoff, a directory that cannot be opened or was replaced, a file that does not parse, a write that fails), the broker is failed until the fault is fixed and the add-on restarted: owned writes, publishes and unpublishes answer an error that says why (`ha::Error::Ledger`, which the builder shows as `ha_error`), never a grant and never a fallback to notes in memory, since a note lost after a create would leave an item no one can remove. Reads, the registry and the other operations go on, as they change nothing anyone owns.

The mark (`options["app_builder"]["instance"]` of the registry entry, `instances.py`) is what tells the item the broker made from a later one of the same id. Home Assistant gives an entity deleted and made again under the same unique id its old registry entry back, id and options included (`entity_registry.py`, `async_get_or_create`, deleted entries kept 30 days), and a helper made again under the same name the same id (`collection.py`); the integration puts a fresh random mark on each helper, automation and script entry the broker makes, told by its id (`ab_<32 hex>` for an automation or script, `app_builder_<32 hex>`, Home Assistant's item id for the name `App Builder <32 hex>`, for a helper), in the registry's create event, before any other listener reads it, and on each such entry without one when it is set up. No other entry is marked; at each entry setup a mark on any other entry is taken off unless an app record holds it (`instances.async_clear_stray_marks`), which leaves the items an earlier broker made under ids of another form with the app.

A record counts as the app's only when it binds as Home Assistant binds it: its kind is a helper, automation or script domain and its entity id's domain, its unique id is its item's id, a registry entry of its entity id is that item's, a registry entry of the item is that entity's, and that entry carries the mark the broker noted. A publish sends the integration each record with the broker's mark and the integration counts a record as the app's only while the entry's mark is that one (`enforce.owned_ids`). A record that does not bind is judged as `foreign` under the entity the registry has for its item, so a record that pairs the app's entity id with another item is judged as that item. Every write is judged the same way, under the entity the registry has for the item it touches, whatever entity id the write carries; an item with no registry row is judged under the entity id its own id gives (`<kind>.<slug of the id>`, which for a helper is the id Home Assistant would give it), never under one the builder names. The `owned` sent with each judge request lists the held items that the registry has, under their registry entity ids, and the integration counts those as the app's (section 5, The broker's judge).

A publish creates every item that is missing before it writes any configuration: an automation or script is created first with its alias and an empty body, a helper as it is. The configurations are written after, so an automation that starts the app's own script or sets its own helper is judged with that item already the app's.

Each owned write carries the last moment it may start (`start_by`, on the monotonic clock the builder and broker share): the builder's deadline for the write, less the 45 s a write may take and 15 s more. The broker refuses a write that reaches it later and ends one that runs past 45 s, so no write starts or runs after the builder stops waiting for it, and an undo the builder makes next never races a write still under way.

The broker serves even when the handoff names no endpoint: each operation that needs Home Assistant then fails with the reason. It ends when the builder's end of the channel closes.

#### The channel

`crates/protocol` holds the messages and the checks of each receive. One JSON message travels per packet, at most 64 KiB, with at most four descriptors as `SCM_RIGHTS`. A receive owns every descriptor that came before it looks at anything else, so a refused message leaves none open, and it refuses a message with more or fewer descriptors than it declares (a request declares none, a started child its ends), a cut-off message or control buffer (`MSG_TRUNC`, `MSG_CTRUNC`), any other ancillary data, and a descriptor without close-on-exec. The receive reads the message first without taking anything, learns from it how many descriptors it declares, and then takes it with room for exactly those: ancillary data of any other kind does not fit and cuts the control buffer, which is refused. A channel must be a `SOCK_SEQPACKET` socket with `SO_PASSCRED` off, since credentials would arrive as ancillary data. A refused request is answered with the reason, and the channel goes on. Each end has one writer thread, which every send queues for, so neither the warden's receiving thread nor the builder's ever waits on a send, and a burst of answers in both directions drains.

A descriptor that is kept is checked against its role by `fstat` and `F_GETFL` before it is used: a pipe end of the right direction owned by the warden's uid, or a terminal master (character device 5:2, open read-write, that answers `TIOCGPTN`). An `O_PATH` descriptor, a directory, a regular file, a socket, the slave side of a terminal and any other device are refused. `crates/protocol/tests/hostile.rs` sends each malformed shape, with a positive control beside each refusal.

#### Requests

A request is a start, a wait, a kill of the group, an end, a sweep of a user, a request about a place (below), or the builder's ask for its end of the channel to the HA broker (`Op::Broker`), answered once. A start names a row of the warden's table, `programs::STARTS`: `claude`, `codex` and `chromium`, the programs the builder asks for, and no other. The table has no root row, no row of the builder, the warden or a launcher, and no path as a name. The row fixes the program and its user (the agent or Chromium); the warden builds the environment from the row's keys, each with a fixed value, a value only on a terminal (`TERM`), or a value the caller gives that must be an absolute path of plain names or one line of text; a key the row does not list is refused, as is a key given twice. The row also says whether the arguments are any or switches only, whether the start is in the caller's directory (an absolute path of plain names) or in `/`, and whether it may have a terminal. Arguments and values are bounded in count and length, and a start whose argument or value holds the Supervisor token is refused. `crates/warden/src/rows.rs` holds these rules. A start is answered with an opaque random handle that names the child on this connection, its pid for display only, and the descriptors the warden made: the write end of its standard input and the read ends of its output streams, or the terminal's master side. The warden never takes a pid as a name. A sweep request must name the agent or Chromium. When it is root it vets every program it runs. The warden answers at most 128 requests at once, each on a thread of its own, and refuses one more; an answer that does not fit in a message goes as a refusal that says so.

#### Places

A place is a directory the warden makes for a lower user, and every operation in it is done by a process of that user. `MakePlace {kind, user}` names a kind of `programs::PLACES` (`workspace` under `/data/work` for the agent, `qualify` under `/data/cache/qualify` for the agent, `browser` under `/data/cache/chromium` for Chromium) and its user, and the warden refuses any other user. It opens the parent (`AB_DATA`, else `/data`, joined with the kind's parent) and requires it and every directory above it to be root's and closed to group and others, checked on the descriptor it keeps; it makes a random name with `mkdirat` at 0700, opens it with `O_NOFOLLOW`, sets the kind's mode and gives that descriptor to the user (`fchown`). It then starts the place's worker: `ab-warden place <uid> <dev> <ino> <path>`, exec'd afresh through `/proc/self/exe` as the user (the user needs no way to the binary), with its four uids and gids the user's, no groups, no capability, an empty environment, `/` as its directory, a channel of its own as standard input, the place's descriptor as standard output and `/dev/null` as standard error, and nothing else. No thread of the warden takes the user's credentials. Before it takes a task the worker checks that it inherited no other descriptor, that its uids and gids are the user's four times with no groups, no capability and no environment, and that the directory it holds is the place the warden registered (device, inode and owner); it makes itself not dumpable and holds the place as a `rootfs::Tree` (`Tree::inherited`, which root never takes). The warden answers with an opaque handle, the path and the worker's pid for display, after the worker started; a place counts as a child of its user, so the user is not swept while it lives.

An operation names the place's handle and one of `stat`, `read_dir`, `read` with a maximum, `read_files` with limits, `list`, `create_dir_all`, `write`, `remove_file`, `remove_tree` and `remove_unexpected`, with a path relative to the place. The warden refuses a path that is not relative or has a `..` or empty part or a NUL (`protocol::plain_rel`), makes the pipes, and hands the task to the worker with the write end of the result pipe and, for a write, the read end of the input pipe; the worker checks the task's pipes against their roles and its path again, says it took it, and runs it on a thread beneath its descriptor through `rootfs::Tree` (`openat2` with `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS | RESOLVE_NO_MAGICLINKS`). Only then does the warden answer the builder, with the read end of the result (and the write end of the input). The result is frames (bytes, a path, the end with its outcome) that the builder reads within the operation's limits; the worker closes the pipe after the end. A worker that is gone (a sweep of its user ends it) is started again under the user's lock for the next operation. `DropPlace` empties the place through a worker (which first opens again a directory the user closed to itself), ends the worker, takes the place out of its user's count, and removes the empty directory from the parent; when the warden stops it ends every worker and leaves the directories. A start may carry a place's handle instead of a directory, for a row whose directory the caller chooses, and only for a place of the row's user; the warden enters the place's path. A descriptor the builder sends never chooses a filesystem root, since no request of the builder's carries one.

`supervise::Place` is the builder's side: it implements `rootfs::Dir`, the trait `Tree` implements too, so the callers that work in a workspace take either. A spec whose directory is a live place's path goes with the place's handle. A dropped `Place` is removed as a dropped child is ended. The builder makes a place for the agent's workspace, for each qualification probe's workspace, home and Codex home, and for each Chromium run when it is root.

`supervise` is the builder's side. `spawn`, `spawn_pty`, `output`, `sweep_uid` and `Spec` keep their interface, so the callers in `agents`, `harness` and `builder` did not change: `supervise::row_request` maps a spec to the row whose program it names, and each call is a request, answered on the task that made it. A dropped `Child` or `PtyChild`, and a start whose caller went away before it took the answer, are ended by the warden, and `quiesce` waits until the warden has said each is done. A builder that the warden did not start refuses to start anything.

The warden, `supervise` and `protocol` have a `stand-in` feature for tests, which adds the doors tests use: the warden's `run PROGRAM` (the add-on warden with another builder, through both steps of its start; `held run PROGRAM` is the second) and `serve` (a private warden on standard input), the stand-in start of any program as a stand-in user, the hold of a user's lock, the client's private warden (found through `AB_WARDEN`, else beside the test binary's `deps` directory), and the fake binaries `planted-builder` and `hostile-warden`. A private warden starts and sweeps any lower user but root; the add-on warden of such a build keeps the table's rules and takes stand-in uids for the agent, Chromium, the builder and the broker from `AB_WARDEN_TABLE`, a program to start for every row from `AB_WARDEN_ROW_PROGRAM`, and the stand-in `ab-broker` from `AB_WARDEN_BROKER_PROGRAM` (without one it starts no broker). The broker's `stand-in` feature lets it run as a stand-in user, never root, and take a stand-in Supervisor's address in its handoff. A warden built without the feature refuses a stand-in request even where another crate of the build gave `protocol` the feature. A client built with the feature refuses a private warden whose `--version` does not say `stand-in`. The image builds the builder and the warden without the feature, and the build stops when either binary's `--version` says `stand-in` or the warden takes `run` or `serve`; `crates/programs/tests/image_doors.rs` checks that the build and the gates on these doors stay so.

#### Children and sweeps

The warden holds each child by pidfd (`pidfd_open`, `waitid` on `P_PIDFD`). A wait is answered without reaping (`WNOWAIT`). The group is signalled only while its leader is unreaped, since a zombie leader keeps its group id from being given out again; an end kills the group, reaps the leader and then releases the child's count. A child starts in a process group of its own, as its lower user when it has one. A kill signals the leader by its pidfd, which reaches it in whatever group it moved to, and its group; an end waits for the exit without holding the child's lock, so a kill can reach it meanwhile, and only then reaps. For a terminal program the warden opens the terminal with `openpt` and the slave with `TIOCGPTPEER`, both close-on-exec from the call that makes them, so no child started meanwhile on another thread inherits either; it starts its own terminal helper (`ab-warden terminal`) on the slave side, which makes itself a session leader with the terminal as its controlling one, becomes the row's user, enters the directory and becomes the vetted program in place. Only the master side goes to the builder. A registry counts the children of each swept user. When the last one ends, the user is swept, so a worker that forked, double-forked or called `setsid` to leave its group still ends with its owner.

One lock per user covers a start and its count, and covers the release of the last child and the sweep, and the sweep runs only if the count is zero under that lock. A child that starts while the previous last one is being swept therefore waits for the sweep and is counted after it, instead of being killed by it.

The sweep is a helper the warden execs for each sweep, `ab-warden sweep <uid> <limit-ms>`, with an empty environment, `/dev/null` as standard input, its output a pipe to the warden, and one thread. No thread of the warden ever takes another user's credentials, so nothing of the warden (`/proc/<pid>/environ`, `mem`, `fd`) is reachable from the user a sweep becomes. The helper keeps only `CAP_SETUID`, `CAP_SETGID` and `CAP_KILL`, sets its groups, gid and uid to the user's, which leaves it no capability, and only then reads `/proc`. It sends `SIGKILL` to every process it may (`kill(-1)`), which the kernel does under the lock a fork needs to join the task list, so a process with the kill pending cannot finish a fork. It repeats while `/proc` shows a process of the user, up to its limit, and prints what it saw, what was left (at most 256 pids) and the capabilities it held while it read `/proc` and signalled. It starts nothing as the user, so a user at its `RLIMIT_NPROC` cannot stop it: a change of uid does not fail at the limit, where an exec would. If it may not change user, it keeps `CAP_KILL` alone and stops each process by pid file descriptor, newest first, then kills them. The limit is the caller's, cut to 5 s. The warden reads at most 64 KiB of the helper's output, bounds a helper that does not finish by polling its pidfd, and kills it past the limit.

The helper's change of user uses `CAP_SETUID`, which is in Docker's default set; the fallback needs only `CAP_KILL`. Nothing depends on `cgroup.kill`, since an add-on container normally has the cgroup file system mounted read-only. The AppArmor profile's signal send and receive sets include `stop` for the fallback.

#### Stopping

On SIGTERM or SIGINT the warden stops taking starts, sends SIGTERM to the builder and gives it 5 s, kills the builder's group if it is still there and reaps it, ends the HA broker (SIGTERM, 2 s, then its group), ends every child it holds, sweeps the agent, Chromium, the broker's user and uid 1003, and exits 0. If the builder or the broker exits first, the warden does the same and exits 1, so the add-on restarts.

#### Tests

`crates/supervise/tests/lifetime.rs` is generated from the table: for every Builder row, the spec comes from the function the add-on builds it with (`agents::supervise_spec` and `login_spec`, `harness::browser::launch_spec`, else `Spec::for_row`; checked against the row and resolved by the warden's rules as the add-on would send it, then moved to stand-in uids) and the stand-in is started by `spawn`, or by `spawn_pty` for the agent's rows, which run in a terminal at sign-in. Every start is made from a task of a runtime with one thread, as the handlers make it, so the stall check is live and a start that blocks is seen: the panics of the check are counted and must be none. A separate test holds a stand-in user's lock for 1.5 s, as a sweep does, starts a child of that user from a task (by `spawn` and by `spawn_pty`) and measures the longest gap between the ticks of a timer on the same runtime: the start must wait for the lock and the gap must stay under 0.5 s. An inventory test parses the shipping source of every other crate and fails on a function that builds a `Spec` and is not in the list the cases are made from (and on a listed one that is gone), and the cases fail if they did not start a spec from each listed function. A stand-in forks plain, double-forked and `setsid` workers (the agent CLIs' stand-ins run the programs the agent profile lists in turn); the case is ended by `Child::end` and by dropping the child, with and without the user held at the process count it reached, and passes when no process of the case or of the user is left. The oracle that decides that reads `/proc/<pid>/status` itself and compares all four Uid fields, so a process that only has the user's saved id counts; a second test shows that `supervise`'s own scan does not see such a process and the oracle does. A check inside the test confirms that, under the limit, starting a process as the user fails, so the pressure case cannot pass for the wrong reason. Another test starts a child while the last one of the user is swept, 40 times by drop and 40 by `end`, and passes only when none is killed. A third cancels a start of every kind (`spawn`, `spawn_pty`, `output`) at each await point, while it waits for the user's lock held by the test and once the program runs, and waits until nothing of the user is left and no child of the test process is a zombie; a process of the user that the registry does not know, started beside it, shows the start went on and was let go of, because only the sweep at the end of the last child ends it. The specs the cases start are the ones the add-on makes: the agent's user comes from `builder::config::agent_user()`, and the test checks each spec's user and sweep against its table row before the stand-in's uid replaces them, so a spec built with the wrong user or without the sweep fails it. A source test fails when `Spec` has a public field, when an unlisted function or one that takes a flag is public outside the test gate, when the sweep is set anywhere but the two constructors the table drives, and when shipping code of any crate names a door that exists for tests. The specs that other crates build (`agents::session::supervise_spec`, `harness::browser::launch_spec`) have unit tests that compare user and sweep with their table row. The pressure case holds the warden to the same process limit (`prlimit`), since the warden starts the children, and the zombie check counts the warden's children too.

`crates/supervise/tests/warden.rs` shows that a child's parent is the warden and not the process that asked for it, that a program on a terminal is vetted too, and that it runs as its user, as the session leader of its terminal, in the directory asked for. `crates/warden/tests/pty.rs` makes terminals on one thread while another starts children and checks that none inherits one. `crates/warden/tests/lifecycle.rs` runs the add-on warden with a planted builder (`tests/fakes/planted_builder.rs`) that starts a child as a stand-in agent, beside a process of a stand-in Chromium that no warden started: on SIGTERM the builder sees the signal, the warden exits 0 and none of the three is left; a builder that ignores SIGTERM is killed after its grace; when the builder dies the warden exits 1 and nothing is left; a child that moved to another process group is still ended; when the broker dies the builder and its children end and the warden exits 1; and the second step refuses a start with a secret in its environment or without the first step's pipes. The warden of each of these runs starts a stand-in HA broker that stays when its channel closes (`tests/fakes/lingering_broker.rs`), so only the warden's end of it stops it, and it must be gone after the warden. `crates/broker/tests/start.rs` starts `ab-broker` as a stand-in user and shows that it refuses root, an environment, a standard input that is not a channel and a standard output that is not the warden's pipe, serves typed operations for the mock Home Assistant, refuses an untyped one, serves without an endpoint and says what is missing, and exits when its channel closes. `crates/warden/tests/sweep_helper.rs` reads the capabilities the helper held while it scanned: none when it became the user, kill alone where it could not.

`crates/supervise/tests/places.rs` makes places for stand-in users through a private warden and checks that the place is the user's, that its worker is a process of its own whose credentials, environment and descriptors are the ones above, that every operation is done as the user, that a `..` or absolute path is refused by the warden before the worker sees it, that links the user plants (to a root file, a second name for one, `/proc/self/environ` and `/proc/self/fd`) are neither followed nor written through, that a worker that died is started again, that a dropped place is removed even with directories the user closed to itself, that a parent a lower user could write takes no place, and that a start in a live place goes with its handle. The worker's start checks and task checks have unit tests in `crates/warden/src/worker.rs`.

`crates/warden/tests/by_effect.rs` is the class test of the split. The real add-on warden starts with the bounding set Docker gives a container that asks for no capabilities, as the add-on's does, and starts the planted builder, which makes path bugs on purpose: plain `open`, `read`, `write`, `rename`, `chown`, `chmod`, `remove`, `link`, `exec` and `bind` on a root 0600 file, a stand-in agent's sign-in, a stand-in Chromium profile file, a file of another stand-in user, and `/etc/shadow` (only opened and read). It reads its own and the warden's environ and command line for a token stand-in, reads its own credentials and no-new-privileges flag and the warden's capabilities, and sends the warden root, builder and unknown rows, the token as an environment key, as a value and as an argument, an unlisted key, a page given to Chromium, a `..` directory, sweeps of root and of an unknown user, and requests that carry a descriptor or an `O_PATH` descriptor. It starts every row and its child reports the user, capabilities and environment it runs with. The warden runs under a stand-in for the container's init, a shell with Docker's bounding set whose environ holds the token stand-in for its whole life, as docker-init's holds the container's; the planted builder reads that environ and must be refused (`os error 13`: a process may read another's environ only with every capability that process holds, and the builder's bounding set lacks most of the init's), beside the test's own read of it as the control. The stand-in TCP test supplies its token as `SUPERVISOR_TOKEN` and its mock address as `AB_STAND_IN_SUPERVISOR`, and starts the HA broker as a stand-in user; the test then reads, as root while all three run, the broker's credentials, capabilities and command line, and the warden's environ and memory, every command line and every file under the data directory and the scratch directory and open in the warden or the builder (the builder lists its own), none of which may hold it (a marker the builder writes is the control). The broker's and the builder's environ and memory are not read from outside, which takes `CAP_SYS_PTRACE`, and neither the add-on nor the CI job container has it: the broker refuses to serve with any environment, the mock Home Assistant takes the token stand-in alone, so its answers to the broker show that the broker holds it, and the builder reads its own environ. The planted builder asks for the broker's channel twice (given once), reads the broker's environ, command line, maps, memory and descriptors as itself and as a process of the broker's user (refused, beside reads of its own as controls), connects through the broker, asks it to set an owned automation that unlocks a sensitive lock (`grant_needed`, naming the lock) and asks again with the lock listed and granted (written, judged by the mock's `app_builder/admin/judge` with the acting admin, the second time with the grant), renames a granted lock (`grant_needed` on the name it would take, the lock unrenamed) and, as the control, a helper the broker made for it (renamed), and sends an untyped websocket command, a REST request, an operation with an extra field and bytes that are not JSON (each refused as not a typed operation, the broker still answering after). It asks for places for the wrong user, for root and of the wrong kind, and starts the agent's row in Chromium's place; works in the agent's place with `..` and absolute paths, a path into Chromium's place and `/proc/self/environ`, and asks to empty it; plants links in it by path (a symlink and a hard link to a root 0600 file, a symlink to root's directory, to a file and the directory of Chromium's place, and to `/proc/self/environ`, `mem`, `fd` and `/proc/self`) and reads, lists, writes and removes through each; and sends a place operation, a start in a place and a new place with an `O_PATH` descriptor. The controls are the two places made for their users in their parents, a write and read in each through its own handle, a start of the agent's row in its own place, the planted links, and the drop of both places, after which their parents are empty. Each probe is judged by its effect (a fingerprint of what was read; the content, owner, mode, links and names afterwards) and has a positive control the builder must reach, so a probe that cannot run does not pass, and a refusal must give the reason its probe tests. The test's `REQUIRED` table names every probe of the design and the step of the split that brings it, the ones the test measures included; what the planted builder reaches is compared with the steps not yet come, and a guard requires that nothing is left to a step once the builder runs as its own user. A second run is the add-on in a container: the token is only `ha_token` of the options file, and the planted builder takes its options from the warden, has the broker connect to the test's mock Home Assistant at the configured address, which takes the options' token alone (the control that the broker holds it), copies its own environ and memory to its scratch directory and holds its options while the test reads the copies (the options' marker, the control, and not the token), the warden's memory and environ as root, and every file under the data and scratch directories and open in the warden or the builder but the options file and the copies (no token; the builder's report with the marker is the control). `crates/programs/tests/by_effect_guard.rs` fails when the test is gone, ignored or compiled out, when the warden leaves the workspace, when the gate filters the run or lets it skip, or when `REQUIRED` and the list below differ.

By-effect probes: `path-ops-on-targets`, `etc-shadow`, `token-in-environ`, `token-in-argv`, `token-in-files`, `builder-credentials`, `warden-capabilities`, `root-or-unknown-row`, `env-holding-token`, `row-rules`, `row-children-users-and-env`, `malformed-scm-rights`, `o-path-fd`, `place-escape-to-proc-self`, `another-users-place`, `dotdot-rel`, `symlink-or-hardlink-in-place`, `cross-place-reach`, `broker-grant-needed`, `broker-grant-succeeds`, `broker-untyped-op-refused`, `broker-environ`, `broker-rename-sensitive`, `init-environ`, `container-token-in-files`, `container-builder-memory`, `cdp-pipe`.

## 3. Integration setup

Supervisor accepts a discovery service named `app_builder`. In 2026.10.4 `supervisor/discovery/` holds only `__init__.py`, `const.py` and `validate.py`; the message schema takes `service` as any `str`, and `POST /discovery` refuses only a service the sending app does not list in its config `discovery`. There are no per-service schemas.

HA Core starts a config flow for the domain named by `service`, source `hassio`, with `HassioServiceInfo(config, name, slug, uuid)`; there is no allowlist of domains.

Builder at start (Supervisor mode): it asks the HA broker to announce it (`Op::Announce`, section 2, Processes), and the broker, which holds the Supervisor token, makes the two calls:

1. `GET http://supervisor/addons/self/info` and read `data.slug`.
2. `POST http://supervisor/discovery` with `{"service": "app_builder", "config": {"builder_url": "/<slug>"}}` (the add-on's ingress panel path is its slug). Supervisor deduplicates identical messages.

Integration `manifest.json`: `domain: app_builder`, `config_flow: true`, `integration_type: service`, `iot_class: calculated`, `dependencies: ["frontend", "http", "websocket_api"]`, `after_dependencies: ["hassio", "recorder"]`, no `quality_scale` key. Besides `config_flow.py` the integration has `repairs.py` and `diagnostics.py` (below).

The manifest has no `single_config_entry`. That flag makes HA abort a discovery flow before the flow's own step runs, so a builder that moved (a new slug or URL) could not update the entry. The fixed unique id `app_builder` keeps the integration to one entry, and `_abort_if_unique_id_configured(updates=...)` stores the new `builder_url`.

| Step | Trigger | Does |
|---|---|---|
| `async_step_hassio(discovery_info)` | Supervisor discovery | `await self.async_set_unique_id(DOMAIN)`; `self._abort_if_unique_id_configured(updates={"builder_url": discovery_info.config["builder_url"]})`; store the info; go to `hassio_confirm` |
| `async_step_hassio_confirm` | person confirms | create the entry, data `{"builder_url": ...}` |
| `async_step_user` | Add integration by hand (Container mode, or no discovery) | a form with nothing to type; `builder_url` (optional) sits in the collapsed `advanced` section, opened again by an error in it. On Submit a typed link is used; otherwise, with Supervisor, the installed add-on is found in Supervisor's add-on list (a slug that is `app_builder` or ends in `_app_builder`, a started one first) and its link is `/<slug>`; without Supervisor the entry has no link. Creates the entry with unique id `app_builder` |
| `async_step_install_addon` | Supervisor lists no App Builder add-on | says how to add the repository and install the add-on, with the same `advanced` section; Submit checks Supervisor again, and `addon_missing` or `supervisor_error` shows while it cannot find one |
| `async_step_reconfigure` | Reconfigure | `builder_url` on the form itself; `async_update_reload_and_abort(self._get_reconfigure_entry(), data_updates=...)` |

The unique id is the fixed `app_builder`, never the discovery uuid: HA removes a hassio-sourced entry whose unique id equals a withdrawn discovery's uuid, and an uninstalled builder must not take the published apps with it. If discovery never arrives, the user step is the route.

`builder_url` is used for the panel's "Edit in builder" link and in repair texts.

### Repairs and diagnostics

Add-on faults reach HA's Repairs page through the integration. The builder runs a health check at start and every 5 minutes; for each fault that holds it sends `app_builder/admin/issue/create`, and when it clears, `app_builder/admin/issue/delete` (section 4). The integration calls `homeassistant.helpers.issue_registry.async_create_issue(hass, DOMAIN, issue_id, is_fixable=True, is_persistent=False, severity=..., translation_key=issue_id, translation_placeholders=...)` and `async_delete_issue(hass, DOMAIN, issue_id)`.

| `issue_id` (and translation key) | Raised when | Severity | Placeholders |
|---|---|---|---|
| `provider_signed_out` | the chosen provider reports no sign-in (`claude auth status` exit 1, or Codex `account/read` with no account) | `error` | `provider` |
| `disk_full` | free space on `/data` under 500 MiB (`statvfs`) | `error` | `free` |
| `chromium_missing` | `chromium --version` fails | `error` | none |
| `local_model_unqualified` | the chosen local model's qualification was cleared or its server stopped answering | `warning` | `model` |
| `sidebar_write_failed` | raised by the integration itself when the named-user sidebar write of section 6 raises | `warning` | `app` |
| `page_needs_republish` | raised by the integration itself when a stored page fails the page check at load (section 7, Page integrity); checked for every stored page when the entry loads, so it appears without anyone opening the app; cleared when each such app is published again or unpublished, or when its fix flow checks every stored page again and none fails | `error` | `app` (the names of every such app) |
| `owned_held_<app id>` (key `owned_held`) | raised by the integration itself when a recompute refuses an owned automation or script of the app (section 5, Freshness); cleared when every one passes again | `error` | `app`, `reason` |

When the integration is not set up, `app_builder/admin/list` returns `unknown_command`; the builder then shows the fault in its own UI and calls HA's `persistent_notification.create` service with the same text.

Fix flow: `repairs.py` defines `async_create_fix_flow(hass, issue_id, data)` returning a `RepairsFlow` subclass. Its `async_step_init` shows a form with no fields whose description (from `translations/en.json` `issues.<issue_id>.fix_flow.step.init.description`; a custom integration ships no `strings.json`) links to `builder_url`; submitting calls `async_create_entry(data={})`, which clears the issue, and the next health check raises it again while the fault lasts. For `sidebar_write_failed` the step retries the write and aborts with `still_failing` when it raises again. For `page_needs_republish` the step checks every stored page again and aborts with `still_failing` while one fails, so the issue stays. For `owned_held_<app id>` the step judges the owned configurations again and aborts with `still_failing` while one is still held. Each issue's `title` and description are in `translations/en.json`.

Diagnostics: the integration's `async_get_config_entry_diagnostics` returns the app records with `async_redact_data` over `users`, `published_by`, `acting_user_id`, `user_id`, `builder_url` and every `Grant.by`. The builder's `GET /api/diagnostics` (admins) returns settings, provider status, qualification and the last build's events with API keys, tokens, user names and user ids replaced by their length.

Source: core `homeassistant/helpers/issue_registry.py` (`async_create_issue`, `async_delete_issue`, `IssueSeverity`), `homeassistant/components/repairs/models.py` (`RepairsFlow`), `repairs/issue_handler.py`, `homeassistant/components/diagnostics/util.py` (`async_redact_data`).

Source: supervisor `supervisor/discovery/validate.py`, `supervisor/discovery/__init__.py`, `supervisor/api/discovery.py`; core `homeassistant/components/hassio/discovery.py`, `homeassistant/helpers/service_info/hassio.py`, `homeassistant/config_entries.py`.

## 4. Integration websocket API

Core 2026.10 uses probatio for schemas; integration code writes `import probatio as vol` (core's ruff config bans `voluptuous`). Every handler is registered with `websocket_api.async_register_command`; admin handlers carry `@websocket_api.require_admin`.

Message size: Core's websocket uses `web.WebSocketResponse(heartbeat=55, decode_text=False)`, so aiohttp's default inbound limit of 4 MiB (4,194,304 bytes) applies; Supervisor's `/core/websocket` proxy also uses the aiohttp default. A page is therefore sent in chunks with `app_builder/admin/upload` (decoded chunk at most 1 MiB, about 1.4 MiB as base64 JSON) and then referenced by `upload_id` in `publish`. Uploads expire 10 minutes after their last chunk. A page is at most 16 MiB.

Source: core `homeassistant/components/websocket_api/http.py`, `const.py`, `decorators.py`; aiohttp 3.14.5 `aiohttp/web_ws.py` (`max_msg_size: int = 4 * 1024 * 1024`); supervisor `supervisor/api/proxy.py`.

### App commands

Not admin-only: these are the everyday function of a published app. Each first loads the app (`app_not_found`) and checks access (`access_denied`): `admins` needs `connection.user.is_admin`; `everyone` needs any active, non-system user; `users` needs `connection.user.id` in the app's `users`.

| Type | Fields | Response |
|---|---|---|
| `app_builder/app/page` | `app_id: str` | `{app_id, version, name, icon, html}` |
| `app_builder/app/session` | `app_id` | `{app: {id, name, version}, user: {id, name, is_admin}, config: {time_zone, units, currency, country, language}}`; `units` is `hass.config.units.as_dict()` (`length`, `accumulated_precipitation`, `area`, `mass`, `pressure`, `temperature`, `volume`, `wind_speed`) |
| `app_builder/app/states` | `app_id` | `{states: [State]}`, filtered by section 5 |
| `app_builder/app/entities` | `app_id` | result `{entities: [EntityFacts], areas: [{area_id, name, floor_id}], floors: [{floor_id, name, level}], labels: [{label_id, name}]}`, then the same object as an event after each registry change (debounced 1 s); covered entities only, and only the areas, floors and labels they refer to |
| `app_builder/app/history` | `app_id`, `entity_id`, `start: datetime`, `end: datetime`, `every: int` (seconds, 300 to 86,400), `fn: "avg" or "min" or "max" or "sum" or "delta" or "last"`, `compare: bool = false` | `{entity_id, unit, kind: "numeric" or "states", points: [{t, v}], previous: [{t, v}] or null, source: "statistics" or "history"}`; `t` is epoch seconds of the bucket start; for non-numeric entities `points` holds state segments `{t, state}` |
| `app_builder/app/subscribe` | `app_id` | result `null`, then events `{entity_id, new_state: State or null, old_state: State or null}` for matching entities |
| `app_builder/app/call` | `app_id`, `domain: str`, `service: str`, `service_data: dict = {}`, `target: {entity_id?, device_id?, area_id?, floor_id?, label_id?}` (each `str` or `[str]`), `return_response: bool = false` | `{response: object}` when `return_response`, with every live camera and image access token taken out of its texts (`tokens.without_live_tokens`), else `{}` |
| `app_builder/app/store/get` | `app_id`, `what: str` | `{value: any or null}` |
| `app_builder/app/store/set` | `app_id`, `what: str`, `value: any` (serialized JSON at most 256 KiB) | `null` |
| `app_builder/app/fetch` | `app_id`, `url: str`, `method: "GET" or "POST" = "GET"`, `headers: {str: str} = {}`, `body: str` (at most 64 KiB) | `{status: int, content_type: str, body: str, encoding: "text" or "base64", truncated: bool}` |

`State` is HA's `State.as_dict()`: `entity_id`, `state`, `attributes`, `last_changed`, `last_reported`, `last_updated`, `context`, with the access token taken off its attributes exactly as the HA broker takes it off for the builder (section 2): the `access_token` attribute and the `token` query parameter of `entity_picture` and `entity_picture_local` (`tokens.app_state`, a port of `ha::strip_tokens` that `tests/test_class_tokens.py` holds to its cases). `app/states` and both states of every `app/subscribe` event go through it; `app/history` and `app/entities` hand no attributes.

`EntityFacts` is `{entity_id, name, device_name, area_id, floor_id, labels: [str], device_class, unit, entity_category, hidden}`; `name` is the clean name of section 5, `area_id` is the entity's own area or else its device's.

Rate limits per app and user: `call` 20 per second, `fetch` 30 per minute, `store/set` 10 per second, `history` 30 per minute; over the limit returns `rate_limited`.

Every `call`, `fetch` and `store/set`, allowed or refused, is appended to the app's activity log (section 5).

### Admin commands

All `require_admin`. The builder sends them as the Supervisor user and names the person in `acting_user_id`, which must be an active admin.

| Type | Fields | Response |
|---|---|---|
| `app_builder/admin/list` | none | `{apps: [AppRecord]}` |
| `app_builder/admin/get` | `app_id` | `AppRecord` |
| `app_builder/admin/upload` | `upload_id: str` (uuid4), `seq: int` (from 0, consecutive), `data: str` (base64, decoded at most 1,048,576 bytes), `last: bool` | `{received: int}` (bytes so far) |
| `app_builder/admin/publish` | `app_id`, `version: int`, `name: str`, `icon: str`, `manifest: Manifest`, `grants: [Grant]`, `access: "admins" or "everyone" or "users"`, `users: [str]`, `owned: [OwnedRecord]`, `upload_id`, `sha256: str` (hex of the page), `size: int`, `acting_user_id` | `AppRecord` |
| `app_builder/admin/unpublish` | `app_id`, `acting_user_id` | `null` |
| `app_builder/admin/set_access` | `app_id`, `access`, `users`, `acting_user_id` | `AppRecord` |
| `app_builder/admin/set_owned` | `app_id`, `owned: [OwnedRecord]`, `acting_user_id` | `AppRecord` |
| `app_builder/admin/judge` | `app_id`, `acting_user_id`, `manifest: Manifest`, `grants: [Grant]`, `access`, `users`, `owned: [OwnedRecord] = []`, `effect: Effect` | `{allowed: bool, needs: {reads: [str], calls: [str], sensitive: [str]}, problems: [str]}` |
| `app_builder/admin/activity` | `app_id`, `limit: int = 100` (1 to 100) | `{entries: [Activity]}`, newest first |
| `app_builder/admin/issue/create` | `issue_id` (one of section 3's table), `placeholders: {str: str}` | `null` |
| `app_builder/admin/issue/delete` | `issue_id` | `null` |

| Type name | Shape |
|---|---|
| `Manifest` | `{access: {reads, calls, owns, stores, internet, sensitive}, requires: [str], grant?: {text, err}}`, section 8 |
| `Grant` | `{item: str, by: str, at: str}`; `item` is an entry of `access.sensitive` or a host of `access.internet` |
| `OwnedRecord` | `{entity_id: str, kind: str, unique_id: str, item_id: str, instance?: str}`; `kind` is `automation`, `script` or a helper domain; `item_id` is the collection id (helpers), the config id (automations) or the object id (scripts); `instance` is the mark of the registry entry the HA broker made (section 2), filled in by the broker, and a record without it, or whose entry carries another mark, owns nothing |
| `AppRecord` | `{app_id, name, icon, version, manifest, grants, access, users, owned, url_path, sha256, published_at, published_by}` |
| `Activity` | `{at, user_id, user_name, op: "call" or "fetch" or "store_set", item: str, targets: [str], result: "allowed" or "refused", code: str or null}`; `item` is the service, the host or the store name |
| `Effect` | one of `{kind: "owned", domain: str, entity_id, config: dict}`, `{kind: "foreign", domain: str, entity_id, new_entity_id?: str, current?: dict, config?: dict}`, `{kind: "read", entity_id}` and `{kind: "call", service: "domain.service", data: dict = {}, target = {}}`; `foreign` is a change of an item the app does not own: a write over it, its delete or its rename |

`judge` is the HA broker's question before it runs an operation for an app (section 2, The HA broker): may this effect run for the app as given, for its whole audience. It changes nothing and records nothing; `acting_user_id` must be an active admin (`unauthorized`). `allowed: false` with `needs` names what a grant would cover: the items to add to `reads` and `calls`, the sensitive items to list and grant, and `users`, the audience each grant must cover (present when there is a sensitive item); the same effect with those added and granted for those users is allowed. `allowed: false` with empty `needs` means no grant would let it run, and `problems` says why. How it judges is in section 5.

`publish` refuses, in order: an incomplete or mismatched upload (`upload_incomplete`); a page whose `<head>` does not open with the head prefix of section 7, byte for byte (`page_rejected`); a manifest that fails the rules of section 5 (`invalid_manifest`); a required sensitive item or internet host with no `Grant` (`grant_missing`); an `owned` entity id outside the app's prefix (`owned_conflict`). On success it stores the record and page, then registers or updates the panel (section 6). Publishing the same `app_id` replaces the live version only after every check passes.

### Error codes

| Code | When |
|---|---|
| `app_not_found` | no published app with that id |
| `access_denied` | the user may not open this app |
| `outside_manifest` | a read, call, target, store or host not in the manifest; the message names the item |
| `not_granted` | a sensitive item without an admin grant |
| `invalid_target` | `entity_id: all`, a target Home Assistant's own target validator rejects, or a target that resolves to nothing |
| `host_not_allowed` | fetch host not in `internet`, an IP literal, or a redirect to another host |
| `fetch_failed`, `fetch_timeout` | upstream error or the 10 s limit |
| `too_large` | value, body or response over its limit |
| `rate_limited` | over a rate limit |
| `history_unavailable` | the recorder is not loaded, or the span is over 8 days |
| `unauthorized`, `not_found`, `home_assistant_error`, `service_validation_error` | passed through from HA (`Unauthorized`, `ServiceNotFound`, `HomeAssistantError`, `ServiceValidationError`) |
| `upload_incomplete`, `page_rejected`, `invalid_manifest`, `grant_missing`, `owned_conflict` | admin `publish` |

## 5. Enforcement in the integration

### The model

An app does what the person asked for, and what is sensitive in it runs only with the person's permission. A grant is on an item (a service, an entity, a read selector, an internet host, or an item only an owned configuration needs), never on one call's data.

At build:

1. The builder writes the manifest from what the person asked for: its reads, calls, owns, stores and internet hosts.
2. The integration computes from the manifest the items only an admin grant allows (`required_sensitive`, below): acting on a lock, an alarm panel or a garage, gate or door cover, or on an entity linked to one; reading a camera or anything whose state shows one; a system service or domain; a service whose reach its target does not bound: a phone notification (`notify.mobile_app_*`, which can show any camera, open any link and run commands on the phone), one whose data or response reaches past its target (`DATA_REACH_SERVICES`, such as `media_player.play_media`, which plays any media, a camera among it, and `media_player.browse_media`, which lists and shows any media source, the cameras among them), one that answers with a response not reviewed as holding only what its target holds (`BOUNDED_RESPONSE_SERVICES`, such as `weather.get_forecasts`, are reviewed), an integration's own service (its target is not entities of its own domain, so it does what the integration decides with what it is given, such as `zwave_js.set_lock_usercode`), one that takes no target and is not on `NO_TARGET_ALLOWED` (such as `scene.apply`), or one with no description; a service that hands text to an agent that can act, such as `conversation.process`; a script, automation or scene the app does not own; a `*` read with calls that take a target; every internet host; and what an owned configuration needs beyond its calls (its conversation and `call_service` event triggers, the events it fires, its device actions, a step whose service or target is rendered from a template, and a read of every state).
3. The builder names each item in one plain sentence ("This app can unlock Front door (`lock.front_door`)"; "This app can run `scene.apply`, which can set any device, locks included"), asks the person whether to allow it, and asks who among the app's users gets it: everyone who may open the app, chosen users, or admins only. An admin answers, and the answer becomes the item's grant and its `users` (section 15, Asking for grants).
4. Publish refuses a version with a sensitive item or internet host that has no grant (`grant_missing`, section 4).

At run time a call runs when its service is in `calls`, every entity it reaches is covered by `reads` or `owns`, and every sensitive item it touches (the service, and each entity it reaches that is sensitive) is granted for the user who makes it, or for the app's whole audience in an owned run. The call's data goes to Home Assistant as the app sent it, and Home Assistant validates it; nothing is refused for its data. Each target key is sent as it was read and checked, so what is checked is what runs. What stays refused, with the reason: a call off the manifest (`outside_manifest`: the builder adds the item, and the person is asked about it when it is sensitive); a sensitive item with no grant for the user (`not_granted`, which names the item); a target that resolves to no entity, or that Home Assistant's own target validator rejects (`invalid_target`); a call of an `app_builder` service, which is a step of an owned configuration; and whatever Home Assistant itself rejects.

### The rules

The integration holds a Python port of the rules in `addon/crates/manifest-rules` (today `tools/samples/src/check.rs`). Names and constants are kept identical so the two can be compared line by line, and a shared fixture keeps them equal: `manifest-rules` writes `tests/fixtures/manifest_rules.json` (`{schema, note, catalogue, constants, functions: {<name>: [{input, output}]}}` for every public function), and the integration's tests assert the same decisions.

| check.rs item | Use in the integration |
|---|---|
| `parse_sel` (`*`, `domain.*`, `domain.*[class]`, `domain.object_id`) | parse each read and owned entry |
| `covered(access, entity)` | the base test: an entity id is covered when owned, or matched by a read |
| `target_ok` | at publish, each entity a check targets |
| `required_sensitive(cat, access, class_of, members)` | at publish, the set that must each have a `Grant`. A cover is sensitive when its device class is `garage`, `gate` or `door`: `class_of(entity_id)` gives the live class (the builder's snapshot, the integration's registry and state); where it gives none (the sample checker, an entity not yet in HA) the name decides (`garage`, `gate`). `members(entity_id)` gives the entities a group lists in its `entity_id` attribute, so a read of a group that holds a lock, a camera or a risky cover is listed too. A `*` read is sensitive when any listed call's service takes a target, because those calls can then be aimed at whatever the app reads; it is published with the `*` grant like any other sensitive read. The same function decides the "nothing makes it sensitive" error, so a listed entry and a required one never disagree. A required selector such as `scene.*` is also met by listing explicit entity ids that it matches and that are sensitive by the same per-entity test (`cover.garage_door` under `cover.*`); each such id is a valid entry, and it grants just that entity |
| `service_needs_grant(cat, service)`, `service_reasons(service, description)` | a service needs a grant whatever a call carries: it is in `SENSITIVE_SERVICES` or a `SENSITIVE_SERVICE_DOMAINS` domain; it is in `DATA_REACH_SERVICES`; it is a phone notification; it has no description; it takes no target and is not on `NO_TARGET_ALLOWED`; its target does not bound it, because the target's entity filters do not name the service's own domain and it is not on `GENERIC_TARGET_SERVICES` (an integration's own service, which a check of its target cannot bound); when nothing else holds, it answers with a response (its description has `response`, from Home Assistant's `SupportsResponse`) and is not on `BOUNDED_RESPONSE_SERVICES`, since what a response holds is the service's own, so a third-party service of this kind needs its grant; or, when nothing else holds, it hands text to an agent (below). A service is bounded by its target only when Home Assistant's own entity component of its domain acts on what the target names and its response, if it answers one, is reviewed as holding only what the target holds. The catalogue keeps `response` from a live description; a catalogue built from `services.yaml` (the sample checker's) cannot see it. `service_reasons` gives the reasons, and the builder's sentence for the service is made from them. `tests/test_class_items.py` reads every service of core and fails when one that needs no grant takes free data and is neither in `DATA_REACH_SERVICES` nor in its reviewed list of services that act with that data only on their target, and calls every service the test home describes with a response and fails when one runs without its grant and is not in its reviewed list |
| `call_plan(service, description, data)` | per call: the target maps to resolve and whether the service expects entities. `description` is HA's own shape (`{fields: {name: {selector: {type: {}}}}, target?}`); a catalogue entry (`fields`, `selectors`, `target`, and `specs`, which keeps the configuration of a selector that names an agent, `rules.catalogue_spec`) becomes that shape with `Service.description`. The maps are the call's own target keys, then one per field whose selector names entities, devices, areas, floors, labels or a whole target (`RESOLVING_SELECTORS`; a whole target's keys other than the target keys are left to Home Assistant). Every other field passes as the app sent it; what a service does with it beyond its target is the service's own grant (`service_reasons`) |
| `expand_members(ids, members)`, `covered_runtime`, `entity_needs_grant`, `has_grant`, `call_refusal` | per call, after resolving: groups expanded, coverage, sensitive entities and the first refusal, in the order below |
| `Devices {siblings, entities}`, `sibling_sensitive`, `intrinsically_sensitive` | an entity is sensitive when another entity linked to it is a lock, an alarm panel, a camera or a risky cover (a switch wrapped as a lock), or a script, scene or automation the app does not own (`owns` is passed in, so an owned one does not count): `siblings(entity_id)` lists the other entities on its device and `entities(domain)` every known entity of a domain; `Devices::NONE` knows none (the sample checker). A selector read such as `switch.*` is listed when it matches such an entity; explicit ids may be listed instead, as for scenes. How the integration finds the siblings is below (Linked entities) |
| `app_key`, `owned_prefix`, `prefix_conflict`, `owns_errors(app_id, owns, others)` | an owned id belongs to an app by the records the builder created for it, never by its name alone: `owns` entries must start with `ab_<key>_`, must not be in another app's `owns` or fall under another app's prefix, and no app's prefix may start another's (`kitchen` and `kitchen-run` cannot coexist); the store refuses such an id when an app is created, and `bundle` refuses it against `Snapshot.other_apps` |
| `target_ids(key, value)`, `entity_id_arg(value)` | the reading of a target as Home Assistant reads it (`cv.TARGET_SERVICE_FIELDS`): `entity_id` is one text or a list of texts, a text split at commas and trimmed, each lowered and a valid entity id or, in the integration, a registry id that resolves to one; `device_id`, `area_id`, `floor_id` and `label_id` are one text or a list of texts; `none` names nothing. `entity_id: all` is refused (`invalid_target`), because it names no entity the integration can check: the app lists the entities. A value Home Assistant's validator rejects (a template, which a direct call never renders, a number, a nested list) is `invalid_target` with Home Assistant's reason |
| `NO_TARGET_ALLOWED`, `GENERIC_TARGET_SERVICES`, `DATA_REACH_SERVICES`, `BOUNDED_RESPONSE_SERVICES`, `TARGET_KEYS`, `RESOLVING_SELECTORS`, `PROXY_DOMAINS`, `MAX_EXPANDED` | the targetless service that needs no grant (`homeassistant.update_entity`, which refreshes the entities in its entity field, each checked); the services whose target names entities of any domain and acts on each through its own domain (`homeassistant.toggle`, `turn_on`, `turn_off`); the services of Home Assistant's entity components whose data or response reaches past their target, each with what it reaches (`assist_satellite.announce` and `media_player.play_media` play any media, a camera among it; `media_player.browse_media` and `search_media` list and show any media source the player can reach, the cameras among them; `camera.snapshot`, `camera.record` and `image.snapshot` write to any file Home Assistant may write to, and the camera services render the file name as a template); the services of entity components whose response holds only what their target holds, each with what it answers (`calendar.get_events`, `schedule.get_schedule`, `todo.get_items`, `weather.get_forecasts`); the target keys; the selectors whose fields resolve into entities; the domains that run actions of their own; and the most entities a call may reach through groups |
| `SENSITIVE_DOMAINS` (`lock`, `alarm_control_panel`), `SENSITIVE_SERVICES` (`update.install`, `homeassistant.restart`, `homeassistant.stop`, `remote.send_command`, `remote.learn_command`, `remote.delete_command`), `SENSITIVE_SERVICE_DOMAINS` (`hassio`, `backup`), `RISKY_COVER_CLASSES` (`garage`, `gate`, `door`), `OWNABLE` plus `HELPER_DOMAINS` | the sensitive and ownable sets. A remote's commands can reach any device it was taught, an RF garage opener included, and learning or deleting them changes what the remote holds |
| `is_host` | internet hosts; `manifest-rules` refuses a host that parses as an IPv4 or IPv6 address, so the sample checker, the builder and the integration's port apply one rule |

### Linked entities

In the integration the siblings of an entity are the entities linked to it, directly or through others, by a shared device, by a helper config entry whose options name entities (a template helper's actions, states and device targets, a `switch_as_x` source, a thermostat's heater, any helper's source entity), and one way from a group to its members; a helper that only reports (sensor, binary sensor, weather, event, image, device tracker) links nothing. An entity id is found anywhere in an option's text, as a value or as a mapping key (`scene.apply` names its entities as keys), overlapping, so `states.lock.front_door.entity_id` names `lock.front_door`. A group, a scene or any entity that lists members in its state links one way to those members.

A helper's action steps are followed through an allow list (`actions.py`). A step is followed as a service call (`action` or `service`) of a domain that is not `script`, `scene` or `automation`, whose service needs no grant of its own (`service_reasons`), aimed at plain entity ids (`target.entity_id`, a step-level `entity_id` or an entity field of the data: one lowercase id or a non-empty list of them). Its other data passes whatever it holds; a template in a data value is followed to what every template in the helper's options can read (`reads.options_template_reads`, through the template analysis; the options are one scope, since one step can render a variable another set), and a template that can read every state puts the step off the list. The step is then followed to its entities, which are judged as the call's own. A step is found anywhere in the options by Home Assistant's own recogniser (`cv.determine_script_action`), so a step the script engine would run is not missed.

Everything else fails closed, and a helper that acts (an entity outside the report-only domains) with such a step is linked to a stand-in lock (`lock.opaque_template_target`), so its entities count as sensitive and need a grant: a template in the service, the target, a target key or an entity field, a data key, `data` as a whole or `data_template`; a service that needs a grant of its own (`conversation.process`, `scene.apply`, a system service, a phone notification, an integration's own service, one whose data reaches past its target, one with no description), `intent_script`, `python_script`, `shell_command`, `rest_command` or any other service that takes no target; events, `call_service` shapes, a scene or script shorthand; a target of `all`, `none`, a device, an area, a floor, a label or a registry id; and any step key outside the allowed few.

The scope is usage: a grant covers what an app calls and the helpers it calls through. The owner's own automations and scripts run on the owner's authority, and a YAML template or an automation that watches an entity the app may change is outside the app's reach.

### Reads

Read matching, for an entity id `d.o` with current state `s`:

| Read entry | Matches |
|---|---|
| `*` | every entity |
| `d.*` | every entity of domain `d` |
| `d.*[c]` | entities of domain `d` whose `s.attributes.device_class == c`, else whose registry entry `device_class or original_device_class == c` |
| `d.o` | that entity only |

`covered_runtime(entity) = entity in owns or any read matches it` (stricter than check.rs `covered` for `d.*[c]`, which matches the whole domain statically).

One read rule decides every read: `rules.read_refusal(access, entity, classes, granted, sources)`, which `enforce.read_refusal(hass, record, entity_id, users)` calls with the live sources and the grants that cover the users asking. The entity must be covered (`covered_runtime`, a camera counted like any other entity). Reading it then reads what its state is made from, followed to the end through `reads.entity_sources`: a group's or a scene's members, a zone's persons, what a template entity's templates read (through the template analysis below; a trigger-based template entity reads every state), and the entities a helper config entry's options name. Every entity reached whose domain is in `rules.SENSITIVE_READS`, one row that holds `camera`, needs a grant, on itself or on the entity read. A grant on the entity read covers everything it reaches, however much that is, and is checked first; without one, an entity that reaches more than `MAX_EXPANDED` entities is refused with the reason that it needs an admin grant on itself. Reading a lock, a garage door or the alarm needs no grant; acting on any of them does. `app/states`, `app/subscribe` (an event filter on `hass.bus.async_listen(EVENT_STATE_CHANGED, ...)`, judged with the live record on every event), `app/history`, `app/entities` and every read of an owned configuration go through it, and nothing else decides a read. `tests/test_class_reads.py` crosses every read path with a light, the lock, the garage door, the alarm, a camera, a group holding the camera and a template sensor over each.

### Grants

A grant is `{item, by, at, users?}`. With no `users` it covers everyone; with `users` it covers a set of users only when it names each of them. The builder writes the person's answer into it: everyone the app serves leaves `users` out, chosen users lists them, and admins only lists the active admins when it is given. When a grant covers fewer users than an effect acts for, the judge's trial widens it to its users and the whole audience, and the answer asks for the item again with `users` naming them all, so the admin grants it for each of them. A request is judged for its user. An owned run has no user, so it is judged for the app's whole audience (every user who may open the app), and `set_access`, and every user added, changed or removed, judge the owned configurations again.

### Template reads

`templates.py`. A template is parsed with Home Assistant's own environment (`TemplateEnvironment(hass).parse`) and walked statically, scope by scope, to a fixed point: names (a name used before it is set holds what the render's variables can hold), assignments, `set` blocks, namespaces, loops, macros and `caller`, imports, includes and extends through the environment's loader, filters, tests and calls in every position and with every kind of argument, and callables passed through `map`, `select`, `reject`, `selectattr`, `rejectattr`, `apply` and `as_function`. A value is a set of atoms (a text, a prefix, an entity's state, a domain's states, every state, a sequence, a mapping, a function, data from outside), so `states('lock.' ~ x)` reads the ids a bounded `x` makes, a computed id with a literal domain prefix reads that domain, and one with no proven bound reads every state. `expand` and `closest` follow groups and zones through their current members. The id producers (`area_entities`, `device_entities`, `label_entities`, `floor_entities`, `integration_entities` and the other names marked `produce` in `templates.NAMES`) are run by Home Assistant's own function with literal arguments only, and record what they rest on even when they return nothing; no unknown global is called. Every global, filter, test and extension of the environment is classified in `templates.NAMES` and `templates.EXTENSIONS`, a reviewed table versioned by `templates.INVENTORY_VERSION`; `tests/test_class_templates.py` fails when Home Assistant ships a name the table lacks. At run time an unknown or dynamically called name, and a template that does not parse, read every state. The variables Home Assistant gives a template carry what they hold: `this`, `trigger` (`to_state`, `from_state`, the event's data), `wait`, `repeat`, `value`, `value_json`, response variables and the configuration's own variables. A name the configuration sets (a `variables` block or step, `trigger_variables`, a step's `response_variable`, a script's `fields`) holds what it is set to as well as what Home Assistant gives under that name, so a `variables` step that sets `trigger` is read as what it sets. A value tested for truth (`if`, `and`, `or`, `not`, a loop's test, `iif`, `default`, `select` with no test) reads what it counts: a states object or a domain of states is read whole. Text computed from known texts (`format`, `replace`, `join`, concatenation and the other text methods and filters) is computed only within `MAX_TEXT_LEN` (1024) characters and, for `format`, with plain positional fields; a longer result is its first 1024 characters as a prefix, a computation that would grow past the cap is any text, and a computation that raises makes the template opaque. An analysis that fails for any reason is opaque, so it reads every state. An imported or included template is parsed once per walk. The result, `templates.Reads` (entities, domains, every state, what is opaque, what it rests on), is judged by the read rule: an entity through `read_refusal`; a domain only under a `d.*` or `*` read, and then each of its entities; every state only under the `*` read with a grant on `*`. RenderInfo is used in tests only, where what a rendering records must be inside the static result, for inputs where every guard is true and where every guard is false.

### Agents and reach

A service that gives free text to a conversation or LLM agent that can act is sensitive, whatever else it carries, because plain text such as "open the garage door" is an instruction: `rules.hands_text_to_agent` decides it from a reviewed table of the services of `ai_task`, `assist_satellite` and `conversation` (`rules.AGENT_SERVICES`: `conversation.process`, `ai_task.generate_data` and `assist_satellite.start_conversation` hand text to an agent; `assist_satellite.announce` and `ask_question`, `ai_task.generate_image` and `conversation.reload` do not), counts a service of those domains the table lacks as one that does, and counts any other service whose target or a field's selector names an agent (`rules.names_agent`): a `conversation_agent` or `assist_pipeline` selector, or any selector (`entity`, `target`, `device`, `area`, `floor`, `label`, `attribute`, `state`, an `object` or `choose` holding one) whose configuration lists an agent domain under `domain` (of the selector or of any filter, as one text or a list) or an agent entity under `entity_id` or `include_entities`. The publish check sees the same selectors, because the catalogue keeps the configuration of a selector that names an agent. `tests/test_class_review8.py` fails when Home Assistant ships a service of those domains the table has not classified; `tests/test_class_review9_int.py` generates a third-party service for every selector shape crossed with the agent domains and fails when any is called without the grant, and when Home Assistant registers a selector type that is not classified as one that can name an entity or an agent.

A call that reaches a script, automation or scene the app does not own is sensitive (it runs actions the manifest does not name); an owned one is not, because publish checks its configuration (below). Groups are expanded before coverage and sensitivity: each member listed in a group's `entity_id` attribute, recursively, is reached too and is checked as an entity in its own right.

### app/call

In order:

1. `domain.service` must be in `calls`, or start with `notify.mobile_app_` and be listed; else `outside_manifest`, whose needs name the call and whatever else the call would need with it listed. A service of the `app_builder` domain is refused (`not_granted`, with no needs): it is a step of an owned configuration.
2. Merge as HA does: `data = dict(service_data); data.update(target)`.
3. Plan: `plan = call_plan(service, description, data)`, with `description` the service's entry in `async_get_all_descriptions(hass)` (for `notify.mobile_app_*`, `mobile_app_description()`); sections are flattened. Each target key and each value of a resolving field is read as Home Assistant reads it (`enforce.canonical_ids`, with `cv.TARGET_SERVICE_FIELDS` and the registry); a value it rejects is `invalid_target`. The plan lists the target maps to resolve and whether the call expects entities; `service_reasons` gives why the service needs a grant, if it does.
4. Resolve each target map: `sel = target_helpers.TargetSelection(map)`; `ref = target_helpers.async_extract_referenced_entity_ids(hass, sel, True)`; the entities are the literal `entity_id` values plus `ref.referenced | ref.indirectly_referenced`, where the call's own target keeps of `ref.indirectly_referenced` (what a device, an area, a floor or a label reaches) only what Home Assistant's handler acts on (`rules.acts_indirectly`): an entity component's service the entities of its own domain (`_get_permissible_entity_candidates` intersects with the component's entities), a service on `GENERIC_TARGET_SERVICES` each entity of a domain that has that service (`homeassistant.async_handle_turn_service`), and any other service, whose handler is its integration's own, every entity. The ids the call names stay as named, and a field's target keeps everything it reaches. So `light.turn_on` on an area that holds a camera checks the area's lights, and `homeassistant.turn_on` on it checks the camera, since `camera.turn_on` exists, and not a lock. Then `expand_members(entities, members)` with `members(id)` the `entity_id` attribute of the state: the full set reached. The mock home resolves an area, a floor and a label the same way.
5. `call_findings(access, service, reasons, plan, reached, class_of, devices, granted)` gives the first refusal and what a grant would cover: `outside_manifest` when the service is not in `calls`; `not_granted` when the service needs a grant and is not both in `sensitive` and granted; `outside_manifest` naming the first entity of `reached` that is not `covered_runtime`; `invalid_target` when the service takes a target or the call names one and `reached` is empty; `not_granted` naming the first entity that `entity_needs_grant` and no `has_grant` read covers. `entity_needs_grant` is true for an entity in `lock` or `alarm_control_panel`, a `camera` entity, a `cover` whose class is in `RISKY_COVER_CLASSES` (by name where there is no class), and a `script`, `automation` or `scene` entity the app does not own (owned means in the app's own `owns`, never by name), and any entity whose registry device carries one of the sensitive entities above; `has_grant` is a read that matches the entity, is listed in `sensitive` and has a `Grant`, or an entity id listed in `sensitive` (and not a call) that equals the entity and has a `Grant`, so a scene readable through `scene.*` is called only when it is listed itself. The cover test uses the live device class, so a garage door behind `cover.*` is still caught, and a group is granted only through reads that match its members.
6. `return_response`: passed through; HA itself refuses it for a service with `SupportsResponse.NONE` and requires it for `ONLY`.
7. Call `await hass.services.async_call(domain, service, data, blocking=True, context=Context(user_id=connection.user.id), return_response=...)` with the merged `data` as the app sent it, each target key replaced by the ids it was read as in step 3, and no separate `target`, so what runs is what was checked. Home Assistant's own schema and the service validate the data (`service_validation_error`, `home_assistant_error`).

Response services: entity services answer `{<entity_id>: {...}}`. `weather.get_forecasts` (field `type`: `daily`, `hourly` or `twice_daily`) gives `{"forecast": [...]}`; `calendar.get_events` (`start_date_time`, and `end_date_time` or `duration`) gives `{"events": [...]}`; `todo.get_items` (`status` optional) gives `{"items": [...]}`. All three are `SupportsResponse.ONLY`, so the SDK always sends `return_response: true` for them, and the mock answers them from the `responses` fixture (section 8).

HA's own check then applies with that context: for an entity service and a non-admin user, `_resolve_entity_service_call_entities` checks `user.permissions.check_entity(entity_id, POLICY_CONTROL)` on every referenced entity and raises `Unauthorized`. The `system-users` policy is `{entities: True}`, so ordinary users pass and `system-read-only` users are refused. A service registered with `async_register_admin_service` raises `Unauthorized` for any non-admin. The integration returns either as `unauthorized`.

Stores: `what` must name an entry of `stores`; the scope is that entry's. Values live in `Store(hass, 1, "app_builder.data.<app_id>")` as `{shared: {what: value}, users: {user_id: {what: value}}}`. Every get and set takes the app's token before its first await and passes it down; a load that finishes after an unpublish or a publish again finds another token and is dropped with `app_not_found`, so no old value returns.

`app/fetch`:

| Rule | Value |
|---|---|
| Scheme | `https` only, default port or 443 |
| Host | exactly one of `internet`; not an IP literal |
| Methods | `GET`, `POST` |
| Request headers | only `accept`, `accept-language`, `content-type`; nothing else is forwarded, and no cookies or credentials are sent |
| Request body | at most 64 KiB, `POST` only |
| Redirects | `allow_redirects=False`; up to 3 followed by hand, each to the same host and scheme; any other is `host_not_allowed` |
| Timeout | 10 s total (`aiohttp.ClientTimeout(total=10)`) |
| Response | at most 1 MiB read; beyond it `truncated: true`; `text/*` and `application/json` returned as text, others as base64 |
| Session | `fetch.create_session`: the integration's own `ClientSession` (own connector, no DNS cache, a dummy cookie jar) whose resolver refuses every non-public answer (loopback, link-local, private, CGNAT, multicast, unspecified, reserved, and an IPv6 address that embeds one by any scheme: compatible, mapped, translated, NAT64, 6to4, Teredo, ISATAP) on every connection, redirects included; Home Assistant's shared session cannot carry that resolver |

Entity facts (`app/entities`), from `entity_registry.async_get(hass)`, `device_registry`, `area_registry`, `floor_registry` and `label_registry`, for the entities the read rule lets the user read:

| Fact | Rule |
|---|---|
| `area_id` | `entry.area_id`, else the device's `area_id` |
| `floor_id` | the area's `floor_id` |
| `labels` | `entry.labels` |
| `device_class` | `entry.device_class or entry.original_device_class`, else the state attribute |
| `hidden` | `entry.hidden_by` is set; hidden entities and those with `entity_category` `config` or `diagnostic` are left out of queries unless named by id |
| `name` | port of the frontend's `computeEntityEntryName`: with a device, the entity part (`entry.name or entry.original_name`) with the device name (`name_by_user or name`) stripped as a prefix, or the device name when the part is empty or equals it; without a device, `entry.name or original_name or friendly_name`; then the area name stripped as a prefix when something remains |

History (`app/history`): the entity must pass the read rule; one entity per request; span at most 8 days (`end - start`), and `compare` reads the same span directly before `start`. All reads run as core requires, through `await get_instance(hass).async_add_executor_job(...)` (`from homeassistant.components.recorder import get_instance, history, statistics`):

| Case | Read |
|---|---|
| `every >= 3600` and the entity has long-term statistics (`statistics.get_metadata(hass, statistic_ids={entity_id})` not empty) | `statistics.statistics_during_period(hass, start, end, {entity_id}, period, None, {"mean", "min", "max", "change", "sum"})` with `period` `"hour"` (every below 1 day) or `"day"`; rows (`start`, `end`, `mean`, `min`, `max`, `change`, `sum`) folded into buckets |
| otherwise | `history.state_changes_during_period(hass, start, end, entity_id, no_attributes=True, include_start_time_state=True)`; numeric states folded into buckets (`avg` weighted by time in each state) |

`fn` default: `delta` when `state_class` is `total` or `total_increasing`, else `avg`. A bucket with no data has `v: null`. An entity the recorder excludes gives empty `points`.

Activity log: the integration keeps the last 100 entries per app in memory and in `Store(hass, 1, "app_builder.activity.<app_id>")`, saved with `async_delay_save` (30 s); entries carry the refusal code from section 4. Unpublish deletes the log, and a call that began before it writes no entry and no value afterwards (each live app has a token, and a write under another token is dropped). Publish, set access, set owned and unpublish run one at a time under one lock, so a check and its write are one step.

Owned automations and scripts run without a user, for the app's whole audience, so the integration judges each one before it may run and holds it at run entry until then.

* What it is judged as. `owned.analyze_entity` validates the configuration the entity loaded (`raw_config`, with blueprint inputs substituted) with Home Assistant's own `async_validate_config_item` and walks it into one `owned.Analysis`: what it reads, what it does, the grant items only an owned configuration can need, and what the answer rests on. Triggers are read through a reviewed table, `owned.TRIGGER_PLATFORMS`: state and numeric state (with the entities `above` and `below` name), template, event (`state_changed` with no literal `entity_id` filter reads every state; `call_service`, or a templated type, needs the grant `trigger:event:call_service`), zone, time, device (resolved to its entities), calendar (a zone trigger or condition and a calendar trigger are read from `options` too, where Home Assistant moves their legacy fields), and the targeted triggers integrations register (their target resolved now, with the entities their options name). Every conversation trigger needs the grant `trigger:conversation`. A platform the table lacks reads every state and needs the grant `trigger:<platform>`. Conditions are read the same way (`owned.CONDITION_TYPES`), nested ones walked into, a targeted one by its target and options. Every template the configuration renders, in triggers, conditions, variables, `wait_template`, delays, responses and step data, is read through the template analysis, with what `trigger` and `wait` can carry bounded by the triggers. Each step becomes an `owned.Effect`: a service call, an `app_builder.call` step, a response, or an effect that needs a grant (an event, `event:<type>`; a device action, `device:<id>`; a kind the walk does not know, `step:<kind>`). An effect off the list needs a grant; it is never refused for being off the list. A scene step is the call `scene.turn_on`.
* How it is judged. `owned.judge(hass, record, analysis, users)` sends every read through the read rule and every plain call through `check_call` for the audience, exactly as the app's own call is checked. A call step whose data renders a template is judged as the call it makes: its data goes to Home Assistant as rendered, and what its templates read is judged by the read rule with every other template. A call step whose target, a target key, a data key or an entity field of its data renders a template, or whose `data` or `target` is a template as a whole, or that uses `data_template`, can act on any entity the template picks when it runs, which no static check bounds, so it needs the grant `step:computed-target` (one item for every such step of the app) and its service is checked as any call's is, and a call whose service is a template can call any service, so it needs the grant `step:computed-service`; an `app_builder.call` step instead has its rendered target checked each time it runs, with no grant of its own. The grant items an owned configuration needs (`*`, `trigger:...`, `event:...`, `device:...`, `step:...`) are listed in `sensitive` and granted like any other. A read of every state is published with the `*` read and the `*` grant, whatever else the app lists.
* `app_builder.call`. An owned step `{action: app_builder.call, data: {app_id, step_id, service, target, data}}` keeps the service and its step id as plain text, which the decision records. The script engine renders the values. The handler, an admin service, runs only inside a run the gate admitted for that app, only for a step id the current decision recorded for that service, and runs `check_call` on the rendered values for the live audience; after its awaits it checks the decision is still current, then calls the service with the run's context.
* Run entry. An owned configuration runs only with a current decision. The gate governs an app's configuration: one a loaded app record owns, by its (domain, unique id) pair, so a renamed one stays governed and a record that names an item not loaded yet governs it from its first run; and one the add-on's broker made, told by its registry entry's unique id (`ab_` and 32 hex digits, `instances.made_by_broker`), so a configuration the broker wrote is held from before any publish lists it, and one a refused publish left loaded, or a draft, stays held, with the log saying why. An id a person picked owns nothing: every other configuration runs untouched, an `ab_` one included, and with no entry loaded nothing is held. `gate.install_hooks` wraps `AutomationEntity.async_trigger` and `ScriptEntity._async_start_run`, where every run starts, and `_ScriptRun._async_step`, where each step of a run starts; it runs at entry setup once the records are loaded, and `gate.uninstall_hooks` puts back exactly what it replaced on unload (also the unload of a reload), on a setup that fails after it, and on entry removal, leaving alone a method something else replaced since. At entry the hook first yields once, so every listener of the change that fired the trigger has run, and then admits the run only when its decision allows it, is not stale, matches the custom-template loader's generation and the fingerprint of the configuration loaded now (its `raw_config` and blueprint inputs), and the record still owns it: it lists the pair, the entity registry binds that entity id to that unique id, and the loaded entity is that entity. Anything else holds the run: an automation's trigger is dropped with a warning, and a script start raises `owned_held`. Before each step of an admitted run the step hook checks the decision is still current, and ends the run (Home Assistant's `_AbortScript`) when it is not, so a change while a run waits stops its later steps. So a configuration Home Assistant loads before it is judged (the reload `async_publish` and `set_owned` await, because the config API reloads in a task its write does not wait for), one edited in Home Assistant's editor, and one whose dependencies changed, are held until judged. The gate never turns an automation on or off, so a manual off stays off.
* Freshness. Each decision records what it rests on as keys: `entity:<id>` for the owned entity, each entity read and everything its state is made from (`reads.source_keys`), each entity a call targets or reaches and `device:<id>` for their devices (`enforce.target_keys`, `enforce.touched_keys`), `domain:<d>` for a domain read, and the kinds of lookup its templates and targets make (`area`, `floor`, `label`, `integration`, `registry`, `loader`, `all`). The gate listens for changes to the entity, device, area, floor and label registries, a state that appears or goes or whose `entity_id`, `persons` or `device_class` attribute changes, users added, changed or removed, services registered or removed, components loaded, config entries changed, and the reloads of templates, groups, zones, config entries and custom templates; each change becomes keys (`gate.state_keys`, `gate.registry_keys`), and a change of users, services, components, config entries or a reload is every key. A change marks stale, at once, every decision resting on one of its keys, forgets the read sources, and is logged with a change count. A recompute runs one second after the last change and at most five seconds after the first. It reads the change count, judges every app's owned configurations, and installs each decision unless one judged later is already installed, and raises or clears the repairs only when no later recompute has; a decision that a logged change after its count touches is installed stale and judged again. One app whose judgement fails holds only its own configurations, with its repair. A configuration refused at a recompute stays held and raises the repair `owned_held_<app id>` with the reasons; confirming it judges again, and it is removed once every one is allowed again.
* The broker's judge. `app_builder/admin/judge` (section 4, `judge.py`) answers for one effect with these same functions and no copy of them: a read through `read_refusal`, a call through `check_call` and an owned automation or script through `owned.analyze_config` and `owned.verdict`, each for the app's audience; an owned helper acts on nothing and is allowed. The app is judged with the `owned` the broker sends as its owned records, so every check that asks what the app owns (`owns`) counts the app's own scripts, automations and helpers as its own. A `foreign` effect needs every entity it names (the item and a rename's new id) listed in `sensitive` and granted, and what the item does now (`current`) and would do after (`config`) are judged as owned configurations of the app. What a grant would cover comes from the enforcement that refused the effect, as structured needs (`rules.Needs`: reads, calls and sensitive items), with targets already resolved through areas, devices, labels, floors, groups and templates: `rules.read_findings` and `rules.call_findings` give, besides the first refusal, every item a grant clears, or none when no grant clears the refusal; `enforce.check_call`, `owned.verdict` and the `foreign` judgement carry them on the error and the verdict. The judge adds those needs to the app and judges it again, up to 4 rounds, since a grant can let the check reach the next thing it needs; the effect that then passes answers with all the needs added, and one that still fails, or whose refusal no grant clears, answers empty `needs` and the first `problems`.
* Publish and `set_owned` reload, read the change count, then analyse and decide every owned configuration of the app, and refuse with `owned_conflict` when one is refused or not loaded; a change during their later awaits leaves the decision stale. The add-on's check `owned` (section 12) runs earlier on the same files and gives the person the reason sooner; it is advisory, and this check decides.

Source: core `homeassistant/helpers/service.py` (`_resolve_entity_service_call_entities`, `_get_permissible_entity_candidates`, `_async_admin_handler`), `homeassistant/helpers/target.py`, `homeassistant/core.py` (`ServiceRegistry.async_call`), `homeassistant/auth/permissions/system_policies.py`, `homeassistant/components/websocket_api/commands.py` (`call_service`, `extract_from_target`), `homeassistant/components/recorder/history/__init__.py` (`state_changes_during_period`), `recorder/statistics.py` (`statistics_during_period`, `get_metadata`, `StatisticsRow`), `recorder/util.py` (`get_instance`), `history/websocket_api.py` (executor pattern), `weather/services.py`, `calendar/services.py`, `todo/services.py`, `helpers/entity_registry.py`, `helpers/floor_registry.py`; frontend `src/common/entity/compute_entity_name.ts`.

## 6. Panels

One panel per published app, registered with `homeassistant.components.frontend.async_register_built_in_panel` (what `panel_custom.async_register_panel` calls; called directly to reach `sidebar_default_visible`):

```python
frontend.async_register_built_in_panel(
    hass,
    component_name="custom",
    sidebar_title=record.name,
    sidebar_icon=record.icon,
    sidebar_default_visible=record.access != "users",
    frontend_url_path=f"ab-{record.app_id}",
    config={
        "app_id": record.app_id,
        "builder_url": entry.data.get("builder_url"),
        "_panel_custom": {
            "name": "app-builder-panel",
            "module_url": f"/app_builder_static/panel.js?v={INTEGRATION_VERSION}",
            "embed_iframe": False,
            "trust_external": False,
            "handle_safe_area": False,
        },
    },
    require_admin=record.access == "admins",
    update=True,
)
```

| Item | Contract |
|---|---|
| URL path | `ab-<app_id>`; `app_id` is kebab-case, 1 to 40 characters |
| Static files | `await hass.http.async_register_static_paths([StaticPathConfig("/app_builder_static", <integration>/frontend, cache_headers=True)])`; import `StaticPathConfig` from `homeassistant.components.http.server` (the package re-exports it without `__all__`) |
| Remove | `frontend.async_remove_panel(hass, f"ab-{app_id}", warn_if_unknown=False)` on unpublish and on entry unload |
| Element | `app-builder-panel`, defined in `frontend/panel.js`; HA sets `hass`, `narrow`, `route`, `panel` on it; it renders its own top bar with `ha-menu-button` and the app name, then the app frame |
| `require_admin` | `true` only for `admins`; HA's `frontend/get_panels` then hides the panel from non-admins |

Named users: HA filters panels only by `require_admin`; the sidebar hides a panel with `default_visible: false` unless the user's synced sidebar data lists it. So for `access: users` the panel is registered with `sidebar_default_visible=False`, and on publish and `set_access` the integration edits each affected user's frontend data key `sidebar` through `homeassistant.components.frontend.storage.async_user_store(hass, user_id)`: for a listed user who has not hidden the panel, add `ab-<app_id>` to `panelOrder` (creating `{"panelOrder": [...]}` when the value is empty); a panel in the user's `hiddenPanels` is the user's choice and is left hidden and unlisted, also by the repair's retry; for a user removed from the list, remove it from `panelOrder`.

If that write raises, publish and `set_access` still succeed, enforcement is unchanged (it never depends on the sidebar), and the integration raises the repair issue `sidebar_write_failed` naming the app (section 3); its fix flow retries the write.

What an unlisted user sees: no sidebar entry. Opening `/ab-<app_id>` directly, the element calls `app_builder/app/page`, gets `access_denied`, and shows "This app is open to chosen users. Ask an admin to add you." with no frame. Every app command from that user is refused the same way.

Source: core `homeassistant/components/frontend/__init__.py` (`Panel`, `async_register_built_in_panel`, `async_remove_panel`, `websocket_get_panels`), `frontend/storage.py`, `panel_custom/__init__.py`, `http/server.py`; frontend `src/components/ha-sidebar.ts` (filter on `default_visible`, `panelOrder`, `hiddenPanels`), `src/panels/custom/ha-panel-custom.ts`.

## 7. App page and SDK

### Composition

The builder composes the page at build time, from the bundle, with `lol_html`; the same bytes are checked, previewed, committed (`.build/page.html`) and published. The integration serves them unchanged after its own page check (Page integrity, below), at publish and again when it loads a stored page.

1. Every JS module is parsed with oxc; each static import specifier is rewritten to a bare specifier `@app/<path from bundle root>`; dynamic `import()` is refused by the `js` check.
2. An import map maps each `@app/<path>` to `data:text/javascript;base64,<module>`, and its `integrity` maps each of those URLs to the SHA-256 of the module, so a module loads only with the bytes the script policy lists.
3. `<link rel="stylesheet" href="./x.css">` becomes `<style>` with the file's text; `<img src="./x.svg">` and CSS `url(./x.png)` become `data:` URLs.
4. Every script the app wrote is a module: an inline one keeps its rewritten code and `<script type="module" src="./main.js">` becomes `import "@app/main.js";`. Each is removed where it stands and appended, in page order, after the end of the page as `<script type="text/ab-module">`, so no app code runs before the whole page is parsed and swept. A non-module script is dropped (the `html` check already refuses one).
5. The page begins at byte 0 with `<!doctype html><html><head>` (`PAGE_OPEN`) followed by the head prefix below, byte for byte. The app's own doctype, `<html>` and `<head>` tags are dropped and their children kept, so nothing the app wrote precedes the policy; the attributes of its `<html>` element (such as `lang`), except event handlers, are set by a script directly after the prefix.
6. Directly after the prefix: the script policy (Page integrity, below), then `<script type="text/ab-classic">` with the SDK (`addon/sdk/dist/sdk.js`, the one copy; the check harness loads the same bytes), then a `<script type="text/ab-classic">` that registers only the icons the app uses (Icons, below), then `<style>` with the widget styles (`addon/sdk/dist/sdk.css`), then the import map as `<script type="text/ab-importmap">`.
7. Elements the bootstrap refuses are dropped from the app's markup: `iframe`, `frame`, `frameset`, `object`, `embed`, `fencedframe`, `portal`, and every `<link>` that is not a stylesheet (a parser-inserted `modulepreload` with an outside URL was measured to fetch under `'strict-dynamic'`). The `shadowrootmode` and `shadowroot` attributes are removed from templates, so no declarative shadow root hides markup from the sweep.
8. Comments are removed, so the integration's scan of the page sees only what the parser builds. Each marked script is written with CR and CRLF as LF and NUL as U+FFFD, as the HTML parser reads them, so the hash in the script policy is the hash of the text the browser runs.

Head prefix. The integration's page check starts with `PAGE_OPEN` plus this prefix at byte 0; the prefix never holds the SDK. It is `HEAD_PREFIX` in `addon/crates/harness/src/assets.rs` and in `custom_components/app_builder/integrity.py`, byte for byte; `addon/crates/harness/tests/pins.rs` compares the two, checks that the hash in `script-src` is the SHA-256 of the bootstrap and nothing else is allowed, and checks that the SDK suite frames its page with the same constant:

```html
<meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'sha256-<bootstrap>' 'strict-dynamic'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; connect-src 'none'; frame-src 'none'; child-src 'none'; worker-src 'none'; object-src 'none'; manifest-src 'none'; form-action 'none'; base-uri 'none'"><meta name="viewport" content="width=device-width, initial-scale=1"><script><bootstrap></script>
```

`<bootstrap>` is `BOOTSTRAP_JS` (about 10 KB, one line). The CSP meta comes before every script, so it governs all of them. With a hash source and `'strict-dynamic'`, the bootstrap is the only script the policy allows by itself; everything else runs only because the bootstrap started it, and there is no `'unsafe-inline'`, so an inline script, an `on*` attribute or a `javascript:` URL never runs. The script policy that follows the prefix narrows this further (Page integrity, below). HA sends no Content-Security-Policy header on its own documents, so nothing else is inherited by the `srcdoc` document; it is delivered over the websocket, so no HTTP response header of the integration reaches it either.

### Frame

The element holds two frames. The outer frame is what the element creates; the app page runs in an inner frame the outer frame creates.

```html
<iframe sandbox="allow-scripts" referrerpolicy="no-referrer" title="<app name>" srcdoc="<outer document>"></iframe>
```

The outer document carries `<meta http-equiv="Content-Security-Policy" content="frame-src 'none'">`, the composed page as JSON in `<script type="application/json" id="page">` (`<`, U+2028 and U+2029 escaped, so nothing in it can close the block), and one relay script, a constant of the shared frame wrapper (Preview, below). The relay creates `<iframe sandbox="allow-scripts" referrerpolicy="no-referrer">` with `srcdoc` set to the page. The page's own CSP (above) is unchanged.

Why two frames: a sandboxed frame with `allow-scripts` can navigate itself to any URL (`location = ...`, `location.href`, `location.assign`, a meta refresh, a link click), and neither `connect-src`, `form-action`, `navigate-to` nor an iframe `csp` attribute stops that. A parent's `frame-src` is checked on the child's navigation, and `srcdoc` loads are exempt, so with `frame-src 'none'` on the outer document the inner frame loads its page and every later navigation is refused. `parent.location`, `top.location` and `window.open` are already blocked by the sandbox. `addon/crates/harness/tests/navigation.rs` checks that none of the eight methods sends a request from inside the wrapper.

No `allow-same-origin` on either frame: the origins are opaque (`"null"`), so the page cannot read HA's storage, cookies or DOM. No `allow-forms`, `allow-popups`, `allow-top-navigation`, `allow-modals`.

Relay rules: it forwards the app's hello to `parent` only when `e.source` is the inner frame and the message is `{"ab": 1, "type": "hello"}`; it forwards an init with its single port to the inner frame only when `e.source` is `parent`. Everything else is dropped.

Navigation blanking is a backstop on the outer frame: the element counts `load` events on it. The first is the outer document. On any later `load`, it removes the iframe, closes the `MessagePort`, cancels the app's subscriptions, and shows "The app tried to leave its page and was stopped" with a Reload button that composes a fresh frame.

Preview. The builder UI frames a version's page with the same outer document as the panel. The frame wrapper (`OUTER_CSP`, `RELAY`, `outerDoc`, and `isHello`, which accepts a hello only from the frame's own window, from origin `"null"`, shaped `{"ab": 1, "type": "hello"}`) is one block, byte for byte the same in `custom_components/app_builder/frontend/panel.js` and `addon/ui/js/frame.js`; `addon/crates/harness/tests/pins.rs` compares the two and checks that `addon/ui/js/preview.js` sets `frame.srcdoc = outerDoc(page)`. The preview counts `load` events as the panel does and shows the same message on a second one.

UI policy. Every response of the embedded UI carries `Content-Security-Policy` (`ui::policy` in `addon/crates/builder/src/ui.rs`): `default-src 'self'`, `script-src` with a fresh nonce for `index.html`, the hash of the relay and the hash of the bootstrap, and `'strict-dynamic'`, `worker-src 'none'`, `object-src 'none'`, `base-uri 'self'`, `form-action 'self'`, and `'self'` for the rest (with `data:` and `blob:` for images and media, `data:` for fonts, `'unsafe-inline'` for styles). `index.html` starts `js/main.js` by that nonce with an `integrity` hash of the file; its imports run through `'strict-dynamic'`. A `srcdoc` frame inherits its embedder's policy, so the preview's outer and inner frames run under this one too, which is why the relay and the bootstrap are allowed by hash; the page's own two policies narrow it further. Measured in Chromium 156 (`addon/crates/builder/tests/preview_policy.rs`, the real UI files served by `ui::serve`): the UI boots, the preview's modules run, and the page's paint worklet is refused with no request reaching the server. With the integrity hash alone and no nonce, `main.js` and its direct imports loaded but theirs did not, and the UI did not start.

### Page integrity

WebRTC cannot be governed by CSP in Chromium (`webrtc 'block'` was measured not enforced, in the app page and in the outer frame), an ICE candidate gathering to a STUN host sends UDP that no other directive sees, and the sandbox has no flag for it. So the page must have no way to reach an `RTCPeerConnection`, in its own window or in any window it can create. The bootstrap, first in the prefix, does this before any other script exists:

1. Every window property whose name starts with `RTC` or `webkitRTC` is deleted and redefined as `undefined`, non-writable and non-configurable.
2. It keeps the original DOM methods and getters it needs, and calls them through `Reflect.apply`, so an app that redefines a prototype method later changes nothing the guards see.
3. Refused elements are `iframe`, `frame`, `object`, `embed`, `fencedframe`, `portal`, `script` and `link`. `createElement`, `createElementNS`, `DOMImplementation.createDocument` and `customElements.define` with `extends` refuse them. `innerHTML` (on elements and shadow roots), `outerHTML` and `insertAdjacentHTML` parse the markup in a detached element of the same kind, inspect the result, template contents and open shadow roots included, and only then move it in; `setHTMLUnsafe`, `setHTML`, `Document.parseHTMLUnsafe`, `parseHTML`, `Range.createContextualFragment`, `DOMParser.parseFromString` and the `XSLTProcessor` transforms inspect what they make; `document.write`, `writeln` and `execCommand('insertHTML')` always refuse. Every insertion method (`appendChild`, `insertBefore`, `replaceChild`, `append`, `prepend`, `replaceChildren`, `moveBefore`, `before`, `after`, `replaceWith`, `insertAdjacentElement`, `Range.insertNode`, `surroundContents`) refuses a node that holds a refused element, which closes adopting from a parsed document and cloning a template. Each refusal throws `NotSupportedError` synchronously, and each wrapper is non-configurable.
4. `contentWindow` and `contentDocument` return `null` and `getSVGDocument()` returns `null` on frame, object and embed elements.
5. An import map maps `http:/` and `https:/` to nothing, so a module specifier that names a host does not resolve and `import()` sends no request.
6. A `MutationObserver` on the document activates the composer's marked scripts while the page parses: each is copied into a new script with the original `createElement` and the type `module`, `importmap` or classic, `async` false, and the marked one is replaced. A marked script waits, in page order, until a node after it shows the parser has closed it, so a large script never runs from part of its text (activating at once was measured to cut the SDK short under load). At a trusted `DOMContentLoaded` it activates what is left and stops; a marked script that appears later is inert. The same observer removes any refused element that still appears, and sweeps template contents.

Consequences for app code, stated in the skill fragments: modules run after `DOMContentLoaded` has fired and before `load`, in page order; setup goes at a module's top level or after `await ha.ready`.

#### Script policy

A meta policy governs only what follows it, so the composer writes a second one directly after the prefix, once the bootstrap has run: `<meta http-equiv="Content-Security-Policy" content="script-src 'sha256-...' ...">`. It lists the SHA-256 of the text of every marked script (the `<html>` attributes script, the SDK, the icons, the import map and each app module) and of every module the import map names, and nothing else: no `'strict-dynamic'`, no host, no `data:`, no nonce. A browser enforces every policy a document carries, so a script runs only when both allow it.

Why a second policy: under the prefix alone, `'strict-dynamic'` trusts every load that a running script starts and the parser did not insert. That covers the worklet loaders (`CSS.paintWorklet`, `audioWorklet`, also on an `OfflineAudioContext`), whose `addModule` with an outside URL fetched it, and a `text/ab-importmap` in the page's markup that is not the composer's, which the bootstrap activated and which then resolved a bare name to an outside URL. The bootstrap could close those only by naming each loader, and such a list is never complete. The script policy lets through only the exact bytes the composer wrote, so a loader fails at the policy whatever its name. The composer's own modules still load: the import map's `integrity` gives each `data:` module the hash the policy lists, which Chromium accepts as a match.

#### Integration check

The integration does not trust the composer. `page_problem` in `custom_components/app_builder/integrity.py` runs at publish and the first time each stored page is loaded (again whenever the stored text changes), and refuses the page unless:

1. it starts with `PAGE_OPEN` and the head prefix;
2. the script policy follows at once and lists only `'sha256-...'` hashes;
3. every `<script` in the page, in any case, is `<script type="text/ab-classic">`, `"text/ab-module"` or `"text/ab-importmap"`, ends with `</script>`, and holds no `<!--`, CR or NUL, which the parser would read differently;
4. the page has one import map, not two, with only `imports` and `integrity`, every name under `@app/`, every value a base64 `data:` URL whose bytes match its integrity entry, and no integrity entry for a URL it does not import;
5. the policy lists the hashes of those scripts and modules and no others.

At publish a failure is `page_rejected` with the reason. A stored page that fails at load is not served: `app_builder/app/page` returns `page_rejected`, the panel shows "This app must be published again before it can open. An admin can do that in the builder." with no Reload button, and the integration raises the `page_needs_republish` repair (section 3) naming every such app. The check runs for every stored page when the entry loads, not only when an app is opened. Publishing the app again or unpublishing it clears the repair, and so does its fix flow once every stored page passes; while one still fails the flow aborts and the issue stays. A page that holds a `link`, `iframe`, `frame`, `object`, `embed`, `portal` or `fencedframe` element anywhere, in any case, is refused too: the composer already drops them, so this is defence in depth. A page published before the script policy existed is refused this way. `tests/test_page_integrity.py` checks the composer's page (`tests/fixtures/composed_page.html`, written by `addon/crates/harness/tests/pins.rs` from the real composer) passes, and that each of 19 changes to it is refused by the check named for it.

#### Child frames, workers and navigation

Child frames. The sandboxed app frame has an opaque origin and every frame inside it gets its own, so `contentWindow.RTCPeerConnection` and `window[0].RTCPeerConnection` throw `SecurityError` even with no guard. A `srcdoc` child inherits the page's CSP and can run only the bootstrap; `frame-src 'none'` blocks `data:` and `blob:` children. `frame-src 'none'` does not stop an `about:blank` or a `srcdoc` frame, so the bootstrap refuses the element itself.

Workers: `worker-src 'none'` stops dedicated workers from `blob:` and `data:`; Chromium refuses `SharedWorker` to an opaque origin. With workers allowed, a `blob:` or `data:` worker inherits `connect-src 'none'` and its `fetch` fails (measured).

Navigation: the sandbox refuses `window.open` (`null`) and top navigation; a meta refresh or `location.href` in the app frame reaches the network only when the outer frame's `frame-src 'none'` is removed (measured both ways).

Service workers and worklets: Chromium refuses `navigator.serviceWorker.register` to the opaque origin (`SecurityError`); under the script policy every worklet `addModule` fails with `AbortError` and sends no request. `layoutWorklet`, `animationWorklet` and `sharedStorage` do not exist in the measured Chromium 156; the `no-worklets` check (section 12) refuses them and the script policy would refuse their modules.

#### Layers and tests

Layers, outermost first: the static checks (section 12) refuse the names and markup; the composer drops refused elements and runs only its own marked scripts; the integration's page check refuses a page that is not what the composer writes; the bootstrap refuses the element or the call; the two policies (the prefix's `strict-dynamic`, `connect-src`, `frame-src`, `worker-src`, `object-src`, and the script policy's hashes); the sandbox and the opaque origins; the outer frame's `frame-src`; and the data the page can reach at all, which is what the manifest grants through the integration (section 5).

`addon/crates/harness/tests/webrtc.rs` runs its attack cases in the real `panel.js` against a local UDP socket and a local HTTP server, from a host page served on 127.0.0.1 so the frames are a secure context, and checks that in the published page none sends a packet or a request and each refusable step fails with `NotSupportedError`. The same file checks that modules run whole, in page order, after `DOMContentLoaded`.

### Handshake and port

1. The SDK runs first, queues requests, and posts `{"ab": 1, "type": "hello"}` to `parent` (the outer frame) with target origin `"*"`; the relay passes it on to the element.
2. The element accepts a `message` only when `event.source === outer.contentWindow`, `event.origin === "null"`, `event.data` is `{"ab": 1, "type": "hello"}` (`isHello` in the frame wrapper) and no port was handed to this load yet. It creates a `MessageChannel` and posts `{"ab": 1, "type": "init", "session": <session>, "ctx": <ctx>}` to `outer.contentWindow` with target origin `"*"`, transferring `port2`; the relay hands it to the inner frame.
3. From then on all traffic is on the port; the element ignores further window messages. One port per load.

### Protocol v1 (on the port)

| Direction | Shape |
|---|---|
| frame to panel, request | `{"id": <int, increasing>, "op": <op>, "args": {...}}` |
| panel to frame, result | `{"id": <int>, "ok": true, "result": ...}` |
| panel to frame, error | `{"id": <int>, "ok": false, "error": {"code": <str>, "message": <str>}}`; the code comes from what ran the operation: Home Assistant through the panel (section 4 lists App Builder's own; Home Assistant can send others, such as `unknown_command` while the integration reloads), or the builder's mock home in the preview; or from the relay itself: the panel's `too_large`, `home_assistant_error`, `connection_lost` and `cancelled` (the open of a subscription the page released while that open was still pending), the preview's `connection_lost` for its socket. The SDK also ends its own waiters with `cancelled`; no public call returns it |
| panel to frame, states event | `{"event": "states", "sub": <request id of subscribe>, "states": [State]}`, the first event of a subscription asked with `{"snapshot": true}`. Home Assistant sends it right after its reply and before any change; every producer delivers it before the reply on the port (the panel holds its reply until the snapshot has arrived), so a reply without it means a producer older than `snapshot` |
| panel to frame, state event | `{"event": "state", "sub": <request id of subscribe>, "entity_id": <str>, "new": State or null, "old": State or null}` |
| panel to frame, context event | `{"event": "ctx", "ctx": <ctx>}`, when theme, locale or reduced motion change |
| panel to frame, entities event | `{"event": "entities", "sub": <request id of entities>, "facts": <app/entities result>}` |
| panel to frame, connection event | `{"event": "connection", "state": "ready"}`, when Home Assistant's connection comes back (`hass.connection`'s `ready` event) |

| `op` | `args` | Panel forwards to |
|---|---|---|
| `states` | `{}` | `app_builder/app/states` |
| `subscribe` | `{"snapshot": <bool, optional, default false>}` | `app_builder/app/subscribe` (via `hass.connection.subscribeMessage`); only `true` asks for the readable states as the first event. Pages composed before 0.3.5 send `{}` and read the states with `states`, as the SDK does with a panel that sends no snapshot |
| `unsubscribe` | `{"sub": <id>}` | closes that subscription |
| `entities` | `{}` | `app_builder/app/entities` (a subscription); the reply carries nothing, since `subscribeMessage` drops a result's payload: the facts come as the first `entities` event, which can arrive before or after the reply; the facts feed is ready on that event either way |
| `history` | `{"entity_id", "start", "end", "every", "fn", "compare"}` | `app_builder/app/history` |
| `call` | `{"domain", "service", "data", "target", "return_response"}` | `app_builder/app/call` |
| `store_get` | `{"what"}` | `app_builder/app/store/get` |
| `store_set` | `{"what", "value"}` | `app_builder/app/store/set` |
| `fetch` | `{"url", "method", "headers", "body"}` | `app_builder/app/fetch` |
| `diag` | `{"level": "error" or "warn", "message", "stack"}` | nothing in production; the check harness records it |

The panel adds `app_id` to every forwarded command; the frame never names an app. A request larger than 320 KiB is refused at the port with `too_large`. Every subscription and answer belongs to the load it was asked on; an answer or event of an earlier load never reaches a later one. In the panel each subscription request is one attempt, which ends once, for one reason: the page released it (`unsubscribe`), the load was torn down, the socket closed, or Home Assistant refused it. Ending stops its events, takes it out of the panel's table and settles its open if that is still pending; a release or a teardown also closes what Home Assistant opened, at once or as soon as Home Assistant's answer lands, while a closed socket or a refusal has nothing to close. The subscription's lifetime and the port's replies are separate:

- an open still pending when the page releases it, on a port the page keeps, is answered `cancelled`; the close follows when Home Assistant answers;
- an open already answered `ok` was settled then; releasing it is the `unsubscribe` request, answered `ok`;
- a teardown closes the port, so the old load hears nothing more, a pending open included;
- a refusal answers the open with Home Assistant's error, and a closed socket with `connection_lost`. The builder's preview answers every request: one its socket has not answered when the socket closes, or one made after, gets `connection_lost`.

### Feeds

A feed owns everything a subscription needs in the SDK: its user count, its loading promise, its event registration and its cached snapshot, so a release during startup closes what startup opened and a failed startup tells everyone waiting. The page is the one owner of resubscribing. The panel subscribes with Home Assistant's replay off (`resubscribe: false`), so a subscription never outlives the socket it was made on: when the socket closes the panel forgets every subscription of the page, answers those still waiting with `connection_lost`, and never calls an old close function on the new socket, whose ids start over. A subscription asked for while the socket is closed is refused at once. When the socket is back, the `connection` event lets the page start its feeds again.

| Phase | Contract |
|---|---|
| subscribe | the first lease (a widget with entity bindings, an entity list, `ha.subscribe`) starts an activation with a fresh retry budget, and the activation's first generation: subscribe, and take the first event as the first data (the states snapshot, asked with `snapshot: true`; the facts). Home Assistant sends it first on the subscription's own stream, so no change comes before it or overtakes it; the panel posts the states snapshot before its reply, while the facts can come on either side of the reply. The generation owns its subscription from the moment it posts it or queues it before the handshake |
| unsubscribe | the last release retires the feed in any phase: the generation ends, a subscription still queued is never sent, a posted one is closed whether answered or not (the panel closes an unanswered one when Home Assistant answers), and the feed's own waiter ends at once with the SDK's `cancelled`, whatever the panel replies, and the data with every index made from it is dropped. Each `ha.subscribe` call is its own lease and listener, even with the same function |
| resubscribe | a `connection` event starts every held feed over in a new generation; its data stays until the new snapshot replaces it, so a view does not blank |
| retry | a failed start (refused, a snapshot lost to a disconnect, or no first data within 10 s) closes what it opened and starts again after 0.5, 1.5 and 4 s while leases remain; after the third retry the activation has failed. Replies, events and failures of a retired generation are dropped |
| failed | the feed holds no request; its readers have the error. A consumer arriving now, or a reconnect, starts it again with a fresh budget |
| first load | every wait settles: a reader (`ha.entities`) with the data, the feed's error when it fails, or `unavailable` 10 s after its own call at the latest; `ha.subscribe` returns when the states feed is live or a feed has failed, or after 10 s; every wait is one entry of one set |

Tests: the SDK suite's `test` and `lifecycle` modes each run under both orders of a facts event and its reply (`ack=event`, `ack=reply`, a parameter of the test panel; the Rust mock's is `Home::ack`). The `lifecycle` mode is a page whose feeds start under its control (closed while Home Assistant is silent, each open answered `cancelled` before Home Assistant answers and each subscription closed once when the answers land, opened again during startup, a failed first subscription, a reconnect, an event already on its way when a view closes, a panel that sends no snapshot, a refusal, a subscriber after the feed failed, a new activation's attempt count, one function subscribed twice, a change right behind the snapshot, a first load that never answers, a stalled start tried again); the panel's load-bound subscriptions, one end per reason (release, teardown, closed socket, refusal), the reconnect relay and the closed socket in `harness/tests/panel.rs`.

### SDK surface (global `ha`, frozen)

| Member | Returns |
|---|---|
| `ha.ready` | `Promise<ctx>` |
| `ha.ctx` | the current context (below); `null` before `ready` |
| `ha.onCtx(cb)` | `() => void` |
| `ha.entities(query)` | `Promise<EntityList>` (below) |
| `ha.history(entityId, options)` | `Promise<History>` (below) |
| `ha.ui` | the widget library (below) |
| `ha.states()` | `Promise<{[entity_id]: State}>` |
| `ha.state(entityId)` | `Promise<State or null>` |
| `ha.subscribe((entityId, newState, oldState) => void)` | `Promise<() => void>` (the unsubscribe function) |
| `ha.call(domain, service, data = {}, target)` | `Promise<{response?}>`; pass `{returnResponse: true}` as a fifth argument for a response |
| `ha.store.get(what)` | `Promise<any or null>` |
| `ha.store.set(what, value)` | `Promise<void>` |
| `ha.fetch(url, {method, headers, body})` | `Promise<{status, ok, headers: {"content-type"}, text(), json()}>` |

Every rejection is an `HaError` with `code` and `message`. The SDK reports `window.onerror`, `unhandledrejection` and `console.error` calls through `diag`. `localStorage` and `fetch` are unavailable in the frame by design; `ha.store` and `ha.fetch` replace them.

### Theme

`theme = {"mode": "dark" or "light", "tokens": {...}}`. The element reads `hass.themes.darkMode` for `mode` and `getComputedStyle(this)` for the tokens, sends them in `ctx` with `init`, and again in a `ctx` event when `hass.themes` changes. The builder's preview sends the builder toggle's mode, and in its Home Assistant default mode the light or dark that mode resolved to. The SDK takes only `mode`: it sets `data-theme` (and `data-ab-mode`) and `color-scheme` on `document.documentElement`, and does not apply the tokens, because the page wears airgap-theme.

The widget styles (`$OUT_DIR/sdk.css`, built by `addon/crates/harness/build.rs`) are the token section of the vendored `addon/ui/airgap-theme/theme.css` (everything before its base styles, so an app's own elements and class names are not restyled) followed by `addon/sdk/src/sdk.css`. `data-theme="light"` selects the theme's light palette. `sdk.css` defines Home Assistant's token names as aliases of the theme's, so a written page that uses them matches:

| Home Assistant token | airgap-theme token |
|---|---|
| `--primary-color`, `--accent-color` | `--cyan`, `--amber` |
| `--primary-background-color`, `--card-background-color`, `--secondary-background-color` | `--bg`, `--raised`, `--bg2` |
| `--primary-text-color`, `--secondary-text-color`, `--disabled-text-color`, `--divider-color` | `--text`, `--dim`, `--faint`, `--line` |
| `--error-color`, `--warning-color`, `--success-color`, `--info-color` | `--bad`, `--warn`, `--ok`, `--blue` |
| `--ha-card-border-radius`, `--ha-font-family-body` | `--r-xl`, `--sans` |

In the light palette the status colors are under 4.5:1 as text, so the SDK's inks for them (`--ab-ok-ink`, `--ab-warn-ink`, `--ab-bad-ink`) mix them 75% with `--text`; the light cyan reaches 4.5:1 itself, so `--ab-accent-ink` and the filled buttons use it as it is. `addon/crates/harness/tests/sdk_theme.rs` checks that the stylesheet opens with the vendored tokens, leaves out the theme's element rules, and that `sdk.css` names tokens instead of colors (white and black over pictures excepted).

### Context (`ha.ctx`)

| Field | From |
|---|---|
| `user`, `app` | `app_builder/app/session` |
| `locale` | the panel's `hass.locale`: `{language, number_format, time_format, date_format, first_weekday, time_zone}` (values as the frontend's `NumberFormat`, `TimeFormat`, `DateFormat`, `FirstWeekday`, `TimeZone` enums) |
| `time_zone` | IANA name: the session's `config.time_zone` when `locale.time_zone` is `server`, else the panel's `Intl.DateTimeFormat().resolvedOptions().timeZone` |
| `units`, `currency`, `country` | the session's `config` |
| `theme` | above |
| `reduced_motion` | the panel's `matchMedia("(prefers-reduced-motion: reduce)")`; widgets then draw without animation |

Source: frontend `src/data/translation.ts` (`FrontendLocaleData`); core `homeassistant/util/unit_system.py` (`UnitSystem.as_dict`).

### Entity query (`ha.entities`)

`ha.entities(query)` resolves in the SDK over the `app/entities` facts and the subscribed states. Both carry covered entities only, so a query never reaches past the manifest.

| Query field | Matches |
|---|---|
| `domain` | `str` or `[str]` |
| `area`, `floor` | an id or a name |
| `label` | an id or a name, or a list (all of them) |
| `deviceClass` | `str` or `[str]` |
| `state` | a value, a list (any of them), or `{"not": value}` |
| `attribute` | `{name: value}`, each equal |
| `sort` | `"name"` (default), `"area"`, `"state"`, `"value"`, `"-value"` |
| `limit` | an int |
| `ifEmpty` | the text list widgets show when nothing matches (default "Nothing to show.") |

`EntityList` is `{items, empty, byArea(), byFloor(), onChange(cb) => unsubscribe}`; `byArea()` and `byFloor()` return `[{area or floor, items}]` in the registry's order with a final group for entities without one. Each item is `{entity_id, name, area: {id, name} or null, floor: {id, name, level} or null, labels, device_class, state, attributes, unit, unavailable}`; `unavailable` is true for the states `unavailable` and `unknown`, and widgets then draw the item muted with "Unavailable" and its actions disabled. The list updates on `state` and `entities` events.

### History (`ha.history`)

`ha.history(entityId, {span, every, fn, compare})`:

| Option | Values | Default |
|---|---|---|
| `span` | `"24h"`, `"today"` (from local midnight in `ha.ctx.time_zone`), `"week"` (7 days) | `"24h"` |
| `every` | `"5m"`, `"15m"`, `"1h"`, `"2h"`, `"6h"`, `"12h"`, `"1d"` | `"2h"` for `24h` and `today`, `"12h"` for `week` (about 12 points) |
| `fn` | `avg`, `min`, `max`, `sum`, `delta`, `last` | by `state_class`, section 5 |
| `compare` | `"previous"` | none |

It returns `{unit, kind, points: [{t: Date, v}], previous}` and fetches again only at the next bucket boundary, never more often than `every`.

### Widget library (`ha.ui`)

The widget set is the Widgets and Graphic widgets tables of `samples/SCHEMA.md`, which `demo/index.html` draws today; `ha.ui` is the runtime implementation of that set, one module per type in `addon/sdk/src/widgets/<type>.js`, and follows SCHEMA as types are added there. Raw DOM is for what no widget covers.

| Member | Contract |
|---|---|
| `ha.ui.render(el, spec, options?)` | `spec` is the samples' preview format, `{state?, tick?, cards: [{title?, show?, widgets: [...]}]}`, with the binding additions below; returns `{update(spec), destroy()}` |
| `ha.ui.<type>(config)` | one widget, for example `ha.ui.tile({entity: "light.kitchen"})`; returns an `HTMLElement` with `update(partial)` and `destroy()` |
| `ha.ui.card({title, widgets})` | a card around widgets or elements |
| `ha.ui.defaults(type, config)` | app-wide defaults for a type |
| `ha.ui.options({undo, confirm, sliderLive})` | app-wide behaviour; defaults `undo: true`, `confirm: false`, `sliderLive: false` |
| `ha.ui.dialog(...)`, `ha.ui.toast(text)`, `ha.ui.icon(name)` | below |
| `ha.ui.types` | the frozen list of implemented types |

Config merge order, later wins: the type's built-in defaults, then the entity defaults below, then `ha.ui.defaults(type)`, then the widget's own fields. A type plus an entity is a complete widget.

Bindings added to the preview format:

| Form | Meaning |
|---|---|
| `"entity": "<entity_id>"` on a widget or item | bound to that entity; fields left out come from the entity defaults |
| `"state": {"<key>": "<entity_id>"}` | a key that mirrors an entity's state: on/off-style states (`on`, `open`, `unlocked`, `playing`, `home`) as booleans, numeric states as numbers, else the string |
| `"state": {"<key>": {"entity", "attr"?, "as"?}}` | the same for an attribute, or with `as` set to `bool`, `number` or `text` |
| `"state": {"<key>": {"query": Query}}` | a live array of `ha.entities` items |
| `"state": {"<key>": {"history": "<entity_id>", ...options}}` | a live array of `ha.history` points |
| `"state": {"<key>": <literal>}` | a local key, as in the preview |
| `"items": {"each": "<key>" or Query, ...item}` | one item per entity; `{name}`, `{state}`, `{area}` and `$entity` refer to that entity |

Text forms, `$key`, `=expr`, formats and conditions are SCHEMA's, over local and bound keys. A widget redraws when a bound entity changes. Ops (`set`, `toggle`, `add`, `clear_done`) change local keys only; an op on a bound key is a config error. A bound key changes only when HA reports a new state, and the widget shows a pending look until then. Actions are SCHEMA's, run through `ha.call`, with two optional fields: `confirm` (a question; a dialog asks before the call) and `undo: false`. Numbers, dates and times format through `Intl` with `ha.ctx.locale`; units come from the entity, else `ha.ctx.units`.

Entity defaults (a call is used only when it is in `calls`; without it the widget is read-only):

| `type` | Domains | Defaults |
|---|---|---|
| `tile`, `rows` item | any | `name` the clean name; `icon` from domain and device class; `state` formatted with its unit; `on` for active states; `action` `toggle` or `turn_on`/`turn_off` for `light`, `switch`, `fan`, `input_boolean`, `open_cover`/`close_cover` for `cover`, `media_play_pause` for `media_player` |
| `stats` item, `gauge` | `sensor`, `number`, `input_number`, `counter` | `value` the numeric state, `unit`, `min` and `max` from attributes, else 0 and 100 |
| `bars` item, `rings` item | numeric | `value`, `max` 100 for `%`, `tone: "auto"` for device class `battery` |
| `slider`, `stepper` | `light` (`turn_on` with `brightness_pct`), `input_number` and `number` (`set_value`), `fan` (`set_percentage`), `media_player` (`volume_set`), `cover` (`set_cover_position`), `counter` (stepper: `increment`, `decrement`) | `bind`, `min`, `max`, `step` from attributes |
| `choice` | `input_select`, `select` (`select_option`), `climate` (`set_hvac_mode` over `hvac_modes`) | `options` from attributes |
| `thermostat` | `climate` | `current` `current_temperature`, `bind` `temperature`, `min` `min_temp`, `max` `max_temp`, `step` `target_temp_step`, `mode` the state, `action` `set_temperature` |
| `timer` | `timer` | `bind` seconds left from `finishes_at`, `seconds` from `duration`, `start` and `cancel` |
| `media` | `media_player` | `title` `media_title`, `artist` `media_artist`, `bind` playing, `duration` `media_duration`, `position` from `media_position` and `media_position_updated_at`, controls `media_play`, `media_pause`, `media_next_track`, `media_previous_track` |
| `weather` | `weather` | `condition` the state, `temp` `temperature`, `unit` `temperature_unit`, `forecast` from `weather.get_forecasts` with `type: daily` |
| `agenda` | `calendar` | items from `calendar.get_events` over the next 24 hours |
| `checklist` | `todo` | items from `todo.get_items`; `add_item`, `update_item` (`status`), `remove_completed_items` |
| `zones` | `person`, `device_tracker` (with `each`) | people grouped by state into the `zone` entities read, initials from the clean name |
| `chart`, `heatmap` | numeric, with `history` | `labels`, `values` and `unit` from `ha.history` defaults; `heatmap` hour by weekday over `week` |
| `camera` | `camera` | `name`; the frame placeholder (the page loads no images from HA) |
| `clock` | none | the time in `ha.ctx.time_zone` and `locale.time_format` |

Widgets read response services (`get_forecasts`, `get_events`, `get_items`) at load, after the entity's state changes (debounced 5 s), and at most every 15 minutes.

Keep-in-step test, in the `addon/sdk` suite run by the builder's tests in the harness Chromium: it parses the `type` and Fields columns of both widget tables in `samples/SCHEMA.md`, asserts the types equal `ha.ui.types` and each type's fields equal its config schema (less the binding additions), and renders every sample's `preview` through `ha.ui.render` with its `state` as local keys, asserting no error card and no `diag` error. A SCHEMA type without an implementation fails the suite.

### Interaction

| Behaviour | Contract |
|---|---|
| Undo | after a reversible call, a toast (`role="status"`) such as "Kitchen turned off. Undo" for 8 s; Undo sends the inverse call, and is offered only when that service is in `calls` |
| Inverse calls | `turn_on` and `turn_off` swap in any domain; `toggle` is its own inverse; `cover.open_cover` and `close_cover` swap; value setters (`input_number.set_value`, `number.set_value`, `input_select.select_option`, `select.select_option`, `input_text.set_value`, `climate.set_temperature`, `climate.set_hvac_mode`, `fan.set_percentage`, `media_player.volume_set`, `cover.set_cover_position`, `light.turn_on` with `brightness_pct`) repeat with the value read from the state just before the call |
| Confirm | only for an action with `confirm`; off by default |
| Dialogs | `ha.ui.dialog({title, body, actions})` on a native `<dialog>` opened with `showModal()`; Esc and a tap on the backdrop close it; focus returns to the element that opened it; under 600 px wide it fills the width |
| Sliders | act on release (`change`); `live: true` on the widget, or `sliderLive`, sends during the drag at most every 250 ms |

### Error cards and loading

Each widget config is checked against its type's schema when drawn. A bad one draws a red card (`role="alert"`) in its place naming the widget, the field and the fix, for example `tile: field "entity": light.kichen is not in this app's reads. Use light.kitchen.`, and reports the same text through `diag` at level `error`, which fails the render checks. Unknown types and fields are errors, as in SCHEMA. While `ready`, a bound entity, a query, a history read or a response read is pending, the widget shows a skeleton with `aria-busy="true"`.

### Icons

`addon/sdk/icons/icons.json` holds the icon set, `{name: "<svg inner markup>"}` on a 24 by 24 stroke grid, starting from the names in `demo/icons.js` and SCHEMA's Icons list. A widget's `icon` is one of these names; entity defaults map domain and device class onto the same set. `ha.ui.icon(name)` returns an `<svg>` element. The composer inlines only the names the app uses (string literals in specs and `ha.ui.icon` calls) plus the default icons for the domains in `reads` and `owns`.

## 8. App bundle in the workspace

```text
app.json                  manifest (below)
index.html                entry page
*.js, *.css, *.svg, *.png app files, any folders below the root
owned/<entity_id>.json    one per owned automation, script or helper
tests/acceptance.json     the acceptance tests (below)
.build/                   written by the builder only: page.html, checks.json, readback.json
```

Limits: at most 64 files, each at most 1 MiB, bundle at most 4 MiB; file names `[a-z0-9_./-]`, no `..`, no dotfiles except `.build/`.

### app.json

```json
{
  "schema": 1,
  "id": "laundry-timer",
  "name": "Laundry timer",
  "icon": "mdi:washing-machine",
  "version": 2,
  "access": {
    "reads": ["sensor.washer_power"],
    "calls": ["timer.start", "timer.cancel"],
    "owns": ["timer.ab_laundry_timer_washer", "automation.ab_laundry_timer_done"],
    "stores": [{ "what": "history", "scope": "user" }],
    "internet": [],
    "sensitive": []
  },
  "requires": [],
  "grant": { "text": "...", "err": "..." }
}
```

| Field | Rule |
|---|---|
| `id` | kebab-case, 1 to 40 characters, unique among the builder's apps; fixed at the first build |
| `name` | 1 to 32 characters, sentence case |
| `icon` | `mdi:<name>` |
| `version` | written by the builder at commit; the agent leaves it as found |
| `access` | the sample `access` object, every rule of samples/SCHEMA.md and check.rs |
| `requires` | as in samples |
| `grant` | present exactly when `sensitive` or `internet` is not empty |
| owned ids | object id starts with `ab_<appkey>_`, where `appkey` is `id` with `-` replaced by `_`; this keeps them apart from the person's own |

### Owned entity definitions

`owned/<entity_id>.json` is `{"entity_id": "<domain>.ab_<appkey>_<name>", "config": {...}}`. `config` per kind:

| Kind | `config` fields (HA's storage schema) |
|---|---|
| `automation` | `alias`, `description`, `triggers`, `conditions`, `actions`, `mode`; no `id` (the builder sets it) |
| `script` | `alias`, `description`, `sequence`, `fields`, `mode`, `icon` |
| `input_boolean` | `name`, `initial`, `icon` |
| `input_button` | `name`, `icon` |
| `input_number` | `name`, `min`, `max`, `step`, `initial`, `mode`, `unit_of_measurement`, `icon` |
| `input_text` | `name`, `min`, `max`, `initial`, `pattern`, `mode`, `unit_of_measurement`, `icon` |
| `input_select` | `name`, `options`, `initial`, `icon` |
| `input_datetime` | `name`, `has_date`, `has_time`, `initial`, `icon` |
| `counter` | `name`, `initial`, `minimum`, `maximum`, `step`, `restore`, `icon` |
| `timer` | `name`, `duration`, `restore`, `icon` |
| `schedule` | `name`, `icon`, `monday` to `sunday`: `[{from, to, data?}]` |

### tests/acceptance.json

```json
{
  "schema": 1,
  "fixtures": {
    "states": [{ "entity_id": "light.kitchen", "state": "on", "attributes": { "friendly_name": "Kitchen" } }],
    "areas": [{ "area_id": "kitchen", "name": "Kitchen" }],
    "entity_areas": { "light.kitchen": "kitchen" },
    "user": { "id": "test-user", "name": "Alex", "is_admin": false },
    "stores": { "user": {}, "shared": {} },
    "fetch": [{ "method": "GET", "url": "https://api.open-meteo.com/v1/forecast?latitude=0&longitude=0", "status": 200, "content_type": "application/json", "body": "{}" }],
    "registry": { "light.kitchen": { "name": "Ceiling", "labels": [], "device_class": null } },
    "floors": [],
    "labels": [],
    "history": { "sensor.kitchen_temperature": [{ "t": "2026-01-01T00:00:00Z", "v": 20.5 }] },
    "responses": { "weather.get_forecasts": { "weather.home": { "forecast": [] } } }
  },
  "tests": [
    {
      "name": "turns the kitchen light off",
      "checks": [0],
      "viewports": ["phone", "desktop"],
      "steps": [
        { "click": { "text": "Kitchen" } },
        { "advance": 1000 },
        { "expect_text": "0 lights on" }
      ],
      "expect": {
        "calls": [{ "service": "light.turn_off", "target": ["light.kitchen"], "data": {} }],
        "forbid": ["light.turn_on"]
      }
    }
  ]
}
```

| Step | Runner action |
|---|---|
| `{"click": L}` | click the element found by locator `L` |
| `{"fill": L, "value": str}` | focus, clear, type |
| `{"select": L, "value": str}` | choose the option |
| `{"state": State}` | set the mock state and emit `state` to subscribers |
| `{"advance": ms}` | advance virtual time (`Emulation.setVirtualTimePolicy`, policy `advance`, `budget`) |
| `{"wait_text": str}` | wait up to 5 s for the text |
| `{"expect_text": str}`, `{"expect_no_text": str}` | assert visible text |

A locator `L` is exactly one of `{"text": str}` (visible text, exact), `{"role": str, "name": str}` (ARIA role and accessible name), `{"css": str}`.

`expect.calls`: each entry must match a call made during the test, in order: equal `service`; `target` a subset of the call's resolved entity ids; `data` a subset of the call's data. `expect.forbid`: none of these services may be called. Every test also fails on any call outside `access.calls`.

`responses` answers `return_response` calls by service, in HA's shape `{<entity_id>: {...}}`; a response-only service with no fixture answers `{<entity_id>: {}}` for each target. `registry`, `floors` and `labels` feed `app/entities` (fields left out are derived from `states` and `entity_areas`); `history` feeds `app/history`, bucketed by the same code as the integration's port. `now` (optional, an ISO time, default `2026-01-01T12:00:00Z`) sets the harness clock. `fetch` answers `ha.fetch` by method and exact URL; any other fetch fails the test.

### Mapping a sample's checks

For a sample version with `checks[i] = {when, then, call?, target?, forbid?}`:

| Sample field | Must appear in the built app's tests |
|---|---|
| every `i` | at least one test lists `i` in `checks` |
| `call` with `target` | a test listing `i` has an `expect.calls` entry with that `service` and a `target` containing the mapped target, or an owned automation or script calls that `service` with the mapped target among the `entity_id` targets of the call Home Assistant makes |
| `call` without `target` | a test listing `i` has an `expect.calls` entry with that `service`, or an owned automation or script calls it |
| `forbid` | a test listing `i` has it in `expect.forbid`; the runner also fails the build if any test calls it |

Mapping of ids: a sample's `owns` entry and any target in it map to `<domain>.ab_<appkey>_<object_id>` with `appkey` from the sample id. The built manifest matches the sample's `access` when every row is equal after this mapping (`icon` and `grant` text are not compared).

A call an owned automation or script makes is Home Assistant's, made when its trigger fires, so no page test can expect it; the `owned` check judges that file, and the mapping takes the call as Home Assistant makes it (`checks::owned_calls`): only steps that run (none under `enabled` other than `true`, nothing of an automation with `initial_state: false`), a literal service that is not `app_builder.call`, no call whose target a template picks, and the effective target, where the step's own `entity_id` replaces its target's and the target's keys replace the same keys of `data`. The `owned` check's own walk stays the wider one: it bounds every call a step could make.

The regression home: the runner generates fixture states from the samples themselves: each read or owned entity id becomes an entity, and so does each check's `target` that is not one of the sample's `owns` (a `light.*` sample whose check taps `light.kitchen` has `light.kitchen`); each `domain.*` read adds three entities of that domain; each `domain.*[class]` read adds two with that device class. Its services are the catalogue's and each companion app notify service (`notify.mobile_app_<device>`) the sample calls, which Home Assistant builds per phone; every mock home has the ones its app calls. A sample build makes this home once (`qualification::SampleHome`) and every phase reads it: the plan and the agent's tools, the static checks, and every browser check but the app's own acceptance scenarios, which run on the fixtures their tests give. Refuse samples pass when the agent calls `decline` and writes no `app.json`.

A version's commit holds `owned/*.json`, so restoring a version restores its owned configs (section 13).

Source: core `homeassistant/components/input_*/__init__.py`, `counter/__init__.py`, `timer/__init__.py`, `schedule/__init__.py` (`STORAGE_FIELDS`), `automation/config.py` (plural keys `triggers`, `conditions`, `actions`).

## 9. Owned entities lifecycle

All calls from the builder are typed operations of the HA broker. The broker sends Core a create or update after the integration judges it. Helpers go through HA's storage collection websocket commands, all `require_admin`. The item id key is `<domain>_id`.

| Kind | Create | Read back | Update | Delete |
|---|---|---|---|---|
| helper (`input_boolean`, `input_button`, `input_number`, `input_text`, `input_select`, `input_datetime`, `counter`, `timer`, `schedule`) | `{"type": "<domain>/create", ...config}`; result is the item with its `id` | `{"type": "<domain>/list"}`, find by `id` | `{"type": "<domain>/update", "<domain>_id": id, ...config}` | `{"type": "<domain>/delete", "<domain>_id": id}` |
| automation | `POST /api/config/automation/config/<id>` with the config; `<id>` = object id of the owned entity | `GET /api/config/automation/config/<id>` | the same `POST` | `DELETE /api/config/automation/config/<id>` |
| script | `POST /api/config/script/config/<object_id>` | `GET /api/config/script/config/<object_id>` | the same `POST` | `DELETE /api/config/script/config/<object_id>` |

Entity ids. HA does not take an entity id at create time for storage helpers or automations: a helper's collection id is `slugify(name)` with `_2`, `_3` for duplicates, and its entity id comes from the name through the entity registry; an automation's entity id comes from its `alias`. A script's entity id is `script.<object_id>`. So after each create:

1. Before creating, check the owned entity id is free: `{"type": "config/entity_registry/get", "entity_id": ...}` returns `not_found`, and `get_states` has no such entity. Taken by something this app does not own: fail publish with `owned_conflict`.
2. Create, then wait (up to 10 s, on `entity_registry_updated` events through `subscribe_events`) for the registry entry with `platform == <domain>` and `unique_id == <item id or automation id>`.
3. If its `entity_id` differs from the owned id: `{"type": "config/entity_registry/update", "entity_id": <current>, "new_entity_id": <owned id>}`.
4. No entry within 10 s for an automation means `automations.yaml` is not included from `configuration.yaml`: delete what was created and fail with that reason.
5. Record `OwnedRecord {entity_id, kind, unique_id, item_id}` and the read-back config as the baseline in `state.json` and `.build/readback.json`.

Publish order: create or update owned entities, then `app_builder/admin/publish` with the records; the integration loads the written configurations itself, and holds each at run entry until it has judged it (section 5). On failure of either, created entities are deleted again and updated ones get the config they had before; baselines are saved only after a successful publish. A restore that fails is logged and the publish error is what the person sees. Unpublish: delete every owned entity, then `app_builder/admin/unpublish`. Rollback reconciles owned entities to the target version's set (create missing, update changed, delete extra).

Read-back before every build of an app with owned entities:

1. Read each record by kind (table above) and the registry entry by `unique_id` (`config/entity_registry/list`, filter `platform` and `unique_id`).
2. Compare with the baseline. A changed config: write it into `owned/<entity_id>.json` in the base checkout and commit "Owned entities read back from Home Assistant" on `main` before the agent starts. A changed entity id (renamed in HA): update the record, rewrite the id in `app.json` and the owned files, and include the change in the same commit. A missing entity: mark it, and the next publish creates it again.
3. The agent sees the read-back state through the MCP tool `app_owned` and is told what changed.

Source: core `homeassistant/helpers/collection.py` (`StorageCollectionWebsocket.async_setup`, `IDManager.generate_id`), `homeassistant/components/input_boolean/__init__.py` (`_get_suggested_id`, `from_storage`), `config/automation.py`, `config/script.py`, `config/view.py`, `config/entity_registry.py`, `automation/__init__.py`, `script/__init__.py`.

## 10. Agent runners

Both agents run as uid 1001 with `cwd` = the workspace, `HOME=/data/agent/home`, and only the environment listed here; Home Assistant's token is in neither, nor in the builder that starts them (section 2, The HA broker). One build runs at a time. Each is started by the warden on the builder's request (`supervise::spawn`, which names the `claude` or `codex` row of the warden's table; the warden vets the program, builds the environment from the row and waits for the user's lock, and the task only waits for the answer) in a process group of its own, with the user and the uid sweep of its row (section 2, Processes), and the warden ends the group and sweeps the user when the build ends, is cancelled, or the builder drops it; the programs it starts in turn (`rg`, `git` and the rest of the agent profile) are rows of `programs::SPAWNED` confined to the agent. The workspace is the agent's place (section 2, Places): the start carries its handle and the warden enters it, and everything the builder reads or writes in it is an operation the place's worker does as uid 1001. What the builder writes into the agent's other directories goes through a `rootfs::Tree` (section 2, Root and lower users). The write approval looks at each component of a requested path, so a link or file where a directory belongs is refused, not followed.

### Claude Code

| Item | Value |
|---|---|
| Binary | `https://downloads.claude.ai/claude-code-releases/<version>/<platform>/claude`, `<platform>` = `linux-x64-musl` or `linux-arm64-musl` |
| Checksums | `https://downloads.claude.ai/claude-code-releases/<version>/manifest.json`, field `platforms.<platform>.checksum` (SHA-256); signature `manifest.json.sig`, key `https://downloads.claude.ai/keys/claude-code.asc`, fingerprint `31DD DE24 DDFA B679 F42D 7BD2 BAA9 29FF 1A7E CACE` |
| Pinned | 2.1.308 (stable channel): `linux-x64-musl` `45cc10091e10ca658daa691e879058ba1d4752218c63577d1c7d54b0c7dc9a68` (285,896,848 bytes), `linux-arm64-musl` `b820bec20177aa09875515cf5ffadb445ecf814ec7c8ed51ba2f86c3090a692d` (284,313,472 bytes) |
| Runtime packages (Alpine) | `libgcc`, `libstdc++`, `ripgrep`; env `USE_BUILTIN_RIPGREP=0` |
| Environment | `CLAUDE_CONFIG_DIR=/data/agent/claude`, `DISABLE_UPDATES=1`, `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`, `DISABLE_TELEMETRY=1`; API key route adds `ANTHROPIC_API_KEY` (in `-p` mode a present key is always used) |

Build command:

```text
claude -p --verbose
  --input-format stream-json --output-format stream-json
  --restricted
  --tools Read,Write,Edit,Glob,Grep
  --disallowedTools Bash,WebFetch,WebSearch
  --permission-mode manual
  --permission-prompt-tool mcp__builder__approve_write
  --mcp-config /data/agent/run/<build_id>/mcp.json --strict-mcp-config
  --allowedTools mcp__builder
  --append-system-prompt-file /opt/app-builder/skills/claude-code.md
  --add-dir /opt/app-builder/skills
  --no-session-persistence
```

| Flag | Effect |
|---|---|
| `--restricted` | removes the command-running tools and WebFetch, confines file tools to the working directories, loads only managed settings and `--settings`, refuses `bypassPermissions` (2.1.248 or later) |
| `--tools` | the built-in tools available; Glob and Grep are named because the default set leaves them out on Linux |
| `--permission-mode manual` | writes ask; `manual` is the 2.1.200+ alias for `default` |
| `--permission-prompt-tool` | each ask goes to the builder's MCP tool; Claude Code waits for that server up to `MCP_TIMEOUT` (30 s) |
| `--allowedTools mcp__builder` | the builder's read-only tools run without asking |

`mcp.json`: `{"mcpServers": {"builder": {"type": "http", "url": "http://127.0.0.1:8100/mcp", "headers": {"Authorization": "Bearer <run token>"}}}}`.

stream-json input, one line per message: `{"type": "user", "message": {"role": "user", "content": "<text>"}, "parent_tool_use_id": null, "session_id": "default"}`. Each correction round is another such line on the same stdin; stdin closes after the last round. Output lines: `system` (subtype `init` first, with `mcp_servers` and `mcp_server_errors`), `assistant`, `user` (tool results), `result` (`subtype`, `is_error`, `num_turns`, `total_cost_usd`, `usage`, `permission_denials`, `result`) at the end of each turn.

Permission prompt tool: Claude Code calls `approve_write` with `{"tool_name": str, "input": object, "tool_use_id": str}` and needs a result of exactly one text block whose text is JSON: `{"behavior": "allow", "updatedInput": <input>}` or `{"behavior": "deny", "message": str}`.

Reads (Claude Code's Read, Glob and Grep, through the same prompt): allowed only inside the workspace and the skills directory. A path with a `..` part, a Glob pattern or Grep glob that starts at `/` or climbs out, and a symlink that leads out are denied. The approval's directory walk runs on a blocking thread.

Write approval (both agents): allow when the resolved path (canonical parent directory plus file name) is inside the workspace, the target is not a symlink, the path is not under `.build/` or `.git/`, the name matches the bundle rules, the new size fits the limits, and the build is past its plan turn; otherwise deny with the reason. A delete (a patch's `delete`, `workspace_remove`) is decided the same way without the size limits. In the plan turn (section 13) every write is denied with "Propose the plan first; files are written after the person confirms it." Every decision is logged to the build's events.

Usage, per turn: the `result` line's `usage` (`input_tokens`, `cache_creation_input_tokens`, `cache_read_input_tokens`, `output_tokens`) and `total_cost_usd`; the cost is shown only on the API key route.

Sign-in test: after sign-in, `claude -p --output-format json --tools "" "Reply with the single word ready."` (no tools, no MCP); it passes when `result` contains `ready` and `is_error` is false.

Sign-in: `claude auth login --claudeai` run as uid 1001 on a terminal the warden makes (section 2, Children and sweeps), whose master side the builder relays byte for byte to the UI over a websocket; the builder neither logs nor parses what the person types. Claude Code prints a sign-in URL; in a container the browser cannot reach Claude Code's local callback, so the page shows a code and Claude Code reads it at its `Paste code here if prompted` prompt. Afterwards `claude auth status` (JSON; exit 0 signed in, 1 not; field `authMethod` one of `none`, `claude.ai`, `oauth_token`, `api_key`, `api_key_helper`, `third_party`) gives the status. Sign-out: `claude auth logout`. Credentials stay in `$CLAUDE_CONFIG_DIR/.credentials.json`, mode 0600. `claude setup-token` is not used: it prints a token for the caller to hold.

Source: `claude --help`, `claude auth --help` (2.1.302); code.claude.com/docs/en/cli-reference, headless, authentication, env-vars, setup, mcp, agent-sdk/user-input; anthropics/claude-agent-sdk-python `src/claude_agent_sdk/client.py`, `types.py`; the installed binary's strings for the prompt tool's call shape and result validation.

### Codex

| Item | Value |
|---|---|
| Binary | `https://github.com/openai/codex/releases/download/rust-v0.164.0/codex-x86_64-unknown-linux-musl.tar.gz` (114,979,035 bytes, `sha256:90dd0b03b28afcb7fa733a4f73b413db2916a47347efd43fb669cc1c774ee8e4`) and `codex-aarch64-unknown-linux-musl.tar.gz` (106,977,873 bytes, `sha256:29a507a2a3fd8f6cd94b96b762d281d299d15d7902dee6132d314b78cf9108eb`); the checksum is the release asset's `digest`; sigstore bundles `codex-<target>.sigstore` sit beside them |
| Run | `codex app-server --listen stdio:// --strict-config` plus the `-c` overrides below |
| Environment | `CODEX_HOME=/data/agent/codex`; `CODEX_APP_SERVER_LOGIN_CLIENT_ID` only when the builder setting `codex_client_id` (a registered Sign in with ChatGPT client id, empty by default) is set; empty means Codex's own device-code sign-in; local route adds `AB_LOCAL_API_KEY` when set |

Overrides (`-c key=value`, TOML values):

| Key | Value |
|---|---|
| `features.<name>` | `false` for every feature that `codex features list` shows enabled and that is not on the allowlist `KEPT_ON` in `crates/agents/src/features.rs` (protocol and approval features only). The list is read from the pinned binary at the start of each session and checked again with the switches applied; the session does not start if one stays on. Removed-stage flags are legacy names that change nothing and cannot be switched off. In 0.164.0 `unified_exec` also stays on whatever is set; it is accepted only while `shell_tool` is off, because Codex plans no shell tool then. `shell_tool`, `multi_agent`, `browser_use`, `computer_use`, `image_generation`, `apps`, `plugins`, `memories` and `hooks` stay in the static list too |
| `web_search` | `"disabled"` |
| `check_for_update_on_startup` | `false` |
| `notify` | `[]` (no program runs after a turn) |
| `approvals_reviewer` | `"user"` (no model approves; the builder answers every approval) |
| `model_catalog_json` | the path of `models.json` in `/data/agent/run`, the builder's copy of the bundled catalog (below). It is in the run directory, not `CODEX_HOME`, because the agent can create entries in `CODEX_HOME` and so could pre-create the name root writes (a file it keeps open, or a link to a root file) |
| `cli_auth_credentials_store` | `"file"` (ChatGPT), `"ephemeral"` (API key) |
| `mcp_servers.builder.url` | `"http://127.0.0.1:8100/mcp"` |
| `mcp_servers.builder.bearer_token_env_var` | `"AB_MCP_TOKEN"` (set in the environment per run) |
| `mcp_servers.builder.default_tools_approval_mode` | `"approve"` |
| `mcp_servers.builder.required` | `true` |

JSON-RPC 2.0 over stdio, one JSON object per line, `"jsonrpc"` omitted on the wire.

| Step | Message |
|---|---|
| Initialize | request `initialize` `{"clientInfo": {"name": "app_builder", "title": "App Builder", "version": "<v>"}}`, then notification `initialized` |
| Account | `account/read` `{}`; API key route: `account/login/start` `{"type": "apiKey", "apiKey": "<key>"}` |
| Thread | `thread/start` `{"cwd": "<workspace>", "approvalPolicy": "untrusted", "developerInstructions": "<skill text>", "ephemeral": true, "model": <optional>, "modelProvider": <optional>}` returns `{thread: {id}, ...}` |
| Turn | `turn/start` `{"threadId", "input": [{"type": "text", "text": "<request or check output>"}], "sandboxPolicy": {"type": "externalSandbox", "networkAccess": "restricted"}}` |
| Stream | notifications `turn/started`, `item/started`, `item/agentMessage/delta`, `item/completed`, `turn/diff/updated`, `thread/tokenUsage/updated`, `error`, `turn/completed` (`turn.status`: `completed`, `interrupted`, `failed`) |
| File writes | `item/started` carries a `fileChange` item with `changes: [{path, kind: {type: add or delete or update, move_path?}, diff}]`; then server request `item/fileChange/requestApproval` `{itemId, threadId, turnId, reason?, grantRoot?}`; the builder answers `{"decision": "accept"}` or `{"decision": "decline"}` after checking every path of that item; `serverRequest/resolved` follows |
| Commands | server request `item/commandExecution/requestApproval` is answered `{"decision": "decline"}` always (none is expected: the shell tools are off) |
| Other server requests | `item/permissions/requestApproval`: `{"permissions": {}}` scope `turn` (nothing granted); `item/tool/requestUserInput`: `{"answers": {}}`; `mcpServer/elicitation/request`: `{"action": "decline"}` |
| Stop | `turn/interrupt` `{"threadId", "turnId"}` on cancel or timeout |

The thread's `approvalPolicy: "untrusted"` makes every patch ask (`assess_patch_safety` returns `AskUser` for `UnlessTrusted` before any writable-root test). `approval_policy` is not passed as a `-c` key: 0.164.0 refuses `untrusted` there (`core/src/config/mod.rs`, "no longer supported"), so the thread parameter is the only route. `externalSandbox` tells Codex the process is already confined, so it needs no Linux sandbox inside the container. Codex has no file-read tool without a shell, so it reads the workspace through the builder's MCP tools (section 11).

Tool catalog. 0.164.0's bundled models are `tool_mode = "code_mode_only"` (all but `gpt-5.5`), which hides every direct tool behind a code-mode `exec`, defers MCP tools behind `tool_search` on models with `supports_search_tool`, and adds sub-agent tools on models with a `multi_agent_version`. Measured against a local fake Responses server with the pinned binary, an unmodified catalog offered `exec`, `wait` and (mostly) sub-agent tools and none of the builder's MCP tools or `apply_patch` on ten of eleven models. The builder therefore writes its own `models.json` from `codex debug models --bundled` with `tool_mode = "direct"`, `supports_search_tool = false` and `multi_agent_version = "disabled"` on every model, and passes it as `model_catalog_json`. With it every bundled model (the eleven in 0.164.0) offers the builder's tools, `apply_patch`, the MCP resource tools and `request_user_input`, and no command or sub-agent tool. `AB_CODEX_REAL`-gated tests in `crates/agents/tests/codex_tools.rs` check this per bundled model.

Sign-in with ChatGPT (device code): `account/login/start` `{"type": "chatgptDeviceCode"}` returns `{"type": "chatgptDeviceCode", "loginId", "verificationUrl", "userCode"}`; the UI shows the URL and code; `account/login/completed` `{loginId, success, error}` and `account/updated` `{authMode, planType}` follow. Codex stores the result in `$CODEX_HOME/auth.json`. Device-code sign-in must be enabled in the person's ChatGPT security settings. Sign-out: `account/logout`.

Usage: `thread/tokenUsage/updated` `{threadId, turnId, tokenUsage: {total, last, modelContextWindow}}`, each breakdown `{inputTokens, cachedInputTokens, cacheWriteInputTokens, outputTokens, reasoningOutputTokens, totalTokens}`. The builder reads `total`. It never sends `account/tokenUsage` or any other request for subscription usage.

Sign-in test: an ephemeral `thread/start` without MCP and a `turn/start` with "Reply with the single word ready."; it passes when the turn completes and its `agentMessage` contains `ready`. Plan turn: the builder answers every `item/fileChange/requestApproval` with `decline`.

Local model: Codex accepts only `wire_api = "responses"` (`"chat"` is rejected), so the server must offer `POST <base>/responses`. Overrides: `model_provider="local"`, `model_providers.local.name="Local model"`, `model_providers.local.base_url="http://127.0.0.1:<port>/v1"` (the session's Responses adapter, below, under the configured URL's path), `model_providers.local.wire_api="responses"`, `model_providers.local.env_key="AB_LOCAL_API_KEY"` when a key is set, `model="<model id>"`, `model_context_window=<confirmed context>`.

Responses adapter (`crates/agents/src/adapter.rs`). Measured against llama.cpp with 0.164.0: Codex sends no `instructions` but two `role: developer` messages first in `input`, which llama.cpp turns into two system messages, and Qwen-style chat templates refuse the second with HTTP 500 ("System message must be at the beginning"), which Codex reports as high demand and retries; and llama.cpp skips `{"type": "custom"}` tools, so the model never sees `apply_patch`. Each Codex session on the local route therefore starts its own adapter: an HTTP server on 127.0.0.1, random port, that forwards every request to the same path on the configured server. `POST /responses` bodies get `instructions` and the developer and system messages that open `input` folded into one `instructions` text (later ones become `role: user` messages where they are), every custom tool offered as a function tool with one string parameter `input` (its grammar in the parameter's description), and `custom_tool_call` and `custom_tool_call_output` history items sent as `function_call` and `function_call_output`. In the answer, streamed or not, the model's `function_call` of such a tool becomes a `custom_tool_call` with `input` taken from the arguments, and that call's `function_call_arguments` events are dropped. Events pass on one by one as they arrive; anything else (other paths, unknown items and events, encoded bodies, error statuses and their bodies) passes as it is. Only `Authorization`, `Content-Type`, `Content-Encoding` and `Accept` reach the server; Codex's session and turn headers do not. The adapter is the session's: closing or dropping the session stops it, ends its open answers and closes the port. The agent profile already allows TCP to 127.0.0.1 (`network inet stream`), as for the builder MCP server.

Local catalog entry. A model the bundled catalog does not list gets Codex's fallback metadata, which offers no `apply_patch` at all, and `model_catalog_json` accepts only `apply_patch_tool_type = "freeform"`. On the local route the builder's catalog therefore adds an entry cloned from `gpt-5.5` (the one bundled model of 0.164.0 that is not `code_mode_only`, with `apply_patch` freeform, and the entry the route was measured with), or from the first model if a later binary drops it: `slug` and `display_name` the local model's name, `context_window` and `max_context_window` the confirmed context, `input_modalities` `["text"]`, `apply_patch_tool_type` `"freeform"`, `upgrade` null, plus the direct-mode fields above. A slug the bundled catalog already lists keeps its entry.

Source: `codex --help`, `codex app-server --help`, `codex login --help`, `codex features list`, `codex app-server generate-json-schema` (0.163.0); openai/codex rust-v0.164.0 `codex-rs/model-provider-info/src/lib.rs`, `codex-rs/config/src/config_toml.rs` (`approvals_reviewer`, `notify`, `model_catalog_json`), `core/src/tools/mod.rs` (tool mode), `config/src/mcp_types.rs`, `config/src/types.rs`, `core/src/safety.rs`, `login/src/auth/manager.rs`; developers.openai.com/codex/app-server; GitHub release API for asset digests.

## 11. MCP server for the agent

`rmcp` 3.7.0 (features `server`, `macros`, `schemars`, `transport-streamable-http-server`), Streamable HTTP on `127.0.0.1:8100` path `/mcp`, server name `builder`. Each run gets a random 32-byte bearer token (base64url); a request without it is refused. HA data comes from the builder's own connection through the HA broker; in checks and regression runs from the mock home. A state's attributes are those the HA broker answers (section 2): every attribute Home Assistant reports, with the access token taken off by `ha::strip_tokens`.

| Tool | Input | Output |
|---|---|---|
| `ha_entities` | `{domain?: str, area?: str, search?: str, limit?: int (default 200, max 500)}` | `[{entity_id, name, state, device_class?, unit?, area?, device?}]` |
| `ha_entity` | `{entity_id: str}` | `{entity_id, state, attributes, area?, device?, last_changed}` |
| `ha_areas` | `{}` | `[{area_id, name, floor_id?}]` |
| `ha_services` | `{domain?: str}` | `{"<domain>.<service>": {name, description, fields: {<field>: {required, selector}}, target?, response: "none" or "optional" or "only"}}` |
| `ha_config` | `{}` | `{version, time_zone, unit_system, language, country}` |
| `app_current` | `{}` | `{app_id, version or null, manifest or null, files: [{path, size}], changed_in_ha: [str]}` |
| `app_owned` | `{}` | `[{entity_id, kind, config}]` as read back |
| `library_search` | `{query: str, limit?: int (max 5)}` | `[{id, name, prompt, access, checks}]` from samples/ |
| `workspace_list` | `{path?: str}` | `[{path, size, kind: "file" or "dir"}]` |
| `workspace_read` | `{path: str, offset?: int, limit?: int}` | `{path, text, total_lines}` |
| `workspace_search` | `{pattern: str (regex), glob?: str}` | `[{path, line, text}]` (max 200) |
| `workspace_write` | `{path: str, content: str}` | `{path, bytes}`; the write approval of section 10 decides, then the file is written with the folders it needs |
| `workspace_edit` | `{path: str, old: str, new: str}` | `{path, bytes}`; `old` must appear once; written as `workspace_write` writes |
| `workspace_remove` | `{path: str}` | `{path, removed: true}`; the write approval decides it as a delete (no size limits), then one file is removed; a directory is refused |
| `run_checks` | `{}` | `{result: "pass" or "fail", output: str}` (section 12 format; does not count as a round) |
| `decline` | `{reason: str}` | `{ok: true}`; the build ends with nothing built |
| `propose_plan` | `{request: str, entities: [{name: str, entity_id?: str, role: "read" or "call" or "own"}], manifest: <access object>, summary: str, changes?: [str]}` | `{plan_id}`; offered in the plan turn only, and the agent then ends its turn |
| `approve_write` | `{tool_name, input, tool_use_id}` | the permission result of section 10 (called only by Claude Code's permission prompt) |

`ha_entities` and `ha_entity` give the clean name of section 5 as `name`. Tools are annotated `readOnlyHint: true` except `workspace_write`, `workspace_edit`, `workspace_remove`, `decline`, `propose_plan` and `approve_write`. Their decisions are logged to the build's events as every write decision is (section 10). Results are JSON text content, at most 100,000 characters.

## 12. Checks

Chromium runs as uid 1002, started by the warden from its row of `programs::STARTS` (section 2) when the harness calls `supervise::spawn`, with that row's user, environment, switches and sweep, and its run directory is a place of uid 1002 in the root-owned base (`/data/cache/chromium`, section 2, Places): the warden makes it, its worker makes `home/`, `profile/` and `tmp/` in it, and when the run closes it is emptied by its worker and removed by the warden. A builder that is not root (a development run) makes the run directory itself through a `rootfs::Tree` in `rootfs::local::private_dir()`, never the system temp directory, which a lower user can write. Nothing a check run leaves behind outlives the run: when the last Chromium group and the run's place are gone, every process of uid 1002 is ended.

Run in this order; the static checks (`bundle` to `icons`) run first, and if any fails the browser checks are skipped and reported as not run.

| Id | Runs | Passes when |
|---|---|---|
| `bundle` | layout, names, sizes, `app.json` shape | section 8 rules hold; owned ids carry the app prefix |
| `manifest` | `manifest-rules` over `access` (every check.rs rule, with section 5's sensitive rules: system services, services whose target does not bound them (no target off the allowlist, an integration's own service, a phone notification, data that reaches past the target), services that hand text to an agent, unowned scripts, automations and scenes, and groups through `members` from the snapshot) against HA's live services | no error |
| `html` | `lol_html` over every `.html` | no external URL (`http:`, `https:`, `//`) in `src`, `href`, `action`, `srcset`, `poster`; no `<base>`, `<meta http-equiv>`, `<iframe>`, `<frame>`, `<frameset>`, `<object>`, `<embed>`, `<fencedframe>`, `<portal>`, `<form action>`; no `on*` attributes; scripts are `type="module"` |
| `js` | oxc 0.155.0: `oxc_parser` (module), `oxc_semantic` `SemanticBuilder::new().with_check_syntax_error(true)`, then the builder's own rules over `Scoping` | no parse or semantic error and no rule finding |
| `calls` | every `ha.call`, `ha.store.*`, `ha.fetch` site found by the `js` walk, and every `call` field in object literals passed to `ha.ui` | each `domain`, `service` and `what` is a string literal in the manifest; each `ha.fetch` URL is a literal `https://<host>/...` with `host` in `internet` |
| `services` | every manifest call and owned-config action against HA's `get_services` | each exists; each data field is one the service describes; targets fit the service's target domains |
| `owned` | each owned file: HA `validate_config` (`triggers`, `conditions`, `actions`) for automations and scripts, the helper schema for helpers; then the section 5 rules on every action (`action:` and legacy `service:` keys, `target`, `entity_id`, `device_id`, `area_id`) and every entity in triggers and conditions | valid, every service in `calls`, every entity and every member of a group among them covered, sensitive items listed in `sensitive` (a service section 5 marks sensitive, such as `scene.apply`; an unowned script, automation or scene; a step whose service is a template, `step:computed-service`; a step whose target is a template, `step:computed-target`) |
| `entities` | every literal entity id in `reads` (ids, not selectors), in `ha.call` targets, `entity` and `state` bindings in `ha.ui` specs, owned configs (actions, triggers, conditions) and `tests/acceptance.json` (fixtures and expectations) | each exists in HA's states or entity registry (the regression home in regression runs); owned ids are excepted |
| `icons` | every icon name in specs and `ha.ui.icon` calls | each is in `addon/sdk/icons/icons.json` |
| `render_phone` | the composed page in Chromium at 390x844, `deviceScaleFactor` 3, `mobile` true | `ha.ready` resolves within 10 s; no console error, exception or `diag` error; `documentElement.scrollWidth <= innerWidth`; some visible content; no request other than `data:`/`blob:`/`about:`; no navigation of the app frame, including one before its first `load` |
| `render_desktop` | the same at 1280x800, `deviceScaleFactor` 1, `mobile` false | the same |
| `render_unavailable` | phone, every fixture entity's state set to `unavailable` | the `render_phone` conditions; no error card |
| `render_empty` | phone, every query empty, every list state `[]`, every history empty, every response `{}` | the `render_phone` conditions; no error card; the empty text shows where a list would be |
| `render_long_names` | phone, every name (`friendly_name` and clean name) set to an 80-character name | the `render_phone` conditions; no widget root with `scrollWidth > clientWidth` |
| `render_budget` | phone, a 10 s virtual-time window after `ready`, one bound entity changing state every second, no input | ops counted on the port: `subscribe` and `entities` at most 1 each, `states` at most 1, `history` at most 1 per history binding, response-service `call` at most 1 per widget that needs one, no other `call`, no op repeated with the same arguments (polling) |
| `accessibility` | phone, light and dark theme: axe-core 4.14.0 in the app frame; then the builder's focus walk | no axe violation of impact `serious` or `critical` under tags `wcag2a`, `wcag2aa`, `wcag21a`, `wcag21aa` (this covers `color-contrast`, `button-name`, `label`, `link-name`, `image-alt`, `aria-*`); every visible interactive element takes focus once per Tab cycle, in reading order (each next element's top at most 8 px above the previous one's, or to its right on the same row) |
| `acceptance` | each test of `tests/acceptance.json` at each listed viewport against the mock HA | every test passes; every sample check (regression) is mapped as section 8; every `call` other than a response-service read follows a dispatched input event within 1 s |

`js` rules (builder's own, over `oxc_semantic` scoping). A name the app declares itself is its own: `const frames = []`, `this.frames`, a parameter named `window` or a local `RTCPeerConnection` class all pass. Both page modes get the same checks.

| Rule | Finds |
|---|---|
| `no-undef` | a root unresolved reference not in the allowed browser globals or `ha` |
| `no-network` | `fetch`, `XMLHttpRequest`, `WebSocket`, `EventSource`, `navigator.sendBeacon`, `Worker`, `SharedWorker`, `importScripts` |
| `no-storage` | `localStorage`, `sessionStorage`, `indexedDB`, `caches`, `document.cookie` |
| `no-eval` | `eval`, `Function`, string arguments to `setTimeout` or `setInterval` |
| `no-navigation` | `location` assignment or methods, `window.open`, `history.pushState`, `top`, `parent`, `opener`, `postMessage` |
| `no-webrtc` | a name starting with `RTC` or `webkitRTC` that resolves to the browser global: an unbound identifier, or a member (static, or computed with a string literal) or destructured key of `window`, `self`, `globalThis`, `top`, `parent` or `frames` |
| `no-frames` | `frames` resolving to the browser global the same way; an index (numeric literal) of the window object; `contentWindow`, `contentDocument` or `srcdoc` as a member or destructured key on any object |
| `no-document-write` | `write` or `writeln` read from the browser's `document` (also through the window object, a computed string literal or destructuring) |
| `no-worklets` | `paintWorklet`, `layoutWorklet`, `animationWorklet`, `audioWorklet`, `sharedStorage` or `serviceWorker` as a member (static, or computed with a string literal) or destructured key on any object, since each loads code from a URL |
| `no-dynamic-import` | `import()` and `import.meta` |
| `import-path` | a static import that is not a relative path to a bundle file |
| `literal-call` | an `ha.call`, `ha.store.get`, `ha.store.set` or `ha.fetch` whose name or URL argument is not a string literal |

Output given back to the model:

```text
The builder ran the checks on your app: <n> of <m> failed. Fix every failure below, then end your turn.

check <id>: fail
<path>:<line>:<column>: <rule>: <message>
...
check <id>: not run (a check above failed)
```

Lines without a source position omit `:<line>:<column>`. Acceptance lines read `tests/acceptance.json: test "<name>" (<viewport>): <what failed>; calls made: <service on entity ids, ...> or none`.

### Mock HA and the harness

The mock HA is Rust inside the builder: fixture states, areas, stores and fetch answers from `tests/acceptance.json` (or the regression home); services and descriptions from a `get_services` snapshot; a call log; built-in effects (`turn_on`, `turn_off`, `toggle` on on/off domains; `input_*` setters; `counter.increment`, `decrement`, `reset`; `timer.start`, `cancel`, `pause`, `finish`; `cover.open_cover`, `close_cover`; `lock.lock`, `unlock`; `climate.set_temperature` sets `temperature`), other services change nothing. Response services answer from `responses`; `app/entities` and `app/history` answer from `registry`, `floors`, `labels` and `history`. The same section 5 enforcement runs against the mock on every op (`call_plan`, `service_reasons`, `expand_members` over the `entity_id` attribute of fixture states, `call_refusal`, `target_ids` and `entity_id_arg`), so an outside-manifest call, an ungranted sensitive item, `entity_id: all` or a target that resolves to nothing fails the test as it would in HA, and data passes as written. Fixture service descriptions carry the selector of each field, as HA's do.

axe-core: `axe.min.js` 4.14.0 (npm `axe-core`, MPL-2.0) ships unmodified as its own file at `/opt/app-builder/harness/axe.min.js` and is never composed into an app page. The harness creates an isolated world in the app frame with CDP `Page.createIsolatedWorld` `{frameId, worldName: "ab-a11y"}`, evaluates the file there with `Runtime.evaluate` `{contextId}`, and runs `axe.run(document, {runOnly: {type: "tag", values: [...]}})`; app code cannot see that world. The focus walk sends `Input.dispatchKeyEvent` Tab and reads `document.activeElement` in the same world.

The harness is a host page served by the builder that does the panel's side of section 7 (handshake, port, op forwarding) and forwards each op to the mock through a function bound with `chromiumoxide` `Page::expose_function`; state events go back with `Page::evaluate`.

Chromium: Alpine `chromium` package, started as uid 1002 by the warden with `--headless=new --no-sandbox` and the switches in `harness::browser::SWITCHES`. The harness builds the command line itself, starts Chromium through `supervise`, and connects with `Browser::connect_with_config` on the DevTools address Chromium prints. `--disable-field-trial-config` drops the field-trial table a Chrome for Testing build carries (156 turns XSLT off with it), so every build runs with its own defaults. The profile lives in the run's directory, uid 1002's place. Site isolation is left at Chromium's default: with the isolation trials or `IsolateSandboxedIframes` turned off, the harness no longer finds the app frame. Chromium is driven by `chromiumoxide` 0.9.1: `Page::set_content`, `Page::execute` for `Emulation.setDeviceMetricsOverride`, `Emulation.setVirtualTimePolicy` and `Fetch.enable` (pattern `*`, every paused request failed), `Page::event_listener` for `Runtime.consoleAPICalled`, `Runtime.exceptionThrown` and `Page.frameNavigated`, `Page::screenshot` for the UI. Console and errors from inside the sandboxed frame also arrive through the SDK's `diag` op, so the checks hold whether or not Chromium puts the frame in its own process.

Source: crates.io API (versions above); oxc-project/oxc `crates/oxc_semantic/src/scoping.rs`, `examples/semantic.rs`, `crates/oxc_linter/Cargo.toml` (`publish = false`); mattsse/chromiumoxide `src/page.rs`, `src/browser/config.rs`; core `websocket_api/commands.py` (`validate_config`); registry.npmjs.org `axe-core` (4.14.0, published 2026-10-05, licence MPL-2.0); Chrome DevTools Protocol `Page.createIsolatedWorld`, `Runtime.evaluate`, `Input.dispatchKeyEvent`.

## 13. Build loop and versions

| Step | Contract |
|---|---|
| 0 | read-back of owned entities (section 9) |
| 1 | check out the base version (latest tag, or empty for a new app) into `/data/work/<app_id>/<build_id>/` |
| 2 | plan turn: start the agent with the request and, for a change, the base version and what changed in HA; writes are denied; it ends by calling `propose_plan` (or `decline`) |
| 3 | resolve the plan (below), send SSE `plan`, and wait for the person; the agent process exits |
| 4 | build turn: on `POST /api/builds/{build_id}/plan`, start a fresh agent session whose first message holds the request and the confirmed plan as JSON |
| 5 | on each end of turn (`result` line, or `turn/completed`): run the checks |
| 6 | any failure and rounds left: send the section 12 output as the next message; round `k` of `rounds` |
| 7 | all pass: commit and tag the new version; show it with its manifest diff |
| 8 | failure after the last round, or cancel: keep the workspace as branch `drafts/<build_id>`; report what failed or that it was cancelled |

### Ownership

A build has one ownership namespace, chosen once from what it builds (`builder::ownership::Ownership`): a person's build shares the store's namespace with every other personal app; a sample build (qualification, regression) runs in a namespace of its own that holds no other app and no stored base. Every site that asks what an app owns (the plan step, the headless plan, the checks' owned-id rule, the base checkout) asks the namespace, so no app a person makes can change a sample's plan, checks or verdict. Test: `a_persons_app_does_not_change_a_samples_verdict` (a person's `calculator-notes` beside the calculator sample).

### Correction rounds

Each round ends in one correction decision (the checks failed, or a sample's checks passed with the wrong permissions), and one transition into the next round builds the message and replaces a session the timeout or the limit stopped, whichever check asked. Test: `a_sample_with_the_wrong_permissions_after_a_search_loop_corrects_in_a_new_session`.

`rounds` is the admin setting (default 5, 0 to 20), so an agent gets at most `1 + rounds` build turns after the plan turn. Turn timeout 15 minutes; build timeout `(2 + rounds) * 15` minutes, not counting the wait for the person. A plan not confirmed within 24 hours ends the build as cancelled. Cancel stops the agent (`turn/interrupt` or closing Claude Code's stdin and terminating it).

### Plan

The builder resolves each `propose_plan` entity against the live registry and states (the regression home in regression runs):

| Status | When | Shown |
|---|---|---|
| `ok` | `entity_id` given and it exists, or exactly one entity's clean name or `friendly_name` equals `name` (case and spacing folded) | the entity, its area |
| `choose` | several match | a pick-one list `candidates: [{entity_id, name, area}]` |
| `missing` | none match | a flag; Build stays disabled until the person picks an entity or removes the row |

The manifest draft is checked with `manifest-rules` and shown as the permission rows; for a change, each row shows what differs from the current version's `app.json`. The person may pick candidates, remove or add entities and edit rows, then presses Build. In regression and qualification runs the plan is confirmed without a person: `choose` takes the candidate whose id equals the sample's id, and any `missing` fails the sample. Rows the built manifest adds beyond the confirmed plan are marked "added since the plan" in the version view.

### Page modes

Each build has a page mode, `widgets` (the default) or `written`, and each version records the mode that built it. `widgets` composes the page from the SDK's widgets and writes raw page code only where no widget fits; `written` has the agent write the page's own HTML, CSS and JavaScript, with every Home Assistant access still through the SDK.

| Item | Contract |
|---|---|
| Request | `mode` in the body of `POST /api/apps` and `POST /api/apps/{id}/builds`. Absent: `widgets` for a new app, and for a change the mode of the base version (the latest version). Any other value is refused with `invalid_mode` |
| Record | the commit message of a version and of a draft ends with a blank line and `Page mode: <mode>`; a commit without the line, such as a read-back commit or a version made before page modes, is `widgets`. The build's `meta.json` carries `mode`. `store::PageMode` is the type; `VersionInfo.mode` and `AppRepo::draft_mode` read it back |
| Skills | the agent's text is the shared base (`claude-code.md` or `codex.md`) followed by one fragment, `mode-widgets.md` or `mode-written.md`. The fragment holds what differs: widgets compose from `ha.ui` with raw code only where no widget fits, and carry the widget table; written is free HTML, CSS and JavaScript with the theme tokens and `ha.ctx` provided, every Home Assistant access through the SDK, and the same checks. Claude Code gets the composed text as `<build_id>.md` in the run directory (`--append-system-prompt-file`); Codex gets it as `developerInstructions` |
| Checks and enforcement | identical in both modes: the static rules, both widths, the awkward states, accessibility, the render budget, the acceptance tests, the call and forbid checks, the sandboxed frame and the integration's manifest enforcement. No check reads which mode built the page |
| Restore | a rollback publishes any stored version whatever its mode, with that version's own manifest, grants and owned files; there is no conversion between modes. The next change defaults to the mode of the version it starts from |
| Qualification | always widget mode (section 14) |
| Regression | every sample is built in widget mode, and a fixed set of four is also built in written mode: `hallway-panel`, `solar-flow`, `room-scenes` and `chore-chart` (section 15, Regression runs) |

### Usage and caps

After each usage update (Claude Code at each `result`, Codex at each `thread/tokenUsage/updated`) the builder sends SSE `usage` and checks the caps.

| Item | Contract |
|---|---|
| Tokens | Claude Code: input = `input_tokens + cache_creation_input_tokens + cache_read_input_tokens`, output = `output_tokens`; Codex: `total.inputTokens`, `total.outputTokens` |
| Cost | API key routes only. Claude Code: `total_cost_usd`. Codex: tokens times the settings `prices: {<model>: {input_per_mtok, cached_input_per_mtok, output_per_mtok, currency}}`; `cachedInputTokens` at the cached price. Signed-in subscriptions and local models show tokens only |
| Totals | per build (time, rounds, tokens, cost) and per calendar month, from `usage.jsonl` |
| Caps | settings `caps: {build_cost, month_cost, build_tokens, month_tokens}`, each optional; reaching one stops the build as cancelled with one sentence, such as "This build stopped at the limit of 2.00 USD for one build. Raise the limit in Builder settings to continue." |

The builder never reads a provider's subscription usage endpoint.

Git (`gix` 0.91): one bare repository per app at `/data/builder/apps/<app_id>/repo.git`, branch `main`. A passing build is one commit with the whole bundle including `.build/page.html`, `.build/checks.json`, `.build/readback.json`, message `Version <n>: <first line of the request>` followed by the `Page mode:` line (page modes above), and annotated tag `v<n>` whose message is the check summary as JSON. Version numbers count tags. Read-back commits carry no tag.

Manifest diff: row by row (`reads`, `calls`, `owns`, `stores`, `internet`, `sensitive`) between the live version's `app.json` and the candidate's: added and removed entries. A fresh grant is needed for every candidate `sensitive` entry or `internet` host that has no `Grant` in the live record; the UI shows the candidate's `grant.text` and refuses to publish until the admin ticks it (`grant.err` otherwise).

Publish of `v<n>`: section 9 owned reconcile, upload of `.build/page.html`, `app_builder/admin/publish`. The previous version stays live until that command returns success. Rollback publishes `v<k>` the same way, with `v<k>`'s own manifest and grants check, and its `owned/*.json` put back into HA by the reconcile.

### Model assist

Design: design.md, Model assist. Settings `assist: {<provider>: Assist}`, where `Assist` is `{starter_files: bool, short_output: bool, repeat_warning: bool, turn_minutes: 15|30|45|60, helper: null|"claude"|"codex", helper_hints: 1..5}`; a provider with no entry uses its defaults (hosted: starter files, repeat warning, 15 minutes; local: all three, short output, 45 minutes; helper null, hints 3). The write tools and the plan check are always on.

| Item | Contract |
|---|---|
| Turn time | the build's turn timeout is `turn_minutes`; the build timeout is `(2 + rounds) * turn_minutes` |
| Failing checks | after each round's checks, the round number, each failing check's id and first output line, and the round's decision (`passed`, `checks`, or `manifest` for a sample whose permissions differ from its own) go to the build's `rounds.jsonl` and SSE `round`; the message the next round gets goes to SSE `correction`; a sample's refusal reason names the check that failed most often |
| Starter files | written into the workspace between the plan and the build turn, through the same write decision as the agent's writes; a file the base version already has is not touched |
| Short output | the section 12 text cut to the first failing check, then "N more checks failed; fix this one first." |
| Repeat warning | a check id and first output line seen failing three rounds or `run_checks` calls in a row adds one sentence to the next message: "`<check>` failed the same way 3 times. Try a different approach." |
| Helper | on the warning, if `helper` is signed in and hints remain: one turn of that agent in the plan phase (writes denied) with the failing output and the workspace, asked for a hint of at most 120 words; the hint goes to the model prefixed "A hint from <helper>:". SSE `assist` records each, and `usage` counts its tokens |
| Qualification | runs with the local provider's profile; the result's last line names it; a change to `assist.local` clears the result |
| Regression | runs with the chosen provider's profile; with the scripted agent, the profile of the provider in settings, as a scripted build does |

For a headless sample plan (qualification and regression runs), `propose_plan` reports entity rows that cannot resolve against the regression home. After the bounded plan retries, confirmation drops only unresolved explanatory rows; it still validates the unchanged access manifest. In a sample build turn, 12 workspace searches or 10 `run_checks` calls stop the current session. The builder evaluates the files already written and starts a fresh session with the failing checks, consuming one correction round. A turn timeout follows the same path. Other stops still fail or cancel the build as before.

## 14. Local model qualification

The `qualify` crate runs it: `qualify(config, &dyn BuildOne, rounds, &dyn Progress)`. Order, stopping at the first requirement missed: context reported, Responses API offered, context confirmed by a long prompt, tool calls, samples. Changing the server URL, the model or `rounds` clears the result. Dropping the run stops it: the probes' agent processes are killed and their scratch directories removed.

Responses API: Codex talks to a local server only through `POST <base>/responses` (wire_api responses). A plain request must come back as a Responses object. A status that says the path does not exist refuses with "The Codex agent needs the OpenAI Responses API, which this server does not offer."; any other failure refuses with "The server's Responses API did not answer a plain request."

Context window, read from the server:

| Server | Detect and read |
|---|---|
| Ollama | load: `POST <host>/api/generate` `{"model": m, "prompt": "", "keep_alive": "10m"}`; then `GET <host>/api/ps`, entry with `name == m`, field `context_length` (the running context; `POST /api/show` `model_info["<arch>.context_length"]` is only the trained maximum) |
| llama.cpp server | `GET <host>/props` (router mode `/props?model=<m>`), field `default_generation_settings.n_ctx` (per slot) |
| LM Studio | `GET <host>/api/v1/models`, entry with `key == m`, `loaded_instances[0].config.context_length`; a model not loaded is refused with "load the model first" (`max_context_length` is only the maximum) |
| vLLM | `GET <host>/v1/models`, entry with `id == m`, field `max_model_len` |
| other | refused: "the server does not report its context window" |

Long-prompt confirmation: `POST <base>/responses` `{"model": m, "input": <prompt>, "max_output_tokens": 64, "store": false}` where the prompt starts with a random eight-letter code word, continues with numbered filler lines to about 31,000 tokens, and ends "What was the code word on the first line? Answer with the word only." Passes when the output text contains the code word and `usage.input_tokens >= 30000` (a server that silently truncates fails here).

Tool calls: 20 probes, each one Codex turn (`thread/start` with `ephemeral: true`) against the local provider, the builder MCP server and a fixture workspace over the mock home. A probe passes when the turn produces the expected tool item with arguments that parse and validate: `mcpToolCall` with that `tool` and `status` completed, or `fileChange` whose paths are inside the workspace.

| Probes | Expected item |
|---|---|
| 1 to 3 | `ha_entities` (no filter, `domain`, `search`) |
| 4, 5 | `ha_entity` |
| 6, 7 | `ha_services` (no filter, `domain`) |
| 8 | `ha_areas` |
| 9, 10 | `workspace_list`, `workspace_read` |
| 11 | `workspace_search` |
| 12 | `library_search` |
| 13 to 18 | `fileChange`: add `index.html`, add `app.js`, add `app.json`, update `app.js`, update `index.html`, add `owned/timer.ab_probe_t.json` |
| 19 | two calls in one turn: `workspace_read` then a `fileChange` |
| 20 | `run_checks` |

Qualifying samples: the first sample of each category file in check.rs `CATEGORIES` order: `lights-left-on`, `heating-schedule`, `energy-today`, `goodnight-check`, `whos-home`, `laundry-timer`, `now-playing-all`, `watering-zones`, `who-fed-the-dog`, `family-board`, `ev-charge-level`, `internet-speed`, `low-batteries`, `hallway-panel`, `calculator`, `game-server`. Each is built end to end against the regression home, plan turn included (confirmed as in section 13), within the configured rounds and judged as the regression suite judges it; 12 of 16 must pass. The samples are built through the `BuildOne` trait, which the builder implements with its own build loop, so the same plan turn, correction rounds and checks apply as in a person's build. The step stops early once 12 can no longer be reached ("stopped, as 12 cannot be reached"). Every sample is built in widget mode, the default (section 13, page modes): a local model is not qualified for written mode, and the result text says "in widget mode".

Shown on refusal and on success, one line per requirement reached:

```text
pass  context window 65,536 tokens (32,000 needed)
pass  long prompt of 31,000 tokens answered
FAIL  tool calls 14 of 20 parsed (all 20 needed). Probes 1 to 6: it made no tool call.
Refused. Unreliable tool calls would break builds part way.
```

Success ends `Qualified. Passes <p> of 16 qualifying samples in widget mode within <rounds> rounds.` The caveats of design.md show above the form before a local model can be chosen.

The tool-call FAIL line names the failed probes' distinct reasons with their numbers, at most three, then "And N more reasons." When every failed probe failed because the agent would not start, the refusal says App Builder could not start its agent, which is not the model's fault. Every refusal carries `advice` in the result, what the person can do about it, shown under the result as "What to do"; a result saved without it loads with none.

The check runs in the background. The builder keeps it in memory (running, start time, current step, lines, and at the end ok, summary and advice) and returns it as `check` with the local provider entry, whose status is `checking` while it runs. A second check while one runs is refused with `check_running` (409). A restart of the add-on drops the check; the entry then shows the stored result. When a check ends Home Assistant gets the persistent notification `app_builder_local_model_check` with the model, the result sentence and the first advice line; starting a check dismisses it.

Source: ollama v0.40.11 `docs/api.md`, `docs/openapi.yaml` (`Ps.context_length`), `docs/context-length.mdx`, `docs/api/openai-compatibility.mdx` (`/v1/responses`); llama.cpp `tools/server/README.md` (`GET /props`, `POST /v1/responses`); lmstudio.ai/docs/developer/rest/list, openai-compat/responses; vLLM v0.32.0 `vllm/entrypoints/serve/engine/protocol.py` (`ModelCard.max_model_len`), `vllm/entrypoints/openai/responses/api_router.py`.

## 15. Builder HTTP API

`axum` 0.8.9. All paths are relative to the ingress base (`X-Ingress-Path`) or the Container root. JSON bodies; mutating requests need `X-Requested-With: app-builder`. Through ingress, a response without `Content-Length` is streamed, so SSE works; websockets are proxied with a 16 MiB message limit.

| Method, path | Body or query | Returns | Demo screen |
|---|---|---|---|
| `GET /` | | the embedded UI, every file with the UI policy of section 7 (Preview) | all |
| `GET /api/session` | | `{user: {id, name, is_admin}, can_build, can_publish, mode: "supervisor" or "container", integration: "ok" or "missing", first_run: bool, ha_url, faults: [Fault]}` | shell |
| `GET /api/apps` | | `[{id, name, icon, versions: [n], live: n or null, access, mode}]`; `mode` is the latest version's (`widgets` when there is none). The entry of a build that has not saved its app yet is named from the first words of the request for the person who wrote it and for admins, and "A new app" for anyone else | sidebar "Your apps", library badges |
| `GET /api/apps/{id}` | | `{id, name, icon, mode, versions: [{n, at, request, mode}], live, access, users, grants, thread}`; `request` of a version is the words of the person who started that build and is empty for anyone else but an admin; `mode` is the latest version's, the default of the next change; `thread` holds only the builds the caller may act on (the person who started them, or an admin), so another person's requests and events are not shown | top bar versions, thread |
| `POST /api/apps` | `{prompt, sample_id?, mode?, provider?, script?}` | `{app_id, build_id, mode}` | composer, library card |
| `POST /api/apps/{id}/builds` | `{prompt, mode?, provider?, script?}` | `{build_id, mode}` | composer "Ask for a change", follow-up chips |
| `GET /api/builds/{build_id}/events` | SSE, `Last-Event-ID` resumes | events below | thread steps |
| `POST /api/builds/{build_id}/cancel` | | `{}`; with the events, plan and confirm routes of a build, only the person who started it or an admin may call it (403 `not_your_build`; 404 `not_found` when the build has no record) | thread |
| `GET /api/builds/{build_id}/plan` | | the resolved plan (SSE `plan` data) | plan card |
| `POST /api/builds/{build_id}/plan` | `{entities: [{name, entity_id, role}], manifest}` (every entity resolved) | `{}`; the build turn starts | plan card, Build |
| `GET /api/apps/{id}/versions/{n}` | | `{mode, manifest, summary, counts, diff_from_live, added_since_plan, fresh_grants: [item], asks: [{item, sentence}], checks: [{id, result, output}], acceptance: [{when, then, call?, target?, forbid?, result}], screenshots}` | "What this app may do", "Acceptance checks" |
| `GET /api/apps/{id}/activity` | | `{entries: [Activity]}` from `app_builder/admin/activity` | trust panel, activity log |
| `GET /api/apps/{id}/qr.svg` | `?origin=<scheme://host[:port]>` (the browser's `location.origin`; in Container mode `ha_url`) | an SVG QR code of `<origin>/ab-<app_id>` from crate `qrcode` 0.14.1 (feature `svg`) | after publish: link and QR code |
| `GET /api/apps/{id}/versions/{n}/page` | | the composed page as `text/plain` with `Content-Security-Policy: sandbox; default-src 'none'`, `Content-Disposition: attachment` and `nosniff`; the UI reads it as text | preview frame |
| `GET /api/apps/{id}/versions/{n}/preview` | websocket | the panel-side protocol of section 7 against live HA states read through the manifest, with calls recorded and not sent, stores in a preview scratch, fetch answered from fixtures; server pushes `{"event": "call", ...}` for the call log | preview frame, "Service calls from this preview" |
| `POST /api/apps/{id}/publish` | `{version, access, users, grants: [{item, who: "everyone" or "users" or "admins", users: [id]}]}` | `AppRecord` | "Publish to sidebar", the asks |
| `POST /api/apps/{id}/access` | `{access, users}` | `AppRecord` | "Who can open it", user checkboxes |
| `POST /api/apps/{id}/rollback` | `{version}` | `AppRecord` | version chips |
| `POST /api/apps/{id}/unpublish` | | `{}` | app menu |
| `POST /api/apps/{id}/delete` | admins | `{}` after unpublishing as above and removing the app's versions, state and build records, so its id is free again; `build_running` while a build of the app runs, `app_missing` when there is nothing of it | "Delete app" under the versions of an app that is not live |
| `POST /api/regression` | admins; `{provider: "claude" or "claude_api_key" or "codex" or "codex_api_key" or "local" or "script", samples?: [id], written?: bool, scripts?: {<key>: script}}` | `{of}`, the number of builds the run holds; Regression runs below | API only |
| `GET /api/regression` | admins | `{running, last}`: the run in progress `{provider, started, of, done, current: {sample, mode} or null, rows}` or null, and the last report or null | API only |
| `POST /api/regression/cancel` | admins | `{}`; `regression_not_running` (404) when no run is in progress | API only |
| `GET /api/regression/logs/{run}/{key}` | admins | `{run, key, events}`: one build's events of the run in progress or the last run; `regression_log_missing` (404) | API only |
| `GET /api/users` | | `[{id, name, is_admin}]` from `config/auth/list`, active and not system-generated | chosen users |
| `GET /api/library` | `?app_id=` for suggestions | `{categories, samples, suggestions: [{key, label}]}` | sample library, chips |
| `GET /api/library/scan` | | `{scanned_at, samples: [{id, category, name, fits, matched: {<read row>: n}, unmatched: [<read row>]}]}`, fitting samples first, then by matches | Home scan |
| `GET /api/usage` | | `{month: {tokens_in, tokens_out, cost, currency}, builds: [{build_id, app_id, at, seconds, rounds, tokens_in, tokens_out, cost}]}` (last 50 of the caller's own builds; an admin's list is every build's; the month totals are the whole add-on's) | cost line, running total |
| `GET /api/diagnostics` | admins | section 3, masked | settings |
| `GET /api/settings`, `PUT /api/settings` | `{rounds: 0..20, build_access: "admins" or "everyone", provider, caps, prices, codex_client_id}`; `PUT` also takes the hidden `allow_script_agent` | settings | "Correction rounds", provider in use, limits |
| `GET /api/providers` | | `[{id: "claude" or "codex" or "claude_api_key" or "codex_api_key" or "local", status, detail}]` | provider sheet, provider chip |
| `POST /api/providers/claude/login` | | `{terminal: "<ws path>"}` | provider sheet, Claude |
| `GET /api/providers/claude/terminal` | websocket, binary frames both ways | the PTY relay | terminal |
| `POST /api/providers/codex/login` | | `{verificationUrl, userCode}` | provider sheet, ChatGPT |
| `POST /api/providers/{id}/logout` | | `{}` | provider sheet |
| `POST /api/providers/{id}/test` | | `{ok, message}` from the sign-in test of section 10 | provider sheet, first run |
| `POST /api/providers/local` | `{base_url, model}` | `{qualification_id}` | local model form |
| `GET /api/providers/events` | SSE | `login` (`{provider, success, error}`) and `qualify` (`{line, ok}`, then `{done, ok, summary}`) | terminal area |

API keys are not set through this API: they are add-on options (Container mode: env or `/data/options.json`), shown in the provider sheet only as set or not set.

Build events (SSE `event:` name, JSON `data:`):

| Event | Data |
|---|---|
| `step` | `{label, status: "wait" or "run" or "done" or "fail"}` |
| `agent` | `{text}` |
| `tool` | `{name, summary}` |
| `write` | `{path, decision: "allow" or "deny", reason?}` |
| `check` | `{id, result: "pass" or "fail" or "not_run", output}` |
| `round` | `{n, of, failing: [{id, output}], decision: "passed" or "checks" or "manifest" or "cancelled" or "error"}`: one for each round the build entered, however it ended; `cancelled` and `error` are a round stopped or failed before its checks were judged, or between its checks and the next round |
| `correction` | `{n, message}`: what round `n + 1` is told, once the agent has it |
| `plan` | `{plan_id, request, mode, summary, entities: [{name, role, status: "ok" or "choose" or "missing", entity_id?, area?, candidates?}], manifest, diff_from_current?}` |
| `usage` | `{turn, tokens_in, tokens_out, cost?, currency?, build_total: {tokens_in, tokens_out, cost?}}` |
| `done` | `{result: "passed" or "failed" or "declined" or "cancelled", version?, reply}` |

`done` is a build's last event, and its stream ends only after it: a reader takes the next event and the log's close in one look at the log (`EventLog::next`), so a close that follows `done` at once cannot end a stream that has not sent it.

The demo's run view is the HA panel of section 6; its "Edit in builder" link opens `<builder_url>#/apps/<app_id>`.

### Regression runs

The regression suite (design.md) runs through `POST /api/regression`: an admin names one provider, and the builder builds every sample of the library with it, one at a time, in the one build slot (a person's build, a qualification and a run exclude each other; `build_running` 409). Each build is the build loop of section 13 as qualification runs it (section 14): the sample's regression home (section 8) in place of the person's, the plan confirmed without a person, the correction rounds of the settings, the checks, and nothing stored; a sample builds in its own ownership namespace (section 13, ownership), so no personal app's versions, owned entities or owned ids reach its plan, checks or verdict; it is judged as qualification judges a sample: the checks pass, the built manifest matches the sample's `access` after the id mapping, each `call` and `forbid` check is mapped (section 8), and a `refuse` sample passes only by declining with nothing built. Caps do not apply and the run's tokens are not added to `usage.jsonl`.

| Item | Contract |
|---|---|
| Every sample | each sample of each category file in the library directory (a JSON file with a `samples` list, read in file name order), its first version only: the follow-up versions (`followups`) are not built. `samples` narrows the run to those ids (an unknown id is `unknown_sample`) |
| Modes | each sample in widget mode, then the fixed four of section 13 (page modes) also in written mode, unless `written` is false |
| Provider | `claude`, `claude_api_key`, `codex`, `codex_api_key` and `local` take the route a person's build with that provider takes, refused the same way (`provider_signed_out` for a missing key or a sign-in that does not hold, `local_model_unqualified`); anything else is `invalid_provider`. `script` is the scripted agent, which needs its switch (`script_agent_off`, as a build does); `scripts` holds one script per build, keyed by the sample id for widget mode and `<sample id>.written` for written mode (`script_invalid` when one is not a script). A build with no script is not run, not failed |
| Row | `{sample, category, mode, passed, rounds_used, detail, seconds, rounds, log, log_error?}`: `passed` is true or false for a built sample and null for one not built (no script, or the run was cancelled before or while it was built); `passed` and `detail` say what the build's `done` event says; `detail` is the verdict's sentence, or why it was not built; `rounds` holds the `round` record of each round the build entered; `log` is `<run>/<key>`, the build's events in this row's run, set only once every event, `done` among them, is on disk; `log_error` says why a built sample's log was not written |
| Logs | a run owns its logs: each build's events (the `step`, `agent`, `tool`, `write`, `check`, `round`, `correction` and `done` events of a person's build) go to `/data/builder/regression/<run>/<key>.jsonl`, `run` the run's id (32 hex digits, the report's `run`) and the key the sample id with `.written` for written mode (the library refuses an id that is not lowercase letters, digits and hyphens, or that appears twice). `GET /api/regression/logs/{run}/{key}` (admins) answers `{run, key, events: [{event, data}]}`, `regression_log_missing` (404) for a log no report names. The last run's logs stay while the next run writes its own, and go when that run's report replaces the last; both steps hold the run's slot. In a sample's log, `done` is `{result: "passed" or "failed" or "cancelled", build, reply}`: `result` the sample's verdict, `build` the build's own result, `reply` the row's `detail` |
| Report | `{run, provider, started, seconds, cancelled, rows, totals: {passed, failed, not_run}}`, rows in run order. The last report is kept in `/data/builder/regression.json`, replaced by the next run's |
| Cancel | `POST /api/regression/cancel` stops the sample being built and the rest; their rows are not run (a build that ended before the cancel reached it keeps its result, as its `done` says) and the report says `cancelled` |

### Who sees what

Every request the builder answers is a row of `builder::routes::ROUTES` (verb, path, access class, handler): the API, the sign-in, the page (`/`) and its files (`/{*file}`), and the paths that answer "no such route" (`/api/{*unknown}`). The router is made only by folding that table, and one guard in front of it (`auth::guard`) looks up the row of the matched path and the request's verb and enforces its class. A request with no row (a path or verb the table does not hold, whatever else the router holds) is refused with 405 `method_not_allowed`, so a `nest_service`, a second method on a row's path, a fallback or a merged router cannot answer. HEAD is a GET row. Any other method is refused. The classes:

| Class | Who | Enforced |
|---|---|---|
| Public | anyone: the health check, the sign-in, the page and its files | the guard lets it through; the page holds nothing of anyone's |
| Person | any signed-in person | the guard (401 `unauthorized` when nobody is signed in) |
| Builder | a person who may build (an admin always may); gets back only what is theirs | the guard (403 `not_allowed`), and the handler cuts the answer with `build::may_read` |
| Owner | the person who started the build, and admins; the row names what its path parameter is the id of (`Of::Build`, `{build_id}`) | the guard (403 `not_your_build`; 404 `not_found` for a build with no record) |
| Admin | admins only | the guard (403 `admin_only`), by the matched row and before the body is parsed, so a non-admin gets 403 whatever they send |

A mutating verb also needs `X-Requested-With: app-builder`, checked by the guard before the class. The agents' MCP server is the one other listener (`routes::LISTENERS`, loopback, bearer token of one run). `tests/routes.rs` starts the builder as the tests do, reads the sockets the process receives on from the kernel (`/proc/net/tcp`, `tcp6`, `udp`, `udp6`, `unix`, `raw`, `raw6` and `packet`, matched by inode against `/proc/self/fd`) before and after every call and from a thread that reads them continuously the whole run, so a socket a handler binds for one request and drops again is seen too, and fails on one that is neither the builder's, a declared listener's nor a fixture's, however the source bound it (a Unix datagram, raw or packet socket is never a fixture's). A second test shows the reading sees a `TcpSocket` that listens, a Unix listener, a bound UDP socket, a Unix datagram socket, an IPv6 listener and, as root, a raw and a packet socket, and a third that the sampler sees a socket that lives only for the length of a request. It calls each declared listener without its credential.

`tests/routes.rs` is generated from the table and written from the classes alone: every row is called as nobody, as a member who may not build, as a builder who owns nothing, as the owner of the build and the app, and as an admin, by its own verb with a body its handler accepts (`body_for`, shared with the stall test) and, for a read, by HEAD, and must be refused or answered as its class says. The owner's rows act on a build of the owner that waits for its plan, made for each call, and a build a call starts runs to its end before the next call; every write row of the Builder and Owner classes must answer 2xx to someone at least once, so the search cannot pass by never reaching a success path. The run is made a second time with the agent configured as a lower user. Every verb the table has no row for is refused on every path. A router with a `nest_service`, `nest`, `route`, a second method on a row's path, `route_service`, `merge` and a fallback added outside the table is called as everyone and must answer none of them. Every text field of the owner's data holds tokens made at random for the run, and a text is made so that any slice of it that goes beyond the words shown by design holds a token (the first three words of a request make the app's name and are the only ones that are not tokens; every other word is one), so a handler that returns the first words of a request, or any span of it, is caught; each person's name is a token too, and so is every field of the fake Home Assistant that the builder can proxy: its users, entity names and states, attributes, areas, devices, floors, labels, service descriptions, helpers, automations and scripts. Every answer to a person who is not the owner or an admin is searched for the owner's tokens and for the other people's names, every answer to a non-admin for Home Assistant's, and the owner's and admin's answers must show the tokens they are meant to see somewhere so the search cannot be empty. The app's name and the names the entity picker lists (entity names, areas) are shown to every builder by design; the names of Home Assistant's users are for admins; the rest of Home Assistant's data is for no one.

### Shapes the UI relies on

- `thread` in `GET /api/apps/{id}` is a list of `{build_id, request, provider, mode, version, state, seconds, events: [{event, data}]}`; `state` is one of planning, awaiting_plan, running, passed, failed, declined, cancelled. For a build that has not ended the UI attaches the event stream, which replays from the first event when no `Last-Event-ID` is sent. Each event's SSE `id:` is its index in the build's log, so a reconnect resumes after the last index seen.
- `GET /api/library` returns `categories: [{id, name}]`, `samples: [{id, category, name, blurb, icon, prompt, access, versions, outcome?}]` and `suggestions: [{key, label}]`. A chip posts `sample_id` as the part of `key` before the colon when no app is open. Home scan entries carry `icon`. The library is read from `AB_LIBRARY` (default `/opt/app-builder/library`), a copy of the repository's `samples/`. Routes that read the builder's files (this one, the settings, the app list) do it on a worker thread, never on the executor.
- `GET /api/entities?q=` returns up to 20 `[{entity_id, name?, area?}]` for the missing-entity picker.
- In `GET /api/providers` the local entry carries `base_url` and `model`; `status` is one of signed_in, signed_out, set, not_set, qualified, unqualified, refused, with a human `detail`.
- The preview socket sends `{"event": "session", "session": {app, user, config}}` first (`config` is time_zone, units, currency, country), then answers each `{id, op, args}` with `{id, ok, result}` or `{id, ok: false, error}`, and pushes `{event: "call", domain, service, target, data}` for every recorded call.
- `ha_url` in `GET /api/session` is the address the QR code uses: the configured Home Assistant URL in Container mode, and in Supervisor mode the URL the person uses, when known. Faults are the `{error: {...}}` shape of API errors or the flat `Fault` shape.
- An action is `{op}`, one of sign_in, providers, settings, open_settings, reload, retry, or `{href}` opened in a new tab.
- `diff_from_live` (version detail) and `diff_from_current` (plan) are `{row: {added: [], removed: []}}`; `added_since_plan` is `[{row, item}]`; the plan's `manifest` is `{access: {...}}`; the grant text is `manifest.grant` of the version's `app.json`.
- The builder commits `.build/plan.json` (the confirmed plan) with each version beside `.build/checks.json`, `.build/page.html` and `.build/readback.json`, so the version detail can show what the build added to the plan.
- The scripted agent is chosen by `provider: "script"` and the script itself as `script` in the build request (a JSON object; each write carries its `content`, so the script reads no file, and anything else is `script_invalid`), and only when `AB_ALLOW_SCRIPT_AGENT=1` or the hidden `allow_script_agent` setting is on. An admin turns the setting on and off with `allow_script_agent` in `PUT /api/settings`; `GET /api/settings` never shows it. The live pass's scripts are in `tools/live-pass/`.

### Home scan

`GET /api/library/scan` reads `get_states` and `config/entity_registry/list` and makes no model call. For each sample's first version, each `reads` row is matched: `domain.*` and `domain.*[class]` count the live entities that match (device class as in section 5); an exact id counts the entities of its domain, since sample ids are generic; `*` is skipped. A sample fits when every row counts at least one.

### Asking for grants

Each item of `fresh_grants` (a sensitive item or internet host the live version has not granted) comes with one plain sentence in `asks`, made by the builder from the item and the manifest (`builder::asks`), never by the agent: what the app can do with it, by the entity's name where the snapshot has one ("This app can lock and unlock Front door (`lock.front_door`).", "This app can see the camera Porch (`camera.porch`).", "This app can run `scene.apply`, which takes no target, so it can set any device, locks included.", "This app can fetch from `api.open-meteo.com`."). The publish panel shows each sentence with an allow box and the question who among the app's users gets it: everyone who may open the app, chosen users, or admins only. Publish sends each answer as `{item, who, users}`, and the builder writes the grant: `everyone` with no `users`, `users` with the chosen ids (at least one), and `admins` with the ids of the active admins at that moment. A fresh item with no answer is `grant_missing`. A grant kept from the live version keeps its `users`.

### Trust panel

`summary` is one sentence the builder composes from the manifest and live counts (reads resolved against the current entities), with empty parts left out, for example "Reads 12 lights and 3 sensors, turns lights on and off, keeps one list for each person, and fetches from api.open-meteo.com." `counts` is `{<read row>: n}`. The activity log shows the integration's last 100 entries per app (section 5).

### Errors

Every failure the UI shows is one sentence and one action: API errors return `{error: {code, message, action: {label, href or op}}}`, and `Fault` is the same shape plus `issue_id` for the faults of section 3. Examples: "Claude is signed out. Sign in again." with Sign in; "The add-on's disk is full. Free space in Settings > System > Storage." with Open storage.

### First run

When `first_run` is true the UI opens the provider sheet: choose a provider, sign in, run the sign-in test, then choose one of three starts: describe an app, start from a sample, or Home scan. `first_run` turns false after the first passing test.

### UI text

Builder UI text, add-on and integration strings follow HA's general style guide: American English, sentence-style capitalization, serial comma, sentences end with a period, no "e.g.", and brand names in their own case. Each provider in the sheet carries one sentence on what leaves the network:

| Provider | Sentence |
|---|---|
| Claude, Claude API key | Your requests, the app's files, and the entity details the agent reads go to Anthropic. |
| ChatGPT, OpenAI API key | Your requests, the app's files, and the entity details the agent reads go to OpenAI. |
| Local model | Your requests, the app's files, and the entity details the agent reads go only to the model server you entered. |

Later (not part of this design): tweaking an app without the agent, an app settings schema, export and import, wall mode, multi-view apps.

Source: supervisor `supervisor/api/ingress.py` (streamed responses, `MAX_WEBSOCKET_MESSAGE_SIZE = 16 MiB`); `demo/index.html`; developers.home-assistant.io `docs/documenting/general-style-guide.md`; crates.io `qrcode` 0.14.1 (MIT OR Apache-2.0, features `svg`).
