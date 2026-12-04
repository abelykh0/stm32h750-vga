#![no_std]
#![no_main]

use cortex_m_rt::entry;
use embedded_display_controller::{DisplayConfiguration, DisplayController};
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

// LTDC layer pixel-format encoding: L8 (8-bit indexed color).
const LTDC_PIXEL_FORMAT_L8: u8 = 5;

const FRAMEBUFFER_WIDTH: usize = H_ACTIVE as usize;
const FRAMEBUFFER_HEIGHT: usize = 20;
const FRAMEBUFFER_SIZE: usize = FRAMEBUFFER_WIDTH * FRAMEBUFFER_HEIGHT;

// LTDC fetches this buffer directly from AXI SRAM.
#[unsafe(link_section = ".axisram")]
static mut FRAMEBUFFER: [u8; FRAMEBUFFER_SIZE] = [0; FRAMEBUFFER_SIZE];

/// Build the 256-entry opaque ARGB palette at compile time.
///
/// The six low bits of each index encode 2 bits per color channel.
/// This deliberately preserves the original C palette's bit expansion.
const fn prepare_clut() -> [u32; 256] {
    let mut clut = [0u32; 256];
    let mut i = 0usize;

    while i < clut.len() {
        let palette_r = (i as u32) & 0x03;
        let r = (palette_r << 3) << 16;

        let palette_g = (i as u32) & 0x0c;
        let g = (palette_g << 1) << 8;

        let palette_b = (i as u32) & 0x30;
        let b = palette_b >> 2;

        clut[i] = 0xff00_0000 | r | g | b;
        i += 1;
    }

    clut
}

static L8_CLUT: [u32; 256] = prepare_clut();

/// Fill a small indexed-color test pattern in the top 20 framebuffer rows.
fn prepare_framebuffer() -> u32 {
    const COLORS: [u8; 8] = [0x00, 0x03, 0x0c, 0x0f, 0x30, 0x33, 0x3c, 0x3f];
    let framebuffer = unsafe { core::ptr::addr_of_mut!(FRAMEBUFFER).cast::<u8>() };

    for y in 0..FRAMEBUFFER_HEIGHT {
        for x in 0..FRAMEBUFFER_WIDTH {
            let bar = (x * COLORS.len()) / FRAMEBUFFER_WIDTH;
            let color = if x % (FRAMEBUFFER_WIDTH / COLORS.len()) < 4 { 0 } else { COLORS[bar] };
            unsafe { framebuffer.add(y * FRAMEBUFFER_WIDTH + x).write_volatile(color); }
        }
    }

    framebuffer as u32
}

/// Load the palette into LTDC Layer 1 and enable its CLUT.
///
/// Configure Layer 1 as an L8 window covering only the top 1920x20 pixels.
fn configure_layer(display: &ltdc::Ltdc, framebuffer: u32) {
    // PAC register access uses interior mutability; no mutable peripheral borrow is needed.
    let layer = &display.inner().layer1;

    layer.pfcr.modify(|_, w| w.pf().bits(LTDC_PIXEL_FORMAT_L8));

    for (index, &argb) in L8_CLUT.iter().enumerate() {
        layer.clutwr.write(|w| {
            w.clutadd().bits(index as u8);
            w.red().bits((argb >> 16) as u8);
            w.green().bits((argb >> 8) as u8);
            w.blue().bits(argb as u8)
        });
    }

    layer.cr.modify(|_, w| w.cluten().set_bit());

    // Window coordinates are inclusive and include sync + back porch.
    layer.whpcr.write(|w| {
        w.hstpos().bits((H_SYNC + H_BACK_PORCH + 1) as u16);
        w.hsppos().bits((H_SYNC + H_BACK_PORCH + H_ACTIVE) as u16)
    });
    layer.wvpcr.write(|w| {
        w.vstpos().bits((V_SYNC + V_BACK_PORCH + 1) as u16);
        w.vsppos().bits((V_SYNC + V_BACK_PORCH + FRAMEBUFFER_HEIGHT as u16) as u16)
    });
    layer.cfbar.write(|w| w.cfbadd().bits(framebuffer));
    layer.cfblr.write(|w| {
        w.cfbp().bits(FRAMEBUFFER_WIDTH as u16);
        w.cfbll().bits((FRAMEBUFFER_WIDTH + 7) as u16)
    });
    layer.cfblnr.write(|w| w.cfblnbr().bits(FRAMEBUFFER_HEIGHT as u16));
    layer.cr.modify(|_, w| w.len().set_bit());

    // Apply shadow registers immediately.
    display.inner().srcr.modify(|_, w| w.imr().set_bit());
}

#[entry]
fn main() -> ! {
    let cp = cortex_m::Peripherals::take().unwrap();
    let dp = pac::Peripherals::take().unwrap();

    // 480 MHz operation on STM32H750 Revision V requires VOS0 boost mode.
    let pwr = dp.PWR.constrain();
    let pwrcfg = pwr.vos0(&dp.SYSCFG).freeze();

    // PLL1: 25 MHz HSE -> 5 MHz input -> 960 MHz VCO -> 480 MHz SYSCLK.
    // PLL3: 148.5 MHz LTDC pixel clock.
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
    assert_eq!(ccdr.clocks.pll3_r_ck().unwrap().raw(), PIXEL_CLOCK_HZ);

    // LTDC pin mapping supplied for this board. All signals use AF14.
    // PA1 is intentionally reassigned from the board LED to LTDC_R2.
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

    // Configure 1920x1080 @ 60 Hz timing.
    let mut display = ltdc::Ltdc::new(dp.LTDC, ccdr.peripheral.LTDC, &ccdr.clocks);
    display.init(DisplayConfiguration {
        active_width: H_ACTIVE,
        active_height: V_ACTIVE,
        h_back_porch: H_BACK_PORCH,
        h_front_porch: H_FRONT_PORCH,
        v_back_porch: V_BACK_PORCH,
        v_front_porch: V_FRONT_PORCH,
        h_sync: H_SYNC,
        v_sync: V_SYNC,
        h_sync_pol: true,           // active high
        v_sync_pol: true,           // active high
        not_data_enable_pol: false, // active low
        pixel_clock_pol: true,      // inverted pixel clock
    });

    // Draw eight vertical color bars into the 1920x20 L8 AXI-SRAM buffer.
    let framebuffer = prepare_framebuffer();
    configure_layer(&display, framebuffer);

    let mut delay = cp.SYST.delay(ccdr.clocks);
    loop {
        delay.delay_ms(1000_u16);
    }
}
