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

const LTDC_PIXEL_FORMAT_L8: u8 = 5;

const FRAMEBUFFER_WIDTH: usize = H_ACTIVE as usize;
const FRAMEBUFFER_HEIGHT: usize = 40;
const FRAMEBUFFER_SIZE: usize = FRAMEBUFFER_WIDTH * FRAMEBUFFER_HEIGHT;

#[unsafe(link_section = ".axisram")]
static mut FRAMEBUFFER: [u8; FRAMEBUFFER_SIZE] = [0; FRAMEBUFFER_SIZE];

const fn prepare_clut() -> [u32; 256] {
    let mut clut = [0u32; 256];
    let mut i = 0usize;

    while i < clut.len() {
        // Source index: xxBBGGRR, with two bits per channel.
        // Expand each 2-bit component to the full 8-bit ARGB channel range.
        let index = i as u32;
        let palette_r = index & 0x03;
        let palette_g = (index >> 2) & 0x03;
        let palette_b = (index >> 4) & 0x03;

        let r = palette_r * 85;
        let g = palette_g * 85;
        let b = palette_b * 85;

        clut[i] = 0xff00_0000 | (r << 16) | (g << 8) | b;
        i += 1;
    }

    clut
}

static L8_CLUT: [u32; 256] = prepare_clut();

fn prepare_framebuffer() -> u32 {
    // Repeat a horizontal sweep of all 256 CLUT indices on every row.
    // Scale across the full width so index 0 is at the left edge and 255
    // is at the right edge, with each index distributed as evenly as possible.
    let framebuffer = core::ptr::addr_of_mut!(FRAMEBUFFER).cast::<u8>();

    for y in 0..FRAMEBUFFER_HEIGHT {
        for x in 0..FRAMEBUFFER_WIDTH {
            let index = (x * 255 / (FRAMEBUFFER_WIDTH - 1)) as u8;
            unsafe {
                framebuffer
                    .add(y * FRAMEBUFFER_WIDTH + x)
                    .write_volatile(index);
            }
        }
    }

    framebuffer as u32
}

fn configure_layer(display: &hal_ltdc::Ltdc, framebuffer: u32) {
    // LTDC background outside the 40-line CLUT test layer: opaque blue (RGB 0,0,255).
    display.inner().bccr.write(|w| {
        w.bcred().bits(0);
        w.bcgreen().bits(0);
        w.bcblue().bits(255)
    });

    let layer = &display.inner().layer1;

    // Disable the layer in hardware before writing the CLUT. LEN is shadowed,
    // so request a reload now; clearing LEN alone does not immediately stop fetches.
    layer.cr.modify(|_, w| w.len().clear_bit().cluten().clear_bit());
    display.inner().srcr.write(|w| w.imr().set_bit());

    layer.pfcr.modify(|_, w| w.pf().bits(LTDC_PIXEL_FORMAT_L8));

    // CLUTWR contains address in bits 31:24 and RGB in bits 23:0.
    // Alpha is supplied by the layer's alpha/blending configuration, not CLUTWR.
    for (index, &argb) in L8_CLUT.iter().enumerate() {
        layer.clutwr.write(|w| {
            w.clutadd().bits(index as u8);
            w.red().bits((argb >> 16) as u8);
            w.green().bits((argb >> 8) as u8);
            w.blue().bits(argb as u8)
        });
    }

    // Enable the CLUT only after all 256 entries have been loaded.
    layer.cr.modify(|_, w| w.cluten().set_bit());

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
    layer.cfblnr.write(|w| w.cfblnbr().bits(FRAMEBUFFER_HEIGHT as u16));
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

    // Configure LTDC pins in the same order as the board pin-assignment table.
    // All configured signals use AF14, push-pull output, no pull-up/down, very-high speed.

    // PD6  — LTDC_B2
    let _ltdc_pd6 = gpiod.pd6.into_alternate::<14>().speed(Speed::VeryHigh);
    // PD10 — LTDC_B3
    let _ltdc_pd10 = gpiod.pd10.into_alternate::<14>().speed(Speed::VeryHigh);
    // PE12 — LTDC_B4
    let _ltdc_pe12 = gpioe.pe12.into_alternate::<14>().speed(Speed::VeryHigh);
    // PA3  — LTDC_B5
    let _ltdc_pa3 = gpioa.pa3.into_alternate::<14>().speed(Speed::VeryHigh);
    // PB8  — LTDC_B6
    let _ltdc_pb8 = gpiob.pb8.into_alternate::<14>().speed(Speed::VeryHigh);
    // PB9  — LTDC_B7
    let _ltdc_pb9 = gpiob.pb9.into_alternate::<14>().speed(Speed::VeryHigh);
    // PE14 — LTDC_CLK
    let _ltdc_pe14 = gpioe.pe14.into_alternate::<14>().speed(Speed::VeryHigh);
    // PE13 — LTDC_DE
    let _ltdc_pe13 = gpioe.pe13.into_alternate::<14>().speed(Speed::VeryHigh);
    // PA6  — LTDC_G2
    let _ltdc_pa6 = gpioa.pa6.into_alternate::<14>().speed(Speed::VeryHigh);
    // PE11 — LTDC_G3
    let _ltdc_pe11 = gpioe.pe11.into_alternate::<14>().speed(Speed::VeryHigh);
    // PB10 — LTDC_G4
    let _ltdc_pb10 = gpiob.pb10.into_alternate::<14>().speed(Speed::VeryHigh);
    // PB11 — LTDC_G5
    let _ltdc_pb11 = gpiob.pb11.into_alternate::<14>().speed(Speed::VeryHigh);
    // PC7  — LTDC_G6
    let _ltdc_pc7 = gpioc.pc7.into_alternate::<14>().speed(Speed::VeryHigh);
    // PD3  — LTDC_G7
    let _ltdc_pd3 = gpiod.pd3.into_alternate::<14>().speed(Speed::VeryHigh);
    // PC6  — LTDC_HSYNC
    let _ltdc_pc6 = gpioc.pc6.into_alternate::<14>().speed(Speed::VeryHigh);
    // PA1  — LTDC_R2: intentionally not configured; reserved for the board LED.
    // PB0  — LTDC_R3
    let _ltdc_pb0 = gpiob.pb0.into_alternate::<14>().speed(Speed::VeryHigh);
    // PA5  — LTDC_R4
    let _ltdc_pa5 = gpioa.pa5.into_alternate::<14>().speed(Speed::VeryHigh);
    // PC0  — LTDC_R5
    let _ltdc_pc0 = gpioc.pc0.into_alternate::<14>().speed(Speed::VeryHigh);
    // PA8  — LTDC_R6
    let _ltdc_pa8 = gpioa.pa8.into_alternate::<14>().speed(Speed::VeryHigh);
    // PE15 — LTDC_R7
    let _ltdc_pe15 = gpioe.pe15.into_alternate::<14>().speed(Speed::VeryHigh);
    // PA4  — LTDC_VSYNC
    let _ltdc_pa4 = gpioa.pa4.into_alternate::<14>().speed(Speed::VeryHigh);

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
