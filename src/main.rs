#![no_std]
#![no_main]

mod board;
mod ltdc;
mod font;
mod dma2d;
mod rtc;

use cortex_m_rt::entry;
use panic_halt as _;
use stm32h7xx_hal::pac;

#[entry]
fn main() -> ! {
    let dp = pac::Peripherals::take().unwrap();

    // Enable the Cortex-M7 cycle counter for stripe-render timing.
    let mut core = cortex_m::Peripherals::take().unwrap();
    // Keep instruction caching enabled, but disable D-cache for the framebuffer test.
    // This removes CPU/LTDC data-cache coherency as a variable while comparing
    // CPU-written glyphs with DMA2D-written glyphs.
    core.SCB.disable_dcache(&mut core.CPUID);
    core.SCB.enable_icache();
    core.DCB.enable_trace();
    core.DWT.enable_cycle_counter();

    // Board power, PLLs, and system/peripheral clocks.
    let ccdr = board::init(dp.RCC, dp.PWR, &dp.SYSCFG);
    let rtc_ready = rtc::initialize();

    // Initialize DMA2D before the LTDC renderer starts using it.
    let dma2d = dp.DMA2D;
    dma2d::init(dma2d);

    // Populate the 160x45 text grid once, before LTDC starts rendering.
    font::init();
    if rtc_ready {
        if let Some((hours, minutes, seconds)) = rtc::read_time() {
            font::set_clock_time(hours, minutes, seconds);
        }
    }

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

    let mut last_rtc_update = cortex_m::peripheral::DWT::cycle_count();
    loop {
        // Refresh the displayed clock at 1 Hz; RTC reads stay out of the
        // stripe-switch interrupt and the DMA2D rendering path.
        let now = cortex_m::peripheral::DWT::cycle_count();
        if rtc_ready && now.wrapping_sub(last_rtc_update) >= 480_000_000 {
            last_rtc_update = now;
            if let Some((hours, minutes, seconds)) = rtc::read_time() {
                font::set_clock_time(hours, minutes, seconds);
            }
        }

        ltdc::service_buffer_updates();
        core::hint::spin_loop();
    }
}
