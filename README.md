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

The current implementation initializes the pixel clock, LTDC timing generator, and pins. It does not yet configure a framebuffer layer or CLUT: those require the actual framebuffer dimensions/address and memory configuration. No external SDRAM initialization is assumed.

## Build

```sh
rustup target add thumbv7em-none-eabihf
cargo build --release
```

The target is configured in `.cargo/config.toml`.

## Validation status

The source changes have not yet been compiled or tested on hardware. Confirm the board's oscillator, LTDC pin mapping, and display polarity against the exact board revision and display interface before connecting a panel.
