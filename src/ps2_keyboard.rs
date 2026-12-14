//! PS/2 keyboard receive-only host on PB15 (CLK) and PB14 (DATA).
//!
//! The foreground loop mirrors the reference PS2_PROCESS(): latch DATA while
//! CLK is low and consume it once when CLK returns high. No extra IRQ or timer.

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, Ordering};
use stm32h7xx_hal::{interrupt, pac};

const CLK_PIN: u32 = 1 << 15;
const DATA_PIN: u32 = 1 << 14;
const QUEUE_CAPACITY: u8 = 16;
pub(crate) const KEY_UP: u16 = 0x100;
pub(crate) const KEY_DOWN: u16 = 0x101;
pub(crate) const KEY_LEFT: u16 = 0x102;
pub(crate) const KEY_RIGHT: u16 = 0x103;
pub(crate) const KEY_ENTER: u16 = 0x104;
pub(crate) const KEY_STOP: u16 = 0x107;
pub(crate) const KEY_AR2: u16 = 0x108;
pub(crate) const KEY_AR1: u16 = 0x109;
pub(crate) const KEY_RUS: u16 = 0x10A;
pub(crate) const KEY_LAT: u16 = 0x10B;
pub(crate) const KEY_PS: u16 = 0x10C;
pub(crate) const KEY_C1: u16 = 0x10D;
pub(crate) const KEY_RESET: u16 = 0x10E;
pub(crate) const KEY_PAGE_UP: u16 = 0x10F;
pub(crate) const KEY_PAGE_DOWN: u16 = 0x110;
pub(crate) const KEY_INSERT: u16 = 0x111;
pub(crate) const KEY_DELETE: u16 = 0x112;
pub(crate) const KEY_FIND: u16 = 0x113;
pub(crate) const KEY_MS_INSERT: u16 = 0x114;
pub(crate) const KEY_REMOVE: u16 = 0x115;
pub(crate) const KEY_SELECT: u16 = 0x116;
pub(crate) const KEY_PREV: u16 = 0x117;
pub(crate) const KEY_NEXT: u16 = 0x118;
pub(crate) const KEY_ESCAPE: u16 = 0x11A;
pub(crate) const KEY_SAVE: u16 = 0x11B;
const QUEUE_MASK: u8 = QUEUE_CAPACITY - 1;

// APB1 timer clock is 240 MHz (PCLK1=120 MHz, timer clock doubled).
// 240 MHz / (2399 + 1) = 100 kHz, a 10 us PS/2 sampling interval.
const SAMPLE_TIMER_RELOAD: u32 = 2_400 - 1;


static KEY_QUEUE: [AtomicU16; QUEUE_CAPACITY as usize] =
    [const { AtomicU16::new(0) }; QUEUE_CAPACITY as usize];
static QUEUE_HEAD: AtomicU8 = AtomicU8::new(0);
static QUEUE_TAIL: AtomicU8 = AtomicU8::new(0);
static SETTINGS_REQUESTED: AtomicBool = AtomicBool::new(false);

// Receiver state is owned by the TIM3 sampling interrupt.
static BIT_COUNT: AtomicU8 = AtomicU8::new(0);
static RX_BYTE: AtomicU8 = AtomicU8::new(0);
static RX_ONES: AtomicU8 = AtomicU8::new(0);
static RX_FRAME_OK: AtomicU8 = AtomicU8::new(1);
static EXTENDED: AtomicU8 = AtomicU8::new(0);
static BREAK_CODE: AtomicU8 = AtomicU8::new(0);
static SHIFT_DOWN: AtomicU8 = AtomicU8::new(0);
static CTRL_DOWN: AtomicU8 = AtomicU8::new(0);
static CTRL_C_HELD: AtomicU8 = AtomicU8::new(0);
static PREVIOUS_CLK: AtomicU8 = AtomicU8::new(1);
static LAST_DATA: AtomicU8 = AtomicU8::new(1);

// Lock state: Scroll Lock=bit 0, Num Lock=bit 1, Caps Lock=bit 2.
static LOCK_STATE: AtomicU8 = AtomicU8::new(0);
static LOCK_KEYS_DOWN: AtomicU8 = AtomicU8::new(0);
static LED_DESIRED: AtomicU8 = AtomicU8::new(0);
static LED_SENT: AtomicU8 = AtomicU8::new(0);
static LED_FAILED: AtomicU8 = AtomicU8::new(0xFF);
// 1=ACK bit high, 2=timeout, 3=keyboard RESEND.
// Snapshot of the final timed-out half-duplex transfer.

// Non-blocking host-to-keyboard LED command transmitter.
const TX_IDLE: u8 = 0;
const TX_INHIBIT: u8 = 1;
const TX_BITS: u8 = 2;
const TX_WAIT_ACK: u8 = 3;
const TX_WAIT_RESPONSE: u8 = 4;
const TX_INHIBIT_CYCLES: u32 = 48_000;
const TX_TIMEOUT_CYCLES: u32 = 9_600_000;
const BUS_IDLE_CYCLES: u32 = 480_000;
static TX_STATE: AtomicU8 = AtomicU8::new(TX_IDLE);
static TX_STAGE: AtomicU8 = AtomicU8::new(0);
static TX_BYTE: AtomicU8 = AtomicU8::new(0);
static TX_MASK: AtomicU8 = AtomicU8::new(0);
static TX_FALLS: AtomicU8 = AtomicU8::new(0);
static TX_RETRIES: AtomicU8 = AtomicU8::new(0);
static TX_STARTED: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_BUS_ACTIVITY: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static IGNORE_STOP_RISE: AtomicU8 = AtomicU8::new(0);

/// Configure PB15 as PS/2 CLK and PB14 as PS/2 DATA, both input-only.
pub(crate) fn init(core: &mut cortex_m::Peripherals) {
    let rcc = unsafe { &*pac::RCC::ptr() };
    rcc.ahb4enr.modify(|_, w| w.gpioben().set_bit());
    rcc.apb4enr.modify(|_, w| w.syscfgen().set_bit());
    let _ = rcc.apb4enr.read();

    let gpiob = unsafe { &*pac::GPIOB::ptr() };
    // Input mode: never drive either open-collector PS/2 signal high.
    gpiob.moder.modify(|_, w| {
        w.moder15().input().moder14().input()
    });
    gpiob.pupdr.modify(|_, w| unsafe {
        // The PAC marks PUPDR's enum writer unsafe even though all three
        // documented field values are valid.
        w.pupdr15().variant(pac::gpiob::pupdr::PUPDR0_A::PullUp)
            .pupdr14().variant(pac::gpiob::pupdr::PUPDR0_A::PullUp)
    });

    // PS/2 is open-collector: output mode may only pull a wire low.
    gpiob.otyper.modify(|_, w| {
        w.ot15().open_drain().ot14().open_drain()
    });
    gpiob.bsrr.write(|w| {
        w.br15().set_bit().br14().set_bit()
    });
    let levels = read_line_levels();
    PREVIOUS_CLK.store(((levels & CLK_PIN) != 0) as u8, Ordering::Relaxed);
    LAST_DATA.store(((levels & DATA_PIN) != 0) as u8, Ordering::Relaxed);
    LAST_BUS_ACTIVITY.store(cortex_m::peripheral::DWT::cycle_count(), Ordering::Relaxed);

    // TIM3 is dedicated to PS/2 sampling. Keep it below the raster-critical
    // TIM2/LTDC interrupts in priority, but above foreground emulator work.
    rcc.apb1lenr.modify(|_, w| w.tim3en().set_bit());
    let timer = unsafe { &*pac::TIM3::ptr() };
    timer.cr1.write(|w| w.cen().clear_bit());
    timer.psc.write(|w| w.psc().bits(0));
    timer.arr.write(|w| w.arr().bits(SAMPLE_TIMER_RELOAD as u16));
    timer.egr.write(|w| w.ug().set_bit());
    timer.sr.modify(|_, w| w.uif().clear_bit());
    timer.dier.modify(|_, w| w.uie().set_bit());
    timer.cnt.write(|w| w.cnt().bits(0));
    timer.cr1.modify(|_, w| w.cen().set_bit());

    unsafe {
        core.NVIC.set_priority(pac::Interrupt::TIM3, 2);
        cortex_m::peripheral::NVIC::unmask(pac::Interrupt::TIM3);
    }
    // Start with the keyboard's default LEDs-off state; do not transmit at boot.
}

// Sample both PS/2 lines from the periodic timer interrupt. This routine only
// updates receiver state and the event queue; it never calls emulator code.
#[allow(non_snake_case)]
#[interrupt]
fn TIM3() {
    let timer = unsafe { &*pac::TIM3::ptr() };
    if timer.sr.read().uif().bit_is_set() {
        timer.sr.modify(|_, w| w.uif().clear_bit());
        poll();
    }
}

#[inline]
fn queue_key(key: u16) {
    let head = QUEUE_HEAD.load(Ordering::Relaxed);
    let tail = QUEUE_TAIL.load(Ordering::Acquire);
    if head.wrapping_sub(tail) >= QUEUE_CAPACITY {
        return;
    }
    KEY_QUEUE[(head & QUEUE_MASK) as usize].store(key, Ordering::Relaxed);
    QUEUE_HEAD.store(head.wrapping_add(1), Ordering::Release);
}

/// Return whether the physical Ctrl key is currently held.
#[inline]
pub(crate) fn is_ctrl_down() -> bool {
    CTRL_DOWN.load(Ordering::Relaxed) != 0
}

pub(crate) fn take_key_event() -> Option<u16> {
    let tail = QUEUE_TAIL.load(Ordering::Relaxed);
    if tail == QUEUE_HEAD.load(Ordering::Acquire) {
        return None;
    }
    let key = KEY_QUEUE[(tail & QUEUE_MASK) as usize].load(Ordering::Relaxed);
    QUEUE_TAIL.store(tail.wrapping_add(1), Ordering::Release);
    Some(key)
}

/// Consume the dedicated host-settings request, independent of the guest key queue.
pub(crate) fn take_settings_request() -> bool {
    SETTINGS_REQUESTED.swap(false, Ordering::AcqRel)
}

fn handle_scan_code(code: u8) {
    if code == 0xFA {
        handle_led_ack();
        return;
    }
    if code == 0xFE {
        retry_led_byte();
        return;
    }
    if code == 0xE0 {
        EXTENDED.store(1, Ordering::Relaxed);
        return;
    }
    if code == 0xF0 {
        BREAK_CODE.store(1, Ordering::Relaxed);
        return;
    }

    let extended = EXTENDED.swap(0, Ordering::Relaxed) != 0;
    let released = BREAK_CODE.swap(0, Ordering::Relaxed) != 0;
    if extended {
        if code == 0x14 {
            CTRL_DOWN.store((!released) as u8, Ordering::Relaxed);
            return;
        }
        if code == 0x11 {
            if !released { queue_key(KEY_AR2); }
            return;
        }
        let navigation = match code {
            0x75 => Some(KEY_UP),
            0x72 => Some(KEY_DOWN),
            0x6B => Some(KEY_LEFT),
            0x74 => Some(KEY_RIGHT),
            0x6C => Some(KEY_FIND),       // Home -> MS7004 Find
            0x70 => Some(KEY_MS_INSERT),  // Insert -> MS7004 Insert
            0x71 => Some(KEY_REMOVE),     // Delete -> MS7004 Remove
            0x69 => Some(KEY_SELECT),     // End -> MS7004 Select
            0x7D => Some(KEY_PREV),       // Page Up -> MS7004 Previous
            0x7A => Some(KEY_NEXT),       // Page Down -> MS7004 Next
            0x1F => Some(KEY_RUS), // Left GUI / Left Windows
            0x2F => Some(KEY_LAT), // Right-side Application / Menu key (ЛАТ)
            _ => None,
        };
        if !released {
            if let Some(key) = navigation { queue_key(key); }
        }
        return;
    }
    if code == 0x06 { if !released { SETTINGS_REQUESTED.store(true, Ordering::Release); } return; } // F2 -> host settings
    if code == 0x76 { if !released { queue_key(KEY_ESCAPE); } return; } // Escape
    if code == 0x03 { if !released { queue_key(KEY_RESET); } return; } // F5 -> guest reset
    if code == 0x07 { if !released { queue_key(KEY_STOP); } return; } // F12 -> STOP
    if code == 0x09 { if !released { queue_key(KEY_SAVE); } return; } // F10 -> host settings save
    if code == 0x0C { if !released { queue_key(KEY_C1); } return; } // F4 -> С1 (SOH)
    if code == 0x04 { if !released { queue_key(KEY_AR1); } return; } // F3 -> AR1
    if code == 0x11 {
        if !released { queue_key(KEY_AR2); }
        return;
    }
    if code == 0x5A { if !released { queue_key(KEY_ENTER); } return; }
    if code == 0x0D { if !released { queue_key(0x09); } return; } // Tab -> HT
    {
        let lock_bit = match code {
            0x7E => 0x01, // Scroll Lock
            0x77 => 0x02, // Num Lock
            0x58 => 0x04, // Caps Lock
            _ => 0,
        };
        if lock_bit != 0 {
            if released {
                LOCK_KEYS_DOWN.fetch_and(!lock_bit, Ordering::Relaxed);
            } else {
                let was_down = LOCK_KEYS_DOWN.fetch_or(lock_bit, Ordering::Relaxed);
                if was_down & lock_bit == 0 {
                    let state = LOCK_STATE.fetch_xor(lock_bit, Ordering::Relaxed) ^ lock_bit;
                    LED_DESIRED.store(state, Ordering::Relaxed);
                    LED_FAILED.store(0xFF, Ordering::Relaxed);
                }
            }
            return;
        }
        if code == 0x14 {
            CTRL_DOWN.store((!released) as u8, Ordering::Relaxed);
            return;
        }
        if code == 0x12 || code == 0x59 {
            SHIFT_DOWN.store((!released) as u8, Ordering::Relaxed);
            return;
        }
    }
    if code == 0x21 {
        if released {
            CTRL_C_HELD.store(0, Ordering::Relaxed);
            return;
        }
        if CTRL_DOWN.load(Ordering::Relaxed) != 0 {
            if CTRL_C_HELD.swap(1, Ordering::Relaxed) == 0 {
                queue_key(0x03); // Ctrl+C -> ASCII ETX (RT-11/FODOS interrupt)
            }
            return;
        }
    }
    if released { return; }
    let shifted = SHIFT_DOWN.load(Ordering::Relaxed) != 0;
    let locks = LOCK_STATE.load(Ordering::Relaxed);
    let caps = locks & 0x04 != 0;
    let num = locks & 0x02 != 0;

    let ch = if extended {
        match code {
            0x4A => Some(b'/'),
            0x5A => Some(b'\n'),
            _ => None,
        }
    } else {
        match code {
            0x1C => Some(if shifted ^ caps { b'A' } else { b'a' }),
            0x32 => Some(if shifted ^ caps { b'B' } else { b'b' }),
            0x21 => Some(if shifted ^ caps { b'C' } else { b'c' }),
            0x23 => Some(if shifted ^ caps { b'D' } else { b'd' }),
            0x24 => Some(if shifted ^ caps { b'E' } else { b'e' }),
            0x2B => Some(if shifted ^ caps { b'F' } else { b'f' }),
            0x34 => Some(if shifted ^ caps { b'G' } else { b'g' }),
            0x33 => Some(if shifted ^ caps { b'H' } else { b'h' }),
            0x43 => Some(if shifted ^ caps { b'I' } else { b'i' }),
            0x3B => Some(if shifted ^ caps { b'J' } else { b'j' }),
            0x42 => Some(if shifted ^ caps { b'K' } else { b'k' }),
            0x4B => Some(if shifted ^ caps { b'L' } else { b'l' }),
            0x3A => Some(if shifted ^ caps { b'M' } else { b'm' }),
            0x31 => Some(if shifted ^ caps { b'N' } else { b'n' }),
            0x44 => Some(if shifted ^ caps { b'O' } else { b'o' }),
            0x4D => Some(if shifted ^ caps { b'P' } else { b'p' }),
            0x15 => Some(if shifted ^ caps { b'Q' } else { b'q' }),
            0x2D => Some(if shifted ^ caps { b'R' } else { b'r' }),
            0x1B => Some(if shifted ^ caps { b'S' } else { b's' }),
            0x2C => Some(if shifted ^ caps { b'T' } else { b't' }),
            0x3C => Some(if shifted ^ caps { b'U' } else { b'u' }),
            0x2A => Some(if shifted ^ caps { b'V' } else { b'v' }),
            0x1D => Some(if shifted ^ caps { b'W' } else { b'w' }),
            0x22 => Some(if shifted ^ caps { b'X' } else { b'x' }),
            0x35 => Some(if shifted ^ caps { b'Y' } else { b'y' }),
            0x1A => Some(if shifted ^ caps { b'Z' } else { b'z' }),
            0x16 => Some(if shifted { b'!' } else { b'1' }),
            0x1E => Some(if shifted { b'@' } else { b'2' }),
            0x26 => Some(if shifted { b'#' } else { b'3' }),
            0x25 => Some(if shifted { b'$' } else { b'4' }),
            0x2E => Some(if shifted { b'%' } else { b'5' }),
            0x36 => Some(if shifted { b'^' } else { b'6' }),
            0x3D => Some(if shifted { b'&' } else { b'7' }),
            0x3E => Some(if shifted { b'*' } else { b'8' }),
            0x46 => Some(if shifted { b'(' } else { b'9' }),
            0x45 => Some(if shifted { b')' } else { b'0' }),
            0x0E => Some(if shifted { b'~' } else { 0x60 }),
            0x4E => Some(if shifted { b'_' } else { b'-' }),
            0x55 => Some(if shifted { b'+' } else { b'=' }),
            0x54 => Some(if shifted { b'{' } else { b'[' }),
            0x5B => Some(if shifted { b'}' } else { b']' }),
            0x4C => Some(if shifted { b':' } else { b';' }),
            0x52 => Some(if shifted { b'"' } else { b'\'' }),
            0x5D => Some(if shifted { b'|' } else { b'\\' }),
            0x41 => Some(if shifted { b'<' } else { b',' }),
            0x49 => Some(if shifted { b'>' } else { b'.' }),
            0x4A => Some(if shifted { b'?' } else { b'/' }),
            0x29 => Some(b' '),
            0x5A => Some(b'\n'),
            0x66 => Some(0x08),
            0x70 => if num { Some(b'0') } else { None },
            0x69 => if num { Some(b'1') } else { None },
            0x72 => if num { Some(b'2') } else { None },
            0x7A => if num { Some(b'3') } else { None },
            0x6B => if num { Some(b'4') } else { None },
            0x73 => if num { Some(b'5') } else { None },
            0x74 => if num { Some(b'6') } else { None },
            0x6C => if num { Some(b'7') } else { None },
            0x75 => if num { Some(b'8') } else { None },
            0x7D => if num { Some(b'9') } else { None },
            0x71 => if num { Some(b'.') } else { None },
            0x79 => Some(b'+'),
            0x7B => Some(b'-'),
            0x7C => Some(b'*'),
            _ => None,
        }
    };
    if let Some(ch) = ch {
        queue_key(ch as u16);
    }
}

#[inline]
fn drive_line_low(pin: u32) {
    let gpio = unsafe { &*pac::GPIOB::ptr() };
    if pin == CLK_PIN {
        gpio.bsrr.write(|w| w.br15().set_bit());
        gpio.moder.modify(|_, w| w.moder15().output());
    } else {
        gpio.bsrr.write(|w| w.br14().set_bit());
        gpio.moder.modify(|_, w| w.moder14().output());
    }
}

#[inline]
fn release_line(pin: u32) {
    let gpio = unsafe { &*pac::GPIOB::ptr() };
    if pin == CLK_PIN {
        gpio.moder.modify(|_, w| w.moder15().input());
    } else {
        gpio.moder.modify(|_, w| w.moder14().input());
    }
}

#[inline]
fn read_line_levels() -> u32 {
    let gpio = unsafe { &*pac::GPIOB::ptr() };
    let levels = gpio.idr.read();
    (if levels.id15().bit_is_set() { CLK_PIN } else { 0 })
        | (if levels.id14().bit_is_set() { DATA_PIN } else { 0 })
}

fn begin_led_byte(byte: u8, stage: u8) {
    let now = cortex_m::peripheral::DWT::cycle_count();
    TX_BYTE.store(byte, Ordering::Relaxed);
    TX_STAGE.store(stage, Ordering::Relaxed);
    TX_FALLS.store(0, Ordering::Relaxed);
    TX_STARTED.store(now, Ordering::Relaxed);
    BIT_COUNT.store(0, Ordering::Relaxed);
    RX_BYTE.store(0, Ordering::Relaxed);
    RX_ONES.store(0, Ordering::Relaxed);
    RX_FRAME_OK.store(1, Ordering::Relaxed);
    IGNORE_STOP_RISE.store(0, Ordering::Relaxed);
    release_line(DATA_PIN);
    drive_line_low(CLK_PIN);
    PREVIOUS_CLK.store(0, Ordering::Relaxed);
    TX_STATE.store(TX_INHIBIT, Ordering::Release);
}

fn handle_led_ack() {
    if TX_STATE.load(Ordering::Acquire) != TX_WAIT_RESPONSE {
        return;
    }
    TX_RETRIES.store(0, Ordering::Relaxed);
    match TX_STAGE.load(Ordering::Relaxed) {
        1 => {
            let mask = LED_DESIRED.load(Ordering::Relaxed);
            TX_MASK.store(mask, Ordering::Relaxed);
            begin_led_byte(mask, 2);
        }
        2 => {
            LED_SENT.store(TX_MASK.load(Ordering::Relaxed), Ordering::Relaxed);
            LED_FAILED.store(0xFF, Ordering::Relaxed);
            TX_STAGE.store(0, Ordering::Relaxed);
            TX_STATE.store(TX_IDLE, Ordering::Release);
        }
        _ => TX_STATE.store(TX_IDLE, Ordering::Release),
    }
}

fn retry_led_byte() {
    if TX_STATE.load(Ordering::Acquire) == TX_WAIT_RESPONSE {
        retry_or_fail_led_byte();
    }
}

fn retry_or_fail_led_byte() {
    let retries = TX_RETRIES.load(Ordering::Relaxed);
    if retries < 1 {
        TX_RETRIES.store(retries + 1, Ordering::Relaxed);
        begin_led_byte(
            TX_BYTE.load(Ordering::Relaxed),
            TX_STAGE.load(Ordering::Relaxed),
        );
    } else {
        LED_FAILED.store(TX_MASK.load(Ordering::Relaxed), Ordering::Relaxed);
        TX_STATE.store(TX_IDLE, Ordering::Release);
    }
}

#[inline]
fn tx_falling_edge(now: u32) {
    let edge = TX_FALLS.load(Ordering::Relaxed);
    let byte = TX_BYTE.load(Ordering::Relaxed);
    match edge {
        // The request-to-send condition supplies the start bit; the first
        // device-generated clock pulse is for data bit 0.
        0..=7 => {
            let bit = (byte >> edge) & 1;
            if bit == 0 { drive_line_low(DATA_PIN); } else { release_line(DATA_PIN); }
        }
        8 => {
            // Odd parity: parity is 1 when the data has an even number of ones.
            if byte.count_ones() & 1 == 0 { release_line(DATA_PIN); } else { drive_line_low(DATA_PIN); }
        }
        9 => {
            release_line(DATA_PIN); // Stop bit; keyboard samples it on clock high.
            IGNORE_STOP_RISE.store(1, Ordering::Relaxed);
        }
        10 => {
            // The keyboard's separate low ACK pulse follows the stop bit.
            TX_STATE.store(TX_WAIT_ACK, Ordering::Release);
        }
        _ => {}
    }
    TX_FALLS.store(edge.saturating_add(1), Ordering::Relaxed);
    TX_STARTED.store(now, Ordering::Relaxed);
}

fn service_led_transmitter(now: u32, levels: u32) {
    if TX_STATE.load(Ordering::Acquire) != TX_IDLE {
        return;
    }
    let desired = LED_DESIRED.load(Ordering::Relaxed);
    if desired == LED_SENT.load(Ordering::Relaxed)
        || desired == LED_FAILED.load(Ordering::Relaxed)
    {
        return;
    }
    if levels & (CLK_PIN | DATA_PIN) != (CLK_PIN | DATA_PIN) {
        return;
    }
    if now.wrapping_sub(LAST_BUS_ACTIVITY.load(Ordering::Relaxed)) < BUS_IDLE_CYCLES {
        return;
    }
    TX_MASK.store(desired, Ordering::Relaxed);
    TX_RETRIES.store(0, Ordering::Relaxed);
    begin_led_byte(0xED, 1);
}

/// Poll receive traffic and the non-blocking host-to-keyboard LED transmitter.
pub(crate) fn poll() {
    let now = cortex_m::peripheral::DWT::cycle_count();
    let state = TX_STATE.load(Ordering::Acquire);
    if state == TX_INHIBIT {
        if now.wrapping_sub(TX_STARTED.load(Ordering::Relaxed)) >= TX_INHIBIT_CYCLES {
            drive_line_low(DATA_PIN); // Start bit.
            release_line(CLK_PIN);
            PREVIOUS_CLK.store(1, Ordering::Relaxed);
            TX_STATE.store(TX_BITS, Ordering::Release);
            TX_STARTED.store(now, Ordering::Relaxed);
        }
        return;
    }

    let levels = read_line_levels();
    let clock = ((levels & CLK_PIN) != 0) as u8;
    let data = ((levels & DATA_PIN) != 0) as u8;

    if clock == 0 {
        LAST_DATA.store(data, Ordering::Relaxed);
        if PREVIOUS_CLK.swap(0, Ordering::Relaxed) != 0 {
            LAST_BUS_ACTIVITY.store(now, Ordering::Relaxed);
            if TX_STATE.load(Ordering::Acquire) == TX_BITS {
                tx_falling_edge(now);
            }
        }
    } else if PREVIOUS_CLK.swap(1, Ordering::Relaxed) == 0 {
        LAST_BUS_ACTIVITY.store(now, Ordering::Relaxed);
        let rx_state = TX_STATE.load(Ordering::Acquire);
        if IGNORE_STOP_RISE.swap(0, Ordering::Relaxed) == 0 {
            if rx_state == TX_WAIT_ACK {
                // Consume the separate host-to-device ACK pulse. The command
                // response (normally 0xFA) is a subsequent full PS/2 frame.
                if LAST_DATA.load(Ordering::Relaxed) == 0 {
                    TX_STATE.store(TX_WAIT_RESPONSE, Ordering::Release);
                    TX_STARTED.store(now, Ordering::Relaxed);
                } else {
                    retry_or_fail_led_byte();
                }
            } else if rx_state == TX_IDLE || rx_state == TX_WAIT_RESPONSE {
                process_data_bit(LAST_DATA.load(Ordering::Relaxed));
            }
        }
    }

    let tx_state = TX_STATE.load(Ordering::Acquire);
    if (tx_state == TX_BITS || tx_state == TX_WAIT_ACK || tx_state == TX_WAIT_RESPONSE)
        && now.wrapping_sub(TX_STARTED.load(Ordering::Relaxed)) >= TX_TIMEOUT_CYCLES
    {
        retry_or_fail_led_byte();
    }
    service_led_transmitter(now, levels);
}

/// Match the reference C++ Update() state sequence:
/// IDLE consumes the start slot without testing it, then 8 LSB-first data
/// bits, parity, and stop. Parity failure is remembered until the stop slot
/// so frame alignment is preserved. The reference does not test stop level.
#[inline]
fn process_data_bit(bit: u8) {
    let count = BIT_COUNT.load(Ordering::Relaxed);

    match count {
        0 => {
            RX_BYTE.store(0, Ordering::Relaxed);
            RX_ONES.store(0, Ordering::Relaxed);
            RX_FRAME_OK.store(1, Ordering::Relaxed);
            BIT_COUNT.store(1, Ordering::Relaxed);
        }
        1..=8 => {
            let value = RX_BYTE.load(Ordering::Relaxed) | (bit << (count - 1));
            RX_BYTE.store(value, Ordering::Relaxed);
            RX_ONES.fetch_add(bit, Ordering::Relaxed);
            BIT_COUNT.store(count + 1, Ordering::Relaxed);
        }
        9 => {
            // Reference rejects when data XOR parity is even.
            let odd = ((RX_ONES.load(Ordering::Relaxed) + bit) & 1) == 1;
            RX_FRAME_OK.store(odd as u8, Ordering::Relaxed);
            BIT_COUNT.store(10, Ordering::Relaxed);
        }
        10 => {
            let frame_ok = RX_FRAME_OK.load(Ordering::Relaxed);
            let byte = RX_BYTE.load(Ordering::Relaxed);
            if frame_ok != 0 {
                handle_scan_code(byte);
            } else {
            }
            BIT_COUNT.store(0, Ordering::Relaxed);
        }
        _ => BIT_COUNT.store(0, Ordering::Relaxed),
    }
}
