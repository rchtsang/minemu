# syntax=docker/dockerfile:1

# Build on Debian bookworm (glibc 2.36) so the statically-linked Unicorn
# minemu binary runs on both Debian trixie (student) and Ubuntu 24.04 (grader).
FROM rust:1.96.0-bookworm AS minemu-builder

ARG JUST_VERSION=1.57.0

# Avoid stale apt indexes from Docker Desktop or an intervening proxy.
RUN printf '%s\n' \
      'Acquire::http::No-Cache "true";' \
      'Acquire::https::No-Cache "true";' \
      'Acquire::http::Pipeline-Depth "0";' \
      'Acquire::https::Pipeline-Depth "0";' \
      'Acquire::Retries "3";' \
      'Acquire::By-Hash "force";' \
      > /etc/apt/apt.conf.d/99minemu-network \
    && rm -rf /var/lib/apt/lists/* /var/cache/apt/archives/* \
    && apt-get update \
    && apt-get install --yes --no-install-recommends \
      build-essential \
      ca-certificates \
      clang \
      cmake \
      libclang-dev \
      libglib2.0-dev \
      ninja-build \
      pkg-config \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates

RUN cargo build --locked --release -p minemu \
    && cargo install just --version "${JUST_VERSION}" --locked \
    && strip target/release/minemu

FROM node:22-trixie-slim AS opencode-builder

ARG OPENCODE_VERSION=1.18.29

RUN npm install --global "opencode-ai@${OPENCODE_VERSION}" \
    && npm cache clean --force

FROM debian:trixie-slim AS student

ARG DEV_UID=1000
ARG DEV_GID=1000

LABEL org.opencontainers.image.source="https://github.com/rchtsang/minemu"

# Each stage needs its own Docker Desktop/proxy-safe apt configuration.
RUN printf '%s\n' \
      'Acquire::http::No-Cache "true";' \
      'Acquire::https::No-Cache "true";' \
      'Acquire::http::Pipeline-Depth "0";' \
      'Acquire::https::Pipeline-Depth "0";' \
      'Acquire::Retries "3";' \
      'Acquire::By-Hash "force";' \
      > /etc/apt/apt.conf.d/99minemu-network \
    && rm -rf /var/lib/apt/lists/* /var/cache/apt/archives/* \
    && apt-get update \
    && apt-get install --yes --no-install-recommends \
      binutils-arm-none-eabi \
      build-essential \
      ca-certificates \
      curl \
      file \
      gcc-arm-none-eabi \
      gdb-multiarch \
      git \
      jq \
      less \
      make \
      nano \
      openssh-client \
      python3 \
      ripgrep \
      zsh \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid "${DEV_GID}" dev \
    && useradd \
      --uid "${DEV_UID}" \
      --gid dev \
      --create-home \
      --shell /usr/bin/zsh \
      dev \
    && mkdir -p \
      /home/dev/.config/opencode \
      /home/dev/.local/share/opencode \
      /workspace \
    && chown -R dev:dev /home/dev /workspace

COPY --from=minemu-builder /src/target/release/minemu /usr/local/bin/minemu
COPY --from=minemu-builder /usr/local/cargo/bin/just /usr/local/bin/just
COPY --from=opencode-builder /usr/local/lib/node_modules/opencode-ai /opt/opencode
RUN ln -s /opt/opencode/bin/opencode.exe /usr/local/bin/opencode

COPY --chown=dev:dev container/home/dev/zshenv /home/dev/.zshenv
COPY --chown=dev:dev container/home/dev/zshrc /home/dev/.zshrc
COPY --chown=dev:dev . /opt/minemu

ENV HOME=/home/dev \
    LANG=C.UTF-8 \
    LC_ALL=C.UTF-8

USER dev
WORKDIR /workspace

CMD ["zsh", "-l"]

# Gradescope autograder base image (Ubuntu 24.04 + Gradescope harness).
# Homework autograders build FROM this target and copy their grader.toml
# (plus any hidden tests it overlays) to /autograder/source.
FROM gradescope/autograder-base:ubuntu-24.04 AS grader

LABEL org.opencontainers.image.source="https://github.com/rchtsang/minemu"

RUN printf '%s\n' \
      'Acquire::http::No-Cache "true";' \
      'Acquire::https::No-Cache "true";' \
      'Acquire::http::Pipeline-Depth "0";' \
      'Acquire::https::Pipeline-Depth "0";' \
      'Acquire::Retries "3";' \
      'Acquire::By-Hash "force";' \
      > /etc/apt/apt.conf.d/99minemu-network \
    && rm -rf /var/lib/apt/lists/* /var/cache/apt/archives/* \
    && apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install --yes --no-install-recommends \
      binutils-arm-none-eabi \
      ca-certificates \
      gcc-arm-none-eabi \
      git \
      make \
      python3 \
      python3-yaml \
    && rm -rf /var/lib/apt/lists/*

COPY --from=minemu-builder /src/target/release/minemu /usr/local/bin/minemu
COPY --from=minemu-builder /usr/local/cargo/bin/just /usr/local/bin/just
COPY container/grader /opt/minemu-grade
# Only for the image's own smoke test.
COPY conformance /opt/minemu-grade/conformance
RUN install -d -m 0700 /autograder/source \
    && mkdir -p /autograder/results \
    && cp /opt/minemu-grade/run_autograder /autograder/run_autograder \
    && chmod 0555 /autograder/run_autograder

ENV LANG=C.UTF-8 \
    LC_ALL=C.UTF-8 \
    PYTHONDONTWRITEBYTECODE=1 \
    PYTHONPATH=/opt/minemu-grade

WORKDIR /autograder
# gradescope/autograder-base supplies the platform entrypoint and command.
