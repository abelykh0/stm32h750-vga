# STM32H750 blinky

Minimal `no_std` Rust firmware for the STM32H750 development board.

## Hardware assumptions

- MCU: STM32H750 (Cortex-M7).
- LED: PE3, configured as push-pull output.
- The clock setup requests a 100 MHz system clock.

Confirm the LED pin and board oscillator against the exact board revision before powering the LED output. The initial clock and GPIO setup have not yet been compiled or hardware-tested.

## Build

Install the Rust target:

```sh
rustup target add thumbv7em-none-eabihf
```

Build:

```sh
cargo build --release
```

The target is configured in `.cargo/config.toml`.

## Notes

This is a minimal starting point. Validate the HAL API and linker memory layout against the exact STM32H750 part and board before flashing.
