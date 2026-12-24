# Course Foundations And Release Plan

## Status

`minemu` 0.2.6 provides the Platform ABI v2 emulator (including the two-unit
block controller), headless multi-assertion and JSON test reporting, the
self-contained `conformance/` suite, and the Debian trixie student and
autograder container images (`minemu_grade`).

The redesigned seven-assignment `minimum` course (`minimum-template` and
`minimum-rtsang`) uses clean layer ownership (`platform/`, `lib/`, `include/`,
`user/{include,lib}/` supplied; `kernel/` and `user/prog/` student-owned) and
defers virtual memory and user mode until HW5:

- **HW1–HW7** are all implemented across `minimum-template` branches (`main`/`hw1`
  through `hw7`), reference solutions (`sol-hw1`..`sol-hw7`), docstring tests
  (`make doctest` / `make doctest-run`), and Gradescope autograders
  (`staff/autograders/hw1`..`hw7`):
  - **HW1:** console & interrupts (`main`/`hw1`)
  - **HW2:** syscalls, unified Linux-style `struct task`, POSIX wait status, user-API `msh` (`hw2`)
  - **HW3:** preemptive round-robin scheduling, SysTick timer, wait queues, idle thread, internal `kthread`s (`hw3`)
  - **HW4:** sleeping sync primitives, refcounted FDs/pipes, user semaphores, POSIX-style `pthread`s (`hw4`)
  - **HW5:** two-level page tables (`kernel/vm/aspace.c`), standalone user ELFs, `svc #0`, page-validated uaccess, `fork`/`execv`, user-mode pthreads (`hw5`)
  - **HW6:** swap device on block unit 1, `sbrk`, lazy stacks, `vm_fault` + Clock second-chance replacement (`kernel/vm/pager.c`), faulting uaccess (`hw6`)
  - **HW7:** `MINF` filesystem on block unit 0 (`kernel/fs/fs.c`), write-back block cache, `mkfs.py`, direct + single-indirect blocks, nested directories, POSIX deferred unlink reclamation, per-process `cwd`, and `msh` filesystem commands (`hw7`)
- **Remaining course work:** write the student Typst handouts for HW1–HW7 under
  `minimum-rtsang/staff/handouts/`.

## Remaining Emulator And Release Work

### Block Persistence Follow-Up

- Add explicit runtime tests for unit-1 flush failure, two simultaneous flush
  failures, first-error ordering, and terminal-failure persistence.
- Record one manual TUI exercise attaching, modifying, pausing, resetting, and
  shutting down two distinct media files.

### Release Engineering

- Publish native `linux/amd64` and `linux/arm64` student and grader images
  containing `minemu` 0.2.6 and Platform ABI v2.
- Assemble the multi-platform version tag and smoke-test its immutable digest.
- Maintain a representative throughput floor of 100,000 strict instructions
  per second.

The published Assignment 1 image remains an immutable historical `minemu` 0.1.0
and Platform ABI v1 artifact. Do not retag that digest as the ABI-v2 image.

## Validation

```sh
just ci
make -C minimum-rtsang clean image
make -C minimum-rtsang test-all HW=hw1
make -C minimum-rtsang test-all HW=hw2
make -C minimum-rtsang test-all HW=hw3
make -C minimum-rtsang test-all HW=hw4
make -C minimum-rtsang test-all HW=hw5
make -C minimum-rtsang test-all HW=hw6
make -C minimum-rtsang test-all HW=hw7
make -C minimum-rtsang doctest-run
git diff --check
```
