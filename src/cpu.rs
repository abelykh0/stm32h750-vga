//! CPU-free accounting for an interrupt-driven renderer.
//!
//! The foreground sleeps with WFI; instrumented interrupt execution is counted
//! as busy CPU time while hardware engines operate independently.

use core::sync::atomic::{AtomicU32, Ordering};

static INTERRUPT_CYCLES: AtomicU32 = AtomicU32::new(0);
static LAST_SAMPLE_TIMEBASE: AtomicU32 = AtomicU32::new(0);
static LAST_SAMPLE_IRQ_CYCLES: AtomicU32 = AtomicU32::new(0);

#[inline]
pub fn interrupt_cycles() -> u32 {
    INTERRUPT_CYCLES.load(Ordering::Relaxed)
}

#[inline]
pub fn record_interrupt(start: u32) {
    let elapsed = cortex_m::peripheral::DWT::cycle_count().wrapping_sub(start);
    INTERRUPT_CYCLES.fetch_add(elapsed, Ordering::Relaxed);
}

/// Return CPU-free percentage using a continuously running 240 MHz timer
/// as the wall-time denominator. DWT measures only active ISR execution.
pub fn sample_free_percent(now: u32) -> Option<u8> {
    let last_cycle = LAST_SAMPLE_TIMEBASE.load(Ordering::Relaxed);
    if last_cycle == 0 {
        LAST_SAMPLE_IRQ_CYCLES.store(interrupt_cycles(), Ordering::Relaxed);
        LAST_SAMPLE_TIMEBASE.store(now, Ordering::Relaxed);
        return None;
    }

    let elapsed = now.wrapping_sub(last_cycle);
    if elapsed < 240_000_000 {
        return None;
    }

    let irq_now = interrupt_cycles();
    let irq_elapsed = irq_now.wrapping_sub(
        LAST_SAMPLE_IRQ_CYCLES.load(Ordering::Relaxed),
    );
    LAST_SAMPLE_IRQ_CYCLES.store(irq_now, Ordering::Relaxed);
    LAST_SAMPLE_TIMEBASE.store(now, Ordering::Relaxed);

    // TIM5 runs at 240 MHz (APB1 timer clock); the Cortex-M7/DWT
    // runs at SYSCLK = 480 MHz, so convert wall-time ticks to core cycles.
    let elapsed_core_cycles = elapsed as u64 * 2;
    let busy = (irq_elapsed as u64).min(elapsed_core_cycles);
    Some((((elapsed_core_cycles - busy) * 100) / elapsed_core_cycles) as u8)
}


static LAST_RTC_BOUNDARY_CYCLE: AtomicU32 = AtomicU32::new(0);
static CYCLES_PER_RTC_SECOND: AtomicU32 = AtomicU32::new(0);

/// Record timer ticks between successive RTC one-second boundaries.
pub fn record_rtc_second_boundary(now: u32) {
    let previous = LAST_RTC_BOUNDARY_CYCLE.swap(now, Ordering::AcqRel);
    if previous != 0 {
        // Convert 240 MHz TIM5 ticks to 480 MHz Cortex-M7 core cycles.
        CYCLES_PER_RTC_SECOND.store(now.wrapping_sub(previous).wrapping_mul(2), Ordering::Release);
    }
}

#[inline]
pub fn cycles_per_rtc_second() -> u32 {
    CYCLES_PER_RTC_SECOND.load(Ordering::Acquire)
}
