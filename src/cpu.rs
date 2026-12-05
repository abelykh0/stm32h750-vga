//! Foreground-throughput benchmark for estimating CPU capacity consumed by interrupts.
//!
//! A calibrated assembly loop runs continuously in the foreground. Interrupts
//! reduce its completed-iteration rate; the RTC provides the wall-time sample.

use core::arch::asm;
use core::sync::atomic::{AtomicU32, Ordering};

/// Cortex-M7 clock: SYSCLK / D1CPRE = 480 MHz for this board configuration.
pub const CORE_CLOCK_HZ: u32 = 480_000_000;
const ITERATIONS_PER_BATCH: u32 = 256;
const CALIBRATION_BATCHES: u32 = 4_096;
const CALIBRATION_ITERATIONS: u32 = ITERATIONS_PER_BATCH * CALIBRATION_BATCHES;

static BENCHMARK_ITERATIONS: AtomicU32 = AtomicU32::new(0);
static BASELINE_ITERATIONS_PER_SECOND: AtomicU32 = AtomicU32::new(0);
static LAST_SAMPLE_ITERATIONS: AtomicU32 = AtomicU32::new(0);
static SAMPLE_READY: AtomicU32 = AtomicU32::new(0);

/// Measure the benchmark loop's uninterrupted throughput before video IRQs start.
/// The same batch instruction sequence is used by the permanent foreground loop.
pub fn calibrate() {
    let counter = &BENCHMARK_ITERATIONS as *const AtomicU32 as *const u32;
    let elapsed = cortex_m::interrupt::free(|_| {
        BENCHMARK_ITERATIONS.store(0, Ordering::Relaxed);
        let start = cortex_m::peripheral::DWT::cycle_count();
        unsafe {
            asm!(
                "2:",
                "movw r1, #256",
                "3:",
                "nop",
                "subs r1, r1, #1",
                "bne 3b",
                "1:",
                "ldrex r2, [{counter}]",
                "adds r2, r2, #256",
                "strex r3, r2, [{counter}]",
                "cmp r3, #0",
                "bne 1b",
                "subs r0, r0, #1",
                "bne 2b",
                counter = in(reg) counter,
                inout("r0") CALIBRATION_BATCHES => _,
                out("r1") _,
                out("r2") _,
                out("r3") _,
                options(nostack),
            );
        }
        cortex_m::peripheral::DWT::cycle_count().wrapping_sub(start)
    });

    let baseline = if elapsed == 0 {
        0
    } else {
        ((CALIBRATION_ITERATIONS as u64 * CORE_CLOCK_HZ as u64) / elapsed as u64)
            .min(u32::MAX as u64) as u32
    };
    BASELINE_ITERATIONS_PER_SECOND.store(baseline, Ordering::Release);
    BENCHMARK_ITERATIONS.store(0, Ordering::Relaxed);
}

/// Run the calibrated NOP benchmark indefinitely. Assembly prevents Rust from
/// optimizing the loop away; the counter is published atomically once per batch.
#[inline(never)]
pub fn run_benchmark() -> ! {
    let counter = &BENCHMARK_ITERATIONS as *const AtomicU32 as *const u32;
    unsafe {
        asm!(
            "movs r0, #0",
            "2:",
            "movw r1, #256",
            "3:",
            "nop",
            "subs r1, r1, #1",
            "bne 3b",
            "1:",
            "ldrex r2, [{counter}]",
            "adds r2, r2, #256",
            "strex r3, r2, [{counter}]",
            "cmp r3, #0",
            "bne 1b",
            "subs r0, r0, #1",
            "bne 2b",
            "b 2b",
            counter = in("r4") counter,
            out("r0") _,
            out("r1") _,
            out("r2") _,
            out("r3") _,
            options(nostack),
        );
    }
    // The assembly branches forever; this is only the compiler-visible fallback.
    loop {
        core::hint::spin_loop();
    }
}

/// Return estimated CPU-free percentage over the previous RTC second.
/// This is foreground throughput relative to the uninterrupted calibration rate.
pub fn sample_free_percent() -> Option<u8> {
    let now = BENCHMARK_ITERATIONS.load(Ordering::Acquire);
    if SAMPLE_READY.swap(1, Ordering::AcqRel) == 0 {
        LAST_SAMPLE_ITERATIONS.store(now, Ordering::Relaxed);
        return None;
    }

    let previous = LAST_SAMPLE_ITERATIONS.swap(now, Ordering::AcqRel);
    let completed = now.wrapping_sub(previous);
    let baseline = BASELINE_ITERATIONS_PER_SECOND.load(Ordering::Acquire);
    if baseline == 0 {
        return None;
    }

    let percent = (completed as u64 * 100) / baseline as u64;
    Some(percent.min(100) as u8)
}
