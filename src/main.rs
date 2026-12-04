#![no_std]
#![no_main]

mod board;
mod dma2d;
mod ltdc;
mod font;

use cortex_m_rt::entry;
use panic_halt as _;
use stm32h7xx_hal::pac;

#[entry]
fn main() -> ! {
    let dp = pac::Peripherals::take().unwrap();

    // Board power, PLLs, and system/peripheral clocks.
    let ccdr = board::init(dp.RCC, dp.PWR, &dp.SYSCFG);

    // Initialize the synchronous RGB565 fill accelerator.
    dma2d::init(dp.DMA2D);

    // Populate the 120x45 text grid before LTDC starts refilling stripes.
    font::init();

    // Configure LTDC and its pins; retain the LED pin in the initialized
    // driver, but keep the foreground loop available for buffer refills.
    let _led = ltdc::init(
        dp.GPIOA,
        dp.GPIOB,
        dp.GPIOC,
        dp.GPIOD,
        dp.GPIOE,
        dp.LTDC,
        ccdr,
    );

    // The LTDC interrupt switches buffers every ten lines. Refill the
    // buffer that has just become inactive as soon as the request appears.
    loop {
        ltdc::service_buffer_updates();
        core::hint::spin_loop();
    }
}
