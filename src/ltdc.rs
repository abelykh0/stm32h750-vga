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
const STRIPE_HEIGHT: usize = crate::font::CELL_HEIGHT;
const STRIPE_COUNT: u16 = crate::font::TEXT_ROWS as u16;
const CPU_HZ: u64 = 480_000_000;
// APB1 is 120 MHz with its timer clock doubled to 240 MHz.
const TIM2_CLOCK_HZ: u32 = 240_000_000;
// 14.5 us from the LTDC event: 14.5 us * 240 MHz = 3,480 timer clocks.
const TIM2_COMPARE_TICKS: u32 = 3_480;
const PIXEL_CLOCK_HZ: u64 = 148_500_000;
const H_TOTAL: u64 =
    (H_SYNC + H_BACK_PORCH + H_ACTIVE + H_FRONT_PORCH) as u64;
const STRIPE_BUDGET_CYCLES: u32 =
    ((STRIPE_HEIGHT as u64 * H_TOTAL * CPU_HZ) / PIXEL_CLOCK_HZ) as u32;

// Keep the text grid, glyph geometry, and LTDC active area in lockstep.
const _: () = assert!(crate::font::TEXT_COLUMNS * crate::font::CELL_WIDTH == H_ACTIVE as usize);
const _: () = assert!(crate::font::TEXT_ROWS * STRIPE_HEIGHT == V_ACTIVE as usize);
const V_ACTIVE_START: u16 = V_SYNC + V_BACK_PORCH + 1;
// Each stripe buffer has its own guard row, followed by 24 rendered rows.
const FRAMEBUFFER_ROW_BYTES: usize = FRAMEBUFFER_WIDTH * BYTES_PER_PIXEL;
const STRIPE_BUFFER_SIZE: usize = FRAMEBUFFER_ROW_BYTES * STRIPE_HEIGHT;
const STRIPE_STORAGE_SIZE: usize = FRAMEBUFFER_ROW_BYTES * (2 + 2 * STRIPE_HEIGHT);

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
static HBLANK_MISSES: AtomicU32 = AtomicU32::new(0);
static LAST_DRAW_CYCLES: AtomicU32 = AtomicU32::new(0);
static MAX_DRAW_CYCLES: AtomicU32 = AtomicU32::new(0);
static LAST_DIAG_UPDATE_CYCLES: AtomicU32 = AtomicU32::new(0);
static TIMER_MIN_TICKS: AtomicU32 = AtomicU32::new(u32::MAX);
static TIMER_MAX_TICKS: AtomicU32 = AtomicU32::new(0);
static TIMER_LAST_TICKS: AtomicU32 = AtomicU32::new(0);
static TIMER_SAMPLE_COUNT: AtomicU32 = AtomicU32::new(0);
static TIMER_LAST_X: AtomicU32 = AtomicU32::new(0);
static TIMER_MIN_X: AtomicU32 = AtomicU32::new(u32::MAX);
static TIMER_MAX_X: AtomicU32 = AtomicU32::new(0);
static TIMER_LAST_Y: AtomicU32 = AtomicU32::new(0);
static SWITCH_BEFORE_LAST_X: AtomicU32 = AtomicU32::new(0);
static SWITCH_BEFORE_MIN_X: AtomicU32 = AtomicU32::new(u32::MAX);
static SWITCH_BEFORE_MAX_X: AtomicU32 = AtomicU32::new(0);
static SWITCH_BEFORE_LAST_Y: AtomicU32 = AtomicU32::new(0);
static SWITCH_AFTER_LAST_X: AtomicU32 = AtomicU32::new(0);
static SWITCH_AFTER_MIN_X: AtomicU32 = AtomicU32::new(u32::MAX);
static SWITCH_AFTER_MAX_X: AtomicU32 = AtomicU32::new(0);
static SWITCH_AFTER_LAST_Y: AtomicU32 = AtomicU32::new(0);
// Framebuffer address staged by LTDC and committed by the timed compare ISR.
static PENDING_CFBAR: AtomicU32 = AtomicU32::new(0);


fn configure_timer2() {
    let rcc = unsafe { &*pac::RCC::ptr() };
    rcc.apb1lenr.modify(|_, w| w.tim2en().set_bit());

    let timer = unsafe { &*pac::TIM2::ptr() };
    timer.cr1.write(|w| w.cen().clear_bit());
    timer.psc.write(|w| w.psc().bits(0));
    timer.arr.write(|w| w.arr().bits(u32::MAX));
    timer.ccr1().write(|w| w.ccr().bits(TIM2_COMPARE_TICKS));
    timer.egr.write(|w| w.ug().set_bit());
    timer.cnt.write(|w| w.cnt().bits(0));
    timer.sr.modify(|_, w| w.cc1if().clear_bit());
    timer.dier.modify(|_, w| w.cc1ie().set_bit());
}

/// Arm a hardware compare interrupt relative to the LTDC line event.
#[inline(always)]
fn start_timer2() {
    let timer = unsafe { &*pac::TIM2::ptr() };
    timer.cr1.modify(|_, w| w.cen().clear_bit());
    timer.sr.modify(|_, w| w.cc1if().clear_bit());
    timer.cnt.write(|w| w.cnt().bits(0));
    timer.cr1.modify(|_, w| w.cen().set_bit());
}

fn prepare_framebuffers() -> (u32, u32) {
    let storage = unsafe { core::ptr::addr_of_mut!(STRIPE_STORAGE.0).cast::<u8>() };
    // Layout: [red guard][red: 24 rows][blue guard][blue: 24 rows].
    let red = unsafe { storage.add(FRAMEBUFFER_ROW_BYTES) };
    let blue_guard = unsafe { red.add(STRIPE_BUFFER_SIZE) };
    let blue = unsafe { blue_guard.add(FRAMEBUFFER_ROW_BYTES) };

    // Render the first two stripes before the first refill request arrives.
    // Start each render at its private guard row so the LTDC transition
    // can consume the boundary scanline without repeating a glyph row.
    unsafe {
        crate::font::draw_stripe((red as *mut u16).sub(FRAMEBUFFER_WIDTH), 0);
        crate::font::draw_stripe((blue as *mut u16).sub(FRAMEBUFFER_WIDTH), 1);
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
    let stripe_index = ((request >> 8) & 0x3F) as u16;
    let buffer = buffer_address as *mut u16;
    // Render from the guard row: the first scanline is available at the
    // stripe boundary, followed by the remaining 23 rows in the buffer.
    let draw_cycles = crate::font::draw_stripe(
        unsafe { buffer.sub(FRAMEBUFFER_WIDTH) },
        stripe_index,
    );
    // Exclude the CPU-rendered diagnostic row from DMA2D stripe timing.
    if stripe_index != 1 {
        LAST_DRAW_CYCLES.store(draw_cycles, Ordering::Relaxed);
        MAX_DRAW_CYCLES.fetch_max(draw_cycles, Ordering::Relaxed);
    }
    let max_cycles = MAX_DRAW_CYCLES.load(Ordering::Relaxed);
    // Keep the text-buffer diagnostic readable: update it at most once per second.
    let now = cortex_m::peripheral::DWT::cycle_count();
    let previous = LAST_DIAG_UPDATE_CYCLES.load(Ordering::Relaxed);
    if now.wrapping_sub(previous) >= CPU_HZ as u32
        && LAST_DIAG_UPDATE_CYCLES
            .compare_exchange(previous, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
    {
        crate::font::set_timing_diagnostic(
            LAST_DRAW_CYCLES.load(Ordering::Relaxed),
            max_cycles,
            STRIPE_BUDGET_CYCLES,
            REFILL_OVERRUNS.load(Ordering::Relaxed),
            TIMER_LAST_TICKS.load(Ordering::Relaxed),
            TIMER_MIN_TICKS.load(Ordering::Relaxed),
            TIMER_MAX_TICKS.load(Ordering::Relaxed),
            TIMER_SAMPLE_COUNT.load(Ordering::Relaxed),
            TIMER_LAST_X.load(Ordering::Relaxed),
            TIMER_MIN_X.load(Ordering::Relaxed),
            TIMER_MAX_X.load(Ordering::Relaxed),
            TIMER_LAST_Y.load(Ordering::Relaxed),
            SWITCH_BEFORE_LAST_X.load(Ordering::Relaxed),
            SWITCH_BEFORE_MIN_X.load(Ordering::Relaxed),
            SWITCH_BEFORE_MAX_X.load(Ordering::Relaxed),
            SWITCH_BEFORE_LAST_Y.load(Ordering::Relaxed),
            SWITCH_AFTER_LAST_X.load(Ordering::Relaxed),
            SWITCH_AFTER_MIN_X.load(Ordering::Relaxed),
            SWITCH_AFTER_MAX_X.load(Ordering::Relaxed),
            SWITCH_AFTER_LAST_Y.load(Ordering::Relaxed),
            HBLANK_MISSES.load(Ordering::Relaxed),
            TIM2_CLOCK_HZ,
        );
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
    // changes only CFBAR at 24-line boundaries and compensates for the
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

    configure_timer2();

    let (blue_framebuffer, red_framebuffer) = prepare_framebuffers();
    BLUE_BUFFER_ADDRESS.store(blue_framebuffer, Ordering::Relaxed);
    RED_BUFFER_ADDRESS.store(red_framebuffer, Ordering::Relaxed);
    TOTAL_STRIPES.store(0, Ordering::Relaxed);
    PENDING_REFILL.store(0, Ordering::Relaxed);
    REFILL_OVERRUNS.store(0, Ordering::Relaxed);
    HBLANK_MISSES.store(0, Ordering::Relaxed);
    LAST_DRAW_CYCLES.store(0, Ordering::Relaxed);
    MAX_DRAW_CYCLES.store(0, Ordering::Relaxed);
    LAST_DIAG_UPDATE_CYCLES.store(
        cortex_m::peripheral::DWT::cycle_count(),
        Ordering::Relaxed,
    );
    // Start the first frame on red's guard row, matching the destination
    // used by draw_stripe() for stripe zero. The LTDC then consumes the
    // guard plus the following 23 rows for the first 24-line stripe.
    configure_layer(
        &display,
        red_framebuffer.wrapping_sub(FRAMEBUFFER_ROW_BYTES as u32),
    );

    // Generate line events continuously; the ISR changes the displayed
    // stripe buffer only when the raster reaches a 24-line boundary.
    let first_event = V_ACTIVE_START + STRIPE_HEIGHT as u16 - 1;
    display.inner().lipcr.write(|w| w.lipos().bits(first_event));
    display.inner().icr.write(|w| w.clif().set_bit());
    display.inner().ier.modify(|_, w| w.lie().set_bit());
    // TIM2 must preempt LTDC so its raster sample is taken at the compare
    // instant, not delayed until the LTDC handler finishes.
    unsafe {
        let mut core_peripherals = cortex_m::Peripherals::steal();
        core_peripherals.NVIC.set_priority(pac::Interrupt::TIM2, 0);
        core_peripherals.NVIC.set_priority(pac::Interrupt::LTDC, 1);
        cortex_m::peripheral::NVIC::unmask(pac::Interrupt::TIM2);
        cortex_m::peripheral::NVIC::unmask(pac::Interrupt::LTDC);
    }

    led
}


/// Capture the raster position at the TIM2 hardware compare event.
#[allow(non_snake_case)]
#[interrupt]
fn TIM2() {
    let timer = unsafe { &*pac::TIM2::ptr() };
    if timer.sr.read().cc1if().bit_is_set() {
        // Stop the free-running counter and acknowledge the compare first.
        let elapsed_ticks = timer.cnt.read().cnt().bits();
        timer.cr1.modify(|_, w| w.cen().clear_bit());
        timer.sr.modify(|_, w| w.cc1if().clear_bit());

        // The compare is phase-aligned to the target line's horizontal
        // blanking interval. Commit the framebuffer address here rather
        // than polling CPSR in the lower-priority LTDC handler.
        let framebuffer = PENDING_CFBAR.swap(0, Ordering::AcqRel);
        if framebuffer != 0 {
            let ltdc = unsafe { &*pac::LTDC::ptr() };
            let before = ltdc.cpsr.read().bits();
            let before_x = (before >> 16) & 0xFFFF;
            let before_y = before & 0xFFFF;
            SWITCH_BEFORE_LAST_X.store(before_x, Ordering::Relaxed);
            SWITCH_BEFORE_MIN_X.fetch_min(before_x, Ordering::Relaxed);
            SWITCH_BEFORE_MAX_X.fetch_max(before_x, Ordering::Relaxed);
            SWITCH_BEFORE_LAST_Y.store(before_y, Ordering::Relaxed);

            ltdc.layer1.cfbar.write(|w| w.cfbadd().bits(framebuffer));
            ltdc.srcr.write(|w| w.imr().set_bit());
            while ltdc.srcr.read().imr().bit_is_set() {
                core::hint::spin_loop();
            }

            let after = ltdc.cpsr.read().bits();
            let after_x = (after >> 16) & 0xFFFF;
            let after_y = after & 0xFFFF;
            SWITCH_AFTER_LAST_X.store(after_x, Ordering::Relaxed);
            SWITCH_AFTER_MIN_X.fetch_min(after_x, Ordering::Relaxed);
            SWITCH_AFTER_MAX_X.fetch_max(after_x, Ordering::Relaxed);
            SWITCH_AFTER_LAST_Y.store(after_y, Ordering::Relaxed);
        }

        let position = unsafe { &*pac::LTDC::ptr() }.cpsr.read().bits();
        let x = (position >> 16) as u16;
        let y = position as u16;

        TIMER_LAST_TICKS.store(elapsed_ticks, Ordering::Relaxed);
        TIMER_MIN_TICKS.fetch_min(elapsed_ticks, Ordering::Relaxed);
        TIMER_MAX_TICKS.fetch_max(elapsed_ticks, Ordering::Relaxed);
        TIMER_LAST_X.store(x as u32, Ordering::Relaxed);
        TIMER_MIN_X.fetch_min(x as u32, Ordering::Relaxed);
        TIMER_MAX_X.fetch_max(x as u32, Ordering::Relaxed);
        TIMER_LAST_Y.store(y as u32, Ordering::Relaxed);
        TIMER_SAMPLE_COUNT.fetch_add(1, Ordering::Relaxed);
    }
}

/// Select a 24-line source buffer while keeping the LTDC window full-height.
#[allow(non_snake_case)]
#[interrupt]
fn LTDC() {
    let ltdc = unsafe { &*pac::LTDC::ptr() };

    if ltdc.isr.read().lif().bit_is_set() {
        // Timestamp this LTDC event independently of the existing switch path.
        start_timer2();
        ltdc.icr.write(|w| w.clif().set_bit());
        ltdc.ier.modify(|_, w| w.lie().clear_bit());

        // Advance one stripe globally. The raster stripe index wraps every
        // frame, but the color sequence deliberately does not.
        let total = TOTAL_STRIPES.fetch_add(1, Ordering::Relaxed) + 1;
        let stripe = (total % STRIPE_COUNT as u32) as u16;
        let next_stripe = if stripe + 1 == STRIPE_COUNT {
            0
        } else {
            stripe + 1
        };

        // There are 45 stripes per frame (an odd count), so buffer selection
        // must use global stripe parity across frame boundaries.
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
            | ((next_stripe as u32) << 8);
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
        // Every stripe, including stripe zero, starts with a guard row.
        // At frame start this is the shared row before red; when the frame
        // parity selects blue, it is red's final row. The line offset then
        // advances from the guard to row zero of the selected stripe.
        // The line event is one raster line early. Arm the next event
        // before synchronizing to the target line's horizontal back porch.
        let target_line = V_ACTIVE_START + stripe * STRIPE_HEIGHT as u16;
        let next_stripe = if stripe + 1 == STRIPE_COUNT {
            0
        } else {
            stripe + 1
        };
        let next_target_line =
            V_ACTIVE_START + next_stripe * STRIPE_HEIGHT as u16;
        ltdc.lipcr
            .write(|w| w.lipos().bits(next_target_line - 1));
        ltdc.ier.modify(|_, w| w.lie().set_bit());

        // Stage the one-row-biased address. The TIM2 compare interrupt
        // commits it at the measured blanking phase (around X=91), before
        // active pixels begin at X=193.
        let guard_offset = FRAMEBUFFER_ROW_BYTES as u32;
        let line_offset =
            stripe as u32 * STRIPE_HEIGHT as u32 * FRAMEBUFFER_ROW_BYTES as u32;
        let framebuffer = buffer
            .wrapping_sub(guard_offset)
            .wrapping_sub(line_offset);
        PENDING_CFBAR.store(framebuffer, Ordering::Release);
    }
}
