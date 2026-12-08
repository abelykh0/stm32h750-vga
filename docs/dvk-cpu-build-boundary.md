# Embedded PDP-11 C build boundary audit

This audit covers the current `dvk` branch and the vendored
`vendor/simh/PDP11/pdp11_cpu.c`. It is a source-level dependency audit, not
a successful compile. No C compiler or Cargo build has been run for this
translation unit.

## Conclusion

Do not compile `pdp11_cpu.c` against the hosted `sim_defs.h` unchanged.
The file combines three concerns:

1. The architectural CPU state, memory-management logic, trap entry, and
   instruction interpreter that should be retained.
2. SIMH device descriptors and debugger/history/examine/deposit support that
   are not part of the embedded runtime.
3. SCP/event-loop integration that must be replaced by the firmware scheduler.

The smallest maintainable route is an embedded compatibility header plus
narrow `#if !defined(PDP11_EMBEDDED)` guards around host-only sections. Keep
the instruction decode and execution body intact wherever possible. Do not
copy the hosted SCP, device table, or I/O library into the firmware.

## Header boundary

`pdp11_defs.h` currently includes `sim_defs.h` and `setjmp.h`. The hosted
`sim_defs.h` includes `stdlib.h`, `stdio.h`, `stdarg.h`, `string.h`,
`errno.h`, `limits.h`, and `ctype.h`, and then declares the broad SIMH SCP
types and APIs. This is not an acceptable dependency for the embedded CPU
boundary.

The embedded header only needs the C integer aliases and a small status/type
surface used by the CPU core, plus the architectural constants from
`pdp11_defs.h`. At minimum, audit and supply:

- `int8/uint8/int16/uint16/int32/uint32`, `t_stat`, `t_bool`,
  `t_addr`, `t_value`, and `t_svalue`.
- SIMH status constants actually used by retained code (at least
  `SCPE_OK`; add others only if the corresponding code remains compiled).
- `CONST`, `TRUE/FALSE`, and any required integer/bit utility macros.
- The standard `setjmp.h` interface. The interpreter uses `setjmp` and
  `longjmp` for precise PDP-11 memory-management aborts; this is not an SCP
  dependency and should not be removed casually.

The embedded path should not include stdio, file, process, terminal, regex,
or hosted OS facilities.

## CPU source sections to separate

### Keep

- CPU architectural globals: `REGFILE`, `STACKFILE`, `saved_PC`, `R`,
  `PSW`, mode/condition-code state, MMU registers, trap state, and the
  configured physical-memory pointer `M`.
- Address relocation and memory-management functions used by instruction
  execution.
- Physical memory access and Qbus dispatch paths.
- The PDP-11 instruction fetch/decode/execute loop and architectural trap
  entry sequence.
- Embedded bounded-slice, WAIT-yield, and interrupt-bridge code already
  guarded by `PDP11_EMBEDDED`.
- The checked physical-memory bridge fragment.

### Compile out or isolate

- The `REG cpu_reg[]`, `MTAB cpu_mod[]`, breakpoint type table, and
  `DEVICE cpu_dev` descriptors. These require SIMH's `REG`, `UNIT`,
  `DEVICE`, `MTAB`, `BITFIELD`, and descriptor initializer macros.
- SCP examine/deposit, register-display, history, virtual-address display,
  breakpoint, and command/control callbacks near the end of the file.
- `sim_vm_pc_value` registration and all other hosted VM callback
  registration.
- Hosted reset setup: `sim_set_pchar`, breakpoint defaults/types,
  `sim_vm_is_subroutine_call`, `auto_config`, `find_reg`,
  `set_r_display`, and `build_dib_tab`.
- Hosted event handling: `AIO_CHECK_EVENT`, `sim_process_event`, and
  `sim_idle`. The bounded embedded path already avoids these runtime calls.
- Instruction-history capture and disassembly support if history is not an
  explicit embedded feature. Merely keeping `hst_lnt == 0` is insufficient:
  the history block still introduces compile/link dependencies.
- CPU configuration and model-setting command tables. The embedded target is
  fixed to DVK-2 with 56 KiB RAM.

The current embedded `sim_instr()` still assigns
`sim_vm_pc_value = &pdp11_pc_value` unconditionally, and the source still
contains host-only history and descriptor code. Those are compile-time
dependencies even though the main embedded event/breakpoint calls are
already guarded.

## Remaining core link dependencies to resolve

The source-level scan identifies these symbols outside the interpreter
translation unit:

| Symbol | Role | Embedded disposition |
| --- | --- | --- |
| `sim_interval` | Instruction/event countdown | Define as embedded CPU state; set by the budget API |
| `CPUERR`, `MAINT` | CPU error and maintenance registers | Define in the embedded CPU object or a small embedded state unit |
| `cpu_tab[]` | Model limits and feature metadata | Retain only the DVK-2 model entry, or replace the few accesses with fixed DVK-2 constants after verifying every use |
| `fp11()`, `cis11()`, `fis11()` | Optional FPP/CIS/FIS opcode helpers | DVK-2's configured options exclude these features; guard unreachable decode arms for this fixed build or provide explicit unsupported-operation stubs |
| `iopageR()`, `iopageW()` | Physical Qbus dispatch | Already supplied by the Rust ABI shim in `src/dvk_qbus.rs`; do not link hosted `pdp11_io_lib.c` |
| `calc_ints()`, `get_vector()` | Interrupt request selection | Already replaced under `PDP11_EMBEDDED` by the single-source platform bridge |

The CPU translation unit also uses `setjmp/longjmp` internally. That remains
required for architectural abort handling. The embedded build must not
accidentally compile a hosted implementation of `calc_ints` or
`get_vector` alongside the embedded versions.

## Important fixed-model details

- `MOD_DVK2` is model index 21 in the vendored CPU model enumeration.
- `SOP_DVK2` enables Qbus and EIS; `OPT_DVK2` is zero. Thus FPP, CIS, and
  FIS are not configured for this target.
- Physical RAM is 56 KiB and the I/O page is the top 8 KiB of the 22-bit
  physical address space. The memory bridge and KMD DMA must continue to use
  physical addresses, not virtual relocation.
- The KMD fixed map remains base `017772140`, vector `0170`, IPL 5.

## Recommended next implementation sequence

1. Add a dedicated embedded SIMH compatibility header and select it from
   `pdp11_defs.h` only when `PDP11_EMBEDDED` is defined. Keep the hosted
   include unchanged.
2. Put the SCP descriptor/callback regions and instruction-history code
   behind embedded guards; guard the remaining VM callback assignment.
3. Provide only the DVK-2 model metadata and CPU-local globals required by
   retained interpreter code. Avoid importing `pdp11_sys.c` wholesale.
4. Add the `cc` build dependency and compile only `pdp11_cpu.c` with
   `PDP11_EMBEDDED`, explicit include paths, and no hosted I/O library.
5. Resolve actual compiler/linker diagnostics one at a time. Only after the C
   object links should `main.rs` instantiate the CPU, memory adapter, KMD
   foreground service, and interrupt publication loop.

Until that build exists, the Rust Qbus/KMD modules and CPU C seams are
preparatory source changes; they are not evidence that the PDP-11 core is
running on the target.


## Embedded compatibility layer started

The branch now selects `vendor/simh/embedded/pdp11_embedded_sim_defs.h`
when `PDP11_EMBEDDED` is defined. The hosted `sim_defs.h` path remains
unchanged. The minimal header supplies fixed-width SIMH aliases, status codes,
opaque hosted descriptor types, the small `UNIT.capac` field required by the
CPU memory-size macro, and a no-op breakpoint-test macro.

The CPU source now excludes the hosted CPU register/modifier/device descriptor
tables and the SCP examine/deposit, history-display, virtual-display, and
subroutine-step callbacks. It also excludes hosted history capture and
breakpoint reporting from the interpreter path. The embedded translation unit
owns its instruction interval, CPUERR/MAINT state, and a fixed DVK-2 model
metadata entry. Optional FPP/CIS/FIS entry points are local stubs because the
DVK-2 option set does not enable those units. The instruction decode and
execution switch remains shared with the hosted source.

This is not yet a compiler-validated boundary. The C file is still not in the
Cargo build, and the minimal header may expose additional missing declarations
or target-runtime issues when first compiled. In particular, the use of
`setjmp/longjmp` for architectural aborts must be verified against the actual
ARM embedded C runtime before linking. Do not treat the source guards as a
successful CPU build.


## Fixed-model source work in progress

The current source now supplies the fixed DVK-2 `CPUTAB` entry and CPUERR /
MAINT state locally, sets the default option mask to `SOP_DVK2`, and provides
unreachable optional FPP/CIS/FIS decode stubs. The embedded compatibility
header also provides the opaque `FILE` type needed by declarations in the
shared CPU-model header without including stdio. Hosted CPU callback
prototypes and breakpoint/history code paths are excluded under
`PDP11_EMBEDDED`.

The source audit still does not replace a compile. The first actual compiler
run is needed to verify all target headers, the `setjmp/longjmp` implementation,
ABI widths, and linker symbols. In particular, the CPU's use of
`setjmp/longjmp` remains an open target-runtime dependency; it has not been
proven available or linked on this Cortex-M firmware target.


## Cargo C compilation hook added

`Cargo.toml` now declares the `cc` crate as a build dependency, and
`build.rs` compiles only `vendor/simh/PDP11/pdp11_cpu.c` with
`PDP11_EMBEDDED` defined and the two SIMH include directories. It tracks the
CPU source, model/header files, and embedded compatibility/memory include
fragments for rebuilds. The hosted I/O library and other SIMH translation
units are intentionally not compiled.

This enables the first real compiler pass when the firmware is built with its
configured `thumbv7em-none-eabihf` target and an appropriate ARM C toolchain.
No local firmware build has been run in this environment, and Cargo.lock has
not been regenerated here. The next validation is a normal Cargo build on the
project toolchain; resolve the first compiler/linker diagnostic without
adding unrelated SIMH sources. The CPU is still not instantiated or called by
`main.rs`.


## First linked CPU initialization boundary

The embedded memory include fragment is now included by `pdp11_cpu.c` after
the CPU definitions and memory macros are available. This supplies the
checked physical-memory C ABI used by the Rust KMD DMA adapter.

`src/dvk_cpu.rs` calls the embedded `cpu_reset(NULL)` entry point during
startup and verifies that the C CPU reports the configured 56 KiB memory
size. This forces the CPU object and its Rust device-reset dependency into
the final link, and binds SIMH's `M` pointer to the SRAM1 array. It does not
call `sim_instr()`, execute guest code, initialize a boot image, or change
the foreground/video scheduling loop.

The next build therefore checks the CPU object's actual link dependencies,
not just C compilation. A successful build still does not establish that
instruction execution or device I/O is operational.
