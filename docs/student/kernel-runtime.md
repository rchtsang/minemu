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

## Trap Frame

The synchronous exception stubs save a `struct trap_frame` (`<platform/trap.h>`)
containing `r0`–`r12`, `return_lr`, `spsr`, `exception_id`, `fault_pc`, `dfsr`,
`dfar`, and banked user `sp`/`lr`, then call `platform_exception()`, which
reports the fault on UART0 and halts via `panic()`. Later homework branches
route SVC and user aborts to student-implemented handlers.

## IRQ Flow

On an IRQ, `platform_irq_entry` subtracts 4 from `lr_irq`, saves the return PC
and SPSR onto the current SVC-mode stack (`srsdb sp!, #0x13`), switches to SVC
mode (`cps #0x13`), saves the caller-saved registers and `lr_svc`, aligns the
stack, and calls the student-implemented `void irq_handler(void)`
(`<kernel/irq.h>`) with IRQs masked. When `irq_handler()` returns, the stub
restores the saved registers and executes `rfeia sp!`.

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
