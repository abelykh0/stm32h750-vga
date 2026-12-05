//! LSE-backed STM32H750 RTC initialization and time access.
//!
//! The backup-domain calendar is initialized only on first use. Existing
//! time is preserved across ordinary system resets.

use core::sync::atomic::{AtomicU32, Ordering};
use stm32h7xx_hal::pac;

static LAST_SECOND: AtomicU32 = AtomicU32::new(u32::MAX);
static LAST_DATE: AtomicU32 = AtomicU32::new(u32::MAX);

/// Start the LSE-backed RTC and initialize it to 00:00:00 on 2000-01-01
/// only if its calendar has never been initialized.
pub fn initialize() -> bool {
    let rcc = unsafe { &*pac::RCC::ptr() };
    let pwr = unsafe { &*pac::PWR::ptr() };
    let rtc = unsafe { &*pac::RTC::ptr() };

    // Enable the RTC APB interface and unlock the backup domain.
    rcc.apb4enr.modify(|_, w| w.rtcapben().set_bit());
    pwr.cr1.modify(|_, w| w.dbp().set_bit());

    // Do not reset or replace a backup domain configured for another source.
    let clock_source = rcc.bdcr.read().rtcsel().bits();
    if clock_source != 0 && clock_source != 1 {
        return false;
    }

    // Start the 32.768 kHz LSE crystal and wait for it to stabilize.
    rcc.bdcr.modify(|_, w| w.lseon().set_bit());
    let mut timeout = 480_000_000u32;
    while !rcc.bdcr.read().lserdy().bit_is_set() && timeout != 0 {
        timeout -= 1;
    }
    if !rcc.bdcr.read().lserdy().bit_is_set() {
        return false;
    }

    // Select LSE only when no source has been selected; preserve an existing
    // LSE configuration and enable the RTC clock.
    rcc.bdcr.modify(|_, w| unsafe {
        if clock_source == 0 {
            w.rtcsel().bits(1).rtcen().set_bit()
        } else {
            w.rtcen().set_bit()
        }
    });

    // Reapply the RTC prescalers on every startup. The backup-domain calendar
    // may have been initialized by older firmware with different divider values.
    let calendar_initialized = rtc.isr.read().inits().bit_is_set();

    // Unlock RTC register write protection and enter initialization mode.
    write_protection_key(rtc, 0xCA);
    write_protection_key(rtc, 0x53);
    rtc.isr.modify(|_, w| w.init().set_bit());
    let mut timeout = 1_000_000u32;
    while !rtc.isr.read().initf().bit_is_set() && timeout != 0 {
        timeout -= 1;
    }
    if !rtc.isr.read().initf().bit_is_set() {
        write_protection_key(rtc, 0xFF);
        return false;
    }

    // LSE 32768 Hz / 128 / 256 = 1 Hz.
    // RM0433 requires separate writes to the two prescaler fields.
    rtc.prer.modify(|_, w| unsafe { w.prediv_s().bits(255) });
    rtc.prer.modify(|_, w| unsafe { w.prediv_a().bits(127) });
    rtc.cr.modify(|_, w| w.fmt().clear_bit());

    if !calendar_initialized {
        // Initialize midnight, 2001-01-01 (Monday; Monday = 1).
        // The year must be nonzero for the hardware INITS flag to latch.
        rtc.tr.write(|w| unsafe { w.bits(0) });
        rtc.dr.write(|w| unsafe { w.bits((1 << 13) | (1 << 8) | (1 << 16) | 1) });
    }

    rtc.isr.modify(|_, w| w.init().clear_bit());
    write_protection_key(rtc, 0xFF);

    // Synchronize calendar shadow registers after a CPU reset.
    rtc.isr.modify(|_, w| w.rsf().clear_bit());
    let mut timeout = 1_000_000u32;
    while !rtc.isr.read().rsf().bit_is_set() && timeout != 0 {
        timeout -= 1;
    }
    rtc.isr.read().rsf().bit_is_set()
}

#[inline]
fn write_protection_key(rtc: &pac::rtc::RegisterBlock, key: u8) {
    rtc.wpr.write(|w| unsafe { w.bits(key as u32) });
}

fn decode_bcd(value: u32) -> Option<u8> {
    let units = (value & 0x0F) as u8;
    let tens = ((value >> 4) & 0x0F) as u8;
    if units > 9 || tens > 9 {
        return None;
    }
    Some(tens * 10 + units)
}

/// Read one coherent RTC calendar snapshot: time and date are read together.
fn read_calendar() -> Option<(u8, u8, u8, u8, u8, u8)> {
    let rtc = unsafe { &*pac::RTC::ptr() };
    // RM0433 shadow-register sequence: SSR, TR, then DR releases the lock.
    let _subsecond = rtc.ssr.read().bits();
    let time = rtc.tr.read().bits();
    let date = rtc.dr.read().bits();

    let seconds = decode_bcd(time & 0x7F)?;
    let minutes = decode_bcd((time >> 8) & 0x7F)?;
    let hours = decode_bcd((time >> 16) & 0x3F)?;
    let day = decode_bcd(date & 0x3F)?;
    let month = decode_bcd((date >> 8) & 0x1F)?;
    let year = decode_bcd((date >> 16) & 0xFF)?;

    if hours >= 24 || minutes >= 60 || seconds >= 60
        || day == 0 || day > 31 || month == 0 || month > 12
    {
        return None;
    }
    Some((hours, minutes, seconds, day, month, year))
}


/// Measure both RTC prescaler ticks and calendar-second rollovers over
/// four seconds of DWT core-clock time. Expected values at 480 MHz are
/// approximately 1024 SSR decrements and 4 calendar seconds.
pub fn measure_clock_rate() -> (u8, bool, u16, u16, u16, u8) {
    let rcc = unsafe { &*pac::RCC::ptr() };
    let rtc = unsafe { &*pac::RTC::ptr() };

    let source = rcc.bdcr.read().rtcsel().bits();
    let lse_ready = rcc.bdcr.read().lserdy().bit_is_set();
    let prescaler = rtc.prer.read().bits();
    let prediv_a = ((prescaler >> 16) & 0x7F) as u16;
    let prediv_s = (prescaler & 0x7FFF) as u16;
    let modulus = prediv_s + 1;

    let mut previous_ssr = (rtc.ssr.read().bits() & 0x7FFF) as u16;
    let _ = rtc.tr.read().bits();
    let _ = rtc.dr.read().bits();
    let mut previous_second_of_day = None;
    let mut total_ticks = 0u32;
    let mut total_seconds = 0u32;

    // Four seconds at the configured 480 MHz core clock. This is below
    // the DWT counter's 32-bit wrap interval.
    let start = cortex_m::peripheral::DWT::cycle_count();
    while cortex_m::peripheral::DWT::cycle_count().wrapping_sub(start) < 1_920_000_000 {
        // Preserve the required SSR -> TR -> DR shadow-register read order.
        let ssr = (rtc.ssr.read().bits() & 0x7FFF) as u16;
        let time = rtc.tr.read().bits();
        let _date = rtc.dr.read().bits();

        // Accumulate every down-counter decrement; unlike a single start/end
        // subtraction this remains valid across multiple SSR reloads.
        total_ticks += ((previous_ssr as u32 + modulus as u32 - ssr as u32)
            % modulus as u32) as u32;
        previous_ssr = ssr;

        if let (Some(seconds), Some(minutes), Some(hours)) = (
            decode_bcd(time & 0x7F),
            decode_bcd((time >> 8) & 0x7F),
            decode_bcd((time >> 16) & 0x3F),
        ) {
            if hours < 24 && minutes < 60 && seconds < 60 {
                let second_of_day =
                    hours as u32 * 3600 + minutes as u32 * 60 + seconds as u32;
                if let Some(previous) = previous_second_of_day {
                    total_seconds += (second_of_day + 86_400 - previous) % 86_400;
                }
                previous_second_of_day = Some(second_of_day);
            }
        }
    }

    (
        source,
        lse_ready,
        prediv_a,
        prediv_s,
        total_ticks.min(u16::MAX as u32) as u16,
        total_seconds.min(u8::MAX as u32) as u8,
    )
}

/// Read the current time in 24-hour format from a coherent time/date snapshot.
pub fn read_time() -> Option<(u8, u8, u8)> {
    let (hours, minutes, seconds, _day, _month, _year) = read_calendar()?;
    Some((hours, minutes, seconds))
}

/// Return one calendar snapshot when either the time or date has changed.
/// The time and date are always taken from the same RTC shadow-register read.
pub fn calendar_second_boundary() -> Option<(u8, u8, u8, u8, u8, u8)> {
    let calendar = read_calendar()?;
    let (hours, minutes, seconds, day, month, year) = calendar;
    // Track the decoded time and date independently.
    let current_time = ((hours as u32) << 16) | ((minutes as u32) << 8) | seconds as u32;
    let current_date = ((year as u32) << 16) | ((month as u32) << 8) | day as u32;
    let previous_time = LAST_SECOND.swap(current_time, Ordering::AcqRel);
    let previous_date = LAST_DATE.swap(current_date, Ordering::AcqRel);
    if previous_time != u32::MAX
        && previous_date != u32::MAX
        && (previous_time != current_time || previous_date != current_date)
    {
        Some(calendar)
    } else {
        None
    }
}
