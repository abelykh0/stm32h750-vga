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
static SHIFT_DOWN: AtomicU8 = AtomicU8::new(0);
static PREVIOUS_CLK: AtomicU8 = AtomicU8::new(1);
static LAST_DATA: AtomicU8 = AtomicU8::new(1);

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
    if !extended && (code == 0x12 || code == 0x59) {
        SHIFT_DOWN.store((!released) as u8, Ordering::Relaxed);
        return;
    }
    if released || extended {
        return;
    }

    let shifted = SHIFT_DOWN.load(Ordering::Relaxed) != 0;
    let ch = match code {
        0x1C => if shifted { b'A' } else { b'a' },
        0x32 => if shifted { b'B' } else { b'b' },
        0x21 => if shifted { b'C' } else { b'c' },
        0x23 => if shifted { b'D' } else { b'd' },
        0x24 => if shifted { b'E' } else { b'e' },
        0x2B => if shifted { b'F' } else { b'f' },
        0x34 => if shifted { b'G' } else { b'g' },
        0x33 => if shifted { b'H' } else { b'h' },
        0x43 => if shifted { b'I' } else { b'i' },
        0x3B => if shifted { b'J' } else { b'j' },
        0x42 => if shifted { b'K' } else { b'k' },
        0x4B => if shifted { b'L' } else { b'l' },
        0x3A => if shifted { b'M' } else { b'm' },
        0x31 => if shifted { b'N' } else { b'n' },
        0x44 => if shifted { b'O' } else { b'o' },
        0x4D => if shifted { b'P' } else { b'p' },
        0x15 => if shifted { b'Q' } else { b'q' },
        0x2D => if shifted { b'R' } else { b'r' },
        0x1B => if shifted { b'S' } else { b's' },
        0x2C => if shifted { b'T' } else { b't' },
        0x3C => if shifted { b'U' } else { b'u' },
        0x2A => if shifted { b'V' } else { b'v' },
        0x1D => if shifted { b'W' } else { b'w' },
        0x22 => if shifted { b'X' } else { b'x' },
        0x35 => if shifted { b'Y' } else { b'y' },
        0x1A => if shifted { b'Z' } else { b'z' },
        0x16 => if shifted { b'!' } else { b'1' },
        0x1E => if shifted { b'@' } else { b'2' },
        0x26 => if shifted { b'#' } else { b'3' },
        0x25 => if shifted { b'$' } else { b'4' },
        0x2E => if shifted { b'%' } else { b'5' },
        0x36 => if shifted { b'^' } else { b'6' },
        0x3D => if shifted { b'&' } else { b'7' },
        0x3E => if shifted { b'*' } else { b'8' },
        0x46 => if shifted { b'(' } else { b'9' },
        0x45 => if shifted { b')' } else { b'0' },
        0x0E => if shifted { b'~' } else { b'`' },
        0x4E => if shifted { b'_' } else { b'-' },
        0x55 => if shifted { b'+' } else { b'=' },
        0x54 => if shifted { b'{' } else { b'[' },
        0x5B => if shifted { b'}' } else { b']' },
        0x4C => if shifted { b':' } else { b';' },
        0x52 => if shifted { b'"' } else { b'\'' },
        0x5D => if shifted { b'|' } else { b'\\' },
        0x41 => if shifted { b'<' } else { b',' },
        0x49 => if shifted { b'>' } else { b'.' },
        0x4A => if shifted { b'?' } else { b'/' },
        0x29 => b' ',
        0x5A => b'\n',
        0x66 => 0x08,
        _ => return,
    };
    queue_key(ch);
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
