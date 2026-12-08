# Vendored SIMH PDP-11 core

These files are copied unchanged from the `simh-dvk` branch of
https://github.com/shattered/simh/tree/simh-dvk/PDP11

- `pdp11_cpu.c`: PDP-11 instruction execution and CPU state implementation.
- `pdp11_defs.h`: PDP-11 architectural and simulator definitions.
- `pdp11_cpumod.h`: CPU model-specific instruction and feature definitions.
- `pdp11_io_lib.h`: shared Qbus/Unibus declarations.

The source files retain their upstream copyright and permission notices.
This is a source-vendoring step only; target-specific SIMH runtime services
and device integration are not yet implemented.
