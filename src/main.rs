#![no_std]
#![no_main]

mod board;
mod ltdc;
mod font;
mod dma2d;
mod mdma;
mod rtc;
mod cpu;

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
    let mut window_start = last_rtc_update;
    let mut last_irq_cycles = cpu::interrupt_cycles();
    let mut foreground_cycles = 0u64;
    let mut interrupt_cycles = 0u64;

    loop {
        // Account for interrupts that occurred while the foreground loop was
        // otherwise idle, then measure the work performed in this iteration.
        let irq_at_start = cpu::interrupt_cycles();
        let idle_irq = irq_at_start.wrapping_sub(last_irq_cycles);
        interrupt_cycles += idle_irq as u64;
        last_irq_cycles = irq_at_start;

        let work_start = cortex_m::peripheral::DWT::cycle_count();
        let now = work_start;
        if rtc_ready && now.wrapping_sub(last_rtc_update) >= 480_000_000 {
            last_rtc_update = now;
            if let Some((hours, minutes, seconds)) = rtc::read_time() {
                font::set_clock_time(hours, minutes, seconds);
            }
        }

        ltdc::service_buffer_updates();
        let work_end = cortex_m::peripheral::DWT::cycle_count();
        let irq_at_end = cpu::interrupt_cycles();
        let irq_during_work = irq_at_end.wrapping_sub(irq_at_start);
        let work_cycles = work_end.wrapping_sub(work_start);
        foreground_cycles += work_cycles.saturating_sub(irq_during_work) as u64;
        interrupt_cycles += irq_during_work as u64;
        last_irq_cycles = irq_at_end;

        // Sample once per second. DMA2D runs independently and contributes no
        // cycles; synchronous CPU polling and all interrupt handlers do.
        let sample_now = cortex_m::peripheral::DWT::cycle_count();
        let elapsed = sample_now.wrapping_sub(window_start);
        if elapsed >= 480_000_000 {
            let busy_cycles = foreground_cycles + interrupt_cycles;
            let percent = ((busy_cycles.saturating_mul(100) / elapsed as u64).min(100)) as u8;
            font::set_cpu_usage(percent);
            font::set_mdma_diagnostics();
            window_start = sample_now;
            foreground_cycles = 0;
            interrupt_cycles = 0;
        }

        core::hint::spin_loop();
    }
}
