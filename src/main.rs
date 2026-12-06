#![no_std]
#![no_main]

mod board;
mod ltdc;
mod font;
mod font_data;
mod dma2d;
mod mdma;
mod rtc;
#[cfg(feature = "cpu-measurement")]
mod cpu;

use cortex_m_rt::entry;
use panic_halt as _;
use stm32h7xx_hal::pac;

#[entry]
fn main() -> ! {
    let dp = pac::Peripherals::take().unwrap();

    // Enable the Cortex-M7 cycle counter for startup benchmark calibration.
    let mut core = cortex_m::Peripherals::take().unwrap();
    // Keep instruction caching enabled, but disable D-cache for the framebuffer test.
    core.SCB.disable_dcache(&mut core.CPUID);
    core.SCB.enable_icache();
    core.DCB.enable_trace();
    core.DWT.enable_cycle_counter();

    // Board power, PLLs, and system/peripheral clocks.
    let ccdr = board::init(dp.RCC, dp.PWR, &dp.SYSCFG);
    let rtc_ready = rtc::initialize();

    // Initialize DMA2D before the LTDC renderer starts using it.
    dma2d::init(dp.DMA2D);

    // Populate the text grid before LTDC starts rendering.
    font::init();
    if rtc_ready {
        let (source, lse_ready, prediv_a, prediv_s, cycles_per_rtc_second) =
            rtc::measure_clock_rate();
        font::set_rtc_diagnostics(
            source,
            lse_ready,
            prediv_a,
            prediv_s,
            cycles_per_rtc_second,
        );
        if let Some((hours, minutes, seconds)) = rtc::read_time() {
            font::set_clock_time(hours, minutes, seconds);
        }
    }

    // Calibrate only when the optional foreground-throughput measurement is enabled.
    #[cfg(feature = "cpu-measurement")]
    cpu::calibrate();

    // VGA scheduling and text updates remain entirely interrupt-driven.
    let _led = ltdc::init(
        dp.GPIOA,
        dp.GPIOB,
        dp.GPIOC,
        dp.GPIOD,
        dp.GPIOE,
        dp.LTDC,
        ccdr,
        rtc_ready,
    );

    // The default foreground loop is intentionally empty.
    #[cfg(not(feature = "cpu-measurement"))]
    loop {}

    // Optional benchmark occupies the foreground only when explicitly enabled.
    #[cfg(feature = "cpu-measurement")]
    cpu::run_benchmark()
}
