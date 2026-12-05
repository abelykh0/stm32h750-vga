# STM32H750 1080p text-mode experiment

The goal of this project is a stable, readable **1920×1080 text display at 60 Hz** on an STM32H750, using a conventional character-cell layout rather than a full-screen bitmap or a desktop-style graphics stack.

The target is 160 columns × 45 rows, with 12×24-pixel glyphs. The font contains 256 byte-addressable glyph slots and uses Windows-1251 for text, including Cyrillic and box-drawing characters.

## Why this is interesting

The STM32H750 has **1 MiB of on-chip RAM** in total: 864 KiB of user SRAM, 192 KiB of TCM (64 KiB ITCM and 128 KiB DTCM), and 4 KiB of backup SRAM. The largest single general-purpose graphics-friendly region is its 512 KiB AXI SRAM; the remaining SRAM banks and TCM have different bus access and placement constraints.

A full-screen 1920×1080 RGB565 framebuffer requires **4,147,200 bytes (about 3.96 MiB)**—roughly four times the MCU's entire on-chip RAM, before accounting for code, stack, text data, and peripheral buffers. The project has no external SDRAM, so a conventional full-framebuffer design is not practical.

Instead, the renderer uses two alternating 24-line RGB565 stripe buffers in AXI SRAM. Each stripe is 92,160 bytes (90 KiB), for 180 KiB of pixel storage in total. The LTDC scans out one buffer while the other is prepared. MDMA and DMA2D handle glyph expansion and pixel filling so the CPU does not have to draw every pixel itself.

The other challenge is timing. At 1920×1080 and 60 Hz, the display timing generator runs at 148.5 MHz, with 2200 pixel clocks per line and 1125 lines per frame. A stripe must be ready and its buffer address switched at the correct scan position. Missing that deadline produces visible corruption, tearing, or skipped rows. The project uses LTDC and timer interrupts to coordinate stripe rendering and buffer changes; the main loop remains idle.

## Hardware

- **Board:** DevEBox STM32H750VBT6 development board (STM32H7XX-M).
- **MCU:** STMicroelectronics STM32H750VBT6, Arm Cortex-M7, up to 480 MHz.
- **On-chip memory:** 1 MiB total RAM; 864 KiB user SRAM, 192 KiB TCM, and 4 KiB backup SRAM. No external SDRAM is used by this project.
- **System clock:** 480 MHz SYSCLK, with a 240 MHz AHB/HCLK.
- **Clock sources:** 25 MHz HSE for the system PLLs; 32.768 kHz LSE for the RTC.
- **Display controller:** STM32H750 LTDC, using its parallel RGB signals.
- **Pixel format:** RGB565.
- **Display mode:** 1920×1080 at 60 Hz; 148.5 MHz pixel clock.

The LTDC output is a parallel RGB interface, not an analogue VGA signal. A compatible RGB display or suitable external interface hardware is required.

## Rendering layout

- 160 character columns × 45 character rows.
- 12×24-pixel glyphs; 256 glyph slots.
- Two alternating 24-line RGB565 stripe buffers (90 KiB each) in on-chip AXI SRAM.
- MDMA prepares per-glyph transfer commands; DMA2D performs pixel expansion/filling.
- LTDC scanout and timer interrupts coordinate stripe deadlines and buffer switching.

The design deliberately avoids allocating a full 1920×1080 framebuffer.

## Build

Install the target and build the firmware:

```sh
rustup target add thumbv7em-none-eabihf
cargo build --release
```

The target is configured in `.cargo/config.toml`.

## Status

This is an active hardware bring-up and optimization project. The source describes the current implementation; successful compilation and stable operation should be confirmed on the target board and display.

## References

- [STM32H750xB datasheet (STMicroelectronics)](https://www.st.com/resource/en/datasheet/stm32h750xb.pdf)
