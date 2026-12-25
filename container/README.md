# Student Development Image

The `container/` directory defines the student development environment for
`minimum`. The default `student` image contains:

- A prebuilt `minemu` executable and the matching source tree at `/opt/minemu`.
- GNU Arm Embedded GCC and Binutils for freestanding A32 guest code.
- GNU Make, Git, Zsh, GDB, Python, Ripgrep, jq, and common command-line tools.
- `just` for repository workflows.
- OpenCode for optional AI-assisted development.

Rust, Clang, CMake, libclang, and the native Unicorn build dependencies remain
in build-only stages. Students do not need them to build and run `minimum`, so
they are omitted from the final student image.

## Local Build

From the repository root:

```sh
just --justfile container/justfile build
just --justfile container/justfile smoke
```

The local recipe creates `minemu-dev:local` with a `dev` user matching the
current host UID. It retains the image's non-conflicting default GID rather than
reusing host system-group IDs. Override the image name when needed:

```sh
IMAGE=minemu-dev:test just --justfile container/justfile build
```

Open a shell with the current repository mounted at `/workspace`:

```sh
just --justfile container/justfile shell
```

The build uses the repository root as its context. Docker automatically applies
`container/Dockerfile.dockerignore`, which excludes Git metadata, build outputs,
nested course repositories, common credential-file patterns, and files outside
the explicit emulator-source allowlist.

## Historical Assignment 1 Image

The Assignment 1 image contains `minemu` 0.1.0 and Platform ABI v1. It remains
published for `linux/amd64` and `linux/arm64` as:

```text
rtsang1/cs492-stevens:0.1.0
```

Pull and run the immutable multi-platform image:

```sh
docker pull rtsang1/cs492-stevens@sha256:9b9c8be5ccdadc046ad4577107e087aee2dad21b8fb6e081238833a70a2ef7a7
docker run --rm -it \
  --add-host host.docker.internal:host-gateway \
  --volume "$PWD:/workspace:Z" \
  --workdir /workspace \
  rtsang1/cs492-stevens@sha256:9b9c8be5ccdadc046ad4577107e087aee2dad21b8fb6e081238833a70a2ef7a7
```

The published image uses UID and GID 1000. On a Linux host with different IDs,
build the image locally with the supplied Just recipe before mounting a writable
workspace. The optional Dev Container workflow can instead update the remote
user automatically. The `:Z` mount option permits access on SELinux-enforcing
hosts.

The Docker Hub repository is public and supports unauthenticated pulls. Course
documentation pins the digest above because version and base-image tags can
move. Do not make a graded environment depend only on `latest`.

## Multi-Platform Publication

The container Justfile manages a reusable Buildx builder named
`minemu-multiarch`. `minemu-builder` and `opencode-builder` run natively on
`$BUILDPLATFORM` and cross-compile Rust/Unicorn (and fetch the target-arch
OpenCode binary) for `$TARGETARCH`, avoiding QEMU emulation of `rustc` or
Node.js. Both `arm64` and `amd64` images can therefore be built from one host
(e.g. Apple Silicon) or separately on native hosts.

Run the local smoke and repository checks before publishing:

```sh
just ci
just --justfile container/justfile smoke
```

### Architecture Images

Authenticate to Docker Hub as `rtsang1` with a narrowly scoped access token on
the build host:

```sh
docker login --username rtsang1
```

Build and push the ARM64 and AMD64 student images:

```sh
just --justfile container/justfile publish-platform arm64
just --justfile container/justfile publish-platform amd64
```

These commands derive the current version from the `minemu` package using
`cargo metadata` and push architecture-specific tags such as `:0.2.0-arm64`
and `:0.2.0-amd64`. The existing `build` and `smoke` recipes remain the fast
native-platform workflow.

### Manifest Publication

After both architecture-specific tags have been pushed, run this command from
either host to create the multi-platform version tag and update `latest`:

```sh
just --justfile container/justfile publish
```

The recipe verifies both source tags, creates one manifest list containing
`linux/amd64` and `linux/arm64`, applies both the workspace version and `latest`
tags, then inspects both references. Record the multi-architecture digest from
the inspection output. Do not put the Docker Hub access token in the command
line, Dockerfile, repository, or image.

Override the destination repository for a fork or another registry:

```sh
REPOSITORY=OWNER/REPOSITORY \
just --justfile container/justfile publish-platform arm64
REPOSITORY=OWNER/REPOSITORY \
just --justfile container/justfile publish-platform amd64
REPOSITORY=OWNER/REPOSITORY \
just --justfile container/justfile publish
```

## Optional Dev Container

Dev Container tooling is not required to build, run, or publish the image.
Editors and users that prefer it may use `container/devcontainer.json` through
the Dev Container CLI:

```sh
devcontainer up \
  --workspace-folder . \
  --config container/devcontainer.json
devcontainer exec \
  --workspace-folder . \
  --config container/devcontainer.json \
  zsh -l
```

Editors that require `.devcontainer/devcontainer.json` can use the same settings
while referencing `container/Dockerfile` with the repository root as build
context.
The configuration runs as `dev`, updates that user's UID for the host, and keeps
OpenCode configuration and authentication in named volumes rather than image
layers.

## Student Repository Check

Inside the container, a `minimum` checkout uses its normal build and test
workflow:

```sh
make clean
make
make image
make test-all HW=hw1
```

The HW1 and HW2 Make test workflows are implemented in `minimum-template` and
validated against the reference implementation.

## Autograder Base Image

The `grader` Dockerfile target is the base for Gradescope homework autograders.
It inherits from `gradescope/autograder-base:ubuntu-22.04` (`linux/amd64`,
preserving the Gradescope platform entrypoint and command) and adds `minemu`
(compiled on Debian bookworm with glibc <= 2.35 symbol compatibility for both
Debian trixie and Ubuntu 22.04), the ARM cross-toolchain, `make`, `just`,
Python 3 + `tomli` + `PyYAML`, and the `minemu_grade` runner
(`container/grader/`). It omits student editor tooling.

```sh
just --justfile container/justfile build grader   # tag minemu-grader:local (linux/amd64)
just --justfile container/justfile smoke grader   # grade conformance/ inside the image
just --justfile container/justfile grader-smoke-local ~/.cargo/targets/debug/minemu
```

A homework autograder image builds `FROM` this target and copies a
`grader.toml`, plus any hidden tests, to `/autograder/source` (without
replacing the base image entrypoint or command). Gradescope's harness invokes
`/autograder/run_autograder`, which:

1. runs the optional `[files]` `file_check` against the read-only submission
   (required files, `one_of` groups with image header checks, and `metadata.yml`
   YAML schema validation);
2. copies the submission into a scratch workspace (so `/autograder/submission`
   is never mutated) and applies each `[[overlay]]` (hidden tests);
3. runs the `[submission].build` commands; a failure scores every `[[test]]` 0
   and shows the build log (while preserving `file_check`'s actual result);
4. runs each `[[test]]` manifest with `minemu test --report-file` after its
   optional `setup` command;
5. writes `/autograder/results/results.json` with one Gradescope test per check.

Assignments with only `[files]` (such as HW0) do not require `[submission]` or
`[[test]]` entries.

A manifest earns its `points` when `minemu test` exits 0. With
`partial = true`, it earns a share proportional to the assertions that passed.
Each test's output lists every assertion as PASS or FAIL, followed by the end of
the UART output and the trace values. `visibility` is passed through to
Gradescope, e.g. `after_due_date` for hidden tests.

```toml
[files]
required = ["metadata.yml"]
one_of = [["host.png", "host.jpg"], ["build.png", "build.jpg"]]

[files.metadata]
hw = 0

[submission]
build = ["make clean", "make image"]

[[overlay]]
from = "hidden/hw1"          # relative to grader.toml
to = "tests/hidden/hw1"      # relative to the submission

[[test]]
name = "echo"
manifest = "tests/hw1/echo.toml"
points = 10
setup = "make -C tests/hw1 prepare-echo"
visibility = "visible"
```

See `container/grader/minemu_grade/grader.py` for every option and its default.

Publish the base image using the same `publish-platform` and `publish` recipes
with the `grader` target (`linux/amd64` only, matching Gradescope's runners):
run `publish-platform amd64 grader`, then `publish grader`, which tags
`$GRADER_REPOSITORY:<minemu version>` and `:latest` (default repository
`rtsang1/minemu-grader`). Homework Dockerfiles select it with
`--build-arg GRADER_IMAGE=rtsang1/minemu-grader:<version>`.

## Credentials And Host Access

The image definition does not add API keys, Git credentials, SSH keys, or a
Docker socket. Its allowlist-style build context also excludes common credential
file patterns. Maintainers must still inspect the build context before release.
Pass required credentials at runtime using a provider's login flow, a secret
store, or a narrowly scoped read-only secret mount. Do not add credentials with
Dockerfile `ARG`, `ENV`, or `COPY`, because those values may remain in image
layers or metadata.

The supplied shell and Dev Container commands map `host.docker.internal` to the
host gateway for optional local AI providers. Other `docker run` commands must
include the same `--add-host` option on Linux. The image does not expose or start
a provider by default.

See [AI-assisted development](ai-development.md) for the recommended OpenCode
setup.
