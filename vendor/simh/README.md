# Vendored SIMH PDP-11 core

These files are copied unchanged from the `simh-dvk` branch of
https://github.com/shattered/simh/tree/simh-dvk/PDP11

- `pdp11_cpu.c`: PDP-11 instruction execution and CPU state implementation.
- `pdp11_defs.h`: PDP-11 architectural and simulator definitions.
- `pdp11_cpumod.h`: CPU model-specific instruction and feature definitions.
- `pdp11_io_lib.h`: shared Qbus/Unibus declarations.
- `pdp11_kmd.c`: upstream KMD floppy-controller reference implementation.
- `sim_defs.h` and `sim_rev.h`: upstream SIMH runtime type and interface definitions.

The source files retain their upstream copyright and permission notices.
This is a source-vendoring step only; target-specific SIMH runtime services
and device integration are not yet implemented.

The upstream `sim_defs.h` includes hosted C library facilities. It is retained
for reference and provenance; the firmware will use a deliberately small
platform compatibility header rather than pulling hosted SCP facilities into
`no_std` firmware.
