//! Temporary USB CDC device test using OTG_HS1's integrated Full-Speed PHY.

use cortex_m::peripheral::NVIC;
use stm32h7xx_hal::pac;

unsafe extern "C" {
    fn stm32_usb_device_init() -> bool;
    fn stm32_usb_device_task();
    fn stm32_usb_device_irq();
}

/// Configure the same PB14/PB15 AF12 pins used by the USB host implementation.
fn configure_usb_hs1_pins() {
    let rcc = unsafe { &*pac::RCC::ptr() };
    rcc.ahb4enr.modify(|_, w| w.gpioben().set_bit());
    let _ = rcc.ahb4enr.read();

    let gpiob = unsafe { &*pac::GPIOB::ptr() };
    // PB14 = USB_DM, PB15 = USB_DP, AF12, very-high speed, no pulls.
    gpiob.moder.modify(|r, w| unsafe {
        w.bits((r.bits() & !((0b11 << 28) | (0b11 << 30))) | (0b10 << 28) | (0b10 << 30))
    });
    gpiob.otyper.modify(|r, w| unsafe {
        w.bits(r.bits() & !((1 << 14) | (1 << 15)))
    });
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

/// Enable OTG_HS1 and start TinyUSB in device mode.
pub(crate) fn init(nvic: &mut NVIC) -> bool {
    configure_usb_hs1_pins();

    let rcc = unsafe { &*pac::RCC::ptr() };
    rcc.ahb1enr.modify(|_, w| w.usb1otgen().set_bit());
    let _ = rcc.ahb1enr.read();

    rcc.ahb1rstr.modify(|_, w| w.usb1otgrst().set_bit());
    for _ in 0..32 {
        cortex_m::asm::nop();
    }
    rcc.ahb1rstr.modify(|_, w| w.usb1otgrst().clear_bit());

    unsafe {
        nvic.set_priority(pac::Interrupt::OTG_HS, 3);
        NVIC::unpend(pac::Interrupt::OTG_HS);
        NVIC::mask(pac::Interrupt::OTG_HS);
    }

    let initialized = unsafe { stm32_usb_device_init() };
    if initialized {
        unsafe {
            NVIC::unpend(pac::Interrupt::OTG_HS);
            NVIC::unmask(pac::Interrupt::OTG_HS);
        }
    }
    initialized
}

/// Run TinyUSB's non-blocking device task from the foreground loop.
#[inline]
pub(crate) fn task() {
    unsafe { stm32_usb_device_task() };
}

#[allow(non_snake_case)]
#[stm32h7xx_hal::interrupt]
fn OTG_HS() {
    unsafe { stm32_usb_device_irq() };
}
