//! PS/2 keyboard receive-only host on PB15 (CLK) and PB14 (DATA).
//!
//! The foreground loop mirrors the reference PS2_PROCESS(): latch DATA while
//! CLK is low and consume it once when CLK returns high. No extra IRQ or timer.

use core::sync::atomic::{AtomicU8, Ordering};
use stm32h7xx_hal::pac;

const CLK_PIN: u32 = 1 << 15;
const DATA_PIN: u32 = 1 << 14;
const QUEUE_CAPACITY: u8 = 16;
const QUEUE_MASK: u8 = QUEUE_CAPACITY - 1;

static KEY_QUEUE: [AtomicU8; QUEUE_CAPACITY as usize] =
    [const { AtomicU8::new(0) }; QUEUE_CAPACITY as usize];
static QUEUE_HEAD: AtomicU8 = AtomicU8::new(0);
static QUEUE_TAIL: AtomicU8 = AtomicU8::new(0);

// Receiver state is touched only by the foreground poller.
static BIT_COUNT: AtomicU8 = AtomicU8::new(0);
static RX_BYTE: AtomicU8 = AtomicU8::new(0);
static RX_ONES: AtomicU8 = AtomicU8::new(0);
static RX_FRAME_OK: AtomicU8 = AtomicU8::new(1);
static EXTENDED: AtomicU8 = AtomicU8::new(0);
static BREAK_CODE: AtomicU8 = AtomicU8::new(0);
static PREVIOUS_CLK: AtomicU8 = AtomicU8::new(1);
static LAST_DATA: AtomicU8 = AtomicU8::new(1);
static CLOCK_EDGES: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static VALID_FRAMES: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static PARITY_ERRORS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static RX_RAW: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_RAW: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_BYTE: AtomicU8 = AtomicU8::new(0);
static LAST_PARITY: AtomicU8 = AtomicU8::new(0);
static LAST_PARITY_OK: AtomicU8 = AtomicU8::new(0);
static LAST_STOP: AtomicU8 = AtomicU8::new(0);

/// Configure PB15 as PS/2 CLK and PB14 as PS/2 DATA, both input-only.
pub(crate) fn init() {
    let rcc = unsafe { &*pac::RCC::ptr() };
    rcc.ahb4enr.modify(|_, w| w.gpioben().set_bit());
    rcc.apb4enr.modify(|_, w| w.syscfgen().set_bit());
    let _ = rcc.apb4enr.read();

    let gpiob = unsafe { &*pac::GPIOB::ptr() };
    // Input mode: never drive either open-collector PS/2 signal high.
    gpiob.moder.modify(|r, w| unsafe {
        w.bits(r.bits() & !((0b11 << 28) | (0b11 << 30)))
    });
    gpiob.pupdr.modify(|r, w| unsafe {
        w.bits((r.bits() & !((0b11 << 28) | (0b11 << 30))) | (0b01 << 28) | (0b01 << 30))
    });

    let levels = gpiob.idr.read().bits();
    PREVIOUS_CLK.store(((levels & CLK_PIN) != 0) as u8, Ordering::Relaxed);
    LAST_DATA.store(((levels & DATA_PIN) != 0) as u8, Ordering::Relaxed);
}

#[inline]
fn queue_key(key: u8) {
    let head = QUEUE_HEAD.load(Ordering::Relaxed);
    let tail = QUEUE_TAIL.load(Ordering::Acquire);
    if head.wrapping_sub(tail) >= QUEUE_CAPACITY {
        return;
    }
    KEY_QUEUE[(head & QUEUE_MASK) as usize].store(key, Ordering::Relaxed);
    QUEUE_HEAD.store(head.wrapping_add(1), Ordering::Release);
}

/// Return counters and the most recently completed raw frame for on-screen diagnostics.
pub(crate) fn diagnostics() -> (u32, u32, u32, u8, u8, u8, u8, u32) {
    (
        CLOCK_EDGES.load(Ordering::Relaxed),
        VALID_FRAMES.load(Ordering::Relaxed),
        LAST_RAW.load(Ordering::Relaxed),
        LAST_BYTE.load(Ordering::Relaxed),
        LAST_PARITY.load(Ordering::Relaxed),
        LAST_PARITY_OK.load(Ordering::Relaxed),
        LAST_STOP.load(Ordering::Relaxed),
        PARITY_ERRORS.load(Ordering::Relaxed),
    )
}

pub(crate) fn take_key_event() -> Option<u8> {
    let tail = QUEUE_TAIL.load(Ordering::Relaxed);
    if tail == QUEUE_HEAD.load(Ordering::Acquire) {
        return None;
    }
    let key = KEY_QUEUE[(tail & QUEUE_MASK) as usize].load(Ordering::Relaxed);
    QUEUE_TAIL.store(tail.wrapping_add(1), Ordering::Release);
    Some(key)
}

fn handle_scan_code(code: u8) {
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
    if released {
        return;
    }

    let key = match (extended, code) {
        (true, 0x75) => 0x52,  // Up
        (true, 0x72) => 0x51,  // Down
        (false, 0x5A) => 0x28, // Enter
        (false, 0x66) => 0x2A, // Backspace
        (false, 0x76) => 0x29, // Escape
        _ => return,
    };
    queue_key(key);
}

/// Sample DATA throughout CLK-low; decode exactly once on the rising edge.
#[inline]
pub(crate) fn poll() {
    let levels = unsafe { (&*pac::GPIOB::ptr()).idr.read().bits() };
    let clock = ((levels & CLK_PIN) != 0) as u8;

    if clock == 0 {
        LAST_DATA.store(((levels & DATA_PIN) != 0) as u8, Ordering::Relaxed);
        PREVIOUS_CLK.store(0, Ordering::Relaxed);
    } else if PREVIOUS_CLK.swap(1, Ordering::Relaxed) == 0 {
        CLOCK_EDGES.fetch_add(1, Ordering::Relaxed);
        process_data_bit(LAST_DATA.load(Ordering::Relaxed));
    }
}

/// Match the reference C++ Update() state sequence:
/// IDLE consumes the start slot without testing it, then 8 LSB-first data
/// bits, parity, and stop. Parity failure is remembered until the stop slot
/// so frame alignment is preserved. The reference does not test stop level.
#[inline]
fn process_data_bit(bit: u8) {
    let count = BIT_COUNT.load(Ordering::Relaxed);
    let raw = RX_RAW.load(Ordering::Relaxed) | ((bit as u32) << count);
    RX_RAW.store(raw, Ordering::Relaxed);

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
            LAST_PARITY.store(bit, Ordering::Relaxed);
            BIT_COUNT.store(10, Ordering::Relaxed);
        }
        10 => {
            let frame_ok = RX_FRAME_OK.load(Ordering::Relaxed);
            let byte = RX_BYTE.load(Ordering::Relaxed);
            LAST_RAW.store(raw, Ordering::Relaxed);
            LAST_BYTE.store(byte, Ordering::Relaxed);
            LAST_PARITY_OK.store(frame_ok, Ordering::Relaxed);
            LAST_STOP.store(bit, Ordering::Relaxed);
            if frame_ok != 0 {
                VALID_FRAMES.fetch_add(1, Ordering::Relaxed);
                handle_scan_code(byte);
            } else {
                PARITY_ERRORS.fetch_add(1, Ordering::Relaxed);
            }
            RX_RAW.store(0, Ordering::Relaxed);
            BIT_COUNT.store(0, Ordering::Relaxed);
        }
        _ => BIT_COUNT.store(0, Ordering::Relaxed),
    }
}
