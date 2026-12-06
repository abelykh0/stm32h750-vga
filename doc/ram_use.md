# RAM usage

This document records the statically determinable RAM footprint of the current
1920x1080 RGB565 text renderer. Values are derived from the source declarations
and linker script; they are not a substitute for a linker map from a specific
build.

## Linker memory regions

`memory.x` currently exposes these regions to the linker:

| Region | Address | Linker capacity | Intended use |
|---|---:|---:|---|
| FLASH | `0x08000000` | 128 KiB | Program code, constants, glyph data |
| RAM | `0x20000000` | 128 KiB | DTCM: ordinary `.data`/`.bss`, CPU stack |
| AXISRAM | `0x24000000` | 512 KiB | LTDC scanout and DMA-visible buffers |

The linker script maps only these regions. The MCU has other physical SRAM
banks, but they are not made available by this linker map. Do not count those
banks as available to this build without updating and validating the memory
layout.

The custom `.axisram` output section is `NOLOAD` and aligned to 32 bytes.
Objects placed there are not initialized by the normal Rust static-data
startup copy/zeroing. Code explicitly clears the stripe buffers during
startup; text and DMA command storage are initialized by their own setup
routines before display interrupts are enabled.

## AXI SRAM allocations

The following objects are explicitly placed in `.axisram`:

| Object | Source | Calculation | Size |
|---|---|---:|---:|
| Two stripe buffers | `src/ltdc.rs` | 2 × 1920 × 24 × 2 bytes | 184,320 B (180 KiB) |
| Text-cell grid | `src/text.rs` | 160 × 45 × 6 bytes | 43,200 B (42.19 KiB) |
| MDMA command images | `src/mdma.rs` | 160 × 18 × 4 bytes | 11,520 B (11.25 KiB) |
| MDMA linked-list nodes | `src/mdma.rs` | 159 × 10 × 4 bytes | 6,360 B (6.21 KiB) |
| **Total declared payload** | | | **245,400 B (239.65 KiB)** |

The text cell is `#[repr(C)]` and contains a `u8` character plus two `u16`
colors. Its C layout is six bytes because the first color is aligned to a
two-byte boundary.

The AXI SRAM linker region is 512 KiB (524,288 bytes). Subtracting the declared
payload leaves **278,888 bytes (272.35 KiB)** before any section-alignment
padding or additional objects later placed in `.axisram`. This is a source-level
budget, not the final linker-reported free space.

### Stripe buffer details

- Pixel format: RGB565, 2 bytes per pixel.
- Active width: 1,920 pixels.
- Stripe height: 24 lines.
- One stripe: 1,920 × 24 × 2 = 92,160 bytes (90 KiB).
- Two alternating stripes: 184,320 bytes (180 KiB).
- There is no full-screen framebuffer and no guard row.
- The LTDC scans one stripe while MDMA/DMA2D prepare the other.

## Other statically sized data

| Object | Storage | Calculation | Size |
|---|---|---:|---:|
| A4 glyph table | FLASH read-only data | 256 × 144 bytes | 36,864 B (36 KiB) |

Each 12×24 glyph stores two 4-bit coverage values per byte, so one glyph is
144 bytes. The table is compiled into flash; it is not a RAM framebuffer or
runtime-generated font cache.

## DTCM and ordinary RAM use

The linker maps ordinary `.data` and `.bss` to the 128 KiB `RAM` region.
This includes normal static variables such as renderer state atomics, LTDC
scheduling state, peripheral state, and the CPU stack. Their exact combined
size depends on the selected build configuration and compiler/linker output.

The optional `cpu-measurement` feature adds measurement state and code. It does
not allocate another framebuffer or stripe buffer. Obtain exact `.data`,
`.bss`, stack placement, and remaining DTCM capacity from the linker map for
the exact build being flashed.

## Important constraints

- Keep the two stripe buffers in AXI SRAM: LTDC must be able to fetch them.
- Keep MDMA command images and linked-list nodes in DMA-accessible memory.
- Do not move DMA-visible data into DTCM without verifying peripheral
  accessibility; the current design deliberately places these buffers in
  AXI SRAM.
- The `.axisram` section is `NOLOAD`; newly added objects must be explicitly
  initialized before use.
- Any change to pixel format, stripe dimensions, text-cell layout, glyph
  representation, or DMA command layout changes this budget. Recalculate
  from the declarations and verify the resulting linker map.
- A full 1920×1080 RGB565 framebuffer would require 4,147,200 bytes (3.96 MiB),
  far beyond the 512 KiB AXI SRAM region and the MCU's on-chip memory budget.

## Updating the numbers

After a release build for `thumbv7em-none-eabihf`, inspect the ELF/map output
for the actual `.axisram`, `.data`, `.bss`, and stack placement. Update
this document whenever the linker script or any explicitly placed buffer
changes. Keep source-derived payload totals separate from linker-reported
section sizes, which include alignment and other linker effects.
