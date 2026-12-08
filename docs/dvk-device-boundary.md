# DVK embedded device boundary

The firmware-side emulator is split into three peripheral services and the
PDP-11 CPU core. The guest sees emulated hardware registers; it does not call
the firmware drivers directly.

## Peripheral services

| Service | Guest-visible interface | Firmware backend |
| --- | --- | --- |
| Keyboard / console input | Console input data and ready/interrupt state | Existing PS/2 keyboard module, polled in foreground |
| KMD floppy controller | KMD Qbus registers, status, DMA and interrupt behavior | Up to four 800 KB FAT files accessed through FatFs |
| Console terminal output | Console output data and ready/interrupt state | Native 15IE-00-013 byte parser writing the existing 160x45 text grid |

The KMD controller is the guest-visible disk controller. The target is four
file-backed 800 KB floppy units (`KMD0` initially mapped to `MY80_System.DSK`).
The upstream KMD geometry is 80 cylinders, two heads, ten 512-byte sectors per
track. FatFs is only the storage backend; it must not leak into CPU or
guest-visible device semantics. Disk reads and writes must run in foreground
service code, not in an interrupt handler.

The `files` branch contains an SDMMC1/FatFs file browser using `starry-fatfs`
and an `SdCardStream`. The browser UI was not copied. The SDMMC block transport
and read-only FatFs stream were adapted into `src/dvk_disk.rs`; SDMMC1 is
initialized as a four-bit bus at 10 MHz, matching the known working setup from
that branch. The first disk-image stage is intentionally read-only: KMD unit 0
opens the root-level `MY80_System.DSK`, validates its exact 800 KB size, and
reads 512-byte sectors. Units 1–3 have no image mapping yet. The FatFs write
operation is rejected, and no format or image-modification path is exposed.

The keyboard and terminal are the two directions of the emulated console
device. PS/2 scan codes must be translated to console input bytes before they
reach the emulated input register. Console output bytes from the emulated
output register are passed to the native terminal parser. They are not VT52
or ANSI escape sequences.

## Terminal viewport

The terminal viewport is the upper-left 80 columns by 24 rows of the existing
160x45 text grid. It uses the existing text-cell storage and renderer, with no
additional framebuffer. Scrolling is confined to those 80x24 cells.

The parser implements the native control bytes: BEL, BS, HT, LF, FF, CR, CAN,
EM, SUB, ESC plus two coordinate bytes, FS, and US. Direct cursor coordinates
are one-based values encoded with an offset of 31 (so byte 0x20 means row or
column 1). Parser state persists across calls.

## KMD controller porting notes

The vendored upstream controller exposes two 16-bit registers in a four-byte
I/O window: control register (CR) and data register (DR). Its DIB requests
`IOBA_AUTO` and `VEC_AUTO`, so the Qbus autoconfigurator assigns the actual
register base and interrupt vector; neither should be hard-coded in the
firmware. The interrupt class is fixed by the upstream definitions at IPL 5,
source slot 28 (`IVCL(KMD) = 0274`); this is an interrupt-priority class, not
the actual vector address. The command parameter
block is in guest memory at the physical address formed from DR and the CR
address-extension bits. Its four words describe unit/head, DMA address, CHS,
and transfer length. Data moves between the emulated 56 KB memory and the
image; it is not a host-side file transfer interface.

The upstream implementation performs READ and WRITE using `FILE *` and
`fseek`/SIMH file helpers. Other command codes (read-mark, write-mark, read
track, read ID, format, seek, set parameters, read error status, and load)
are marked unimplemented. The event callback is also a TODO. These are
reference semantics, not a complete controller implementation.

The initial firmware-side register model is in `src/dvk_kmd.rs`. CR/DR
accessors preserve GO, DONE, TR, IE, INIT, ERR, and the parameter-block address
extension. A DR write after GO queues a command; `Kmd::service` executes it
later from foreground context. The first implementation supports READ only:
it parses the four-word parameter block, validates CHS, even guest-memory
bounds, and the complete byte transfer range, including a partial final sector, reads sequential sectors through
`DiskImages::read_sector`, and copies them into guest memory through the
`KmdMemory` interface. Unsupported commands, including WRITE, complete with
ERR. The memory interface is deliberately abstract until the PDP-11 core's
physical-memory implementation is integrated.

The CPU integration still needs to dispatch the auto-assigned KMD Qbus register
window to these accessors, call `service` between instruction batches, and
translate `interrupt_requested()` into a level-5 request using the
autoconfigured vector. The source slot and priority class are recorded in
`src/dvk_kmd.rs`; the actual vector must come from the embedded Qbus
configuration rather than from the class constant.
Do not call FatFs from an ISR or from inside the instruction interpreter.

## CPU boundary

The CPU core should depend on a narrow embedded interface for physical memory,
Qbus register dispatch, interrupt requests, and emulated-time/event service.
It should not depend on PS/2 GPIO, FatFs, the text renderer, hosted file I/O,
or SIMH's SCP command console.

The upstream CPU's `PReadW`/`PWriteW` paths distinguish physical RAM from
the Qbus I/O page; KMD DMA belongs on the physical-RAM side and must not use
virtual-address relocation. The generic KMD DIB uses automatic Qbus address and vector assignment; the
DVK-specific SIMH DIB instead fixes the KMD base at `IOPAGEBASE + 012140`
and vector at `0170`, IPL 5. The generic I/O-page
dispatch (`iopageR`/`iopageW`) lives outside `pdp11_cpu.c`, so the target
port needs a small embedded dispatcher rather than importing SIMH's complete
device table.

The current vendored `pdp11_cpu.c` still contains SIMH device tables,
breakpoint/control-plane code, and SCP helpers in addition to the instruction
engine. The concrete interpreter, physical-memory, event-yield, Qbus dispatch,
and interrupt seams are documented in [dvk-cpu-integration.md](dvk-cpu-integration.md).
The source is not yet part of the Cargo C build. Preserve the upstream
instruction implementation and isolate or compile out the hosted control
plane only after its dependencies have been mapped.

## Current integration state

- PS/2 keyboard implementation is present on branch `dvk`, not yet enabled
  from `main.rs` or connected to the emulated console.
- Native terminal parser is present as an isolated Rust module, not yet
  enabled from `main.rs` or connected to the emulated console output device.
- The read-only KMD register model is present in `src/dvk_kmd.rs`; READ
  requests are queued and serviced against the FatFs sector API using an
  abstract guest-memory trait. It is not yet connected to a concrete PDP-11
  memory implementation, Qbus dispatch, or CPU interrupt controller. WRITE
  and other commands intentionally return ERR.
- The PDP-11 CPU source is vendored but not compiled by Cargo.
