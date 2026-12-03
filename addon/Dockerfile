# Supervisor builds this with addon/ as the context and passes BUILD_ARCH; BUILD_FROM keeps its default here.
# Base images are pinned by digest of the multi-arch index (read from the registry on 2026-10-26).
ARG BUILD_FROM=alpine:3.24@sha256:be2656061b536c1883c4034790e21d0a09c5aaaf51968b89368a3c0371ea2c9a

# Stage 1: the builder, the warden and the HA broker, cross-compiled on the build machine's own platform for
# the target's musl triple. Supervisor builds with BuildKit (docker buildx build --platform), which sets
# BUILDPLATFORM and TARGETPLATFORM; Docker's xx helpers give cargo and the C compiler ring needs the target's
# linker and musl sysroot. On a Raspberry Pi both are aarch64 and the build is native. The test doors (the
# stand-in feature of the warden, the broker and the builder's client) must not be in them: the build fails if
# a binary says it is a stand-in build or the warden takes `run` or `serve` (run through QEMU when cross-built).
FROM --platform=$BUILDPLATFORM tonistiigi/xx:1.10.0@sha256:40fe21f44bb8cddf1eb1226db190d0a984118f62ee02a91b77d99448d28264a6 AS xx
FROM --platform=$BUILDPLATFORM rust:1.98-alpine3.24@sha256:7cc1c22d77d9432f7fe012a70e6d3e555af54c2a6832700ed7d553f1769ae89f AS build
# xx installs as a whole filesystem, the way its README gives it; it is a build stage only.
# hadolint ignore=DL3067
COPY --from=xx / /
RUN apk add --no-cache clang lld
ARG TARGETPLATFORM
ARG TARGETARCH
RUN xx-apk add --no-cache gcc musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY patches patches
COPY sdk sdk
COPY ui ui
# The registry and target directory are BuildKit cache mounts, kept by the daemon that builds, so a rebuild
# compiles only the crates that changed (a cold build compiles about 340 crates). The
# binaries are copied out to /out, which is not a mount. One target per architecture, so two builds at once
# do not wait on each other's cargo lock.
RUN --mount=type=cache,id=ha-app-builder-cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=ha-app-builder-target-${TARGETARCH},target=/target \
    set -eu; \
    xx-cargo build --release --locked --target-dir /target -p builder -p warden -p broker \
      --bin app-builder --bin ab-warden --bin ab-broker; \
    target="$(xx-cargo --print-target-triple)"; \
    for bin in app-builder ab-warden ab-broker; do \
      xx-verify --static "/target/$target/release/$bin"; \
      install -D -m 0755 "/target/$target/release/$bin" "/out/$bin"; \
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
COPY --from=build /out/ab-warden /opt/app-builder/ab-warden
COPY --from=build /out/ab-broker /opt/app-builder/ab-broker
COPY --from=build /out/app-builder /opt/app-builder/app-builder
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
