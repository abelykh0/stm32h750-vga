//! Board-specific LTDC pin, controller, and test-layer setup.

use embedded_display_controller::{DisplayConfiguration, DisplayController};
use stm32h7xx_hal::{
    gpio::{GpioExt, Speed},
    ltdc as hal_ltdc,
    pac,
    rcc::Ccdr,
};

const H_SYNC: u16 = 44;
const H_BACK_PORCH: u16 = 148;
const H_ACTIVE: u16 = 1920;
const H_FRONT_PORCH: u16 = 88;

const V_SYNC: u16 = 5;
const V_BACK_PORCH: u16 = 36;
const V_ACTIVE: u16 = 1080;
const V_FRONT_PORCH: u16 = 4;

const LTDC_PIXEL_FORMAT_RGB565: u8 = 2;

const FRAMEBUFFER_WIDTH: usize = H_ACTIVE as usize;
const FRAMEBUFFER_HEIGHT: usize = 40;
const FRAMEBUFFER_SIZE: usize = FRAMEBUFFER_WIDTH * FRAMEBUFFER_HEIGHT;
const TEST_PIXEL_RGB565: u16 = 0xf800; // Full red in RGB565.

#[unsafe(link_section = ".axisram")]
static mut FRAMEBUFFER: [u16; FRAMEBUFFER_SIZE] = [0; FRAMEBUFFER_SIZE];

fn prepare_framebuffer() -> u32 {
    // Fill the entire test layer with opaque red RGB565 pixels.
    let framebuffer = core::ptr::addr_of_mut!(FRAMEBUFFER).cast::<u16>();

    for offset in 0..FRAMEBUFFER_SIZE {
        unsafe {
            framebuffer.add(offset).write_volatile(TEST_PIXEL_RGB565);
        }
    }

    framebuffer as u32
}

fn configure_layer(display: &hal_ltdc::Ltdc, framebuffer: u32) {
    // LTDC background outside the 40-line test layer: opaque red.
    display.inner().bccr.write(|w| {
        w.bcred().bits(255);
        w.bcgreen().bits(0);
        w.bcblue().bits(0)
    });

    let layer = &display.inner().layer1;

    // Disable the layer and CLUT before changing pixel format.
    layer.cr.modify(|_, w| w.len().clear_bit().cluten().clear_bit());
    display.inner().srcr.write(|w| w.imr().set_bit());

    // RGB565 bypasses the CLUT entirely.
    layer.pfcr.modify(|_, w| w.pf().bits(LTDC_PIXEL_FORMAT_RGB565));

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
        let pitch = (FRAMEBUFFER_WIDTH * 2) as u16;
        w.cfbp().bits(pitch);
        w.cfbll().bits(pitch + 7)
    });
    layer.cfblnr.write(|w| w.cfblnbr().bits(FRAMEBUFFER_HEIGHT as u16));

    // Make constant alpha fully opaque for this diagnostic.
    layer.cacr.write(|w| w.consta().bits(255));

    // Enable the configured layer, then commit all shadow-register changes.
    layer.cr.modify(|_, w| w.len().set_bit());
    display.inner().srcr.write(|w| w.imr().set_bit());
}

pub fn init(
    gpioa: pac::GPIOA,
    gpiob: pac::GPIOB,
    gpioc: pac::GPIOC,
    gpiod: pac::GPIOD,
    gpioe: pac::GPIOE,
    ltdc_peripheral: pac::LTDC,
    ccdr: Ccdr,
) -> impl stm32h7xx_hal::hal::digital::v2::OutputPin {
    let gpioa = gpioa.split(ccdr.peripheral.GPIOA);
    let gpiob = gpiob.split(ccdr.peripheral.GPIOB);
    let gpioc = gpioc.split(ccdr.peripheral.GPIOC);
    let gpiod = gpiod.split(ccdr.peripheral.GPIOD);
    let gpioe = gpioe.split(ccdr.peripheral.GPIOE);

    // PE3 is the board LED; PA1 is reserved by the board and is not used as LTDC_R2.
    let led = gpioe.pe3.into_push_pull_output();

    // RGB data pins use AF14, push-pull, no pull-up/down, very-high speed.

    // Red
    // PA1  — LTDC_R2: intentionally not configured; reserved on this board.
    let _ltdc_r3 = gpiob.pb0.into_alternate::<14>().speed(Speed::VeryHigh); // PB0
    let _ltdc_r4 = gpioa.pa5.into_alternate::<14>().speed(Speed::VeryHigh); // PA5
    let _ltdc_r5 = gpioc.pc0.into_alternate::<14>().speed(Speed::VeryHigh); // PC0
    let _ltdc_r6 = gpioa.pa8.into_alternate::<14>().speed(Speed::VeryHigh); // PA8
    let _ltdc_r7 = gpioe.pe15.into_alternate::<14>().speed(Speed::VeryHigh); // PE15

    // Green
    let _ltdc_g2 = gpioa.pa6.into_alternate::<14>().speed(Speed::VeryHigh); // PA6
    let _ltdc_g3 = gpioe.pe11.into_alternate::<14>().speed(Speed::VeryHigh); // PE11
    let _ltdc_g4 = gpiob.pb10.into_alternate::<14>().speed(Speed::VeryHigh); // PB10
    let _ltdc_g5 = gpiob.pb11.into_alternate::<14>().speed(Speed::VeryHigh); // PB11
    let _ltdc_g6 = gpioc.pc7.into_alternate::<14>().speed(Speed::VeryHigh); // PC7
    let _ltdc_g7 = gpiod.pd3.into_alternate::<14>().speed(Speed::VeryHigh); // PD3

    // Blue
    let _ltdc_b2 = gpiod.pd6.into_alternate::<14>().speed(Speed::VeryHigh); // PD6
    let _ltdc_b3 = gpiod.pd10.into_alternate::<14>().speed(Speed::VeryHigh); // PD10
    let _ltdc_b4 = gpioe.pe12.into_alternate::<14>().speed(Speed::VeryHigh); // PE12
    let _ltdc_b5 = gpioa.pa3.into_alternate::<14>().speed(Speed::VeryHigh); // PA3
    let _ltdc_b6 = gpiob.pb8.into_alternate::<14>().speed(Speed::VeryHigh); // PB8
    let _ltdc_b7 = gpiob.pb9.into_alternate::<14>().speed(Speed::VeryHigh); // PB9

    // LTDC control signals; same AF14 and GPIO electrical settings.
    let _ltdc_clk = gpioe.pe14.into_alternate::<14>().speed(Speed::VeryHigh); // PE14
    let _ltdc_de = gpioe.pe13.into_alternate::<14>().speed(Speed::VeryHigh); // PE13
    let _ltdc_hsync = gpioc.pc6.into_alternate::<14>().speed(Speed::VeryHigh); // PC6
    let _ltdc_vsync = gpioa.pa4.into_alternate::<14>().speed(Speed::VeryHigh); // PA4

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

    led
}
