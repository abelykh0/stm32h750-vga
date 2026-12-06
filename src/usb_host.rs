//! TinyUSB Full-Speed host on OTG_HS1's integrated PHY.

use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use cortex_m::peripheral::NVIC;
use stm32h7xx_hal::{interrupt, pac};

const CYCLES_PER_MILLISECOND: u64 = 480_000;
const KEY_QUEUE_CAPACITY: u8 = 16;
const KEY_QUEUE_MASK: u8 = KEY_QUEUE_CAPACITY - 1;

const HID_KEY_ENTER: u8 = 0x28;
const HID_KEY_ESCAPE: u8 = 0x29;
const HID_KEY_BACKSPACE: u8 = 0x2A;
const HID_KEY_DOWN: u8 = 0x51;
const HID_KEY_UP: u8 = 0x52;

unsafe extern "C" {
    fn stm32_usb_host_init() -> bool;
    fn stm32_usb_host_task();
    fn stm32_usb_host_irq();
    fn stm32_usb_hid_interface_protocol(dev_addr: u8, instance: u8) -> u8;
    fn stm32_usb_hid_get_protocol(dev_addr: u8, instance: u8) -> u8;
    fn stm32_usb_hid_set_protocol(dev_addr: u8, instance: u8, protocol: u8) -> bool;
    fn stm32_usb_hid_receive_report(dev_addr: u8, instance: u8) -> bool;
}

static KEYBOARD_CONNECTED: AtomicBool = AtomicBool::new(false);
static KEYBOARD_STATUS_PENDING: AtomicBool = AtomicBool::new(false);
static KEYBOARD_DEVICE: AtomicU8 = AtomicU8::new(0);
static KEYBOARD_INSTANCE: AtomicU8 = AtomicU8::new(0);
static PREVIOUS_KEYS: [AtomicU8; 6] = [const { AtomicU8::new(0) }; 6];

static KEY_QUEUE: [AtomicU8; KEY_QUEUE_CAPACITY as usize] =
    [const { AtomicU8::new(0) }; KEY_QUEUE_CAPACITY as usize];
static KEY_QUEUE_HEAD: AtomicU8 = AtomicU8::new(0);
static KEY_QUEUE_TAIL: AtomicU8 = AtomicU8::new(0);

// TinyUSB's no-RTOS time source. DWT runs at 480 MHz and is already enabled
// by main(); accumulating deltas avoids the 8.9-second wrap of CYCCNT.
static LAST_CYCLE: AtomicU8 = AtomicU8::new(0);
static LAST_CYCLE_WORD: AtomicU32Compat = AtomicU32Compat::new(0);
static ELAPSED_MILLISECONDS: AtomicU32Compat = AtomicU32Compat::new(0);
static REMAINDER_CYCLES: AtomicU32Compat = AtomicU32Compat::new(0);

// A small wrapper keeps the declarations above independent of target-specific
// 64-bit atomics; all updates are 32-bit and TinyUSB calls this from task context.
struct AtomicU32Compat(core::sync::atomic::AtomicU32);

impl AtomicU32Compat {
    const fn new(value: u32) -> Self {
        Self(core::sync::atomic::AtomicU32::new(value))
    }

    fn load(&self, order: Ordering) -> u32 {
        self.0.load(order)
    }

    fn store(&self, value: u32, order: Ordering) {
        self.0.store(value, order);
    }

    fn fetch_add(&self, value: u32, order: Ordering) -> u32 {
        self.0.fetch_add(value, order)
    }
}

fn queue_clear() {
    let head = KEY_QUEUE_HEAD.load(Ordering::Acquire);
    KEY_QUEUE_TAIL.store(head, Ordering::Release);
}

fn queue_push(key: u8) {
    let head = KEY_QUEUE_HEAD.load(Ordering::Relaxed);
    let tail = KEY_QUEUE_TAIL.load(Ordering::Acquire);
    if head.wrapping_sub(tail) >= KEY_QUEUE_CAPACITY {
        return;
    }

    KEY_QUEUE[(head & KEY_QUEUE_MASK) as usize].store(key, Ordering::Relaxed);
    KEY_QUEUE_HEAD.store(head.wrapping_add(1), Ordering::Release);
}

pub(crate) fn take_key_event() -> Option<u8> {
    let tail = KEY_QUEUE_TAIL.load(Ordering::Relaxed);
    if tail == KEY_QUEUE_HEAD.load(Ordering::Acquire) {
        return None;
    }

    let key = KEY_QUEUE[(tail & KEY_QUEUE_MASK) as usize].load(Ordering::Relaxed);
    KEY_QUEUE_TAIL.store(tail.wrapping_add(1), Ordering::Release);
    Some(key)
}

pub(crate) fn take_keyboard_status() -> Option<bool> {
    if KEYBOARD_STATUS_PENDING.swap(false, Ordering::AcqRel) {
        Some(KEYBOARD_CONNECTED.load(Ordering::Acquire))
    } else {
        None
    }
}

/// Enable the USB supply detector, OTG_HS1 clock, and Full-Speed host stack.
pub(crate) fn init(nvic: &mut NVIC) -> bool {
    let pwr = unsafe { &*pac::PWR::ptr() };
    pwr.cr3.modify(|_, w| w.usb33den().set_bit());
    while pwr.cr3.read().usb33rdy().bit_is_clear() {
        core::hint::spin_loop();
    }

    let rcc = unsafe { &*pac::RCC::ptr() };
    rcc.ahb1enr.modify(|_, w| w.usb1otghsen().set_bit());
    let _ = rcc.ahb1enr.read();

    rcc.ahb1rstr.modify(|_, w| w.usb1otghsrst().set_bit());
    for _ in 0..32 {
        cortex_m::asm::nop();
    }
    rcc.ahb1rstr.modify(|_, w| w.usb1otghsrst().clear_bit());

    LAST_CYCLE_WORD.store(cortex_m::peripheral::DWT::cycle_count(), Ordering::Relaxed);
    ELAPSED_MILLISECONDS.store(0, Ordering::Relaxed);
    REMAINDER_CYCLES.store(0, Ordering::Relaxed);

    unsafe {
        nvic.set_priority(pac::Interrupt::OTG_HS, 3);
        NVIC::unpend(pac::Interrupt::OTG_HS);
        NVIC::mask(pac::Interrupt::OTG_HS);
    }

    let initialized = unsafe { stm32_usb_host_init() };
    if initialized {
        unsafe {
            NVIC::unpend(pac::Interrupt::OTG_HS);
            NVIC::unmask(pac::Interrupt::OTG_HS);
        }
    }
    initialized
}

/// Run TinyUSB's non-blocking host event task from the foreground loop.
#[inline]
pub(crate) fn task() {
    unsafe { stm32_usb_host_task() };
}

#[unsafe(no_mangle)]
pub extern "C" fn tusb_time_millis_api() -> u32 {
    let now = cortex_m::peripheral::DWT::cycle_count();
    let previous = LAST_CYCLE_WORD.0.swap(now, Ordering::AcqRel);
    let elapsed = now.wrapping_sub(previous) as u64
        + REMAINDER_CYCLES.load(Ordering::Relaxed) as u64;

    let milliseconds = (elapsed / CYCLES_PER_MILLISECOND) as u32;
    REMAINDER_CYCLES.store(
        (elapsed % CYCLES_PER_MILLISECOND) as u32,
        Ordering::Relaxed,
    );
    if milliseconds != 0 {
        ELAPSED_MILLISECONDS.fetch_add(milliseconds, Ordering::AcqRel);
    }
    ELAPSED_MILLISECONDS.load(Ordering::Acquire)
}

#[unsafe(no_mangle)]
pub extern "C" fn tuh_hid_mount_cb(
    dev_addr: u8,
    instance: u8,
    _report_desc: *const u8,
    _desc_len: u16,
) {
    let protocol = unsafe { stm32_usb_hid_interface_protocol(dev_addr, instance) };
    if protocol != 1 {
        return;
    }

    KEYBOARD_DEVICE.store(dev_addr, Ordering::Release);
    KEYBOARD_INSTANCE.store(instance, Ordering::Release);
    queue_clear();
    for key in &PREVIOUS_KEYS {
        key.store(0, Ordering::Relaxed);
    }

    KEYBOARD_CONNECTED.store(true, Ordering::Release);
    KEYBOARD_STATUS_PENDING.store(true, Ordering::Release);

    let current_protocol = unsafe { stm32_usb_hid_get_protocol(dev_addr, instance) };
    if current_protocol != 0 {
        let _ = unsafe { stm32_usb_hid_set_protocol(dev_addr, instance, 0) };
    } else {
        let _ = unsafe { stm32_usb_hid_receive_report(dev_addr, instance) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn tuh_hid_umount_cb(dev_addr: u8, instance: u8) {
    if KEYBOARD_DEVICE.load(Ordering::Acquire) != dev_addr
        || KEYBOARD_INSTANCE.load(Ordering::Acquire) != instance
    {
        return;
    }

    KEYBOARD_DEVICE.store(0, Ordering::Release);
    KEYBOARD_INSTANCE.store(0, Ordering::Release);
    KEYBOARD_CONNECTED.store(false, Ordering::Release);
    KEYBOARD_STATUS_PENDING.store(true, Ordering::Release);
    queue_clear();
    for key in &PREVIOUS_KEYS {
        key.store(0, Ordering::Relaxed);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn tuh_hid_set_protocol_complete_cb(
    dev_addr: u8,
    instance: u8,
    protocol: u8,
) {
    if KEYBOARD_DEVICE.load(Ordering::Acquire) != dev_addr
        || KEYBOARD_INSTANCE.load(Ordering::Acquire) != instance
    {
        return;
    }

    if protocol == 0 {
        let _ = unsafe { stm32_usb_hid_receive_report(dev_addr, instance) };
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn tuh_hid_report_received_cb(
    dev_addr: u8,
    instance: u8,
    report: *const u8,
    len: u16,
) {
    if KEYBOARD_DEVICE.load(Ordering::Acquire) != dev_addr
        || KEYBOARD_INSTANCE.load(Ordering::Acquire) != instance
    {
        return;
    }

    if len >= 8 && !report.is_null() {
        let bytes = unsafe { core::slice::from_raw_parts(report, len as usize) };
        for key in bytes[2..8].iter().copied() {
            if key == 0 {
                continue;
            }

            let was_pressed = PREVIOUS_KEYS
                .iter()
                .any(|previous| previous.load(Ordering::Relaxed) == key);
            if !was_pressed
                && matches!(
                    key,
                    HID_KEY_UP | HID_KEY_DOWN | HID_KEY_ENTER | HID_KEY_BACKSPACE | HID_KEY_ESCAPE
                )
            {
                queue_push(key);
            }
        }

        for (previous, key) in PREVIOUS_KEYS.iter().zip(bytes[2..8].iter().copied()) {
            previous.store(key, Ordering::Relaxed);
        }
    }

    if KEYBOARD_DEVICE.load(Ordering::Acquire) == dev_addr
        && KEYBOARD_INSTANCE.load(Ordering::Acquire) == instance
    {
        let _ = unsafe { stm32_usb_hid_receive_report(dev_addr, instance) };
    }
}

#[allow(non_snake_case)]
#[interrupt]
fn OTG_HS() {
    unsafe { stm32_usb_host_irq() };
}
