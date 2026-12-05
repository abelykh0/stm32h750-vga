//! CPU-free accounting for an interrupt-driven renderer.
//!
//! The foreground sleeps with WFI. DWT measures instrumented interrupt
//! execution; the RTC provides the one-second wall-time sampling boundary.

use core::sync::atomic::{AtomicU32, Ordering};

/// Cortex-M7 clock: SYSCLK / D1CPRE = 480 MHz for this board configuration.
pub const CORE_CLOCK_HZ: u32 = 480_000_000;

static INTERRUPT_CYCLES: AtomicU32 = AtomicU32::new(0);
static LAST_SAMPLE_IRQ_CYCLES: AtomicU32 = AtomicU32::new(0);
static SAMPLE_READY: AtomicU32 = AtomicU32::new(0);

#[inline]
pub fn interrupt_cycles() -> u32 {
    INTERRUPT_CYCLES.load(Ordering::Relaxed)
}

#[inline]
pub fn record_interrupt(start: u32) {
    let elapsed = cortex_m::peripheral::DWT::cycle_count().wrapping_sub(start);
    INTERRUPT_CYCLES.fetch_add(elapsed, Ordering::Relaxed);
}

/// Return CPU-free percentage over the previous RTC second.
/// The DWT counter runs at the 480 MHz Cortex-M7 clock while the CPU is active.
pub fn sample_free_percent() -> Option<u8> {
    let irq_now = interrupt_cycles();
    if SAMPLE_READY.swap(1, Ordering::AcqRel) == 0 {
        LAST_SAMPLE_IRQ_CYCLES.store(irq_now, Ordering::Relaxed);
        return None;
    }

    let irq_elapsed = irq_now.wrapping_sub(
        LAST_SAMPLE_IRQ_CYCLES.swap(irq_now, Ordering::AcqRel),
    );
    let busy = irq_elapsed.min(CORE_CLOCK_HZ);
    Some((((CORE_CLOCK_HZ - busy) as u64 * 100) / CORE_CLOCK_HZ as u64) as u8)
}
