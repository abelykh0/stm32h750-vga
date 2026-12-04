#![no_std]
#![no_main]

mod board;
mod ltdc;

use cortex_m_rt::entry;
use panic_halt as _;
use stm32h7xx_hal::{hal::digital::v2::OutputPin, pac, prelude::*};

#[entry]
fn main() -> ! {
    let cp = cortex_m::Peripherals::take().unwrap();
    let dp = pac::Peripherals::take().unwrap();

    // Board power, PLLs, and system/peripheral clocks.
    let ccdr = board::init(dp.RCC, dp.PWR, &dp.SYSCFG);

    // SysTick provides the application delay independently of LTDC.
    let mut delay = cp.SYST.delay(ccdr.clocks);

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
        delay.delay_ms(1000_u16);
        let _ = led.set_low();
        delay.delay_ms(1000_u16);
    }
}
