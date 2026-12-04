//! Board-specific LTDC setup and the PLL3 pixel-clock configuration.

use embedded_display_controller::{DisplayConfiguration, DisplayController};
use stm32h7xx_hal::{
    gpio::Speed,
    ltdc as hal_ltdc,
    pac,
    prelude::*,
    rcc::{Ccdr, PllConfigStrategy, Rcc},
};

const PIXEL_CLOCK_HZ: u32 = 148_500_000;

/// Add the LTDC pixel-clock requirement to the RCC builder.
///
/// The HAL starts PLL3 so the LTDC peripheral can be initialized. Its
/// automatically selected dividers are replaced with the fixed values in
/// `configure_pixel_pll()` immediately before LTDC setup.
pub fn configure_rcc(rcc: Rcc) -> Rcc {
    rcc.pll3_strategy(PllConfigStrategy::Iterative)
        .pll3_r_ck(PIXEL_CLOCK_HZ.Hz())
}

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

/// Program the requested PLL3 R pixel clock using explicit integer dividers.
///
/// HSE = 25 MHz, DIVM3 = 10, DIVN3 = 297, DIVR3 = 5:
/// 25 MHz / 10 * 297 / 5 = 148.5 MHz.
fn configure_pixel_pll() {
    // RCC was consumed by the HAL during clock-tree setup. Access its
    // singleton register block to replace the HAL's automatically selected
    // PLL3 dividers with the board's exact pixel-clock configuration.
    let rcc = unsafe { &*pac::RCC::ptr() };

    // PLL3 must be stopped before changing its source/divider configuration.
    rcc.cr.modify(|_, w| w.pll3on().clear_bit());
    while rcc.cr.read().pll3rdy().bit_is_set() {}

    // PLL3 input = 25 MHz / 10 = 2.5 MHz.
    rcc.pllckselr.modify(|_, w| w.divm3().bits(10));

    // DIVN3 and DIVR3 are stored as divider minus one.
    rcc.pll3divr.modify(|_, w| unsafe {
        w.divn3().bits(296).divr3().bits(4)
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

    // Verify the programmed divider fields before enabling LTDC.
    assert_eq!(rcc.pllckselr.read().divm3().bits(), 10);
    assert_eq!(rcc.pll3divr.read().divn3().bits(), 296);
    assert_eq!(rcc.pll3divr.read().divr3().bits(), 4);
    assert!(rcc.cr.read().pll3rdy().bit_is_set());

    // Keep the expected rate explicit and checked against the divider math.
    assert_eq!(25_000_000 / 10 * 297 / 5, PIXEL_CLOCK_HZ);
}

/// Fill a small indexed-color test pattern in the top 20 framebuffer rows.
fn prepare_framebuffer() -> u32 {
    const COLORS: [u8; 8] = [0x00, 0x03, 0x0c, 0x0f, 0x30, 0x33, 0x3c, 0x3f];
    let framebuffer = core::ptr::addr_of_mut!(FRAMEBUFFER).cast::<u8>();

    for y in 0..FRAMEBUFFER_HEIGHT {
        for x in 0..FRAMEBUFFER_WIDTH {
            let bar = (x * COLORS.len()) / FRAMEBUFFER_WIDTH;
            let color = if x % (FRAMEBUFFER_WIDTH / COLORS.len()) < 4 {
                0
            } else {
                COLORS[bar]
            };
            unsafe {
                framebuffer
                    .add(y * FRAMEBUFFER_WIDTH + x)
                    .write_volatile(color);
            }
        }
    }

    framebuffer as u32
}

/// Configure Layer 1's L8 palette, framebuffer, and 1920x20 window.
fn configure_layer(display: &hal_ltdc::Ltdc, framebuffer: u32) {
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
        w.whstpos().bits(H_SYNC + H_BACK_PORCH + 1);
        w.whsppos().bits(H_SYNC + H_BACK_PORCH + H_ACTIVE)
    });
    layer.wvpcr.write(|w| {
        w.wvstpos().bits(V_SYNC + V_BACK_PORCH + 1);
        w.wvsppos()
            .bits(V_SYNC + V_BACK_PORCH + FRAMEBUFFER_HEIGHT as u16)
    });
    layer.cfbar.write(|w| w.cfbadd().bits(framebuffer));
    layer.cfblr.write(|w| {
        w.cfbp().bits(FRAMEBUFFER_WIDTH as u16);
        w.cfbll().bits((FRAMEBUFFER_WIDTH + 7) as u16)
    });
    layer
        .cfblnr
        .write(|w| w.cfblnbr().bits(FRAMEBUFFER_HEIGHT as u16));
    layer.cr.modify(|_, w| w.len().set_bit());

    // Apply shadow registers immediately.
    display.inner().srcr.modify(|_, w| w.imr().set_bit());
}

/// Initialize the board's LTDC pins, PLL3 pixel clock, controller, and test layer.
pub fn init(
    gpioa: pac::GPIOA,
    gpiob: pac::GPIOB,
    gpioc: pac::GPIOC,
    gpiod: pac::GPIOD,
    gpioe: pac::GPIOE,
    ltdc_peripheral: pac::LTDC,
    ccdr: Ccdr,
) {
    // Configure the exact 148.5 MHz PLL3 R output before touching LTDC.
    configure_pixel_pll();

    // LTDC pin mapping supplied for this board. All signals use AF14.
    // PA1 is reserved for the board LED; LTDC_R2 is not connected.
    let gpioa = gpioa.split(ccdr.peripheral.GPIOA);
    // PA1 drives the board LED; configure it after LTDC pins are assigned.
    let _led = gpioa.pa1.into_push_pull_output();
    let gpiob = gpiob.split(ccdr.peripheral.GPIOB);
    let gpioc = gpioc.split(ccdr.peripheral.GPIOC);
    let gpiod = gpiod.split(ccdr.peripheral.GPIOD);
    let gpioe = gpioe.split(ccdr.peripheral.GPIOE);

    let _ltdc_pc0 = gpioc.pc0.into_alternate::<14>().speed(Speed::VeryHigh);
    let _ltdc_pa3 = gpioa.pa3.into_alternate::<14>().speed(Speed::VeryHigh);
    let _ltdc_pa4 = gpioa.pa4.into_alternate::<14>().speed(Speed::VeryHigh);
    let _ltdc_pa5 = gpioa.pa5.into_alternate::<14>().speed(Speed::VeryHigh);
    let _ltdc_pa6 = gpioa.pa6.into_alternate::<14>().speed(Speed::VeryHigh);

    let _ltdc_pb0 = gpiob.pb0.into_alternate::<14>().speed(Speed::VeryHigh);
    let _ltdc_pb1 = gpiob.pb1.into_alternate::<14>().speed(Speed::VeryHigh);
    let _ltdc_pe11 = gpioe.pe11.into_alternate::<14>().speed(Speed::VeryHigh);
    let _ltdc_pe12 = gpioe.pe12.into_alternate::<14>().speed(Speed::VeryHigh);
    let _ltdc_pe13 = gpioe.pe13.into_alternate::<14>().speed(Speed::VeryHigh);
    let _ltdc_pe14 = gpioe.pe14.into_alternate::<14>().speed(Speed::VeryHigh);
    let _ltdc_pe15 = gpioe.pe15.into_alternate::<14>().speed(Speed::VeryHigh);

    let _ltdc_pb10 = gpiob.pb10.into_alternate::<14>().speed(Speed::VeryHigh);
    let _ltdc_pb11 = gpiob.pb11.into_alternate::<14>().speed(Speed::VeryHigh);
    let _ltdc_pd10 = gpiod.pd10.into_alternate::<14>().speed(Speed::VeryHigh);
    let _ltdc_pc6 = gpioc.pc6.into_alternate::<14>().speed(Speed::VeryHigh);
    let _ltdc_pc7 = gpioc.pc7.into_alternate::<14>().speed(Speed::VeryHigh);
    let _ltdc_pd3 = gpiod.pd3.into_alternate::<14>().speed(Speed::VeryHigh);
    let _ltdc_pd6 = gpiod.pd6.into_alternate::<14>().speed(Speed::VeryHigh);
    let _ltdc_pb8 = gpiob.pb8.into_alternate::<14>().speed(Speed::VeryHigh);
    let _ltdc_pb9 = gpiob.pb9.into_alternate::<14>().speed(Speed::VeryHigh);

    let mut display =
        hal_ltdc::Ltdc::new(ltdc_peripheral, ccdr.peripheral.LTDC, &ccdr.clocks);

    display.init(DisplayConfiguration {
        active_width: H_ACTIVE,
        active_height: V_ACTIVE,
        h_back_porch: H_BACK_PORCH,
        h_front_porch: H_FRONT_PORCH,
        v_back_porch: V_BACK_PORCH,
        v_front_porch: V_FRONT_PORCH,
        h_sync: H_SYNC,
        v_sync: V_SYNC,
        h_sync_pol: true,
        v_sync_pol: true,
        not_data_enable_pol: false,
        pixel_clock_pol: true,
    });

    let framebuffer = prepare_framebuffer();
    configure_layer(&display, framebuffer);
}

 
/// Toggle the board LED at 1 Hz (500 ms per state).
///
/// PA1 is configured as a push-pull output in `init()`. Toggling the output
/// register avoids assuming whether the board LED is active-high or active-low.
pub fn blink_led() -> ! {
    let gpioa = unsafe { &*pac::GPIOA::ptr() };

    loop {
        gpioa.odr.modify(|r, w| w.odr1().bit(!r.odr1().bit()));
        cortex_m::asm::delay(240_000_000);
    }
}
