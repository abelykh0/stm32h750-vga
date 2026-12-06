# STM32H750 1080p text-mode experiment

The goal is stable, readable **1920×1080 text at 60 Hz** on an STM32H750, using character cells rather than a full-screen bitmap.

The layout is 160 columns × 45 rows, with 12×24-pixel glyphs. The 256-slot font uses Windows-1251.

## Why this is interesting

The STM32H750 has **1 MiB of on-chip RAM**: 864 KiB user SRAM, 192 KiB TCM (64 KiB ITCM and 128 KiB DTCM), plus 4 KiB backup SRAM. Its largest graphics-friendly region is 512 KiB AXI SRAM; other RAM banks have different access and placement constraints.

A 1920×1080 RGB565 framebuffer needs **4,147,200 bytes (about 3.96 MiB)**—about four times the MCU's on-chip RAM, before code, stack, and peripheral buffers. There is no external SDRAM, so a full framebuffer is not practical.

Instead, the renderer alternates between two 24-line RGB565 stripes in AXI SRAM. Each is 92,160 bytes (90 KiB), for 180 KiB total. LTDC scans one while the other is prepared. MDMA and DMA2D perform glyph expansion and pixel filling, reducing CPU work.

Timing is equally demanding: 1920×1080 at 60 Hz requires a 148.5 MHz pixel clock, with 2200 clocks per line and 1125 lines per frame. Each stripe must be ready and switched at the correct scan position; missed deadlines cause corruption, tearing, or skipped rows. LTDC and timer interrupts coordinate rendering and buffer changes. The foreground loop services USB only; VGA rendering remains interrupt-driven.

## Hardware

- **Board:** DevEBox STM32H750VBT6 (STM32H7XX-M).
- **MCU:** STM32H750VBT6, Arm Cortex-M7, up to 480 MHz.
- **RAM:** 1 MiB on-chip; 864 KiB user SRAM, 192 KiB TCM, and 4 KiB backup SRAM. No external SDRAM.
- **Clocks:** 25 MHz HSE; 480 MHz SYSCLK, 240 MHz AHB/HCLK; 32.768 kHz LSE for RTC.
- **Display:** STM32H750 LTDC parallel RGB interface, RGB565, 1920×1080 at 60 Hz (148.5 MHz pixel clock).
- **TF card:** on-board microSD socket wired to SDMMC1 in four-bit mode: PC12 (CLK), PD2 (CMD), PC8–PC11 (DAT0–DAT3). Card-detect is not connected.
- **USB keyboard:** PB14 (OTG_HS1_DM) and PB15 (OTG_HS1_DP), using OTG_HS1 in host mode with its integrated Full-Speed PHY (TinyUSB root port 1). Connect a keyboard directly; hubs are intentionally not supported. The host connector must also provide switched 5 V VBUS—OTG_HS1 does not generate 5 V.

The `files` branch mounts the first FAT volume read-only and displays up to eleven root-directory entries. TinyUSB 0.21.0 and the required CMSIS headers are fetched at pinned revisions into Cargo's build output directory; third-party source is not checked into the repository. The build therefore requires Git and network access the first time it compiles the USB host support.

USB host interrupts only dispatch TinyUSB's DWC2 handler. The foreground loop services the TinyUSB host task and transfers keyboard events to the UI. SD-card access and UI updates stay out of the VGA timing interrupts.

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
