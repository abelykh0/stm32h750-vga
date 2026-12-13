# STM32H750 1080p text-mode experiment

The goal is stable, readable **1920×1080 text at 60 Hz** on an STM32H750, using character cells rather than a full-screen bitmap.

The layout is 160 columns × 45 rows, with 12×24-pixel glyphs. The 256-slot font uses Windows-1251.

## Why this is interesting

The STM32H750 has **1 MiB of on-chip RAM**: 864 KiB user SRAM, 192 KiB TCM (64 KiB ITCM and 128 KiB DTCM), plus 4 KiB backup SRAM. Its largest graphics-friendly region is 512 KiB AXI SRAM; other RAM banks have different access and placement constraints.

A 1920×1080 RGB565 framebuffer needs **4,147,200 bytes (about 3.96 MiB)**—about four times the MCU's on-chip RAM, before code, stack, and peripheral buffers. There is no external SDRAM, so a full framebuffer is not practical.

Instead, the renderer alternates between two 24-line RGB565 stripes in AXI SRAM. Each is 92,160 bytes (90 KiB), for 180 KiB total. LTDC scans one while the other is prepared. MDMA and DMA2D perform glyph expansion and pixel filling, reducing CPU work.

Timing is equally demanding: 1920×1080 at 60 Hz requires a 148.5 MHz pixel clock, with 2200 clocks per line and 1125 lines per frame. Each stripe must be ready and switched at the correct scan position; missed deadlines cause corruption, tearing, or skipped rows. LTDC and timer interrupts coordinate rendering and buffer changes. The main loop stays idle.

## Hardware

- **Board:** DevEBox STM32H750VBT6 (STM32H7XX-M).
- **MCU:** STM32H750VBT6, Arm Cortex-M7, up to 480 MHz.
- **RAM:** 1 MiB on-chip; 864 KiB user SRAM, 192 KiB TCM, and 4 KiB backup SRAM. No external SDRAM.
- **Clocks:** 25 MHz HSE; 480 MHz SYSCLK, 240 MHz AHB/HCLK; 32.768 kHz LSE for RTC.
- **Display:** STM32H750 LTDC parallel RGB interface, RGB565, 1920×1080 at 60 Hz (148.5 MHz pixel clock).

This is parallel RGB, not analogue VGA. A compatible RGB display or external interface hardware is required.

## Rendering layout

- 160 × 45 character cells; 12×24-pixel glyphs; 256 glyph slots.
- Two alternating 24-line RGB565 stripe buffers (90 KiB each) in AXI SRAM.
- MDMA prepares per-glyph transfer commands; DMA2D fills and expands pixels.
- LTDC and timer interrupts coordinate scanout, deadlines, and buffer switching.

No full-screen framebuffer is allocated.

## Build

```powershell
cargo build --release --target thumbv7em-none-eabihf
probe-rs download --chip STM32H750VBTx target/thumbv7em-none-eabihf/release/stm32h750-blinky
```

Optional CPU timing diagnostics:

```powershell
cargo build --release --target thumbv7em-none-eabihf --features cpu-measurement
```

The target is configured in `.cargo/config.toml`.

## Reference

- [STM32H750xB datasheet (STMicroelectronics)](https://www.st.com/resource/en/datasheet/stm32h750xb.pdf)

## DVK-3 disk devices

The emulator exposes the DVK-3 KMD floppy controller and the DW hard-disk
controller (КЗД 3.057.316). DW is mapped at PDP-11 I/O addresses
`174000–174037` (octal), with interrupt vector `0300`. It transfers
512-byte sectors as 256 words through its DATA register; disk I/O is serviced
in the foreground, not from an interrupt handler.

The optional hard-disk image is `rt11-dw.dsk` in the SD-card FAT root.
Its default geometry is 4 heads × 16 sectors × 512 bytes, with the cylinder
count derived from the image length. A 153-cylinder image is reported as the
5 MB drive expected by `DW.SYS`; 306 cylinders represent 10 MB. Mark the
FAT file READ_ONLY to prevent guest writes. If the file is absent or has an
unsupported size, DW remains unattached.
