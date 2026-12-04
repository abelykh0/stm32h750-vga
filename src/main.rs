#![no_std]
#![no_main]

mod board;
// Temporarily disabled while isolating the board clock and LED startup.
// mod ltdc;

use cortex_m_rt::entry;
use panic_halt as _;
use stm32h7xx_hal::{
    gpio::GpioExt,
    hal::digital::v2::OutputPin,
    pac,
};

#[entry]
fn main() -> ! {
    let dp = pac::Peripherals::take().unwrap();

    // Board power, PLLs, and system/peripheral clocks.
    let ccdr = board::init(dp.RCC, dp.PWR, &dp.SYSCFG);

    // Configure the board LED independently of LTDC.
    let gpioa = dp.GPIOA.split(ccdr.peripheral.GPIOA);
    let mut led = gpioa.pa1.into_push_pull_output();
    let mut delay = cp.SYST.delay(ccdr.clocks);

    // Keep the LED blinking while LTDC initialization is disabled.
    loop {
        let _ = led.set_high();
        delay.delay_ms(1000_u16);
        let _ = led.set_low();
        delay.delay_ms(1000_u16);
    }
}
