//! CPU-free accounting for an interrupt-driven renderer.
//!
//! The foreground sleeps with WFI; instrumented interrupt execution is counted
//! as busy CPU time while hardware engines operate independently.

use core::sync::atomic::{AtomicU32, Ordering};

static INTERRUPT_CYCLES: AtomicU32 = AtomicU32::new(0);
static LAST_SAMPLE_CYCLE: AtomicU32 = AtomicU32::new(0);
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

/// Return CPU-free percentage once per approximately one-second interval.
///
/// The foreground sleeps with WFI, so instrumented interrupt execution is
/// the sustained CPU work included in this measurement.
pub fn sample_free_percent(now: u32) -> Option<u8> {
    let last_cycle = LAST_SAMPLE_CYCLE.load(Ordering::Relaxed);
    if last_cycle == 0 {
        LAST_SAMPLE_IRQ_CYCLES.store(interrupt_cycles(), Ordering::Relaxed);
        LAST_SAMPLE_CYCLE.store(now, Ordering::Relaxed);
        return None;
    }

    let elapsed = now.wrapping_sub(last_cycle);
    if elapsed < 480_000_000 {
        return None;
    }

    let irq_now = interrupt_cycles();
    let irq_elapsed = irq_now.wrapping_sub(
        LAST_SAMPLE_IRQ_CYCLES.load(Ordering::Relaxed),
    );
    LAST_SAMPLE_IRQ_CYCLES.store(irq_now, Ordering::Relaxed);
    LAST_SAMPLE_CYCLE.store(now, Ordering::Relaxed);

    let busy = irq_elapsed.min(elapsed);
    Some((((elapsed - busy) as u64 * 100) / elapsed as u64) as u8)
}


static LAST_RTC_BOUNDARY_CYCLE: AtomicU32 = AtomicU32::new(0);
static CYCLES_PER_RTC_SECOND: AtomicU32 = AtomicU32::new(0);

/// Record DWT cycles between successive RTC one-second boundaries.
pub fn record_rtc_second_boundary(now: u32) {
    let previous = LAST_RTC_BOUNDARY_CYCLE.swap(now, Ordering::AcqRel);
    if previous != 0 {
        CYCLES_PER_RTC_SECOND.store(now.wrapping_sub(previous), Ordering::Release);
    }
}

#[inline]
pub fn cycles_per_rtc_second() -> u32 {
    CYCLES_PER_RTC_SECOND.load(Ordering::Acquire)
}
