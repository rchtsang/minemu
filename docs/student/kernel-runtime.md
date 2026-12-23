# Supplied Kernel Runtime

> **Status: Informative.** This documents the exception stubs shipped by
> `minimum-template`. The machine contract ends at the architectural state
> transition in
> [Exceptions and MMU ABI v1](../platform/exceptions-and-mmu-v1.md).

## Vector Stubs

The supplied vector table (`platform/vectors.S`) places eight A32 branch
instructions at VBAR. Reset and FIQ route to fail-stop handlers; UND, SVC,
prefetch abort, data abort, and IRQ route to assembly stubs.

The synchronous stubs pass these template exception IDs (`<platform/trap.h>`):

| Exception | Constant | Value |
|---|---|---:|
| Undefined instruction | `TRAP_UNDEFINED` | `-4` |
| Supervisor call | `TRAP_SVC` | `-3` |
| Prefetch abort | `TRAP_PREFETCH_ABORT` | `-2` |
| Data abort | `TRAP_DATA_ABORT` | `-1` |

These numbers are a convention between the supplied assembly and C runtime,
not values written by the machine.

## Trap Frame And Synchronous Exceptions

Every synchronous exception stub (`UND`, `SVC`, prefetch abort, data abort)
transitions onto the current SVC-mode kernel stack (`srsdb sp!, #0x13` +
`cps #0x13`), saves an 88-byte `struct trap_frame` (`<platform/trap.h>`)
containing `r0`–`r12`, `return_lr`, `spsr`, `exception_id`, `fault_pc`, `dfsr`,
`dfar`, and banked user `sp`/`lr`, and calls its C handler:

- Undefined instruction: `platform_exception(frame)` (panics and halts).
- Supervisor call (`SVC`): `svc_handler(frame)` (weak default in `lib/stubs.c`
  calls `platform_exception()`; overridden in HW5).
- Prefetch/data abort: `abort_handler(frame)` (weak default in `lib/stubs.c`
  calls `platform_exception()`; overridden in HW5/HW6).

If `svc_handler()` or `abort_handler()` returns, the stub branches to
`trap_return(frame)`, which atomically restores `r0`–`r12`, banked user
`sp`/`lr`, `PC`, and `CPSR`. Because aborts run on the faulting task's own SVC
kernel stack, HW6 demand-paging swap I/O can safely yield, block, or be
preempted.

## IRQ Flow

On an IRQ, `platform_irq_entry` subtracts 4 from `lr_irq`, saves the return PC
and SPSR onto the current SVC-mode stack (`srsdb sp!, #0x13`), switches to SVC
mode (`cps #0x13`), saves the caller-saved registers and `lr_svc`, aligns the
stack, calls the student-implemented `void irq_handler(void)`
(`<kernel/irq.h>`) with IRQs masked, and then calls `sched_preempt_pending()`
(weak no-op in `lib/stubs.c` until HW3). When both return, the stub restores
the saved registers and executes `rfeia sp!`.

Because the IRQ frame lives on the interrupted thread's own SVC kernel stack,
later homeworks can perform a normal context switch from the IRQ return path.

A completed `irq_handler()` follows this policy:

1. Read `INTC->claim` (`<platform/intc.h>`).
2. Stop when `CLAIM` returns `IRQ_NONE`.
3. Dispatch the returned source ID to the corresponding driver (for example,
   `console_irq()` for `IRQ_UART0`), acknowledging the peripheral so its level
   can deassert.
4. Write the same source ID to `INTC->eoi`.
5. Repeat until `CLAIM` reports `IRQ_NONE`.

The claim/EOI and peripheral-level semantics are normative; the assembly wrapper
and `irq_handler(void)` boundary are supplied template policy.
