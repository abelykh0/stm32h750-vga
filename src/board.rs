//! Board-level power and clock-tree initialization.

use stm32h7xx_hal::{
    pac,
    prelude::*,
    rcc::{Ccdr, PllConfigStrategy},
};

const PIXEL_CLOCK_HZ: u32 = 148_500_000;

/// Initialize board power, PLLs, and system/peripheral clocks.
pub fn init(rcc: pac::RCC, pwr: pac::PWR, syscfg: &pac::SYSCFG) -> Ccdr {
    // 480 MHz operation on STM32H750 Revision V requires VOS0 boost mode.
    let pwr = pwr.constrain();
    let pwrcfg = pwr.vos0(syscfg).freeze();

    // PLL1: 25 MHz HSE -> 5 MHz input -> 960 MHz VCO -> 480 MHz SYSCLK.
    // Request the PLL3 R output; its dividers are set explicitly below.
    let rcc = rcc.constrain();
    let rcc = rcc
        .use_hse(25.MHz())
        .sys_ck(480.MHz())
        // PLL1 Q supplies the SDMMC1 kernel clock and the 48 MHz USB clock.
        .pll1_q_ck(48.MHz())
        .pll1_strategy(PllConfigStrategy::Iterative)
        .pll3_strategy(PllConfigStrategy::Iterative)
        .pll3_r_ck(PIXEL_CLOCK_HZ.Hz())
        .hclk(240.MHz())
        .pclk1(120.MHz())
        .pclk2(120.MHz())
        .pclk3(120.MHz())
        .pclk4(120.MHz());

    let ccdr = rcc.freeze(pwrcfg, syscfg);
    configure_usb_clock();
    configure_pixel_pll();

    assert_eq!(ccdr.clocks.sys_ck().raw(), 480_000_000);
    assert_eq!(ccdr.clocks.hclk().raw(), 240_000_000);
    assert_eq!(ccdr.clocks.pclk1().raw(), 120_000_000);
    assert_eq!(ccdr.clocks.pclk2().raw(), 120_000_000);
    assert_eq!(ccdr.clocks.pclk3().raw(), 120_000_000);
    assert_eq!(ccdr.clocks.pclk4().raw(), 120_000_000);

    ccdr
}

/// Program PLL3 R: 25 MHz / 10 * 297 / 5 = 148.5 MHz.
fn configure_pixel_pll() {
    let rcc = unsafe { &*pac::RCC::ptr() };

    // PLL3 must be stopped before changing its source/divider configuration.
    rcc.cr.modify(|_, w| w.pll3on().clear_bit());
    while rcc.cr.read().pll3rdy().bit_is_set() {}

    // PLL3 input = 25 MHz / 10 = 2.5 MHz.
    rcc.pllckselr.modify(|_, w| w.divm3().bits(10));

    // DIVN3 and DIVR3 are stored as divider minus one.
    rcc.pll3divr.modify(|_, w| {
        // DIVN3 is a numeric field without a PAC enum; only this raw value
        // requires an unsafe write. DIVR3 has a safe typed field writer.
        unsafe { w.divn3().bits(296) };
        w.divr3().bits(4)
    });

    // Wide VCO, 2–4 MHz PLL reference range, integer mode.
    rcc.pllcfgr.modify(|_, w| {
        w.pll3vcosel()
            .wide_vco()
            .pll3rge()
            .range2()
            .pll3fracen()
            .clear_bit()
    });

    rcc.cr.modify(|_, w| w.pll3on().set_bit());
    while rcc.cr.read().pll3rdy().bit_is_clear() {}

    assert_eq!(rcc.pllckselr.read().divm3().bits(), 10);
    assert_eq!(rcc.pll3divr.read().divn3().bits(), 296);
    assert_eq!(rcc.pll3divr.read().divr3().bits(), 4);
    assert!(rcc.cr.read().pll3rdy().bit_is_set());
    assert_eq!(25_000_000 / 10 * 297 / 5, PIXEL_CLOCK_HZ);
}

/// Select the configured 48 MHz PLL1 Q output as the USB kernel clock.
fn configure_usb_clock() {
    let rcc = unsafe { &*pac::RCC::ptr() };
    rcc.d2ccip2r.modify(|_, w| w.usbsel().pll1_q());
    assert!(rcc.d2ccip2r.read().usbsel().is_pll1_q());
}
