//! Isolated ST STM32H7 HAL HCD host-detection test on OTG_FS (PA11/PA12).
//! This intentionally stops at physical attach detection; it does not enumerate HID.

use core::sync::atomic::{AtomicU32, Ordering};

use cortex_m::peripheral::NVIC;
use stm32h7xx_hal::{interrupt, pac};

unsafe extern "C" {
    fn stm32_hal_host_init() -> u8;
    fn stm32_hal_host_irq();
    fn stm32_hal_host_init_status() -> u8;
    fn stm32_hal_host_connect_callbacks() -> u32;
    fn stm32_hal_host_hprt() -> u32;
    fn stm32_hal_host_gintsts() -> u32;
    fn stm32_hal_host_gintmsk() -> u32;
    fn stm32_hal_host_gccfg() -> u32;
    fn stm32_hal_host_gusbcfg() -> u32;
    fn stm32_hal_host_pcgcctl() -> u32;
    fn stm32_hal_host_hcfg() -> u32;
    fn stm32_hal_host_hfir() -> u32;
    fn stm32_hal_host_gpioa_idr() -> u32;
    fn stm32_hal_host_gpioa_afrh() -> u32;
    fn stm32_hal_host_usbsel() -> u32;
    fn stm32_hal_host_port_connected() -> u8;
}

static LAST_STATUS: AtomicU32 = AtomicU32::new(u32::MAX);
static LAST_CALLBACKS: AtomicU32 = AtomicU32::new(u32::MAX);
static LAST_HPRT: AtomicU32 = AtomicU32::new(u32::MAX);
static LAST_GINTSTS: AtomicU32 = AtomicU32::new(u32::MAX);
static LAST_REGS: AtomicU32 = AtomicU32::new(u32::MAX);
// Register snapshots are diagnostic only. Poll at 10 Hz rather than
// continuously competing with the interrupt-driven MDMA/DMA2D scanline refill.
static LAST_DIAGNOSTIC_POLL: AtomicU32 = AtomicU32::new(0);
const DIAGNOSTIC_POLL_INTERVAL_CYCLES: u32 = 48_000_000;

fn configure_usb_fs_host_pins() {
    let rcc = unsafe { &*pac::RCC::ptr() };
    rcc.ahb4enr.modify(|_, w| w.gpioaen().set_bit());
    let _ = rcc.ahb4enr.read();
    let gpioa = unsafe { &*pac::GPIOA::ptr() };
    // PA11 = DM, PA12 = DP (AF10), matching the existing TinyUSB host test.
    gpioa.moder.modify(|r, w| unsafe {
        w.bits((r.bits() & !((0b11 << 22) | (0b11 << 24))) | (0b10 << 22) | (0b10 << 24))
    });
    gpioa.otyper.modify(|r, w| unsafe { w.bits(r.bits() & !((1 << 11) | (1 << 12))) });
    gpioa.ospeedr.modify(|r, w| unsafe {
        w.bits((r.bits() & !((0b11 << 22) | (0b11 << 24))) | (0b11 << 22) | (0b11 << 24))
    });
    gpioa.pupdr.modify(|r, w| unsafe { w.bits(r.bits() & !((0b11 << 22) | (0b11 << 24))) });
    gpioa.afrh.modify(|r, w| unsafe {
        w.bits((r.bits() & !((0xF << 12) | (0xF << 16))) | (0xA << 12) | (0xA << 16))
    });
}

pub(crate) fn init(nvic: &mut NVIC) -> bool {
    crate::sdcard::show_usb_hal_host_status(4, 0, false, 0, 0, [0; 9]);

    let pwr = unsafe { &*pac::PWR::ptr() };
    pwr.cr3.modify(|_, w| w.usb33den().set_bit());
    let mut supply_ready = false;
    for _ in 0..1_000_000 {
        if pwr.cr3.read().usb33rdy().bit_is_set() {
            supply_ready = true;
            break;
        }
        core::hint::spin_loop();
    }
    if !supply_ready {
        crate::sdcard::show_usb_hal_host_status(3, 0, false, 0, 0, [0; 9]);
        return false;
    }

    configure_usb_fs_host_pins();

    let rcc = unsafe { &*pac::RCC::ptr() };
    rcc.ahb1enr.modify(|_, w| w.usb2otgen().set_bit());
    let _ = rcc.ahb1enr.read();
    rcc.ahb1rstr.modify(|_, w| w.usb2otgrst().set_bit());
    for _ in 0..32 {
        cortex_m::asm::nop();
    }
    rcc.ahb1rstr.modify(|_, w| w.usb2otgrst().clear_bit());

    unsafe {
        nvic.set_priority(pac::Interrupt::OTG_FS, 3);
        NVIC::unpend(pac::Interrupt::OTG_FS);
        NVIC::mask(pac::Interrupt::OTG_FS);
    }

    let status = unsafe { stm32_hal_host_init() };
    let initialized = status == 2;
    if initialized {
        unsafe {
            NVIC::unpend(pac::Interrupt::OTG_FS);
            NVIC::unmask(pac::Interrupt::OTG_FS);
        }
    }

    let hprt = unsafe { stm32_hal_host_hprt() };
    let gintsts = unsafe { stm32_hal_host_gintsts() };
    let regs = unsafe { [stm32_hal_host_gintmsk(), stm32_hal_host_gccfg(), stm32_hal_host_gusbcfg(), stm32_hal_host_pcgcctl(), stm32_hal_host_hcfg(), stm32_hal_host_hfir(), stm32_hal_host_gpioa_idr(), stm32_hal_host_gpioa_afrh(), stm32_hal_host_usbsel()] };
    crate::sdcard::show_usb_hal_host_status(
        status,
        unsafe { stm32_hal_host_connect_callbacks() },
        unsafe { stm32_hal_host_port_connected() != 0 },
        hprt,
        gintsts,
        regs,
    );
    initialized
}

pub(crate) fn task() {
    let now = cortex_m::peripheral::DWT::cycle_count();
    let previous = LAST_DIAGNOSTIC_POLL.load(Ordering::Relaxed);
    if now.wrapping_sub(previous) < DIAGNOSTIC_POLL_INTERVAL_CYCLES {
        return;
    }
    LAST_DIAGNOSTIC_POLL.store(now, Ordering::Relaxed);

    let status = unsafe { stm32_hal_host_init_status() } as u32;
    let callbacks = unsafe { stm32_hal_host_connect_callbacks() };
    let connected = unsafe { stm32_hal_host_port_connected() != 0 };
    let hprt = unsafe { stm32_hal_host_hprt() };
    let gintsts = unsafe { stm32_hal_host_gintsts() };
    let regs = unsafe { [stm32_hal_host_gintmsk(), stm32_hal_host_gccfg(), stm32_hal_host_gusbcfg(), stm32_hal_host_pcgcctl(), stm32_hal_host_hcfg(), stm32_hal_host_hfir(), stm32_hal_host_gpioa_idr(), stm32_hal_host_gpioa_afrh(), stm32_hal_host_usbsel()] };
    let regs_key = regs[0] ^ regs[1].rotate_left(5) ^ regs[2].rotate_left(11) ^ regs[3].rotate_left(17) ^ regs[4].rotate_left(23) ^ regs[5].rotate_left(29) ^ regs[6].rotate_left(3) ^ regs[7].rotate_left(9) ^ regs[8].rotate_left(15);

    if LAST_STATUS.swap(status, Ordering::AcqRel) != status
        || LAST_CALLBACKS.swap(callbacks, Ordering::AcqRel) != callbacks
        || LAST_HPRT.swap(hprt, Ordering::AcqRel) != hprt
        || LAST_GINTSTS.swap(gintsts, Ordering::AcqRel) != gintsts
        || LAST_REGS.swap(regs_key, Ordering::AcqRel) != regs_key
    {
        crate::sdcard::show_usb_hal_host_status(status as u8, callbacks, connected, hprt, gintsts, regs);
    }
}

#[interrupt]
fn OTG_FS() {
    unsafe { stm32_hal_host_irq() };
}
