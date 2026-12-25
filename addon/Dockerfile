# Supervisor builds this with addon/ as the context and passes BUILD_ARCH; BUILD_FROM keeps its default here.
# Base images are pinned by digest of the multi-arch index (read from the registry on 2026-10-26).
ARG BUILD_FROM=alpine:3.24@sha256:be2656061b536c1883c4034790e21d0a09c5aaaf51968b89368a3c0371ea2c9a

# Stage 1: the builder, the warden and the HA broker, cross-compiled on the build machine's own platform for the
# target's musl triple. Supervisor builds with BuildKit (docker buildx build --platform), which sets
# BUILDPLATFORM and TARGETARCH. The toolchain is the glibc-hosted one, because rustc runs faster on glibc's
# allocator than on musl's. Rust's musl targets bring their own C runtime and linker; the C code in aws-lc needs
# clang, and the target's musl headers ahead of Debian's glibc ones. On a Raspberry Pi both platforms are
# aarch64. The test doors (the stand-in feature of the warden, the broker and the builder's client) must not be
# in them: the build fails if a binary says it is a stand-in build or the warden takes `run` or `serve` (run
# through QEMU when cross-built).
FROM --platform=$BUILDPLATFORM rust:1.98.1-slim-trixie@sha256:4cd829461bd5c4d511c32e269da9cb8929223b666519d8004e35fc8d1d771ab7 AS build
SHELL ["/bin/bash", "-o", "pipefail", "-c"]
ARG TARGETARCH
# hadolint ignore=DL3008
RUN dpkg --add-architecture "$TARGETARCH" && apt-get update \
 && apt-get install -y --no-install-recommends clang "musl-dev:$TARGETARCH" && rm -rf /var/lib/apt/lists/*
RUN cpu="$([ "$TARGETARCH" = arm64 ] && echo aarch64 || echo x86_64)" && rustup target add "$cpu-unknown-linux-musl" \
 && printf '%s\n' '[build]' "target = '$cpu-unknown-linux-musl'" 'target-dir = "/target"' \
      "[target.$cpu-unknown-linux-musl]" 'linker = "rust-lld"' 'rustflags = ["-Clink-self-contained=yes"]' \
      '[env]' "CC_$cpu-unknown-linux-musl = 'clang'" \
      "CFLAGS_$cpu-unknown-linux-musl = '--target=$cpu-linux-musl -isystem /usr/include/$cpu-linux-musl'" \
      > "$CARGO_HOME/config.toml"
WORKDIR /src

# The manifests, with an empty file for each crate root they name.
FROM build AS manifests
COPY crates crates
RUN find crates -type f ! -name Cargo.toml ! -path '*/src/lib.rs' ! -path '*/src/main.rs' ! -path '*/src/bin/*' \
      ! -path '*/tests/fakes/*' ! -name build.rs -delete \
 && find crates -name '*.rs' -exec sh -c 'for f; do echo "fn main() { }" > "$f"; done' sh {} +

# With KEEP_DEPS set, the dependencies compiled alone, in a layer that stays valid while only the add-on's own code
# changes. It is for a builder that keeps layers and no cache mounts, as GitHub's is; Supervisor's keeps the mounts.
FROM build AS deps
ARG KEEP_DEPS=
COPY Cargo.toml Cargo.lock ./
COPY --from=manifests /src/crates crates
COPY patches patches
RUN mkdir -p /deps; [ -z "$KEEP_DEPS" ] || { \
      cargo build --release --locked -p builder -p warden -p broker && cargo clean --release --workspace \
      && mv /target /deps/target && mv "$CARGO_HOME/registry" /deps/registry; }

FROM build AS binaries
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY patches patches
COPY sdk sdk
COPY ui ui
# Each architecture can build in parallel. Lock both mounts across same-architecture builds because
# Cargo's package cache lock lives outside the registry mount. Concurrent unpacking can race on .cargo-ok.
RUN --mount=type=cache,id=ha-app-builder-cargo-registry-${TARGETARCH},target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,id=ha-app-builder-target-gnu-${TARGETARCH},target=/target,sharing=locked \
    --mount=type=bind,from=deps,source=/deps,target=/deps \
    set -eu; \
    if [ -d /deps/target ] && [ -z "$(ls -A /target)" ]; then \
      cp -a /deps/target/. /target/; cp -a /deps/registry/. "$CARGO_HOME/registry/"; \
    fi; \
    cargo build --release --locked -p builder -p warden -p broker \
      --bin app-builder --bin ab-warden --bin ab-broker; \
    for bin in app-builder ab-warden ab-broker; do \
      built="$(echo /target/*-musl/release/"$bin")"; \
      if readelf -l "$built" | grep INTERP; then echo "$bin is not static" >&2; exit 1; fi; \
      install -D -m 0755 "$built" "/out/$bin"; \
    done; \
    for bin in ab-warden app-builder ab-broker; do \
      version="$("/out/$bin" --version)"; \
      case "$version" in \
        *stand-in*) echo "$bin was built with its stand-in feature: $version" >&2; exit 1 ;; \
      esac; \
    done; \
    for door in "run /bin/true" "held run /bin/true" "serve"; do \
      if said="$(/out/ab-warden $door 2>&1)"; then echo "ab-warden took $door" >&2; exit 1; fi; \
      case "$said" in \
        "ab-warden: usage"*) ;; \
        *) echo "ab-warden $door did not refuse with its usage: $said" >&2; exit 1 ;; \
      esac; \
    done

# Stage 2: the two agent CLIs for BUILD_ARCH, downloaded at pinned versions and checked against pinned SHA-256
# values. Downloading is the same work on any platform, so it runs on the build machine's own.
FROM --platform=$BUILDPLATFORM ${BUILD_FROM} AS agents
ARG BUILD_ARCH=amd64
ARG CLAUDE_VERSION=2.1.308
ARG CODEX_VERSION=0.164.0
RUN apk add --no-cache curl
WORKDIR /dl
RUN set -eu; \
    case "$BUILD_ARCH" in \
      amd64) \
        claude_platform=linux-x64-musl; \
        claude_sha=45cc10091e10ca658daa691e879058ba1d4752218c63577d1c7d54b0c7dc9a68; \
        codex_target=x86_64-unknown-linux-musl; \
        codex_sha=90dd0b03b28afcb7fa733a4f73b413db2916a47347efd43fb669cc1c774ee8e4 ;; \
      aarch64) \
        claude_platform=linux-arm64-musl; \
        claude_sha=b820bec20177aa09875515cf5ffadb445ecf814ec7c8ed51ba2f86c3090a692d; \
        codex_target=aarch64-unknown-linux-musl; \
        codex_sha=29a507a2a3fd8f6cd94b96b762d281d299d15d7902dee6132d314b78cf9108eb ;; \
      *) echo "unsupported BUILD_ARCH $BUILD_ARCH" >&2; exit 1 ;; \
    esac; \
    curl -fsSL --retry 3 -o claude \
      "https://downloads.claude.ai/claude-code-releases/${CLAUDE_VERSION}/${claude_platform}/claude"; \
    echo "${claude_sha}  claude" | sha256sum -c -; \
    curl -fsSL --retry 3 -o codex.tar.gz \
      "https://github.com/openai/codex/releases/download/rust-v${CODEX_VERSION}/codex-${codex_target}.tar.gz"; \
    echo "${codex_sha}  codex.tar.gz" | sha256sum -c -; \
    mkdir unpack; \
    tar -xzf codex.tar.gz -C unpack; \
    install -D -m 0755 claude /out/claude; \
    install -D -m 0755 "unpack/codex-${codex_target}" /out/codex

# Stage 3: axe-core for the accessibility check, downloaded from the npm registry at a pinned version and
# checked against the pinned SHA-256 of the tarball. It ships unmodified and is never composed into an app page.
FROM --platform=$BUILDPLATFORM ${BUILD_FROM} AS axe
ARG AXE_VERSION=4.14.0
ARG AXE_SHA256=2277b0a3ef47af9b52497faa3e71598e86e0a0e5e6eb295207a5657ede4709af
RUN apk add --no-cache curl tar
WORKDIR /dl
RUN set -eu; \
    curl -fsSL --retry 3 -o axe.tgz "https://registry.npmjs.org/axe-core/-/axe-core-${AXE_VERSION}.tgz"; \
    echo "${AXE_SHA256}  axe.tgz" | sha256sum -c -; \
    tar -xzf axe.tgz package/axe.min.js; \
    install -D -m 0644 package/axe.min.js /out/axe.min.js

# Stage 4: the runtime.
FROM ${BUILD_FROM}
LABEL org.opencontainers.image.title="App Builder" \
      org.opencontainers.image.licenses=MIT
RUN apk add --no-cache \
      ca-certificates chromium font-liberation font-noto-emoji git libgcc libstdc++ ripgrep ttf-dejavu \
    && addgroup -g 1001 agent \
    && adduser -D -H -u 1001 -G agent -h /data/agent/home agent \
    && addgroup -g 1002 chromium \
    && adduser -D -H -u 1002 -G chromium -h /data/cache/chromium chromium \
    && addgroup -g 1004 broker \
    && adduser -D -H -u 1004 -G broker -h /var/empty -s /sbin/nologin broker \
    && mkdir -p /opt/app-builder/skills /opt/app-builder/sdk /opt/app-builder/harness

COPY --from=agents /out/claude /usr/local/bin/claude
COPY --from=agents /out/codex /usr/local/bin/codex
COPY --from=binaries /out/ab-warden /opt/app-builder/ab-warden
COPY --from=binaries /out/ab-broker /opt/app-builder/ab-broker
COPY --from=binaries /out/app-builder /opt/app-builder/app-builder
COPY --from=axe /out/axe.min.js /opt/app-builder/harness/axe.min.js
COPY skills /opt/app-builder/skills
COPY library /opt/app-builder/library

ENV DISABLE_UPDATES=1 \
    CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 \
    DISABLE_TELEMETRY=1 \
    USE_BUILTIN_RIPGREP=0

WORKDIR /opt/app-builder
EXPOSE 8099
# The warden is the first process under Docker's init; it starts the builder.
CMD ["/opt/app-builder/ab-warden"]
