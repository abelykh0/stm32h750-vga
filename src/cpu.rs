//! Lightweight CPU-occupancy accounting for the renderer.
//!
//! Interrupt time is accumulated separately so foreground measurements can
//! exclude preempting handlers without losing their contribution to CPU load.

use core::sync::atomic::{AtomicU32, Ordering};

static INTERRUPT_CYCLES: AtomicU32 = AtomicU32::new(0);
static FOREGROUND_CYCLES: AtomicU32 = AtomicU32::new(0);

#[inline]
pub fn interrupt_cycles() -> u32 {
    INTERRUPT_CYCLES.load(Ordering::Relaxed)
}

#[inline]
pub fn record_interrupt(start: u32) {
    let elapsed = cortex_m::peripheral::DWT::cycle_count().wrapping_sub(start);
    INTERRUPT_CYCLES.fetch_add(elapsed, Ordering::Relaxed);
}

#[inline]
pub fn record_foreground(start: u32) {
    let elapsed = cortex_m::peripheral::DWT::cycle_count().wrapping_sub(start);
    FOREGROUND_CYCLES.fetch_add(elapsed, Ordering::Relaxed);
}

#[inline]
pub fn take_foreground_cycles() -> u32 {
    FOREGROUND_CYCLES.swap(0, Ordering::AcqRel)
}
