//! Board-specific LTDC pin, controller, and test-layer setup.

use core::sync::atomic::{AtomicU32, Ordering};
use stm32h7xx_hal::interrupt;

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
const H_ACTIVE_START: u16 = H_SYNC + H_BACK_PORCH + 1;
const H_FRONT_PORCH: u16 = 88;

const V_SYNC: u16 = 5;
const V_BACK_PORCH: u16 = 36;
const V_ACTIVE: u16 = 1080;
const V_FRONT_PORCH: u16 = 4;

const LTDC_PIXEL_FORMAT_L8: u8 = 5;

const FRAMEBUFFER_WIDTH: usize = H_ACTIVE as usize;
const STRIPE_HEIGHT: usize = 10;
const STRIPE_COUNT: u16 = V_ACTIVE / STRIPE_HEIGHT as u16;
const V_ACTIVE_START: u16 = V_SYNC + V_BACK_PORCH + 1;
const STRIPE_BUFFER_LINES: usize = STRIPE_HEIGHT;
const STRIPE_BUFFER_SIZE: usize = FRAMEBUFFER_WIDTH * STRIPE_BUFFER_LINES;

#[repr(C, align(32))]
struct StripeBuffer([u8; STRIPE_BUFFER_SIZE]);

#[unsafe(link_section = ".axisram")]
static mut BLUE_BUFFER: StripeBuffer = StripeBuffer([0; STRIPE_BUFFER_SIZE]);
#[unsafe(link_section = ".axisram")]
static mut RED_BUFFER: StripeBuffer = StripeBuffer([0; STRIPE_BUFFER_SIZE]);

static BLUE_BUFFER_ADDRESS: AtomicU32 = AtomicU32::new(0);
static RED_BUFFER_ADDRESS: AtomicU32 = AtomicU32::new(0);
// Monotonic stripe number: do not reset the color sequence at frame boundaries.
static TOTAL_STRIPES: AtomicU32 = AtomicU32::new(0);
static PENDING_REFILL: AtomicU32 = AtomicU32::new(0);
static REFILL_OVERRUNS: AtomicU32 = AtomicU32::new(0);
static HBLANK_MISSES: AtomicU32 = AtomicU32::new(0);

const COLOR_SEQUENCE: [u8; 11] = [
    0x00, // BLACK
    0x10, // B01
    0x20, // B10
    0x30, // B11
    0x01, // R01
    0x02, // R10
    0x03, // R11
    0x04, // G01
    0x08, // G10
    0x0C, // G11
    0x3F, // WHITE
];

fn prepare_framebuffers() -> (u32, u32) {
    let (blue, red) = unsafe {
        (
            core::ptr::addr_of_mut!(BLUE_BUFFER.0).cast::<u8>(),
            core::ptr::addr_of_mut!(RED_BUFFER.0).cast::<u8>(),
        )
    };

    // Each buffer contains exactly the ten visible rows of one stripe.
    unsafe {
        red.write_bytes(COLOR_SEQUENCE[0], STRIPE_BUFFER_SIZE);
        blue.write_bytes(COLOR_SEQUENCE[1], STRIPE_BUFFER_SIZE);
    }

    (blue as u32, red as u32)
}


/// Refill the buffer that the LTDC has just stopped displaying.
pub fn service_buffer_updates() {
    let request = PENDING_REFILL.swap(0, Ordering::AcqRel);
    if request == 0 {
        return;
    }

    let buffer_address = if request & 1 == 0 {
        RED_BUFFER_ADDRESS.load(Ordering::Relaxed)
    } else {
        BLUE_BUFFER_ADDRESS.load(Ordering::Relaxed)
    };
    let stripe_color = ((request >> 8) & 0x3F) as u8;

    unsafe {
        (buffer_address as *mut u8).write_bytes(stripe_color, STRIPE_BUFFER_SIZE);
    }
}
fn reload_immediately(display: &hal_ltdc::Ltdc) {
    display.inner().srcr.write(|w| w.imr().set_bit());

    // IMR is cleared by hardware when the shadow-register reload completes.
    while display.inner().srcr.read().imr().bit_is_set() {
        core::hint::spin_loop();
    }
}

fn configure_layer(display: &hal_ltdc::Ltdc, framebuffer: u32) {
    // Black background makes any missed stripe/window update visible as a gap.
    display.inner().bccr.write(|w| {
        w.bcred().bits(0);
        w.bcgreen().bits(0);
        w.bcblue().bits(0)
    });

    let layer = &display.inner().layer1;

    // Disable layer and CLUT, then wait until the disable is active before
    // writing CLUT entries. CLUTWR itself is not shadowed.
    layer.cr.modify(|_, w| w.len().clear_bit().cluten().clear_bit());
    reload_immediately(display);

    layer.pfcr.modify(|_, w| w.pf().bits(LTDC_PIXEL_FORMAT_L8));

    // Build the full 256-entry CLUT from xxBBGGRR: expand each 2-bit
    // channel to 8 bits by repeating the two-bit pattern four times.
    // CLUTWR is an indexed write port, so no intermediate palette array is needed.
    for index in 0..=255u16 {
        let index = index as u8;
        let red = index & 0x03;
        let green = (index >> 2) & 0x03;
        let blue = (index >> 4) & 0x03;

        let red = (red << 6) | (red << 4) | (red << 2) | red;
        let green = (green << 6) | (green << 4) | (green << 2) | green;
        let blue = (blue << 6) | (blue << 4) | (blue << 2) | blue;

        layer.clutwr.write(|w| {
            w.clutadd().bits(index);
            w.red().bits(red);
            w.green().bits(green);
            w.blue().bits(blue)
        });
    }

    layer.cr.modify(|_, w| w.cluten().set_bit());
    // Latch CLUT enable while the layer is still disabled. Then configure
    // and enable the layer in a separate shadow-register reload.
    reload_immediately(display);

    layer.whpcr.write(|w| {
        w.whstpos().bits(H_ACTIVE_START);
        w.whsppos().bits(H_SYNC + H_BACK_PORCH + H_ACTIVE)
    });
    // Keep the LTDC layer window at the full display height. The ISR
    // changes only CFBAR at 10-line boundaries; it compensates for the
    // LTDC's line offset when selecting each small stripe buffer.
    layer.wvpcr.write(|w| {
        w.wvstpos().bits(V_ACTIVE_START);
        w.wvsppos().bits(V_ACTIVE_START + V_ACTIVE - 1)
    });
    layer.cfbar.write(|w| w.cfbadd().bits(framebuffer));
    layer.cfblr.write(|w| {
        w.cfbp().bits(FRAMEBUFFER_WIDTH as u16);
        w.cfbll().bits((FRAMEBUFFER_WIDTH + 7) as u16)
    });
    layer.cfblnr.write(|w| w.cfblnbr().bits(V_ACTIVE));

    // Match the working HAL layer setup while retaining our own CLUT
    // conversion values. Alpha0 is fully opaque; default layer color is black.
    layer.dccr.write(|w| {
        w.dcalpha().bits(255);
        w.dcred().bits(0);
        w.dcgreen().bits(0);
        w.dcblue().bits(0)
    });

    // Constant-alpha blending: BF1 = CA (0b100), BF2 = PAxCA (0b111).
    // These are valid encodings from the LTDC BFCR register definition.
    layer.bfcr.write(|w| unsafe {
        w.bf1().bits(4);
        w.bf2().bits(7)
    });

    // Make constant alpha fully opaque for this diagnostic.
    layer.cacr.write(|w| w.consta().bits(255));

    // Enable the configured layer, then wait for the configuration to take effect.
    layer.cr.modify(|_, w| w.len().set_bit());
    reload_immediately(display);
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

    let (blue_framebuffer, red_framebuffer) = prepare_framebuffers();
    BLUE_BUFFER_ADDRESS.store(blue_framebuffer, Ordering::Relaxed);
    RED_BUFFER_ADDRESS.store(red_framebuffer, Ordering::Relaxed);
    TOTAL_STRIPES.store(0, Ordering::Relaxed);
    PENDING_REFILL.store(0, Ordering::Relaxed);
    REFILL_OVERRUNS.store(0, Ordering::Relaxed);
    HBLANK_MISSES.store(0, Ordering::Relaxed);
    // The initial stripe starts directly at row zero; no guard row is used.
    configure_layer(&display, red_framebuffer);

    // Generate line events continuously; the ISR changes the displayed
    // 10-line buffer only when the raster reaches a stripe boundary.
    // Interrupt one raster line before the first switch.
    let first_event = V_ACTIVE_START + STRIPE_HEIGHT as u16 - 1;
    display.inner().lipcr.write(|w| w.lipos().bits(first_event));
    display.inner().icr.write(|w| w.clif().set_bit());
    display.inner().ier.modify(|_, w| w.lie().set_bit());
    unsafe { cortex_m::peripheral::NVIC::unmask(pac::Interrupt::LTDC) };

    led
}


/// Select a 10-line source buffer while keeping the LTDC window full-height.
#[allow(non_snake_case)]
#[interrupt]
fn LTDC() {
    let ltdc = unsafe { &*pac::LTDC::ptr() };

    if ltdc.isr.read().lif().bit_is_set() {
        ltdc.icr.write(|w| w.clif().set_bit());
        ltdc.ier.modify(|_, w| w.lie().clear_bit());

        // Advance one stripe. The raster stripe index wraps every frame,
        // and the color pattern restarts from stripe zero on each frame.
        let total = TOTAL_STRIPES.fetch_add(1, Ordering::Relaxed) + 1;
        let stripe = (total % STRIPE_COUNT as u32) as u16;
        // Restart the requested color pattern at the top of each frame.
        // 108 stripes do not divide evenly into an 11-color sequence, so
        // the final frame segment is partial by design.
        let next_stripe = if stripe + 1 == STRIPE_COUNT {
            0
        } else {
            stripe + 1
        };
        let following_color =
            COLOR_SEQUENCE[next_stripe as usize % COLOR_SEQUENCE.len()];

        let buffer = if stripe & 1 == 0 {
            RED_BUFFER_ADDRESS.load(Ordering::Relaxed)
        } else {
            BLUE_BUFFER_ADDRESS.load(Ordering::Relaxed)
        };

        // The buffer not selected for this stripe has just become inactive.
        // Prepare it for the stripe after the one currently being displayed.
        let refill_is_blue = stripe & 1 == 0;
        let request = 0x8000_0000
            | (refill_is_blue as u32)
            | ((following_color as u32) << 8);
        if PENDING_REFILL
            .compare_exchange(0, request, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            REFILL_OVERRUNS.fetch_add(1, Ordering::Relaxed);
        }

        // This interrupt is one line early. Arm the following event now,
        // then wait until the target line is in horizontal blanking, before
        // its active pixels begin. CPSR reports the live raster coordinates.
        let target_line = V_ACTIVE_START + stripe * STRIPE_HEIGHT as u16;
        let next_stripe = if stripe + 1 == STRIPE_COUNT {
            0
        } else {
            stripe + 1
        };
        let next_target_line = V_ACTIVE_START + next_stripe * STRIPE_HEIGHT as u16;
        ltdc.lipcr.write(|w| w.lipos().bits(next_target_line - 1));
        ltdc.ier.modify(|_, w| w.lie().set_bit());

        // Wait through the preceding line. On the target line, update CFBAR
        // during its horizontal back porch (before active pixels begin).
        let event_line = target_line - 1;
        let mut synchronized = false;
        for _ in 0..10_000 {
            let position = ltdc.cpsr.read().bits();
            let x = (position >> 16) as u16;
            let y = position as u16;
            if y == target_line {
                synchronized = x < H_ACTIVE_START;
                break;
            }
            if y != event_line {
                break;
            }
            core::hint::spin_loop();
        }
        if !synchronized {
            // Keep the display running if the expected porch was missed.
            // This fallback may tear, but avoids trapping in the ISR.
            HBLANK_MISSES.fetch_add(1, Ordering::Relaxed);
        }

        // The target line now maps directly to row zero of this 10-line
        // buffer; no guard row or scanline compensation is required.
        let framebuffer = buffer.wrapping_sub(
            stripe as u32 * STRIPE_HEIGHT as u32 * FRAMEBUFFER_WIDTH as u32,
        );
        ltdc.layer1.cfbar.write(|w| w.cfbadd().bits(framebuffer));
        ltdc.srcr.write(|w| w.imr().set_bit());
        while ltdc.srcr.read().imr().bit_is_set() {
            core::hint::spin_loop();
        }
    }
}
