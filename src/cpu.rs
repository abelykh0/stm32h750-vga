//! Foreground-throughput benchmark for estimating CPU capacity consumed by interrupts.
//!
//! A calibrated assembly loop runs continuously in the foreground. DWT cycle
//! deltas provide the sampling interval; interrupts reduce benchmark throughput.

use core::arch::asm;
use core::sync::atomic::{AtomicU32, Ordering};

/// Cortex-M7 clock: SYSCLK / D1CPRE = 480 MHz for this board configuration.
pub const CORE_CLOCK_HZ: u32 = 480_000_000;
const ITERATIONS_PER_BATCH: u32 = 256;
const CALIBRATION_BATCHES: u32 = 4_096;
const CALIBRATION_ITERATIONS: u32 = ITERATIONS_PER_BATCH * CALIBRATION_BATCHES;

static BENCHMARK_ITERATIONS: AtomicU32 = AtomicU32::new(0);
static CALIBRATION_CYCLES: AtomicU32 = AtomicU32::new(0);
static LAST_SAMPLE_ITERATIONS: AtomicU32 = AtomicU32::new(0);
static LAST_SAMPLE_CYCLES: AtomicU32 = AtomicU32::new(0);
static SAMPLE_READY: AtomicU32 = AtomicU32::new(0);

// Update the display approximately every 100 ms, measured by DWT (not RTC).
const SAMPLE_INTERVAL_CYCLES: u32 = CORE_CLOCK_HZ / 10;

/// Run one benchmark batch and publish its completed iterations atomically.
///
/// Keep this helper shared by calibration and runtime so both measure the same
/// NOP workload and counter-update operation. fetch_add uses the target's
/// atomic read-modify-write implementation rather than mixing ordinary
/// assembly stores with atomic loads in the interrupt handler.
#[inline(always)]
fn benchmark_batch() {
    unsafe {
        asm!(
            "movw r1, #256",
            "2:",
            "nop",
            "subs r1, r1, #1",
            "bne 2b",
            out("r1") _,
            options(nostack),
        );
    }
    BENCHMARK_ITERATIONS.fetch_add(ITERATIONS_PER_BATCH, Ordering::Relaxed);
}

/// Measure the benchmark loop's uninterrupted throughput before video IRQs start.
/// The same batch helper is used by the permanent foreground loop.
pub fn calibrate() {
    let elapsed = cortex_m::interrupt::free(|_| {
        BENCHMARK_ITERATIONS.store(0, Ordering::Relaxed);
        let start = cortex_m::peripheral::DWT::cycle_count();
        let mut batches = CALIBRATION_BATCHES;
        while batches != 0 {
            benchmark_batch();
            batches -= 1;
        }
        cortex_m::peripheral::DWT::cycle_count().wrapping_sub(start)
    });

    CALIBRATION_CYCLES.store(elapsed, Ordering::Release);
    BENCHMARK_ITERATIONS.store(0, Ordering::Relaxed);
    LAST_SAMPLE_ITERATIONS.store(0, Ordering::Relaxed);
    LAST_SAMPLE_CYCLES.store(cortex_m::peripheral::DWT::cycle_count(), Ordering::Relaxed);
    SAMPLE_READY.store(0, Ordering::Release);
}

/// Run the calibrated NOP benchmark indefinitely. The iteration counter is
/// updated with an atomic read-modify-write once per batch.
#[inline(never)]
pub fn run_benchmark() -> ! {
    loop {
        benchmark_batch();
    }
}

/// Return estimated CPU-free percentage over a DWT-measured interval.
/// The benchmark's iteration rate is compared with its uninterrupted calibration
/// rate, normalized by the exact elapsed DWT cycles.
#[cfg(feature = "cpu-measurement")]
#[unsafe(link_section = ".itcm")]
pub fn sample_free_percent() -> Option<u16> {
    let now_cycles = cortex_m::peripheral::DWT::cycle_count();
    let now_iterations = BENCHMARK_ITERATIONS.load(Ordering::Acquire);

    if SAMPLE_READY.swap(1, Ordering::AcqRel) == 0 {
        LAST_SAMPLE_ITERATIONS.store(now_iterations, Ordering::Relaxed);
        LAST_SAMPLE_CYCLES.store(now_cycles, Ordering::Relaxed);
        return None;
    }

    let previous_cycles = LAST_SAMPLE_CYCLES.swap(now_cycles, Ordering::AcqRel);
    let previous_iterations = LAST_SAMPLE_ITERATIONS.swap(now_iterations, Ordering::AcqRel);
    let elapsed_cycles = now_cycles.wrapping_sub(previous_cycles);
    if elapsed_cycles < SAMPLE_INTERVAL_CYCLES {
        // Restore the previous sample until the DWT interval is long enough.
        LAST_SAMPLE_CYCLES.store(previous_cycles, Ordering::Relaxed);
        LAST_SAMPLE_ITERATIONS.store(previous_iterations, Ordering::Relaxed);
        return None;
    }

    let completed = now_iterations.wrapping_sub(previous_iterations) as u64;
    let calibration_cycles = CALIBRATION_CYCLES.load(Ordering::Acquire) as u64;
    if calibration_cycles == 0 {
        return None;
    }

    // free% = observed iterations / expected uninterrupted iterations.
    let numerator = completed * calibration_cycles * 10_000;
    let denominator = CALIBRATION_ITERATIONS as u64 * elapsed_cycles as u64;
    Some((numerator / denominator).min(10_000) as u16)
}
