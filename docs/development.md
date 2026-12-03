# Development

Setup, gates and tests for changing App Builder. [design.md](design.md) says what the product does; [architecture.md](architecture.md) holds the contracts between the parts.

## Layout

| Path | Holds | Language |
|---|---|---|
| `addon/` | the builder add-on, self-contained (Supervisor builds with it as the context): `config.yaml`, `Dockerfile`, `apparmor.txt`, `DOCS.md`, `translations/`, its own Cargo workspace | Rust |
| `addon/crates/manifest-rules` | the manifest rules (services, sensitive access, selectors, owned domains, hosts), shared with `tools/samples` | Rust |
| `addon/crates/checks` | the static checks over a bundle and a Home Assistant snapshot, and the output given back to the model | Rust |
| `addon/crates/ha` | the Home Assistant client, the HA broker, the owned-entity lifecycle, and the mock home with the integration's enforcement | Rust |
| `addon/crates/store` | per-app git repositories, versions, drafts, app state, settings, usage | Rust |
| `addon/crates/harness` | headless Chromium: page composition, the harness page, the render checks and the acceptance runner | Rust |
| `addon/crates/agents` | the Claude Code and Codex runners, write approvals, the MCP server, sign-in, the scripted agent | Rust |
| `addon/crates/qualify` | local-model qualification: context, tool-call probes, qualifying samples | Rust |
| `addon/crates/builder` | the binary: the HTTP API and UI, the build loop, publish and rollback, qualification, repairs | Rust |
| `addon/crates/warden`, `broker`, `supervise`, `programs`, `protocol`, `rootfs` | the add-on's processes, their users and the file-system door (architecture section 2) | Rust |
| `addon/patches/rmcp` | rmcp 3.11.0 with chrono replaced by jiff, wire bytes unchanged | Rust |
| `addon/sdk/` | the app SDK: the page protocol, the widget library, entity queries, history, context, undo, dialogs, the icon set | JS |
| `addon/ui/` | the builder UI, embedded in the binary; `addon/ui/airgap-theme` is the vendored theme | HTML, JS |
| `addon/skills/` | the skill files given to the agent | Markdown |
| `custom_components/app_builder/` | the companion integration: panels, the page check, manifest enforcement, registry and history reads, stores, fetch, activity log, repairs | Python |
| `tests/` | the integration's tests | Python |
| `samples/` | the sample library and regression suite ([SCHEMA.md](../samples/SCHEMA.md)) | JSON |
| `demo/` | the clickable mock of the builder, drawn from the samples | HTML, JS |
| `tools/samples`, `tools/deny-patched` | the sample checker and bundler; the advisory check of patched crates | Rust |
| `tools/live-pass` | the live test pass on an installed Home Assistant | JS, Python |

## Toolchain

The versions the workflows pin (`.github/workflows/tests.yml`):

| Tool | Version |
|---|---|
| Python | 3.14.7 |
| Home Assistant (through `pytest-homeassistant-custom-component` 0.13.375) | 2026.10.4 |
| mypy, ruff | 1.18.2, 0.15.21 |
| Rust (with clippy and rustfmt) | 1.98.1 |
| cargo-deny, cargo-nextest | 0.20.2, 0.9.146 |
| Chromium (Chrome for Testing) | 156.0.8078.47 |
| axe-core | 4.14.0 |

The add-on workspace builds and tests on Linux only.

## The integration

Build the venv the gates use, `~/venvs/ha-app-builder`, from `requirements_test.txt`:

```
PYTHON=python3.14 bash tests/setup_venv.sh
```

`PYTHON` names a Python 3.14 interpreter (default `python3.14`). Then run each gate with `bash tests/gate.sh <gate>`:

| Gate | Runs |
|---|---|
| `ruff` | `ruff check .` and `ruff format --check .` |
| `validate` | `tools/validate_local.py`: the manifest, quality scale, translations and shipped tree; `--release` also requires the documentation sections |
| `mypy` | `mypy custom_components/app_builder` (strict, from `pyproject.toml`) |
| `pytest` | the tests on one xdist worker per CPU, with coverage; `config_flow.py` must stay at 100 percent |

First likely failure: `setup_venv.sh` stops with `python3.14: command not found` when no Python 3.14 is on `PATH`. Install Python 3.14 (for example `uv python install 3.14.7`) and pass its path as `PYTHON`.

## The add-on

The format and lint gates need only the toolchain:

```
cargo fmt --manifest-path addon/Cargo.toml --all --check
cargo clippy --manifest-path addon/Cargo.toml --locked --workspace --all-targets -- -D warnings
```

The tests need Chromium, axe-core, `tini` and `setpriv`. Fetch axe-core, checked against its pinned SHA-256, and point the harness at both:

```
sh addon/sdk/test/fetch-axe.sh
export AB_AXE="$PWD/addon/sdk/test/.axe/axe.min.js"
export AB_CHROMIUM=/path/to/chrome
```

Without `AB_CHROMIUM` the harness tries `CHROMIUM`, then the usual names on `PATH`; `AB_REQUIRE_CHROMIUM=1` makes a missing browser a failure, as CI sets it. Run the tests through the same entry point CI uses:

```
sh addon/test-support/nextest.sh --manifest-path addon/Cargo.toml --locked --workspace
```

It runs nextest under `tini`, which reaps orphans as the add-on's init does. As root it drops to Docker's default capabilities, the ones the add-on has; as another user, the tests that need root skip. `bash addon/sdk/test/run.sh` runs the SDK suite alone and writes results and screenshots to `addon/sdk/test/out`. The embedded UI leaves out `addon/ui/dev/`; with `addon/ui` served by a static file server, `index.html?mock=1` loads `dev/mock.js`, which answers the UI's API with fixture data (options such as `first=1`, `fault=1` and `signedout=1` are listed at the top of the file).

## Samples and the demo

| Command | Does |
|---|---|
| `cargo run --release -p samples -- check` | validates every sample against the services catalogue |
| `cargo run --release -p samples -- bundle` | writes `demo/samples.js` for the demo |
| `cargo run --release -p samples -- bundle --check` | fails if `demo/samples.js` is out of date |
| `cargo run -p deny-patched -- --manifest-path addon/Cargo.toml --config addon/deny.toml` | the add-on's advisory check with `addon/patches/rmcp` as its crates.io release, since cargo deny skips path and git crates |

The root workspace (`tools/samples`, `tools/deny-patched`) has its own `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo nextest run` and `cargo deny check`.

## Gates and CI

`gates.toml` lists the gates a change lands under, each with the paths that select it: `diff` (`git diff --check`), `workflows` (every workflow parses), `ruff`, `validate`, `mypy`, `pytest`, `rust-fmt`, `rust-clippy`, `addon-fmt`, `addon-clippy`, and `addon-theme` (the theme tests that need no Chromium).

GitHub Actions runs every gate on each push and pull request:

| Workflow | Job | Runs |
|---|---|---|
| Tests | Integration | ruff, validate, mypy, pytest |
| Tests | Samples and tools | the root workspace's format, lint, tests and advisories, the samples check and the bundle check |
| Tests | Add-on | format, lint, the tests through `nextest.sh` as root with Chromium and axe-core, advisories |
| Tests | Add-on image | the image as Supervisor builds it for amd64 and aarch64, started until its health check answers |
| Validate | HACS, hassfest, App linter | the HACS action and hassfest on the integration, the add-on linter on `addon/` |

`.gitea/workflows` runs the same gates on a Gitea runner.

## Live test pass

The scripted agent and a real provider are exercised on an installed Home Assistant through the real builder UI. `tools/live-pass/make_cases.py` writes the tracked scripts with stand-in entities and the case manifest `cases.json` (each case's request, expected outcome, the case whose app it changes, plan picks, the checks to make in Home Assistant, and its script); `make_cases.py home.json` writes a run with the home's own entities into `tools/live-pass/live/`, which git ignores.

Paste `tools/live-pass/drive.js` into the console of the App Builder panel, set `lp.ingress`, then run `await lp.suite(<cases.json>, { provider: 'script' })`, or `{ provider: 'claude' }` or `'codex'` for the same cases with a signed-in provider. It asks for any plan pick and for each check, and returns a dated result per case. `node --test tools/live-pass/drive.test.mjs` checks the driver against stand-in builds.

| Case | Observed in Home Assistant |
|---|---|
| Owned helpers | the helper and automation exist after publish and appear in Home Assistant's editors; an edit there is read back before the next build; both are gone after the app is removed |
| Sensitive grant | the grant is asked for by name; without it the call is refused; with it the call reaches Home Assistant under the signed-in user's id |
| Internet | Home Assistant fetches the allowed host; any other host is refused; the page makes no network request |
| Response services | the response reaches the app; the same call without it in the manifest is refused |
| Change | the manifest diff is shown, new sensitive or internet access asks for a fresh grant, v1 stays live until v2 is published, rollback restores v1 and its owned configuration |
| Refusal | the builder declines and nothing is built |
| Access | the panel is in the sidebar of listed users only; an unlisted user sees the refusal, and a direct websocket call from that user is refused |
| Calls | each call's context carries the signed-in user's id; a call outside the manifest is refused and shows in the activity log |
| Correction loop | the failing check's output reaches the model and a later round passes |
| Plan first | the pick-one list appears and the build uses the chosen entity |
| Page modes | the trade-off sentence shows before the switch; the written page passes the same checks; restore goes back to the widget version |

## Commits

Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/): `type(scope): description`, with the type one of feat, fix, refactor, perf, style, test, docs, build, ops or chore, the description in the imperative and lowercase, and `!` with a `BREAKING CHANGE:` footer for a breaking change. A user-facing change adds a line to `CHANGELOG.md` (the integration) or `addon/CHANGELOG.md` (the add-on), in the Keep a Changelog format. Line endings are LF (`.gitattributes`).
