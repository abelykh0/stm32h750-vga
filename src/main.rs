#![no_std]
#![no_main]

use cortex_m_rt::entry;
use panic_halt as _;
use stm32h7xx_hal::{
    gpio::Speed,
    ltdc,
    pac,
    prelude::*,
    rcc::PllConfigStrategy,
};

const PIXEL_CLOCK_HZ: u32 = 148_500_000;

const H_SYNC: u16 = 44;
const H_BACK_PORCH: u16 = 148;
const H_ACTIVE: u16 = 1920;
const H_FRONT_PORCH: u16 = 88;

const V_SYNC: u16 = 5;
const V_BACK_PORCH: u16 = 36;
const V_ACTIVE: u16 = 1080;
const V_FRONT_PORCH: u16 = 4;

#[entry]
fn main() -> ! {
    let cp = cortex_m::Peripherals::take().unwrap();
    let dp = pac::Peripherals::take().unwrap();

    // 480 MHz operation on STM32H750 Revision V requires VOS0 boost mode.
    let pwr = dp.PWR.constrain();
    let pwrcfg = pwr.vos0(&dp.SYSCFG).freeze();

    // PLL1: 25 MHz HSE -> 5 MHz input -> 960 MHz VCO -> 480 MHz SYSCLK.
    // PLL3: generate an exact 148.5 MHz LTDC pixel clock.
    //
    // The HAL chooses legal PLL3 M/N values for the requested R output.
    // With this HSE and Iterative strategy, it may choose a different
    // equivalent M/N pair than M=10, N=297; the resulting R clock is exact.
    let rcc = dp.RCC.constrain();
    let ccdr = rcc
        .use_hse(25.MHz())
        .sys_ck(480.MHz())
        .pll1_strategy(PllConfigStrategy::Iterative)
        .pll3_strategy(PllConfigStrategy::Iterative)
        .pll3_r_ck(PIXEL_CLOCK_HZ.Hz())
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
    assert_eq!(
        ccdr.clocks.pll3_r_ck().unwrap().raw(),
        PIXEL_CLOCK_HZ
    );

    // LTDC pin mapping supplied for this board. All signals use AF14.
    // PA1 is intentionally reassigned from its board LED function to LTDC_R2.
    let gpioa = dp.GPIOA.split(ccdr.peripheral.GPIOA);
    let gpiob = dp.GPIOB.split(ccdr.peripheral.GPIOB);
    let gpioc = dp.GPIOC.split(ccdr.peripheral.GPIOC);
    let gpiod = dp.GPIOD.split(ccdr.peripheral.GPIOD);
    let gpioe = dp.GPIOE.split(ccdr.peripheral.GPIOE);

    let _ltdc_pc0 = gpioc.pc0.into_alternate::<14>().speed(Speed::VeryHigh); // R5
    let _ltdc_pa1 = gpioa.pa1.into_alternate::<14>().speed(Speed::VeryHigh); // R2
    let _ltdc_pa3 = gpioa.pa3.into_alternate::<14>().speed(Speed::VeryHigh); // B5
    let _ltdc_pa4 = gpioa.pa4.into_alternate::<14>().speed(Speed::VeryHigh); // VSYNC
    let _ltdc_pa5 = gpioa.pa5.into_alternate::<14>().speed(Speed::VeryHigh); // R4
    let _ltdc_pa6 = gpioa.pa6.into_alternate::<14>().speed(Speed::VeryHigh); // G2

    let _ltdc_pb0 = gpiob.pb0.into_alternate::<14>().speed(Speed::VeryHigh); // R3
    let _ltdc_pb1 = gpiob.pb1.into_alternate::<14>().speed(Speed::VeryHigh); // R6
    let _ltdc_pe11 = gpioe.pe11.into_alternate::<14>().speed(Speed::VeryHigh); // G3
    let _ltdc_pe12 = gpioe.pe12.into_alternate::<14>().speed(Speed::VeryHigh); // B4
    let _ltdc_pe13 = gpioe.pe13.into_alternate::<14>().speed(Speed::VeryHigh); // DE
    let _ltdc_pe14 = gpioe.pe14.into_alternate::<14>().speed(Speed::VeryHigh); // CLK
    let _ltdc_pe15 = gpioe.pe15.into_alternate::<14>().speed(Speed::VeryHigh); // R7

    let _ltdc_pb10 = gpiob.pb10.into_alternate::<14>().speed(Speed::VeryHigh); // G4
    let _ltdc_pb11 = gpiob.pb11.into_alternate::<14>().speed(Speed::VeryHigh); // G5
    let _ltdc_pd10 = gpiod.pd10.into_alternate::<14>().speed(Speed::VeryHigh); // B3
    let _ltdc_pc6 = gpioc.pc6.into_alternate::<14>().speed(Speed::VeryHigh); // HSYNC
    let _ltdc_pc7 = gpioc.pc7.into_alternate::<14>().speed(Speed::VeryHigh); // G6
    let _ltdc_pd3 = gpiod.pd3.into_alternate::<14>().speed(Speed::VeryHigh); // G7
    let _ltdc_pd6 = gpiod.pd6.into_alternate::<14>().speed(Speed::VeryHigh); // B2
    let _ltdc_pb8 = gpiob.pb8.into_alternate::<14>().speed(Speed::VeryHigh); // B6
    let _ltdc_pb9 = gpiob.pb9.into_alternate::<14>().speed(Speed::VeryHigh); // B7

    // Configure the LTDC timing generator. HAL applies the same cumulative,
    // minus-one register encoding as the original STM32 HAL C implementation.
    let mut display = ltdc::Ltdc::new(dp.LTDC, ccdr.peripheral.LTDC, &ccdr.clocks);
    display.init(embedded_display_controller::DisplayConfiguration {
        active_width: H_ACTIVE,
        active_height: V_ACTIVE,
        h_back_porch: H_BACK_PORCH,
        h_front_porch: H_FRONT_PORCH,
        v_back_porch: V_BACK_PORCH,
        v_front_porch: V_FRONT_PORCH,
        h_sync: H_SYNC,
        v_sync: V_SYNC,
        h_sync_pol: true,          // active high
        v_sync_pol: true,          // active high
        not_data_enable_pol: false, // DE active low
        pixel_clock_pol: true,     // inverted pixel clock
    });

    // This stage initializes the timing generator and pins only. A layer
    // needs a real framebuffer address, dimensions, and (for L8) a CLUT.
    // Those depend on the board's external-memory wiring and framebuffer plan.

    let mut delay = cp.SYST.delay(ccdr.clocks);
    loop {
        delay.delay_ms(1000_u16);
    }
}
