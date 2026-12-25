# syntax=docker/dockerfile:1

# Build on Debian bookworm so the statically-linked Unicorn minemu binary runs
# on both Debian trixie (student) and Ubuntu 22.04 (grader, glibc 2.35).
# Run the Rust/Unicorn build natively on $BUILDPLATFORM and cross-compile when
# TARGETARCH differs so foreign-arch builds do not run rustc/LLVM under QEMU.
FROM --platform=$BUILDPLATFORM rust:1.96.0-bookworm AS minemu-builder

ARG BUILDARCH
ARG TARGETARCH
ARG JUST_VERSION=1.57.0

# Avoid stale apt indexes from Docker Desktop or an intervening proxy.
RUN set -eu; \
    printf '%s\n' \
      'Acquire::http::No-Cache "true";' \
      'Acquire::https::No-Cache "true";' \
      'Acquire::http::Pipeline-Depth "0";' \
      'Acquire::https::Pipeline-Depth "0";' \
      'Acquire::Retries "3";' \
      'Acquire::By-Hash "force";' \
      > /etc/apt/apt.conf.d/99minemu-network; \
    cross_pkgs=""; \
    if [ "${TARGETARCH}" != "${BUILDARCH}" ]; then \
      case "${TARGETARCH}" in \
        amd64) cross_pkgs="gcc-x86-64-linux-gnu g++-x86-64-linux-gnu" ;; \
        arm64) cross_pkgs="gcc-aarch64-linux-gnu g++-aarch64-linux-gnu" ;; \
        *) echo "unsupported TARGETARCH: ${TARGETARCH}" >&2; exit 1 ;; \
      esac; \
    fi; \
    rm -rf /var/lib/apt/lists/* /var/cache/apt/archives/*; \
    apt-get update; \
    apt-get install --yes --no-install-recommends \
      build-essential \
      ca-certificates \
      clang \
      cmake \
      libclang-dev \
      ninja-build \
      pkg-config \
      ${cross_pkgs}; \
    rm -rf /var/lib/apt/lists/*

WORKDIR /src
# Omit rust-toolchain.toml: rust:1.96.0-bookworm already ships Rust 1.96.0 and
# this build stage does not need clippy or rustfmt.
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN set -eu; \
    case "${TARGETARCH}" in \
      amd64) \
        rust_target="x86_64-unknown-linux-gnu"; \
        cross_prefix="x86_64-linux-gnu"; \
        elf_machine="Advanced Micro Devices X86-64"; \
        ;; \
      arm64) \
        rust_target="aarch64-unknown-linux-gnu"; \
        cross_prefix="aarch64-linux-gnu"; \
        elf_machine="AArch64"; \
        ;; \
      *) \
        echo "unsupported TARGETARCH: ${TARGETARCH}" >&2; \
        exit 1; \
        ;; \
    esac; \
    strip_bin="strip"; \
    if [ "${TARGETARCH}" != "${BUILDARCH}" ]; then \
      rustup target add "${rust_target}"; \
      target_env="$(printf '%s' "${rust_target}" | tr '-' '_')"; \
      target_upper="$(printf '%s' "${target_env}" | tr '[:lower:]' '[:upper:]')"; \
      export "CARGO_TARGET_${target_upper}_LINKER=${cross_prefix}-gcc"; \
      export "CC_${target_env}=${cross_prefix}-gcc"; \
      export "CXX_${target_env}=${cross_prefix}-g++"; \
      export "AR_${target_env}=${cross_prefix}-ar"; \
      export "BINDGEN_EXTRA_CLANG_ARGS_${target_env}=-isystem /usr/${cross_prefix}/include"; \
      strip_bin="${cross_prefix}-strip"; \
    fi; \
    cargo build --locked --release -p minemu --target "${rust_target}"; \
    cargo install just --version "${JUST_VERSION}" --locked --target "${rust_target}" --root /out; \
    install -m 0755 "target/${rust_target}/release/minemu" /out/bin/minemu; \
    "${strip_bin}" /out/bin/minemu /out/bin/just; \
    for bin in /out/bin/minemu /out/bin/just; do \
      readelf -h "${bin}" | grep -Eq "Machine:[[:space:]]+${elf_machine}" || { \
        readelf -h "${bin}" >&2; \
        exit 1; \
      }; \
      if readelf -V "${bin}" | grep -Eq 'GLIBC_2\.(3[6-9]|[4-9][0-9])'; then \
        echo "binary ${bin} requires glibc > 2.35 (incompatible with Ubuntu 22.04 grader)" >&2; \
        readelf -V "${bin}" | grep -oE 'GLIBC_[0-9]+\.[0-9]+' | sort -Vu >&2; \
        exit 1; \
      fi; \
    done

# Fetch the target-arch OpenCode binary natively on $BUILDPLATFORM so Node/npm
# never runs under QEMU and postinstall cannot select the host architecture.
FROM --platform=$BUILDPLATFORM node:22-trixie-slim AS opencode-builder

ARG TARGETARCH
ARG OPENCODE_VERSION=1.18.29

RUN set -eu; \
    case "${TARGETARCH}" in \
      amd64) pkg="opencode-linux-x64" ;; \
      arm64) pkg="opencode-linux-arm64" ;; \
      *) echo "unsupported TARGETARCH: ${TARGETARCH}" >&2; exit 1 ;; \
    esac; \
    mkdir -p /opt/opencode /tmp/opencode-pack; \
    npm pack "${pkg}@${OPENCODE_VERSION}" --pack-destination /tmp/opencode-pack; \
    set -- /tmp/opencode-pack/*.tgz; \
    test "$#" -eq 1; \
    tar -xzf "$1" --strip-components=1 -C /opt/opencode; \
    chmod 0755 /opt/opencode/bin/opencode; \
    node -e 'const fs=require("fs"),fd=fs.openSync("/opt/opencode/bin/opencode","r"),b=Buffer.alloc(20),n=fs.readSync(fd,b,0,20,0);fs.closeSync(fd);const a=process.argv[1],w=a==="amd64"?62:183;if(n<20||b[0]!==0x7f||b[1]!==0x45||b[2]!==0x4c||b[3]!==0x46||b.readUInt16LE(18)!==w){console.error("unexpected opencode ELF header",a,b);process.exit(1);}' "${TARGETARCH}"; \
    rm -rf /tmp/opencode-pack; \
    npm cache clean --force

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

COPY --from=minemu-builder /out/bin/minemu /usr/local/bin/minemu
COPY --from=minemu-builder /out/bin/just /usr/local/bin/just
COPY --from=opencode-builder /opt/opencode /opt/opencode
RUN ln -s /opt/opencode/bin/opencode /usr/local/bin/opencode

COPY --chown=dev:dev container/home/dev/zshenv /home/dev/.zshenv
COPY --chown=dev:dev container/home/dev/zshrc /home/dev/.zshrc
COPY --chown=dev:dev . /opt/minemu

ENV HOME=/home/dev \
    LANG=C.UTF-8 \
    LC_ALL=C.UTF-8

USER dev
WORKDIR /workspace

CMD ["zsh", "-l"]

# Gradescope autograder base image (Ubuntu 22.04 + Gradescope harness, amd64).
# Homework autograders build FROM this target and copy their grader.toml
# (plus any hidden tests it overlays) to /autograder/source.
FROM gradescope/autograder-base:ubuntu-22.04 AS grader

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
      python3-tomli \
      python3-yaml \
    && rm -rf /var/lib/apt/lists/*

COPY --from=minemu-builder /out/bin/minemu /usr/local/bin/minemu
COPY --from=minemu-builder /out/bin/just /usr/local/bin/just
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
