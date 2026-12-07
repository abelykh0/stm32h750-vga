//! PS/2 keyboard receive-only host on PB15 (CLK) and PB14 (DATA).
//!
//! The foreground loop continuously samples GPIOB, like the reference
//! PS2_PROCESS() routine: latch DATA while CLK is low, then consume that
//! sampled bit when CLK returns high. No additional interrupt or timer is used.
//! PS/2 scan-code set 2 is assumed (the common keyboard power-on default).

use core::sync::atomic::{AtomicU8, Ordering};
use stm32h7xx_hal::pac;

const CLK_PIN: u32 = 1 << 15;
const DATA_PIN: u32 = 1 << 14;
const QUEUE_CAPACITY: u8 = 16;
const QUEUE_MASK: u8 = QUEUE_CAPACITY - 1;

// Single-producer (foreground poller), single-consumer (foreground) event queue.
static KEY_QUEUE: [AtomicU8; QUEUE_CAPACITY as usize] =
    [const { AtomicU8::new(0) }; QUEUE_CAPACITY as usize];
static QUEUE_HEAD: AtomicU8 = AtomicU8::new(0);
static QUEUE_TAIL: AtomicU8 = AtomicU8::new(0);

// Receiver state is touched only by the foreground poller.
static BIT_COUNT: AtomicU8 = AtomicU8::new(0);
static RX_BYTE: AtomicU8 = AtomicU8::new(0);
static RX_ONES: AtomicU8 = AtomicU8::new(0);
static EXTENDED: AtomicU8 = AtomicU8::new(0);
static BREAK_CODE: AtomicU8 = AtomicU8::new(0);
static PREVIOUS_CLK: AtomicU8 = AtomicU8::new(1);
static LAST_DATA: AtomicU8 = AtomicU8::new(1);
static CLOCK_EDGES: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static VALID_FRAMES: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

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
    // Weak internal pull-ups provide an idle-high fallback. External pull-ups
    // to 3.3 V are preferred for reliable PS/2 edges.
    gpiob.pupdr.modify(|r, w| unsafe {
        w.bits((r.bits() & !((0b11 << 28) | (0b11 << 30))) | (0b01 << 28) | (0b01 << 30))
    });

    // Seed the level tracker from the current idle clock level. No EXTI
    // line or additional interrupt is enabled; poll() runs in the foreground.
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

/// Return the number of observed clock cycles and valid PS/2 frames.
pub(crate) fn diagnostics() -> (u32, u32) {
    (CLOCK_EDGES.load(Ordering::Relaxed), VALID_FRAMES.load(Ordering::Relaxed))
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

    // Emit the same key identifiers used by the previous USB-HID display path.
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

/// Poll the PS/2 lines continuously from the foreground loop.
///
/// DATA is latched throughout the CLK-low phase. The latched bit is passed to
/// the frame decoder on the following CLK rising edge, matching the reference
/// implementation's sampling sequence while keeping video IRQs unchanged.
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

#[inline]
fn process_data_bit(bit: u8) {
    let count = BIT_COUNT.load(Ordering::Relaxed);

    match count {
        0 => {
            if bit == 0 {
                RX_BYTE.store(0, Ordering::Relaxed);
                RX_ONES.store(0, Ordering::Relaxed);
                BIT_COUNT.store(1, Ordering::Relaxed);
            }
        }
        1..=8 => {
            let value = RX_BYTE.load(Ordering::Relaxed) | (bit << (count - 1));
            RX_BYTE.store(value, Ordering::Relaxed);
            RX_ONES.fetch_add(bit, Ordering::Relaxed);
            BIT_COUNT.store(count + 1, Ordering::Relaxed);
        }
        9 => {
            // Data plus parity must contain an odd number of set bits.
            if (RX_ONES.load(Ordering::Relaxed) ^ bit) == 1 {
                BIT_COUNT.store(10, Ordering::Relaxed);
            } else {
                BIT_COUNT.store(0, Ordering::Relaxed);
            }
        }
        10 => {
            if bit == 1 {
                VALID_FRAMES.fetch_add(1, Ordering::Relaxed);
                handle_scan_code(RX_BYTE.load(Ordering::Relaxed));
            }
            BIT_COUNT.store(0, Ordering::Relaxed);
        }
        _ => BIT_COUNT.store(0, Ordering::Relaxed),
    }
}
