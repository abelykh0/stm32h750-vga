#![no_std]
#![no_main]

mod ltdc;

use cortex_m_rt::entry;
use panic_halt as _;
use stm32h7xx_hal::{
    pac,
    prelude::*,
    rcc::PllConfigStrategy,
};

#[entry]
fn main() -> ! {
    let dp = pac::Peripherals::take().unwrap();

    // 480 MHz operation on STM32H750 Revision V requires VOS0 boost mode.
    let pwr = dp.PWR.constrain();
    let pwrcfg = pwr.vos0(&dp.SYSCFG).freeze();

    // PLL1: 25 MHz HSE -> 5 MHz input -> 960 MHz VCO -> 480 MHz SYSCLK.
    // PLL3 R is initially enabled by HAL, then set to exact dividers in ltdc.rs.
    let rcc = dp.RCC.constrain();
    let ccdr = rcc
        .use_hse(25.MHz())
        .sys_ck(480.MHz())
        .pll1_strategy(PllConfigStrategy::Iterative)
        .pll3_strategy(PllConfigStrategy::Iterative)
        .pll3_r_ck(148_500_000.Hz())
        .hclk(240.MHz())
        .pclk1(120.MHz())
        .pclk2(120.MHz())
        .pclk3(120.MHz())
        .pclk4(120.MHz())
        .freeze(pwrcfg, &dp.SYSCFG);

    assert_eq!(ccdr.clocks.sys_ck().raw(), 480_000_000);
    assert_eq!(ccdr.clocks.hclk().raw(), 240_000_000);
    assert_eq!(ccdr.clocks.pclk1().raw(), 120_000_000);
    assert_eq!(ccdr.clocks.pclk2().raw(), 120_000_000);
    assert_eq!(ccdr.clocks.pclk3().raw(), 120_000_000);
    assert_eq!(ccdr.clocks.pclk4().raw(), 120_000_000);

    // LTDC pins, PLL3 pixel clock, controller timing, CLUT, and framebuffer.
    ltdc::init(
        dp.GPIOA,
        dp.GPIOB,
        dp.GPIOC,
        dp.GPIOD,
        dp.GPIOE,
        dp.LTDC,
        &ccdr,
    );

    // Leave the display running; no application loop is needed yet.
    loop {}
}
