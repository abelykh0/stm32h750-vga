//! TinyUSB Full-Speed host on the dedicated OTG_FS controller using PA11/PA12 (TinyUSB root port 0).

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};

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
    fn stm32_usb_host_port_state() -> u8;
    fn stm32_usb_host_hprt() -> u32;
    fn stm32_usb_host_gintsts() -> u32;
    fn stm32_usb_host_gintmsk() -> u32;
    fn stm32_usb_host_gotgctl() -> u32;
    fn stm32_usb_host_gccfg() -> u32;
    fn stm32_usb_host_gusbcfg() -> u32;
    fn stm32_usb_host_hcfg() -> u32;
    fn stm32_usb_host_pcgcctl() -> u32;
    fn stm32_usb_host_cid() -> u32;
    fn stm32_usb_host_gsnpsid() -> u32;
    fn stm32_usb_host_ghwcfg2() -> u32;
    fn stm32_usb_hid_interface_protocol(dev_addr: u8, instance: u8) -> u8;
    fn stm32_usb_hid_get_protocol(dev_addr: u8, instance: u8) -> u8;
    fn stm32_usb_hid_set_protocol(dev_addr: u8, instance: u8, protocol: u8) -> bool;
    fn stm32_usb_hid_receive_report(dev_addr: u8, instance: u8) -> bool;
}

static KEYBOARD_CONNECTED: AtomicBool = AtomicBool::new(false);
static KEYBOARD_DEVICE: AtomicU8 = AtomicU8::new(0);
static KEYBOARD_INSTANCE: AtomicU8 = AtomicU8::new(0);
static PREVIOUS_KEYS: [AtomicU8; 6] = [const { AtomicU8::new(0) }; 6];

static KEY_QUEUE: [AtomicU8; KEY_QUEUE_CAPACITY as usize] =
    [const { AtomicU8::new(0) }; KEY_QUEUE_CAPACITY as usize];
static KEY_QUEUE_HEAD: AtomicU8 = AtomicU8::new(0);
static KEY_QUEUE_TAIL: AtomicU8 = AtomicU8::new(0);

// TinyUSB's no-RTOS time source. DWT runs at 480 MHz and is already enabled
// by main(); accumulating deltas avoids the 8.9-second wrap of CYCCNT.
static LAST_CYCLE: AtomicU32 = AtomicU32::new(0);
static ELAPSED_MILLISECONDS: AtomicU32 = AtomicU32::new(0);
static REMAINDER_CYCLES: AtomicU32 = AtomicU32::new(0);
static LAST_RUNTIME_STATE: AtomicU8 = AtomicU8::new(0xFF);
static LAST_HPRT: AtomicU32 = AtomicU32::new(u32::MAX);
static LAST_GINTSTS: AtomicU32 = AtomicU32::new(u32::MAX);
static LAST_GINTMSK: AtomicU32 = AtomicU32::new(u32::MAX);
static LAST_USB_PAD: AtomicU32 = AtomicU32::new(u32::MAX);
static LAST_GOTGCTL: AtomicU32 = AtomicU32::new(u32::MAX);
static LAST_GCCFG: AtomicU32 = AtomicU32::new(u32::MAX);
static LAST_GUSBCFG: AtomicU32 = AtomicU32::new(u32::MAX);
static LAST_HCFG: AtomicU32 = AtomicU32::new(u32::MAX);
static LAST_PCGCCTL: AtomicU32 = AtomicU32::new(u32::MAX);
static LAST_CID: AtomicU32 = AtomicU32::new(u32::MAX);
static LAST_GSNPSID: AtomicU32 = AtomicU32::new(u32::MAX);
static LAST_GHWCFG2: AtomicU32 = AtomicU32::new(u32::MAX);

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


/// C-side TinyUSB initialization progress callback.
#[unsafe(no_mangle)]
pub extern "C" fn stm32_usb_host_diag(stage: u8) {
    crate::sdcard::show_usb_host_stage(stage);
}

/// Configure PA11/PA12 for the dedicated OTG_FS controller (AF10).
fn configure_usb_fs_host_pins() {
    let rcc = unsafe { &*pac::RCC::ptr() };
    rcc.ahb4enr.modify(|_, w| w.gpioaen().set_bit());
    let _ = rcc.ahb4enr.read();
    let gpioa = unsafe { &*pac::GPIOA::ptr() };
    // PA11 = DM, PA12 = DP (AF10). VBUS sensing remains disabled.
    gpioa.moder.modify(|r, w| unsafe {
        w.bits((r.bits() & !((0b11 << 22) | (0b11 << 24))) | (0b10 << 22) | (0b10 << 24))
    });
    gpioa.otyper.modify(|r, w| unsafe { w.bits(r.bits() & !((1 << 11) | (1 << 12))) });
    gpioa.ospeedr.modify(|r, w| unsafe { w.bits((r.bits() & !((0b11 << 22) | (0b11 << 24))) | (0b11 << 22) | (0b11 << 24)) });
    gpioa.pupdr.modify(|r, w| unsafe { w.bits(r.bits() & !((0b11 << 22) | (0b11 << 24))) });
    gpioa.afrh.modify(|r, w| unsafe { w.bits((r.bits() & !((0xF << 12) | (0xF << 16))) | (0xA << 12) | (0xA << 16)) });
}
/// Enable the USB supply detector, OTG_FS clock/reset, and TinyUSB host stack.
pub(crate) fn init(nvic: &mut NVIC) -> bool {
    crate::sdcard::show_usb_host_stage(0);
    let pwr = unsafe { &*pac::PWR::ptr() };
    pwr.cr3.modify(|_, w| w.usb33den().set_bit());
    let mut usb_supply_ready = false;
    for _ in 0..1_000_000 {
        if pwr.cr3.read().usb33rdy().bit_is_set() {
            usb_supply_ready = true;
            break;
        }
        core::hint::spin_loop();
    }
    if !usb_supply_ready {
        crate::sdcard::show_usb_host_stage(4);
        return false;
    }
    crate::sdcard::show_usb_host_stage(1);

    configure_usb_fs_host_pins();

    let rcc = unsafe { &*pac::RCC::ptr() };
    rcc.ahb1enr.modify(|_, w| w.usb2otgen().set_bit());
    let _ = rcc.ahb1enr.read();
    rcc.ahb1rstr.modify(|_, w| w.usb2otgrst().set_bit());
    for _ in 0..32 { cortex_m::asm::nop(); }
    rcc.ahb1rstr.modify(|_, w| w.usb2otgrst().clear_bit());
    crate::sdcard::show_usb_host_stage(2);

    LAST_CYCLE.store(cortex_m::peripheral::DWT::cycle_count(), Ordering::Relaxed);
    ELAPSED_MILLISECONDS.store(0, Ordering::Relaxed);
    REMAINDER_CYCLES.store(0, Ordering::Relaxed);

    unsafe {
        nvic.set_priority(pac::Interrupt::OTG_FS, 3);
        NVIC::unpend(pac::Interrupt::OTG_FS);
        NVIC::mask(pac::Interrupt::OTG_FS);
    }

    let initialized = unsafe { stm32_usb_host_init() };
    crate::sdcard::show_usb_host_stage(if initialized { 3 } else { 5 });
    if initialized {
        unsafe {
            NVIC::unpend(pac::Interrupt::OTG_FS);
            NVIC::unmask(pac::Interrupt::OTG_FS);
        }
    }
    initialized
}

/// Run TinyUSB's non-blocking host event task from the foreground loop.
#[inline]
pub(crate) fn task() {
    unsafe { stm32_usb_host_task() };
    // Read physical port connection and TinyUSB default-address enumeration state.
    let port_state = unsafe { stm32_usb_host_port_state() };
    let hprt = unsafe { stm32_usb_host_hprt() };
    let gintsts = unsafe { stm32_usb_host_gintsts() };
    let gintmsk = unsafe { stm32_usb_host_gintmsk() };
    // GPIO IDR reads the physical pad levels independently of the DWC2 PHY's line-state decoder.
    let gpioa = unsafe { &*pac::GPIOA::ptr() };
    let pad_levels = (gpioa.idr.read().bits() >> 11) & 0x03; // bit 1 = PA12/DP, bit 0 = PA11/DM
    let gotgctl = unsafe { stm32_usb_host_gotgctl() };
    let gccfg = unsafe { stm32_usb_host_gccfg() };
    let gusbcfg = unsafe { stm32_usb_host_gusbcfg() };
    let hcfg = unsafe { stm32_usb_host_hcfg() };
    let pcgcctl = unsafe { stm32_usb_host_pcgcctl() };
    let cid = unsafe { stm32_usb_host_cid() };
    let gsnpsid = unsafe { stm32_usb_host_gsnpsid() };
    let ghwcfg2 = unsafe { stm32_usb_host_ghwcfg2() };
    if LAST_HPRT.swap(hprt, Ordering::AcqRel) != hprt
        || LAST_GINTSTS.swap(gintsts, Ordering::AcqRel) != gintsts
        || LAST_GINTMSK.swap(gintmsk, Ordering::AcqRel) != gintmsk
        || LAST_USB_PAD.swap(pad_levels, Ordering::AcqRel) != pad_levels
        || LAST_GOTGCTL.swap(gotgctl, Ordering::AcqRel) != gotgctl
        || LAST_GCCFG.swap(gccfg, Ordering::AcqRel) != gccfg
        || LAST_GUSBCFG.swap(gusbcfg, Ordering::AcqRel) != gusbcfg
        || LAST_HCFG.swap(hcfg, Ordering::AcqRel) != hcfg
        || LAST_PCGCCTL.swap(pcgcctl, Ordering::AcqRel) != pcgcctl
        || LAST_CID.swap(cid, Ordering::AcqRel) != cid
        || LAST_GSNPSID.swap(gsnpsid, Ordering::AcqRel) != gsnpsid
        || LAST_GHWCFG2.swap(ghwcfg2, Ordering::AcqRel) != ghwcfg2
    {
        crate::sdcard::show_usb_host_registers(hprt, gintsts, gintmsk, pad_levels, gotgctl, gccfg, gusbcfg, hcfg, pcgcctl, cid, gsnpsid, ghwcfg2);
    }
    let state = if KEYBOARD_CONNECTED.load(Ordering::Acquire) { 3 }
        else if port_state & 0x02 != 0 { 2 }
        else if port_state & 0x01 != 0 { 1 }
        else { 0 };
    if LAST_RUNTIME_STATE.swap(state, Ordering::AcqRel) != state {
        crate::sdcard::show_usb_runtime_status(state);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn tusb_time_millis_api() -> u32 {
    let now = cortex_m::peripheral::DWT::cycle_count();
    let previous = LAST_CYCLE.swap(now, Ordering::AcqRel);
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
fn OTG_FS() {
    unsafe { stm32_usb_host_irq() };
}
