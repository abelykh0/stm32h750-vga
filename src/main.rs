#![no_std]
#![no_main]

use cortex_m_rt::entry;
use panic_halt as _;
use stm32h7xx_hal::{pac, prelude::*, rcc::PllConfigStrategy};

#[entry]
fn main() -> ! {
    let cp = cortex_m::Peripherals::take().unwrap();
    let dp = pac::Peripherals::take().unwrap();

    // The STM32H750 Revision V supports 480 MHz only in VOS0 boost mode.
    let pwr = dp.PWR.constrain();
    let pwrcfg = pwr.vos0(&dp.SYSCFG).freeze();

    // 25 MHz HSE -> 5 MHz PLL input (DIVM1 = 5)
    // -> 960 MHz VCO (DIVN1 = 192) -> 480 MHz PLL1 P output (DIVP1 = 2).
    //
    // D1CPRE = /1 (HAL fixed setting)
    // HPRE   = /2: 240 MHz HCLK
    // PPRE1-4 = /2: 120 MHz APB clocks
    let rcc = dp.RCC.constrain();
    let ccdr = rcc
        .use_hse(25.MHz())
        .sys_ck(480.MHz())
        .pll1_strategy(PllConfigStrategy::Iterative)
        .hclk(240.MHz())
        .pclk1(120.MHz())
        .pclk2(120.MHz())
        .pclk3(120.MHz())
        .pclk4(120.MHz())
        .freeze(pwrcfg, &dp.SYSCFG);

    // Verify that the requested core and bus clocks were achieved.
    assert_eq!(ccdr.clocks.sys_ck().raw(), 480_000_000);
    assert_eq!(ccdr.clocks.hclk().raw(), 240_000_000);
    assert_eq!(ccdr.clocks.pclk1().raw(), 120_000_000);
    assert_eq!(ccdr.clocks.pclk2().raw(), 120_000_000);
    assert_eq!(ccdr.clocks.pclk3().raw(), 120_000_000);
    assert_eq!(ccdr.clocks.pclk4().raw(), 120_000_000);

    let gpioe = dp.GPIOE.split(ccdr.peripheral.GPIOE);
    let mut led = gpioe.pe3.into_push_pull_output();
    let mut delay = cp.SYST.delay(ccdr.clocks);

    loop {
        led.set_high();
        delay.delay_ms(500_u16);

        led.set_low();
        delay.delay_ms(500_u16);
    }
}
