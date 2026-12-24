# Changelog

All notable changes to `minemu` are documented in this file.

## 0.2.6 - 2026-12-24

### Fixed

- Flush Unicorn's JIT translation-block cache alongside the TLB on `TLBIALL`
  and MMU enable/disable transitions, preventing stale code execution when a
  guest kernel loads new code into a recycled physical frame via a different
  virtual alias (such as the high-half direct map) and remaps it at a
  previously executed user VA.

### Changed

- Container images are based on Debian trixie (previously bookworm), so the
  student and grader toolchain is `arm-none-eabi-gcc` 14.2.1, the compiler
  that reproduces the template's canonical Boot ROM.

## 0.2.5 - 2026-11-14

### Added

- `minemu test --report json` and `--report-file PATH`: a structured report of
  every assertion with expected and actual values, the captured UART output,
  and trace values.
- Assertions `uart0_equals`/`uart1_equals`, `uart0_not_contains`/
  `uart1_not_contains`, and `trace_contains` (ordered subsequence).
- Autograder base image (`grader` Dockerfile target) with the `minemu_grade`
  runner, which builds a submission, runs `minemu test` manifests, and writes
  Gradescope results with per-assertion feedback and optional partial credit.

### Changed

- `minemu test` evaluates every assertion instead of stopping at the first
  failure, and a failing test prints each failure plus the end of the captured
  UART output and the trace values.
- `minemu test` exit status: 1 for failed assertions, 2 for manifest, setup, or
  emulator runtime errors (previously 1 for everything). An emulator runtime
  failure is now reported as an error rather than an assertion failure.

## 0.2.4 - 2026-11-13

### Changed

- Guest conformance tests moved from the `minimum-tests` fork into the
  self-contained `conformance/` suite, which owns its reference Boot ROM and
  kernel runtime and no longer depends on the student template.

### Fixed

- Guest-visible timing no longer depends on `instruction_batch`. Device
  deadlines are scheduled from the issuing instruction's tick, polled device
  state advances between instructions, IRQs are taken at the first eligible
  instruction boundary, and trace events carry their own retire tick.
- A fetch fault after other instructions in the same batch no longer drops one
  of their ticks.
- Prefetch aborts report the faulting instruction address in DFAR rather than
  its page base.
- Invalid MMIO accesses through the MMU report the faulting virtual address in
  DFAR rather than the physical one.
- Trace writes from an instruction that faults are discarded.
- Inspecting virtual memory no longer overwrites DFSR/DFAR, sets PTE Accessed
  bits, or fills the guest TLB.
- Code overwritten by a block read is retranslated instead of running stale.
- Changing SCTLR.M discards cached translations, so the documented MMU enable
  sequence translates every address through the page tables
  (MINEMU-MMU1-CP15-003 clarified).
- Backend failures report the underlying Unicorn error instead of `ARG`, and
  runtime failures report their cause instead of `runtime setup failed`.
- The execution deadline fires once and, with scheduled UART input, is re-armed
  on reset. Resuming or resetting clears the previously published error.
- TUI: console scrolling follows wrapped lines, `gg`/`G` and `w`/`e` scroll as
  documented, large disassembly counts saturate, and the help table matches
  the command parser.

## 0.2.3 - 2026-09-26

### Added

- Headless `cpu_mode` assertions over the paused A32 execution snapshot.
- Student HW2 fixtures for user-mode `ioctl`, RNG, TRACE, and `msh` behavior.

## 0.2.1 - 2026-09-23

### Added

- Support for software breakpoint instruction `bkpt`

### Fixed

- TUI mouse click behaviors when focusing in console insert mode and the
  active area for changing views

## 0.2.0 - 2026-09-10

### Added

- Two selectable block-media units on the existing serialized controller.
- Explicit unit-0 and unit-1 CLI and headless-manifest media paths.
- Unit-aware persisted-media assertions and per-unit TUI inspection.

### Changed

- Extended the guest block ABI with the `UNIT` register and Invalid Unit error.
- Published the two-unit device contract as Platform ABI v2 while retaining the
  Boot ABI and system-image wire format at version 1.
- Added a supplied synchronous guest block interface for filesystem and swap use.

## 0.1.1 - 2026-09-09

### Added

- Mouse selection for the runtime and inspect tabs and their visible panes.
- Immediate local echo of keyboard and pasted UART input in the TUI console.

### Fixed

- Declared Ninja as a container build dependency for Unicorn on ARM64.
- Replaced emulated multi-platform publication with native architecture builds
  and manifest assembly.
