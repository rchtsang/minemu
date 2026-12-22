# Template Memory Layout

> **Status: Informative.** This describes the supplied `minimum-template`, not a
> platform requirement. Alternative kernels may choose different page-table,
> stack, and temporary-mapping locations while satisfying the normative
> [platform specifications](../platform/abi-v2.md).

## Bootstrap Tables

The reference linker script (`platform/kernel.ld`) and bootstrap
(`platform/boot.S`) use this physical RAM layout:

| Half-open PA range | Purpose |
|---|---|
| `[0x4000_6000, 0x4000_7000)` | Firmware stack workspace reserved by the boot ABI |
| `[0x4000_7000, 0x4000_7040)` | Boot-info record reserved by the boot ABI |
| `0x4000_8000` | Required physical bootstrap entry |
| `[0x4001_0000, 0x4001_1000)` | Initial page directory |
| `[0x4001_1000, 0x4001_2000)` | Temporary bootstrap identity-map page table (unmapped in `bootstrap_high`) |
| `[0x4001_2000, 0x4002_2000)` | Sixteen RAM direct-map page tables (`VA 0xc000_0000..0xc400_0000`) |
| `[0x4002_2000, 0x4002_3000)` | High-half MMIO page table (`VA 0xf000_0000..0xf001_0000`, supervisor RW, NX) |
| `[0x4002_3000, 0x4002_7000)` | Four System ROM page tables (`VA 0xc800_0000..0xc900_0000`, supervisor RO, NX) |
| `0x4003_0000` | Kernel image load base (`VA 0xc003_0000`) |

The bootstrap temporarily identity-maps low RAM (`0x4000_0000`) to survive
enabling translation, installs all fixed high-half kernel mappings (RAM direct
map at `0xc000_0000`, read-only System ROM at `0xc800_0000`, and supervisor
MMIO at `0xf000_0000`), jumps to `bootstrap_high`, and immediately clears the
temporary identity PDE followed by TLBIALL. Before `kernel_main` starts, the
entire lower half (`0x0000_0000..0x7fff_ffff`) is unmapped.

Only the resulting RAM direct map and the ordering required by the boot/MMU ABI
are normative. The table locations and high-half MMIO/ROM layout above are
replaceable template policy.

## Kernel Stacks

The supplied runtime allocates downward-growing 4-KiB boot stacks for SVC, IRQ,
ABT, and UND modes in `.stacks` at high virtual addresses, and carves a pool of
8-KiB per-thread kernel stacks (`lib/kstack.c`) immediately above `__kernel_end`.
Their placement and size are implementation policy. Kernels may replace them,
provided valid banked SP values exist before the corresponding exception can be
delivered.

## Build-Derived Addresses

The template build derives its physical bootstrap address and high kernel
entry from linker symbols and packages them into the system image. Do not infer
platform-wide section ordering or page-table locations from the reference
linker script.
