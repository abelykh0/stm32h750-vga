//! Temporary USB CDC device test using either OTG_FS (PA11/PA12) or OTG_HS1 embedded FS PHY (PB14/PB15).

use cortex_m::peripheral::NVIC;
use stm32h7xx_hal::{interrupt, pac};

unsafe extern "C" {
    fn stm32_usb_device_init() -> bool;
    fn stm32_usb_device_task();
    fn stm32_usb_device_irq();
    fn stm32_usb_device_status() -> u32;
    fn stm32_usb_device_rx_status(count: *mut u32, last_status: *mut u32, peek_status: *mut u32);
    fn stm32_usb_device_irq_status(last_raw: *mut u32, last_pending: *mut u32,
        irq_count: *mut u32, rxflvl_count: *mut u32, reset_count: *mut u32,
        enum_count: *mut u32, iep_count: *mut u32, oep_count: *mut u32);
    fn stm32_usb_device_core_status(raw_status: *mut u32, mask: *mut u32, dsts: *mut u32,
        rxfsiz: *mut u32, gusbcfg: *mut u32, gotgctl: *mut u32,
        dctl: *mut u32, gahbcfg: *mut u32, doepctl0: *mut u32,
        doeptsiz0: *mut u32, diepctl0: *mut u32, gccfg: *mut u32);
}

/// Configure PB14/PB15 for OTG_HS1 using its embedded FS PHY (AF12).
#[cfg(feature = "usb-hs-device-test")]
fn configure_usb_hs_pins() {
    let rcc = unsafe { &*pac::RCC::ptr() };
    rcc.ahb4enr.modify(|r, w| unsafe { w.bits(r.bits() | (1 << 1)) });
    let _ = rcc.ahb4enr.read();
    let gpiob = unsafe { &*pac::GPIOB::ptr() };
    gpiob.moder.modify(|r, w| unsafe {
        w.bits((r.bits() & !((0b11 << 28) | (0b11 << 30))) | (0b10 << 28) | (0b10 << 30))
    });
    gpiob.otyper.modify(|r, w| unsafe { w.bits(r.bits() & !((1 << 14) | (1 << 15))) });
    gpiob.ospeedr.modify(|r, w| unsafe {
        w.bits((r.bits() & !((0b11 << 28) | (0b11 << 30))) | (0b11 << 28) | (0b11 << 30))
    });
    gpiob.pupdr.modify(|r, w| unsafe {
        w.bits(r.bits() & !((0b11 << 28) | (0b11 << 30)))
    });
    gpiob.afrh.modify(|r, w| unsafe {
        w.bits((r.bits() & !((0xF << 24) | (0xF << 28))) | (0xC << 24) | (0xC << 28))
    });
}

#[cfg(not(feature = "usb-hs-device-test"))]
fn configure_usb_fs_pins() {
    let rcc = unsafe { &*pac::RCC::ptr() };
    rcc.ahb4enr.modify(|_, w| w.gpioaen().set_bit());
    let _ = rcc.ahb4enr.read();

    let gpioa = unsafe { &*pac::GPIOA::ptr() };
    // PA11 = USB_DM, PA12 = USB_DP, AF10, very-high speed, no pulls.
    gpioa.moder.modify(|r, w| unsafe {
        w.bits((r.bits() & !((0b11 << 22) | (0b11 << 24))) | (0b10 << 22) | (0b10 << 24))
    });
    gpioa.otyper.modify(|r, w| unsafe {
        w.bits(r.bits() & !((1 << 11) | (1 << 12)))
    });
    gpioa.ospeedr.modify(|r, w| unsafe {
        w.bits((r.bits() & !((0b11 << 22) | (0b11 << 24))) | (0b11 << 22) | (0b11 << 24))
    });
    gpioa.pupdr.modify(|r, w| unsafe {
        w.bits(r.bits() & !((0b11 << 22) | (0b11 << 24)))
    });
    gpioa.afrh.modify(|r, w| unsafe {
        w.bits((r.bits() & !((0xF << 12) | (0xF << 16))) | (0xA << 12) | (0xA << 16))
    });
}

/// Enable the selected USB controller and start TinyUSB in device mode.
pub(crate) fn init(nvic: &mut NVIC) -> bool {
    // The integrated PHY requires the USB supply detector to report ready.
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
        return false;
    }

    #[cfg(feature = "usb-hs-device-test")]
    configure_usb_hs_pins();
    #[cfg(not(feature = "usb-hs-device-test"))]
    configure_usb_fs_pins();

    let rcc = unsafe { &*pac::RCC::ptr() };
    #[cfg(feature = "usb-hs-device-test")]
    {
        rcc.ahb1enr.modify(|r, w| unsafe { w.bits(r.bits() | (1 << 25)) });
        let _ = rcc.ahb1enr.read();
        rcc.ahb1rstr.modify(|r, w| unsafe { w.bits(r.bits() | (1 << 25)) });
        for _ in 0..32 { cortex_m::asm::nop(); }
        rcc.ahb1rstr.modify(|r, w| unsafe { w.bits(r.bits() & !(1 << 25)) });
    }
    #[cfg(not(feature = "usb-hs-device-test"))]
    {
        rcc.ahb1enr.modify(|_, w| w.usb2otgen().set_bit());
        let _ = rcc.ahb1enr.read();
        rcc.ahb1rstr.modify(|_, w| w.usb2otgrst().set_bit());
        for _ in 0..32 { cortex_m::asm::nop(); }
        rcc.ahb1rstr.modify(|_, w| w.usb2otgrst().clear_bit());
    }

    unsafe {
        #[cfg(feature = "usb-hs-device-test")]
        {
            nvic.set_priority(pac::Interrupt::OTG_HS, 3);
            NVIC::unpend(pac::Interrupt::OTG_HS);
            NVIC::mask(pac::Interrupt::OTG_HS);
        }
        #[cfg(not(feature = "usb-hs-device-test"))]
        {
            nvic.set_priority(pac::Interrupt::OTG_FS, 3);
            NVIC::unpend(pac::Interrupt::OTG_FS);
            NVIC::mask(pac::Interrupt::OTG_FS);
        }
    }

    let initialized = unsafe { stm32_usb_device_init() };
    if initialized {
        unsafe {
            #[cfg(feature = "usb-hs-device-test")]
            {
                NVIC::unpend(pac::Interrupt::OTG_HS);
                NVIC::unmask(pac::Interrupt::OTG_HS);
            }
            #[cfg(not(feature = "usb-hs-device-test"))]
            {
                NVIC::unpend(pac::Interrupt::OTG_FS);
                NVIC::unmask(pac::Interrupt::OTG_FS);
            }
        }
    }
    initialized
}

/// Run TinyUSB's non-blocking device task from the foreground loop.
#[inline]
pub(crate) fn task() {
    unsafe { stm32_usb_device_task() };
    let status = unsafe { stm32_usb_device_status() };
    let mut rx_count = 0u32;
    let mut rx_last_status = 0u32;
    let mut rx_peek_status = 0u32;
    unsafe { stm32_usb_device_rx_status(&mut rx_count, &mut rx_last_status, &mut rx_peek_status) };
    static mut LAST_STATUS: u32 = u32::MAX;
    static mut LAST_RX_COUNT: u32 = u32::MAX;
    static mut LAST_RX_PEEK: u32 = u32::MAX;
    let mut irq_last_raw = 0u32;
    let mut irq_last_pending = 0u32;
    let mut dcd_irq_count = 0u32;
    let mut rxflvl_irq_count = 0u32;
    let mut usbrst_irq_count = 0u32;
    let mut enumdne_irq_count = 0u32;
    let mut iepint_irq_count = 0u32;
    let mut oepint_irq_count = 0u32;
    unsafe {
        stm32_usb_device_irq_status(
            &mut irq_last_raw, &mut irq_last_pending, &mut dcd_irq_count,
            &mut rxflvl_irq_count, &mut usbrst_irq_count, &mut enumdne_irq_count,
            &mut iepint_irq_count, &mut oepint_irq_count,
        )
    };
    static mut LAST_IRQ_RAW: u32 = u32::MAX;
    static mut LAST_IRQ_PENDING: u32 = u32::MAX;
    static mut LAST_DCD_IRQ_COUNT: u32 = u32::MAX;
    static mut LAST_RXFLVL_IRQ_COUNT: u32 = u32::MAX;
    static mut LAST_USBRST_IRQ_COUNT: u32 = u32::MAX;
    static mut LAST_ENUMDNE_IRQ_COUNT: u32 = u32::MAX;
    static mut LAST_IEPINT_IRQ_COUNT: u32 = u32::MAX;
    static mut LAST_OEPINT_IRQ_COUNT: u32 = u32::MAX;
    let irq_diag = [irq_last_raw, irq_last_pending, dcd_irq_count, rxflvl_irq_count,
        usbrst_irq_count, enumdne_irq_count, iepint_irq_count, oepint_irq_count];
    let mut raw_status = 0u32;
    let mut mask = 0u32;
    let mut dsts = 0u32;
    let mut rxfsiz = 0u32;
    let mut gusbcfg = 0u32;
    let mut gotgctl = 0u32;
    let mut dctl = 0u32;
    let mut gahbcfg = 0u32;
    let mut doepctl0 = 0u32;
    let mut doeptsiz0 = 0u32;
    let mut diepctl0 = 0u32;
    let mut gccfg = 0u32;
    unsafe {
        stm32_usb_device_core_status(
            &mut raw_status, &mut mask, &mut dsts, &mut rxfsiz, &mut gusbcfg,
            &mut gotgctl, &mut dctl, &mut gahbcfg, &mut doepctl0,
            &mut doeptsiz0, &mut diepctl0, &mut gccfg,
        )
    };
    static mut LAST_RX_STATUS: u32 = u32::MAX;
    static mut LAST_CORE_RAW: u32 = u32::MAX;
    static mut LAST_CORE_MASK: u32 = u32::MAX;
    static mut LAST_CORE_DSTS: u32 = u32::MAX;
    static mut LAST_RXFSIZ: u32 = u32::MAX;
    static mut LAST_GUSBCFG: u32 = u32::MAX;
    static mut LAST_GOTGCTL: u32 = u32::MAX;
    static mut LAST_DCTL: u32 = u32::MAX;
    static mut LAST_GAHBCFG: u32 = u32::MAX;
    static mut LAST_DOEPCTL0: u32 = u32::MAX;
    static mut LAST_DOEPTSIZ0: u32 = u32::MAX;
    static mut LAST_DIEPCTL0: u32 = u32::MAX;
    static mut LAST_GCCFG: u32 = u32::MAX;
    // The foreground loop is the sole writer; update only changed diagnostics.
    unsafe {
        if LAST_STATUS != status {
            LAST_STATUS = status;
            crate::sdcard::show_usb_device_diag(status);
        }
        if LAST_RX_COUNT != rx_count || LAST_RX_STATUS != rx_last_status || LAST_RX_PEEK != rx_peek_status {
            LAST_RX_COUNT = rx_count;
            LAST_RX_STATUS = rx_last_status;
            LAST_RX_PEEK = rx_peek_status;
            crate::sdcard::show_usb_device_rx_diag(rx_count, rx_last_status, rx_peek_status);
        }
        if LAST_IRQ_RAW != irq_last_raw || LAST_IRQ_PENDING != irq_last_pending
            || LAST_DCD_IRQ_COUNT != dcd_irq_count || LAST_RXFLVL_IRQ_COUNT != rxflvl_irq_count
            || LAST_USBRST_IRQ_COUNT != usbrst_irq_count || LAST_ENUMDNE_IRQ_COUNT != enumdne_irq_count
            || LAST_IEPINT_IRQ_COUNT != iepint_irq_count || LAST_OEPINT_IRQ_COUNT != oepint_irq_count
        {
            LAST_IRQ_RAW = irq_last_raw;
            LAST_IRQ_PENDING = irq_last_pending;
            LAST_DCD_IRQ_COUNT = dcd_irq_count;
            LAST_RXFLVL_IRQ_COUNT = rxflvl_irq_count;
            LAST_USBRST_IRQ_COUNT = usbrst_irq_count;
            LAST_ENUMDNE_IRQ_COUNT = enumdne_irq_count;
            LAST_IEPINT_IRQ_COUNT = iepint_irq_count;
            LAST_OEPINT_IRQ_COUNT = oepint_irq_count;
            crate::sdcard::show_usb_device_irq_diag(irq_diag);
        }
        if LAST_CORE_RAW != raw_status || LAST_CORE_MASK != mask || LAST_CORE_DSTS != dsts
            || LAST_RXFSIZ != rxfsiz || LAST_GUSBCFG != gusbcfg
            || LAST_GOTGCTL != gotgctl || LAST_DCTL != dctl || LAST_GAHBCFG != gahbcfg
            || LAST_DOEPCTL0 != doepctl0 || LAST_DOEPTSIZ0 != doeptsiz0
            || LAST_DIEPCTL0 != diepctl0 || LAST_GCCFG != gccfg
        {
            LAST_CORE_RAW = raw_status;
            LAST_CORE_MASK = mask;
            LAST_CORE_DSTS = dsts;
            LAST_RXFSIZ = rxfsiz;
            LAST_GUSBCFG = gusbcfg;
            LAST_GOTGCTL = gotgctl;
            LAST_DCTL = dctl;
            LAST_GAHBCFG = gahbcfg;
            LAST_DOEPCTL0 = doepctl0;
            LAST_DOEPTSIZ0 = doeptsiz0;
            LAST_DIEPCTL0 = diepctl0;
            LAST_GCCFG = gccfg;
            crate::sdcard::show_usb_device_core_diag(
                raw_status, mask, dsts, rxfsiz, gusbcfg, gotgctl, dctl, gahbcfg,
                doepctl0, doeptsiz0, diepctl0, gccfg,
            );
        }
    }
}

#[allow(non_snake_case)]
#[cfg(not(feature = "usb-hs-device-test"))]
#[interrupt]
fn OTG_FS() {
    unsafe { stm32_usb_device_irq() };
}

#[allow(non_snake_case)]
#[cfg(feature = "usb-hs-device-test")]
#[interrupt]
fn OTG_HS() {
    unsafe { stm32_usb_device_irq() };
}
