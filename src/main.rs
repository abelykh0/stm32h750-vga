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

    // LTDC pins, controller timing, CLUT, and framebuffer.
    // Retain the LED pin here; blinking is application behavior, not LTDC.
    let mut led = ltdc::init(
        dp.GPIOA,
        dp.GPIOB,
        dp.GPIOC,
        dp.GPIOD,
        dp.GPIOE,
        dp.LTDC,
        ccdr,
    );

    loop {
        let _ = led.set_high();
        cortex_m::asm::delay(240_000_000);
        let _ = led.set_low();
        cortex_m::asm::delay(240_000_000);
    }
}
