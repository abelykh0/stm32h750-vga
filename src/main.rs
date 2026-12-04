#![no_std]
#![no_main]

mod board;
mod ltdc;
mod font;
mod dma2d;

use cortex_m_rt::entry;
use panic_halt as _;
use stm32h7xx_hal::pac;

#[entry]
fn main() -> ! {
    let dp = pac::Peripherals::take().unwrap();

    // Enable the Cortex-M7 cycle counter for stripe-render timing.
    let mut core = cortex_m::Peripherals::take().unwrap();
    core.DCB.enable_trace();
    core.DWT.enable_cycle_counter();

    // Board power, PLLs, and system/peripheral clocks.
    let ccdr = board::init(dp.RCC, dp.PWR, &dp.SYSCFG);

    // Initialize DMA2D before the LTDC renderer starts using it.
    let dma2d = dp.DMA2D;
    dma2d::init(dma2d);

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

    // Refresh the on-screen timing readout once per second, not on every stripe.
    // At 480 MHz this interval is 480 million cycles; wrapping subtraction
    // keeps the throttle correct across the 32-bit DWT counter rollover.
    let mut last_status_update = cortex_m::peripheral::DWT::cycle_count();
    loop {
        let now = cortex_m::peripheral::DWT::cycle_count();
        if now.wrapping_sub(last_status_update) >= 480_000_000
            && ltdc::take_status_update_window()
        {
            // Change the sole text source only after stripe 44 is active.
            // Its next copy will therefore be rendered from the new text.
            font::set_status_cycles(ltdc::last_draw_cycles());
            last_status_update = now;
        }
        ltdc::service_buffer_updates();
        core::hint::spin_loop();
    }
}
