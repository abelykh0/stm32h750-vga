# DVK PDP-11 CPU integration seam

This note records the concrete boundary found in the vendored upstream
`vendor/simh/PDP11/pdp11_cpu.c`. The instruction decode and execution body
should remain upstream code. The embedded port should replace the simulator
services around it, not rewrite the PDP-11 opcodes.

## Execution loop

The interpreter entry point is `sim_instr()`, not `cpu_ex()`. Its main loop:

1. Restores the architectural state from the SIMH globals (`saved_PC`,
   `REGFILE`, `STACKFILE`, `PSW`, and the active register aliases).
2. Calls `build_dib_tab()` to construct the hosted Qbus device dispatch.
3. Enters `while (reason == 0)`, checks asynchronous events and
   `sim_interval`, then fetches and executes instructions.
4. Decrements `sim_interval` once per executed instruction.
5. When `sim_interval <= 0`, saves the architectural state, calls
   `sim_process_event()`, restores the state, and continues.
6. On exit, saves the architectural state back to the SIMH globals.

This is a useful slice boundary. A small embedded-only change at the
`sim_interval` expiration point can save state and yield to the firmware
foreground scheduler. The scheduler can then poll PS/2, service a pending KMD
read through FatFs, feed terminal output, and update the next instruction
budget. The next slice restores the saved CPU state. No opcode implementation
needs to change for bounded execution.

Do not call the SDMMC/FatFs service from `sim_process_event` if that path can
also be reached from an interrupt. The embedded yield callback must execute
only in the foreground. It must not mask interrupts or change LTDC/DMA2D
priorities.

## Memory and DMA

The CPU exports `uint16 *M`, the physical memory array. The memory access
macros `RdMemW/B` and `WrMemW/B` index it using physical byte addresses.
The CPU's `PReadW/PReadB/PWriteW/PWriteB` functions first test
`ADDR_IS_MEM(pa)`; otherwise they dispatch into the Qbus I/O page.

KMD DMA is not a virtual CPU memory access. It must use the physical memory
array and the configured physical memory size, without calling `relocR` or
`relocW`. A narrow C bridge can expose checked physical word reads and byte
writes over `M` to the Rust `KmdMemory` implementation. The bridge must
check the full byte range before copying and must not expose the raw pointer to
untrusted Rust code.

The configured DVK-2 memory size is 56 KiB. `src/dvk_cpu_ram.rs` now owns a
56 KiB `uint16` backing array in a dedicated `.sram1` linker section. The
section is `NOLOAD`, and firmware explicitly clears it during startup before
any peripheral or CPU service begins. The C ABI declaration is in
`pdp11_embedded_memory.h`; the embedded CPU port will assign `M` to
`pdp11_embedded_ram` instead of calling hosted `calloc()`. SRAM2 and SRAM3
remain unallocated for future use.

## Qbus dispatch and interrupts

The CPU source calls external `iopageR()` and `iopageW()` functions for
physical I/O-page accesses. These are the natural insertion points for a small
firmware dispatcher that routes the KMD's four-byte register window and later
the console registers. It is not necessary to bring in the complete SIMH
device table or hosted auto-configuration framework.

The vendored generic SIMH KMD uses `IOBA_AUTO` and `VEC_AUTO`, but a
DVK-specific SIMH implementation provides a fixed map:
`IOBA_KMD = IOPAGEBASE + 012140` and `VEC_KMD = 0170`, with KMD at IPL 5.
The firmware uses that DVK-specific mapping: absolute physical base
`017772140`, CR at offset 0, DR at offset 2, and interrupt vector `0170`.
This mapping is sourced from Serge Vakulenko's DVK SIMH implementation
(`bk/simh-dvk/pdp11_defs.h` and `bk/simh-dvk/pdp11_kmd.c`), rather than
from the generic auto-configured DIB. The source's KMD interrupt slot differs
from the generic vendored SIMH table, but the embedded bridge needs only IPL
and vector, so it does not reuse either source-slot number.

The CPU source also calls `calc_ints()` and `get_vector()` to select
interrupts. These functions depend on SIMH's device interrupt tables. For the
embedded port, retain the CPU's architectural trap/interrupt entry sequence
but replace the request selection with a small platform interrupt interface
that supplies the pending level and vector. KMD's request remains level
sensitive: it is asserted while both IE and DONE are set.

## Hosted dependencies still to isolate

`sim_instr()` currently depends on SIMH facilities outside the instruction
engine, including `build_dib_tab`, `sim_process_event`, breakpoint checks,
history support, and the hosted interrupt selection functions. Some of these
can be compiled out for firmware; the memory, I/O dispatch, and interrupt
interfaces need embedded replacements.

The source is not yet compiled by Cargo. Do not add a broad SIMH SCP port or
copy the complete host-side device table just to get the interpreter building.
First isolate the event-yield, physical-memory, Qbus I/O, and interrupt seams;
then add the C build and resolve remaining compile-time dependencies.

## Bounded embedded CPU-cycle slices

`pdp11_cpu.c` has an embedded-only bounded-slice path. The firmware calls
`pdp11_embedded_set_cycle_budget(n)` before `sim_instr()`. Each fetched
instruction subtracts its estimated К1801ВМ2 guest-cycle cost; the CPU commits
`PSW`, the active register bank, stack pointer, and `saved_PC`, then returns
`SCPE_OK` when the cycle budget expires. The hosted SIMH path still decrements
its normal instruction interval once per instruction.

The Rust scheduler budgets 512 guest cycles per slice and paces them against
the DVK-3's 8-MHz clock using DWT at 480 MHz (60 DWT cycles per guest cycle).
The short slices allow PS/2, KMD/FatFs, and terminal service between CPU runs.
An instruction can carry the slice slightly past its budget; it is never split
mid-instruction.

The current estimator follows eCat3's standard DVK-3 `legacy` timing profile
(`reply_delay=2`), not its optional `timing=vm2` bus-microcode simulator.
It uses DATI=9, DATO=12, DATIO=17 clocks and the same addressing-mode costs.
Double-operand instructions also include eCat3's internal operand overhead:
3 clocks for a memory source (`C_SRC_MEM`) and 5 for a memory destination
(`C_DST_MEM`). Register operands incur neither penalty. The optional eCat3
`vm2` mode instead models individual bus strobes, prefetch/refetch behavior,
and the actual memory device's reply/wait timing; it is not enabled by the
standard DVK-3 benchmark configuration.

For the embedded build, `sim_instr()` also skips `build_dib_tab()`, asynchronous
host event polling, breakpoint checks, and the hosted PC-queue/register-display
updates. This avoids the `pcq_r` dereference: embedded reset intentionally does
not initialize the hosted register descriptor.

This is not yet a complete embedded CPU port. The embedded
`calc_ints()`/`get_vector()` bridge and bounded WAIT behavior are implemented,
but the CPU C translation unit is not yet compiled by Cargo. No firmware build
or execution test has been performed.

## Physical-memory bridge added

The checked bridge ABI is in `vendor/simh/embedded/pdp11_embedded_memory.h`,
with its implementation fragment in
`vendor/simh/embedded/pdp11_embedded_memory.inc`. The fragment is intended to
be included from `pdp11_cpu.c` after the upstream CPU definitions are
available; it uses the existing `M`, `MEMSIZE`, `ADDR_IS_MEM`, `RdMemW`,
and `WrMemB` definitions. It provides:

- `pdp11_embedded_memory_size()`
- `pdp11_embedded_read_word()`
- `pdp11_embedded_write_bytes()`

The byte-write routine validates the complete range before modifying RAM, so
an invalid request cannot leave a partial DMA write. The word-read routine
requires an even physical address and two bytes within configured RAM.

The Rust wrapper is in `src/dvk_cpu_memory.rs`. It implements the existing
`KmdMemory` trait and confines unsafe FFI calls to that adapter. It is not
declared in `main.rs` yet, because the C bridge symbols are not linkable until
the CPU C translation unit is integrated.

`pdp11_cpu.c` now has a narrowly guarded `PDP11_EMBEDDED` path. In that build,
`cpu_model` defaults to `MOD_DVK3`, `cpu_unit.capac` defaults to 56 KiB, and
`cpu_reset()` assigns `M` to `pdp11_embedded_ram` instead of calling `calloc()`.
The embedded reset path also skips SCP-only character setup, breakpoint setup,
`auto_config()`, register-display lookup, and `build_dib_tab()`; Qbus dispatch
will be supplied by the firmware. The non-embedded SIMH path is unchanged. The
checked memory bridge fragment is included only for the embedded build, after
the CPU memory globals and `cpu_unit` are defined. Define `PDP11_EMBEDDED`
when compiling this source.

This only resolves the CPU's main RAM allocation. The rest of `pdp11_cpu.c`
still has hosted SIMH dependencies (event processing, device-table setup,
breakpoints, and optional history); it is not yet compiled or linked by Cargo.


## Embedded interrupt and WAIT behavior

The embedded CPU build now supplies its own `calc_ints()` and `get_vector()`
implementations instead of depending on SIMH's device interrupt tables. The
platform publishes one pending device request with
`pdp11_embedded_set_interrupt(priority_level, vector)` and clears it with
`pdp11_embedded_clear_interrupt()`. The CPU asserts its normal PDP-11 interrupt
trap when the published level exceeds the current PSW IPL. On interrupt entry,
`get_vector()` returns the supplied vector and acknowledges that published
request. The platform must republish a still-active device request after the
CPU slice; this keeps device state authoritative and avoids doing device work
inside the interpreter.

This is deliberately a single-pending-source bridge for the first device
integration. It does not yet arbitrate multiple simultaneous devices. The KMD
controller's upstream interrupt class identifies IPL 5 / source slot 28, but
is not a vector. The actual KMD vector must be assigned in the embedded Qbus
map and passed by the platform; no vector is guessed here.

The PDP-11 `WAIT` instruction no longer calls SIMH `sim_idle()` in the embedded
build. It remains in wait state and consumes only the current bounded
instruction slice, returning to the foreground scheduler at the next budget
boundary. The scheduler can then service devices and publish interrupts. The
hosted SIMH `sim_idle()` behavior is unchanged.

These changes are source-level integration seams only. The C file is still not
compiled by Cargo, the Rust platform does not yet publish KMD interrupts, and
there has been no firmware build or hardware test. The interrupt bridge must
be extended to a priority/vector arbiter before enabling more than one
interrupting peripheral.


## Embedded Qbus dispatcher

The PDP-11 physical I/O page is the 8 KiB range beginning at octal
`017760000` (`IOPAGEBASE`). The CPU passes the full physical address to
`iopageR(data, addr, access)` and `iopageW(data, addr, access)`; the address
is not reduced to an offset before dispatch. SIMH access values are
`READ=0`, `WRITE=2`, and `WRITEB=4`.

The first Rust dispatcher is in `src/dvk_qbus.rs`. It owns a KMD register
model and provides both a DVK-2 map constructor and a configurable constructor.
The verified DVK-2 base is `IOPAGEBASE + 012140` (absolute physical
`017772140`); the four-byte window is CR at offset 0 and DR at offset 2.
The configurable constructor validates that any supplied window is aligned
and wholly inside the physical I/O page.

Register selection follows the upstream `kmd_rd`/`kmd_wr` callbacks:
address bit 1 selects CR or DR; address bit 0 and the access width are not
used to select a different register or byte lane. A read returns the complete
16-bit register. Both word and byte writes are passed to the selected register
as the supplied value, matching the upstream callback behavior.

The module is declared but not instantiated. The DVK-specific fixed vector is
`0170` at IPL 5. The next wiring step is to add the actual
`iopageR`/`iopageW` C ABI shims once the C translation unit is being
compiled, instantiate this map, and connect foreground KMD service and
interrupt publication.


## Rust Qbus ABI shim

`src/dvk_qbus.rs` now exports the two C ABI symbols expected by the CPU
translation unit:

- `iopageR(int32_t *data, uint32_t address, int32_t access)`
- `iopageW(int32_t data, uint32_t address, int32_t access)`

They preserve the SIMH status convention: `SCPE_OK = 0` and
`SCPE_NXM = 64`. The read shim validates the output pointer, dispatches the
full physical address, and writes the 16-bit register value to the output
slot. The write shim dispatches word and byte writes to the KMD model. The CPU
itself performs the byte-lane extraction for `PReadB`, so the register
callback returns the full register value for either byte lane.

These Rust functions replace the hosted `iopageR`/`iopageW` implementation
from `pdp11_io_lib.c`; do not compile that hosted implementation alongside
them. The rest of the SIMH I/O library (dynamic DIB tables, autoconfiguration,
host logging, and hosted device tables) is not needed for this fixed embedded
map.

The KMD register state is a single static instance accessed synchronously by
the foreground CPU interpreter. It is not an ISR API and is not safe for
concurrent calls. The write shim only queues controller work; SDMMC/FatFs
remains a separate foreground service operation.

The Qbus module also exposes scheduler-facing Rust functions:
`service_foreground(memory, disks)` executes one queued KMD operation, and
`pending_interrupt()` samples the controller's current IPL/vector request.
The intended main-loop order is:

1. Execute one bounded PDP-11 instruction slice.
2. Service one queued KMD request in foreground (SDMMC/FatFs may block here,
   but never in the CPU interpreter or an ISR).
3. Sample `pending_interrupt()` and publish the returned IPL/vector to
   `pdp11_embedded_set_interrupt()`; clear the CPU-side sample when it
   returns `None`.
4. Repeat without delaying or changing LTDC/DMA2D interrupt cadence.

The interrupt must be republished after each slice while KMD remains
interrupt-pending, because the CPU bridge acknowledges the published sample
when it obtains the vector. These scheduler functions are prepared but are
not called from `main.rs` yet; CPU execution and its C symbols are not linked.


## C build dependency audit

The remaining header, SCP descriptor, model-table, and link dependencies are
listed in [dvk-cpu-build-boundary.md](dvk-cpu-build-boundary.md). Use that
audit as the checklist for the embedded compatibility header and C build;
do not add the hosted SIMH runtime or I/O library as a shortcut.


The embedded C compatibility header and initial fixed-model source guards are documented in [dvk-cpu-build-boundary.md](dvk-cpu-build-boundary.md). `build.rs` compiles `vendor/simh/PDP11/pdp11_cpu.c` into the firmware through the `cc` crate; the hosted SIMH SCP and device runtime remain excluded.

## DVK-3 К1801ВМ2 cycle accounting

The embedded timing estimator follows eCat3's legacy К1801ВМ2 bus model with
`reply_delay=2`: DATI = 9 cycles, DATO = 12, and DATIO = 17. Addressing-mode
overheads are 0, 0, 0, 9, 1, 10, 9, and 18 cycles for modes 0 through 7.
Register ALU work adds one cycle. The EIS internal costs are 85 cycles for MUL
and 117 for DIV, in addition to instruction fetch and operand access.

The SPEED.SAV register benchmarks therefore receive these estimated costs:

| Instruction | Guest cycles | Ideal rate at 8 MHz |
|---|---:|---:|
| MOV register,register | 10 | 800 kops/s |
| MOV register,memory | 22 | 364 kops/s |
| MUL register,register | 94 | 85 kops/s |
| DIV register,register | 126 | 63.5 kops/s |

These are close to eCat3's recorded DVK-3 measurements (786, 361, 85, and
63 kops/s respectively), without assigning a separate throttle to each opcode.
The common double-operand, single-operand, branch, SOB, and EIS paths are
classified explicitly. Less common instructions and variable-count shifts
still use approximate costs; validate those with additional guest benchmarks
before treating the estimator as cycle-accurate.

## Original DVK SIMH timing model

The original DVK SIMH implementation does **not** time individual PDP-11
opcodes with a К1801ВМ1 cycle-count table. The CPU interpreter decrements
`sim_interval` once per retired instruction. SIMH's event queue schedules
device service in that instruction-time domain; the runtime clock calibration
adjusts event intervals against elapsed host time.

The original line clock is the KW11L-compatible `CLK` device:

- Default frequency: 60 ticks/second.
- Initial event delay: 16,667 SIMH time units (the 1-MIPS baseline).
- Service: set DONE, post the clock interrupt when IE is set or the CPU model
  forces clock interrupts, calibrate with `sim_rtcn_calb(60, TMR_CLK)`, and
  schedule the next event.
- Interrupt: IPL 6, vector `0100`.

The DVK-2-specific detail is important: `CPUT_DVK2` is not included in
`HAS_LTCR` or `HAS_LTCM`. Consequently, the original `clk_reset()` sets both
`clk_fie` and `clk_fnxm`. The clock interrupt is therefore forced even
without IE, while reads and writes to the nominal CSR at
`IOPAGEBASE + 017546` return NXM. The CSR is **not** a usable DVK-2 register.
The original clock acknowledge routine clears DONE only for the 11/24 model,
not for DVK-2; interrupt requests are serviced as periodic events.

The embedded port now mirrors the observable DVK-2 behavior at the platform
boundary:

- DWT schedules one clock event every 8,000,000 core cycles (60 Hz at 480 MHz).
- The event posts IPL 6 / vector `0100`, ahead of KMD IPL 5 and DL11 IPL 4.
- The pending event is held in one shared Rust `static AtomicBool`; it must
  not be a `const`, which would not provide shared interrupt state.
- The CPU's embedded `get_vector()` calls
  `pdp11_embedded_interrupt_ack()`; Rust clears the pending clock event there.
- If the CPU masks the interrupt, the pending event remains asserted until it
  can be accepted. Multiple elapsed ticks coalesce into one pending request,
  rather than generating a burst after a long foreground stall.
- A CPU/device reset clears the pending event and restarts the first 60-Hz
  interval, matching the original clock device's reset scheduling.
- The nominal clock CSR remains unmapped and therefore returns NXM, matching
  the original DVK-2 model.

This is a source-level port of the original 60-Hz clock behavior, not a full
SIMH event-queue port. `build.rs` compiles the C CPU interpreter into the Cargo
firmware, but the clock changes and C-to-Rust acknowledgement path have not
yet been build- or hardware-validated. A Rust unit test now covers clock
priority over KMD and reset clearing; it has not yet been run.


## DL11 terminal input receiver compatibility

The embedded receiver at `IOPAGEBASE + 017560` / `017562` now follows
the original DVK SIMH `tti_rd()`, `tti_wr()`, and `tti_svc()` behavior:

- Register selection uses address bit 1, so odd-byte addresses alias the
  corresponding CSR or buffer register. Reads return the complete 16-bit
  register value; the CPU performs byte-lane extraction.
- Reading RBUF returns the low eight-bit character and clears DONE. The
  pending TTI interrupt is derived from DONE and IE, so it clears with DONE.
- CSR writes update only IE. An odd-address CSR write is accepted but ignored.
  Writes to RBUF are accepted as no-ops, matching `tti_wr()`.
- The default input mode is SIMH's 7B mode: the high bit is cleared before a
  character reaches RBUF. The original SIMH `UC` and `8B` selectable modes
  are not exposed by this fixed embedded console yet.
- TTI input polling follows the 60-Hz terminal service cadence, matching
  the original default `KBD_WAIT(tti_unit.wait, tmr_poll)` behavior when the
  TTI unit wait is zero. Each service poll transfers at most one queued host
  event into the one-byte holding register.
- As in `tti_svc()`, an unread DONE character is retained for 500 ms; after
  that, a later poll may replace it. Reading RBUF clears DONE and the interrupt
  request, while preserving the last data byte in BUF.

The physical PS/2 event queue is only the host-input staging mechanism; the
guest-visible one-byte TTI holding register, DONE/IE state, interrupt request,
and poll cadence follow the original device model. The queue can therefore
hold several host events between polls, but the guest sees only one character
per service poll.

A Rust unit test covers odd-address aliases, byte-write behavior, default 7B
conversion, read-to-clear DONE, ignored RBUF writes, and replacement of an
unread character. These changes are source-level only; no firmware build or
hardware test has yet been performed.
