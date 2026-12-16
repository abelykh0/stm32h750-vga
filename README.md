# STM32H750 1080p text-mode experiment

The goal is stable, readable **1920×1080 text at 60 Hz** on an STM32H750, using character cells rather than a full-screen bitmap.

The layout is 160 columns × 45 rows, with 12×24-pixel glyphs. The 256-slot font uses Windows-1251.

 ![Screenshot](/doc/screenshot.jpg)

## Why this is interesting

The STM32H750 has **1 MiB of on-chip RAM**: 864 KiB user SRAM, 192 KiB TCM (64 KiB ITCM and 128 KiB DTCM), plus 4 KiB backup SRAM. Its largest graphics-friendly region is 512 KiB AXI SRAM; other RAM banks have different access and placement constraints.

A 1920×1080 RGB565 framebuffer needs **4,147,200 bytes (about 3.96 MiB)**—about four times the MCU's on-chip RAM, before code, stack, and peripheral buffers. There is no external SDRAM, so a full framebuffer is not practical.

Instead, the renderer alternates between two 24-line RGB565 stripes in AXI SRAM. Each is 92,160 bytes (90 KiB), for 180 KiB total. LTDC scans one while the other is prepared. MDMA and DMA2D perform glyph expansion and pixel filling, reducing CPU work.

Timing is equally demanding: 1920×1080 at 60 Hz requires a 148.5 MHz pixel clock, with 2,200 clocks per line and 1,080 visible lines per frame. Each stripe must be ready and switched at the correct scan position; missed deadlines cause corruption, tearing, or skipped rows. LTDC and timer interrupts coordinate rendering and buffer changes. The main loop stays idle.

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

## Firmware libraries and components

The Rust dependencies are declared in `Cargo.toml`. This project uses the following libraries and components:

- [**cortex-m**](https://github.com/rust-embedded/cortex-m) — Cortex-M core support and access to core peripherals.
- [**cortex-m-rt**](https://github.com/rust-embedded/cortex-m-rt) — Cortex-M runtime and startup.
- [**stm32h7xx-hal**](https://github.com/stm32-rs/stm32h7xx-hal) — STM32H7 hardware abstraction layer, configured for the STM32H750V.
- [**stm32h7**](https://github.com/stm32-rs/stm32-rs) — STM32H7 peripheral access crate (PAC), brought in by the HAL.
- [**embedded-display-controller**](https://crates.io/crates/embedded-display-controller) — display-controller support used with the LTDC interface.
- [**starry-fatfs**](https://crates.io/crates/starry-fatfs) — FAT filesystem implementation used for SD-card storage.
- [**panic-halt**](https://github.com/korken89/panic-halt) — panic handler that halts the target.
- [**SIMH PDP-11 CPU**](https://github.com/open-simh/simh) — the embedded build compiles the vendored CPU interpreter from `vendor/simh/PDP11/pdp11_cpu.c`, with the project-specific embedded headers under `vendor/simh/embedded`. The hosted SIMH simulator, SCP, and unrelated device implementations are not included in the firmware build.
- [**cc**](https://github.com/rust-lang/cc-rs) — build dependency used to compile the vendored SIMH C source.

## Reference

- [STM32H750xB datasheet (STMicroelectronics)](https://www.st.com/resource/en/datasheet/stm32h750xb.pdf)
