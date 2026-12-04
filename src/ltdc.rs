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
const H_FRONT_PORCH: u16 = 88;

const V_SYNC: u16 = 5;
const V_BACK_PORCH: u16 = 36;
const V_ACTIVE: u16 = 1080;
const V_FRONT_PORCH: u16 = 4;

const LTDC_PIXEL_FORMAT_RGB565: u8 = 2;
const BYTES_PER_PIXEL: usize = 2;

const FRAMEBUFFER_WIDTH: usize = H_ACTIVE as usize;
const STRIPE_HEIGHT: usize = 28;
// Ceiling division: 38 full 28-line stripes plus a final 16-line stripe.
const STRIPE_COUNT: u16 = (V_ACTIVE + STRIPE_HEIGHT as u16 - 1) / STRIPE_HEIGHT as u16;
const V_ACTIVE_START: u16 = V_SYNC + V_BACK_PORCH + 1;
// One shared guard row precedes two contiguous 28-row buffers.
const FRAMEBUFFER_ROW_BYTES: usize = FRAMEBUFFER_WIDTH * BYTES_PER_PIXEL;
const STRIPE_BUFFER_SIZE: usize = FRAMEBUFFER_ROW_BYTES * STRIPE_HEIGHT;
const STRIPE_STORAGE_SIZE: usize = FRAMEBUFFER_ROW_BYTES * (1 + 2 * STRIPE_HEIGHT);

#[repr(C, align(32))]
struct StripeStorage([u8; STRIPE_STORAGE_SIZE]);

#[unsafe(link_section = ".axisram")]
static mut STRIPE_STORAGE: StripeStorage = StripeStorage([0; STRIPE_STORAGE_SIZE]);

static BLUE_BUFFER_ADDRESS: AtomicU32 = AtomicU32::new(0);
static RED_BUFFER_ADDRESS: AtomicU32 = AtomicU32::new(0);
// Monotonic stripe number: do not reset the color sequence at frame boundaries.
static TOTAL_STRIPES: AtomicU32 = AtomicU32::new(0);
static PENDING_REFILL: AtomicU32 = AtomicU32::new(0);
static REFILL_OVERRUNS: AtomicU32 = AtomicU32::new(0);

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

// Convert the existing xxBBGGRR 2-bit-per-channel test colors to RGB565.
fn color_to_rgb565(index: u8) -> u16 {
    let red = (index & 0x03) as u16;
    let green = ((index >> 2) & 0x03) as u16;
    let blue = ((index >> 4) & 0x03) as u16;
    let red = (red * 31 / 3) << 11;
    let green = (green * 63 / 3) << 5;
    let blue = blue * 31 / 3;
    red | green | blue
}

fn prepare_framebuffers() -> (u32, u32) {
    let storage = unsafe { core::ptr::addr_of_mut!(STRIPE_STORAGE.0).cast::<u8>() };
    // Layout: [shared guard: 1 row][red: 28 rows][blue: 28 rows].
    let red = unsafe { storage.add(FRAMEBUFFER_ROW_BYTES) };
    let blue = unsafe { red.add(STRIPE_BUFFER_SIZE) };

    // The .axisram section is NOLOAD, so initialize the complete storage.
    // The shared guard is refreshed from blue's last row before each
    // blue-to-red transition (except frame start, where it is not consumed).
    unsafe {
        core::slice::from_raw_parts_mut(storage as *mut u16, FRAMEBUFFER_WIDTH)
            .fill(color_to_rgb565(0x3F));
        core::slice::from_raw_parts_mut(
            red as *mut u16,
            STRIPE_BUFFER_SIZE / BYTES_PER_PIXEL,
        )
        .fill(color_to_rgb565(COLOR_SEQUENCE[0]));
        core::slice::from_raw_parts_mut(
            blue as *mut u16,
            STRIPE_BUFFER_SIZE / BYTES_PER_PIXEL,
        )
        .fill(color_to_rgb565(COLOR_SEQUENCE[1]));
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
    let stripe_color = color_to_rgb565(((request >> 16) & 0x3F) as u8);

    let buffer = buffer_address as *mut u16;
    unsafe {
        let red = RED_BUFFER_ADDRESS.load(Ordering::Relaxed) as *mut u16;
        let blue = BLUE_BUFFER_ADDRESS.load(Ordering::Relaxed) as *mut u16;

        // The first line after a stripe boundary is fetched from the previous
        // buffer's final row. When blue has just become active, red's final
        // row is still being used as that guard and must not be overwritten.
        // Refill only red rows 0..26; refresh its guard row later, after red
        // becomes active again.
        let fill_height = if request & 1 == 0 {
            (STRIPE_HEIGHT - 1) as u16
        } else {
            STRIPE_HEIGHT as u16
        };

        if request & 1 != 0 {
            // Blue has just become inactive. Preserve its final row in the
            // shared guard for the upcoming blue-to-red transition.
            core::ptr::copy_nonoverlapping(
                blue.add((STRIPE_HEIGHT - 1) * FRAMEBUFFER_WIDTH),
                red.sub(FRAMEBUFFER_WIDTH),
                FRAMEBUFFER_WIDTH,
            );

            // Red is now active, so its final row is no longer the current
            // transition guard. Prepare it for the next red-to-blue switch.
            core::ptr::copy_nonoverlapping(
                red.add((STRIPE_HEIGHT - 2) * FRAMEBUFFER_WIDTH),
                red.add((STRIPE_HEIGHT - 1) * FRAMEBUFFER_WIDTH),
                FRAMEBUFFER_WIDTH,
            );
        }

        if !crate::dma2d::fill_rgb565(
            buffer,
            FRAMEBUFFER_WIDTH as u16,
            fill_height,
            stripe_color,
        ) {
            // Fall back to the CPU fill if DMA2D reports a transfer error.
            core::slice::from_raw_parts_mut(
                buffer,
                FRAMEBUFFER_WIDTH * fill_height as usize,
            )
            .fill(stripe_color);
        }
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

    // Disable the layer and CLUT before changing the pixel format.
    layer.cr.modify(|_, w| w.len().clear_bit().cluten().clear_bit());
    reload_immediately(display);

    layer.pfcr.modify(|_, w| w.pf().bits(LTDC_PIXEL_FORMAT_RGB565));

    layer.whpcr.write(|w| {
        w.whstpos().bits(H_SYNC + H_BACK_PORCH + 1);
        w.whsppos().bits(H_SYNC + H_BACK_PORCH + H_ACTIVE)
    });
    // Keep the LTDC layer window at the full display height. The ISR
    // changes only CFBAR at 28-line boundaries and compensates for the
    // LTDC's line offset when selecting each small stripe buffer.
    layer.wvpcr.write(|w| {
        w.wvstpos().bits(V_ACTIVE_START);
        w.wvsppos().bits(V_ACTIVE_START + V_ACTIVE - 1)
    });
    layer.cfbar.write(|w| w.cfbadd().bits(framebuffer));
    layer.cfblr.write(|w| {
        w.cfbp().bits(FRAMEBUFFER_ROW_BYTES as u16);
        w.cfbll().bits((FRAMEBUFFER_ROW_BYTES + 7) as u16)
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
    // Buffer addresses point to the first visible row; there is one shared
    // guard row immediately before red, so do not skip a row at frame start.
    configure_layer(&display, red_framebuffer);

    // Generate line events continuously; the ISR changes the displayed
    // 10-line buffer only when the raster reaches a stripe boundary.
    let first_event = V_ACTIVE_START + STRIPE_HEIGHT as u16;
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

        // Advance one stripe globally. The raster stripe index wraps every
        // frame, but the color sequence deliberately does not.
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

        // There are 39 stripes per frame (an odd count), so buffer
        // selection must use the global stripe parity. Frame-local parity
        // would select the same buffer for the last stripe and next frame's
        // first stripe, leaving the first stripe with the previous frame's color.
        let buffer = if total & 1 == 0 {
            RED_BUFFER_ADDRESS.load(Ordering::Relaxed)
        } else {
            BLUE_BUFFER_ADDRESS.load(Ordering::Relaxed)
        };

        // The buffer not selected for this stripe has just become inactive.
        // Prepare it for the stripe after the one currently being displayed.
        let refill_is_blue = total & 1 == 0;
        let request = 0x8000_0000
            | (refill_is_blue as u32)
            | ((following_color as u32) << 16);
        if PENDING_REFILL
            .compare_exchange(0, request, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            REFILL_OVERRUNS.fetch_add(1, Ordering::Relaxed);
        }

        // For stripes after the first, the row immediately before the
        // selected buffer is the guard: it is the previous buffer's last
        // row for blue, or the shared row before red for red. CFBAR is
        // biased so the current raster line maps to that guard; the next
        // line then maps to row zero of the selected buffer.
        let framebuffer = if stripe == 0 {
            // At frame start, begin directly at red row zero.
            buffer
        } else {
            let guard_offset = FRAMEBUFFER_ROW_BYTES as u32;
            let line_offset = stripe as u32 * STRIPE_HEIGHT as u32 * FRAMEBUFFER_ROW_BYTES as u32;
            buffer
                .wrapping_sub(guard_offset)
                .wrapping_sub(line_offset)
        };
        ltdc.layer1.cfbar.write(|w| w.cfbadd().bits(framebuffer));

        // Schedule the next 28-line boundary, wrapping at the next frame.
        let next_event = if stripe + 1 == STRIPE_COUNT {
            V_ACTIVE_START
        } else {
            V_ACTIVE_START + (stripe + 1) * STRIPE_HEIGHT as u16
        };
        ltdc.lipcr.write(|w| w.lipos().bits(next_event));
        ltdc.ier.modify(|_, w| w.lie().set_bit());

        ltdc.srcr.write(|w| w.imr().set_bit());
    }
}
