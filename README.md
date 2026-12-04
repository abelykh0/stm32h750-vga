# STM32H750 VGA / LTDC bring-up

Rust `no_std` firmware for the STM32H750 development board.

## Clock configuration

- HSE: 25 MHz
- SYSCLK: 480 MHz (PLL1, VOS0)
- HCLK: 240 MHz
- APB1/APB2/APB3/APB4: 120 MHz
- LTDC pixel clock: 148.5 MHz from PLL3_R

## LTDC mode

The timing generator is configured for 1920×1080 at 60 Hz:

| Parameter | Horizontal | Vertical |
|---|---:|---:|
| Sync | 44 | 5 |
| Back porch | 148 | 36 |
| Active | 1920 | 1080 |
| Front porch | 88 | 4 |
| Total | 2200 | 1125 |

The LTDC GPIO signals use the supplied board mapping and AF14. PA1 is reassigned from the board LED to LTDC_R2.

## Layer 1 CLUT

Layer 1 is prepared for 8-bit indexed color (L8). A 256-entry palette is generated at compile time using the supplied C algorithm and loaded into the LTDC CLUT. The CLUT is enabled and Layer 1 displays an eight-bar L8 test pattern in the top 1920×20 pixels. The 38,400-byte framebuffer is placed in AXI SRAM at `0x24000000`, which is accessible to the LTDC bus master; the CPU stack and ordinary data remain in DTCM. The rest of the active display area uses the black LTDC background.

The palette uses the index's low six bits: bits 0–1 select red, bits 2–3 select green, and bits 4–5 select blue. Each channel is expanded using the exact shifts in the original code; this is not a full-range 0–255 expansion.

No external SDRAM is required for this test pattern.

## Build

```sh
rustup target add thumbv7em-none-eabihf
cargo build --release
```

The target is configured in `.cargo/config.toml`.

## Validation status

The source changes have not yet been compiled or tested on hardware. Confirm the board's oscillator, LTDC pin mapping, and display polarity against the exact board revision and display interface before connecting a panel.
