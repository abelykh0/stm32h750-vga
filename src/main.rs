#![no_std]
#![no_main]

mod board;

use cortex_m_rt::entry;
use panic_halt as _;
use stm32h7xx_hal::{hal::digital::v2::OutputPin, pac, prelude::*};

#[entry]
fn main() -> ! {
    let cp = cortex_m::Peripherals::take().unwrap();
    let dp = pac::Peripherals::take().unwrap();

    // Keep the current board clock setup, but isolate the LED from LTDC.
    let ccdr = board::init(dp.RCC, dp.PWR, &dp.SYSCFG);

    let mut delay = cp.SYST.delay(ccdr.clocks);

    // PE3 is the LED pin used by the known-working main-branch blinker.
    let gpioe = dp.GPIOE.split(ccdr.peripheral.GPIOE);
    let mut led = gpioe.pe3.into_push_pull_output();

    loop {
        let _ = led.set_high();
        delay.delay_ms(1000_u16);
        let _ = led.set_low();
        delay.delay_ms(1000_u16);
    }
}
