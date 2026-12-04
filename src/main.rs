#![no_std]
#![no_main]

mod board;
mod ltdc;

use cortex_m_rt::entry;
use panic_halt as _;
use stm32h7xx_hal::{hal::digital::v2::OutputPin, pac};

#[entry]
fn main() -> ! {
    let dp = pac::Peripherals::take().unwrap();

    // Board power, PLLs, and system/peripheral clocks.
    let ccdr = board::init(dp.RCC, dp.PWR, &dp.SYSCFG);

    // Initialize LTDC and its pins. Keep the LED pin for the application loop.
    let mut led = ltdc::init(
        dp.GPIOA,
        dp.GPIOB,
        dp.GPIOC,
        dp.GPIOD,
        dp.GPIOE,
        dp.LTDC,
        ccdr,
    );

    // Blink independently after display initialization.
    loop {
        let _ = led.set_high();
        cortex_m::asm::delay(240_000_000);
        let _ = led.set_low();
        cortex_m::asm::delay(240_000_000);
    }
}
