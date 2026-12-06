//! Board-specific LTDC pin, controller, and test-layer setup.

use core::sync::atomic::{AtomicU32, Ordering};
use stm32h7xx_hal::interrupt;

use embedded_display_controller::{DisplayConfiguration, DisplayController};
use stm32h7xx_hal::{
    gpio::{GpioExt, Speed},
    ltdc as hal_ltdc,
    pac,
    prelude::*,
    sdmmc::{SdCard, Sdmmc},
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
const STRIPE_HEIGHT: usize = crate::text::CELL_HEIGHT;
const STRIPE_COUNT: u16 = crate::text::TEXT_ROWS as u16;
// 26.625 us from the LTDC event: 26.625 us * 240 MHz = 6,390 timer clocks.
// Midpoint between the small right-side artifact at 26.25 us and left-side artifact at 27 us.
const TIM2_COMPARE_TICKS: u32 = 6_390;

// Keep the text grid, glyph geometry, and LTDC active area in lockstep.
const _: () = assert!(crate::text::TEXT_COLUMNS * crate::text::CELL_WIDTH == H_ACTIVE as usize);
const _: () = assert!(crate::text::TEXT_ROWS * STRIPE_HEIGHT == V_ACTIVE as usize);
const V_ACTIVE_START: u16 = V_SYNC + V_BACK_PORCH + 1;
// Two contiguous stripe buffers; the line-23 timer event switches at the boundary.
const FRAMEBUFFER_ROW_BYTES: usize = FRAMEBUFFER_WIDTH * BYTES_PER_PIXEL;
const STRIPE_BUFFER_SIZE: usize = FRAMEBUFFER_ROW_BYTES * STRIPE_HEIGHT;
const STRIPE_STORAGE_SIZE: usize = 2 * STRIPE_BUFFER_SIZE;

#[repr(C, align(32))]
struct StripeStorage([u8; STRIPE_STORAGE_SIZE]);

#[unsafe(link_section = ".axisram")]
static mut STRIPE_STORAGE: StripeStorage = StripeStorage([0; STRIPE_STORAGE_SIZE]);

static BLUE_BUFFER_ADDRESS: AtomicU32 = AtomicU32::new(0);
static RED_BUFFER_ADDRESS: AtomicU32 = AtomicU32::new(0);
// Monotonic stripe number: do not reset the color sequence at frame boundaries.
static TOTAL_STRIPES: AtomicU32 = AtomicU32::new(0);
static PENDING_REFILL: AtomicU32 = AtomicU32::new(0);
// Framebuffer address staged by LTDC and committed by the timed compare ISR.
static PENDING_CFBAR: AtomicU32 = AtomicU32::new(0);
static RTC_READY: AtomicU32 = AtomicU32::new(0);
// RTC calendar display changes once per second; poll at 10 Hz instead of
// reading the shadow registers on every one of the 2,250 stripe interrupts/s.
static LAST_RTC_POLL_CYCLE: AtomicU32 = AtomicU32::new(0);
const RTC_POLL_INTERVAL_CYCLES: u32 = 48_000_000; // 100 ms at 480 MHz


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
    // .axisram is NOLOAD, so Rust's static zero initializer is not applied.
    // Explicitly clear both scanout buffers before the LTDC layer is enabled.
    // This is startup initialization only; all text rendering uses MDMA + DMA2D.
    unsafe { core::ptr::write_bytes(storage, 0, STRIPE_STORAGE_SIZE) };

    // Layout: [red: 24 rows][blue: 24 rows], with no guard rows.
    let red = storage;
    let blue = red.wrapping_add(STRIPE_BUFFER_SIZE);

    let _ = crate::renderer::configure_async_renderer();

    (blue as u32, red as u32)
}



/// Refill the buffer that the LTDC has just stopped displaying.
pub fn service_buffer_updates() {
    // Advance the asynchronous DMA2D/MDMA renderer for an active stripe.
    if crate::renderer::service_async_stripe() {
        return;
    }

    let request = PENDING_REFILL.swap(0, Ordering::AcqRel);
    if request == 0 {
        return;
    }

    // A refill is valid only during the LTDC stripe interval that created it.
    // An MDMA chain can outlive that interval; never render an old request into
    // a buffer that LTDC may already have started displaying.
    let request_sequence = request >> 1;
    let current_sequence = TOTAL_STRIPES.load(Ordering::Acquire) & 0x7FFF_FFFF;
    if request_sequence != current_sequence {
        return;
    }

    let buffer_address = if request & 1 == 0 {
        RED_BUFFER_ADDRESS.load(Ordering::Relaxed)
    } else {
        BLUE_BUFFER_ADDRESS.load(Ordering::Relaxed)
    };
    let current_stripe = (current_sequence % STRIPE_COUNT as u32) as u16;
    let stripe_index = if current_stripe + 1 == STRIPE_COUNT {
        0
    } else {
        current_stripe + 1
    };
    let buffer = buffer_address as *mut u16;
    // Every text row uses the same single-channel MDMA + DMA2D renderer.
    let _ = crate::renderer::begin_mdma_stripe(buffer, stripe_index);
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
    sdmmc_peripheral: pac::SDMMC1,
    ltdc_peripheral: pac::LTDC,
    ccdr: Ccdr,
    rtc_ready: bool,
    nvic: &mut cortex_m::peripheral::NVIC,
) -> impl stm32h7xx_hal::hal::digital::v2::OutputPin + use<> {
    let gpioa = gpioa.split(ccdr.peripheral.GPIOA);
    let gpiob = gpiob.split(ccdr.peripheral.GPIOB);
    let gpioc = gpioc.split(ccdr.peripheral.GPIOC);
    let gpiod = gpiod.split(ccdr.peripheral.GPIOD);
    let gpioe = gpioe.split(ccdr.peripheral.GPIOE);

    // USB keyboard: OTG_HS1 Full-Speed PHY on PB14 (DM) and PB15 (DP).
    let _usb_dm = gpiob.pb14.into_alternate::<12>().speed(Speed::VeryHigh);
    let _usb_dp = gpiob.pb15.into_alternate::<12>().speed(Speed::VeryHigh);

    // On-board microSD slot: SDMMC1, four-bit bus (PC8-PC12 + PD2).
    let sd_clk = gpioc.pc12.into_alternate().internal_pull_up(false).speed(Speed::VeryHigh);
    let sd_cmd = gpiod.pd2.into_alternate().internal_pull_up(true).speed(Speed::VeryHigh);
    let sd_d0 = gpioc.pc8.into_alternate().internal_pull_up(true).speed(Speed::VeryHigh);
    let sd_d1 = gpioc.pc9.into_alternate().internal_pull_up(true).speed(Speed::VeryHigh);
    let sd_d2 = gpioc.pc10.into_alternate().internal_pull_up(true).speed(Speed::VeryHigh);
    let sd_d3 = gpioc.pc11.into_alternate().internal_pull_up(true).speed(Speed::VeryHigh);
    let mut sdmmc: Sdmmc<_, SdCard> = sdmmc_peripheral.sdmmc(
        (sd_clk, sd_cmd, sd_d0, sd_d1, sd_d2, sd_d3),
        ccdr.peripheral.SDMMC1,
        &ccdr.clocks,
    );
    // Keep the SDMMC and file-browser implementation intact, but skip card
    // initialization and directory rendering during USB/video bring-up.
    const SHOW_SD_CARD_FILES: bool = false;
    if SHOW_SD_CARD_FILES {
        match sdmmc.init(2.MHz()) {
            Ok(_) => crate::sdcard::show_root(sdmmc.sdmmc_block_device()),
            Err(_) => crate::sdcard::show_mount_error(),
        }
    }

    // PE3 is the board LED
    let led = gpioe.pe3.into_push_pull_output();

    // RGB data pins use AF14, push-pull, no pull-up/down, very-high speed.

    // Red
    let _ltdc_r2 = gpioa.pa1.into_alternate::<14>().speed(Speed::VeryHigh); // PA1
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
    RTC_READY.store(rtc_ready as u32, Ordering::Relaxed);
    // Start the first frame at row zero of the red stripe buffer.
    configure_layer(&display, red_framebuffer);

    // Generate line events continuously; the ISR changes the displayed
    // stripe buffer only when the raster reaches a 24-line boundary.
    let first_event = V_ACTIVE_START + STRIPE_HEIGHT as u16 - 2;
    display.inner().lipcr.write(|w| w.lipos().bits(first_event));
    display.inner().icr.write(|w| w.clif().set_bit());
    display.inner().ier.modify(|_, w| w.lie().set_bit());
    // TIM2 must preempt LTDC so its raster sample is taken at the compare
    // instant, not delayed until the LTDC handler finishes.
    unsafe {
        nvic.set_priority(pac::Interrupt::TIM2, 0);
        nvic.set_priority(pac::Interrupt::LTDC, 1);
    }
    unsafe {
        cortex_m::peripheral::NVIC::unmask(pac::Interrupt::TIM2);
        cortex_m::peripheral::NVIC::unmask(pac::Interrupt::LTDC);
    }

    led
}


/// Commit the staged framebuffer address at the timer compare.
#[allow(non_snake_case)]
#[interrupt]
fn TIM2() {
    let timer = unsafe { &*pac::TIM2::ptr() };
    if timer.sr.read().cc1if().bit_is_set() {
        timer.cr1.modify(|_, w| w.cen().clear_bit());
        timer.sr.modify(|_, w| w.cc1if().clear_bit());

        let framebuffer = PENDING_CFBAR.swap(0, Ordering::AcqRel);
        if framebuffer != 0 {
            let ltdc = unsafe { &*pac::LTDC::ptr() };
            ltdc.layer1.cfbar.write(|w| w.cfbadd().bits(framebuffer));
            // Request the immediate shadow-register reload and return.
            // Do not poll IMR or sample CPSR in this timing-critical ISR.
            ltdc.srcr.write(|w| w.imr().set_bit());
        }

        // Stripe preparation and MDMA scheduling run from this timer IRQ,
        // never from the foreground loop. The CFBAR commit above stays first.
        crate::ltdc::service_buffer_updates();

        // Optional CPU measurement uses DWT only; it is absent from default builds.
        #[cfg(feature = "cpu-measurement")]
        if let Some(free_percent) = crate::cpu::sample_free_percent() {
            crate::text::set_cpu_free_percent(free_percent);
        }

        // RTC remains responsible only for the displayed wall clock.
        // DWT gating limits calendar/shadow-register reads to 10 Hz. The
        // display still changes only when the RTC reports a new second.
        if RTC_READY.load(Ordering::Relaxed) != 0 {
            let now = cortex_m::peripheral::DWT::cycle_count();
            let previous = LAST_RTC_POLL_CYCLE.load(Ordering::Relaxed);
            if now.wrapping_sub(previous) >= RTC_POLL_INTERVAL_CYCLES {
                LAST_RTC_POLL_CYCLE.store(now, Ordering::Relaxed);
                if let Some((hours, minutes, seconds, _day, _month, _year)) =
                    crate::rtc::calendar_second_boundary()
                {
                    crate::text::set_clock_time(hours, minutes, seconds);
                }
            }
        }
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
        // Pack the LTDC sequence and target buffer color. The target
        // stripe is derived by the following TIM2 interrupt if this sequence is current.
        let request = (total << 1) | (refill_is_blue as u32);
        let _ = PENDING_REFILL.compare_exchange(
            0,
            request,
            Ordering::AcqRel,
            Ordering::Relaxed,
        );

        // The line-22 event starts TIM2. Its compare commits CFBAR during
        // the following line's horizontal blanking, before that line's
        // active pixels. No guard row is needed: at the stripe boundary,
        // the raster line offset must resolve directly to row zero.
        // The line event is one raster line early. Arm the next event
        // before synchronizing to the target line's horizontal back porch.
        let next_stripe = if stripe + 1 == STRIPE_COUNT {
            0
        } else {
            stripe + 1
        };
        let next_target_line =
            V_ACTIVE_START + next_stripe * STRIPE_HEIGHT as u16;
        ltdc.lipcr
            .write(|w| w.lipos().bits(next_target_line - 2));
        ltdc.ier.modify(|_, w| w.lie().set_bit());

        // Stage the row-zero address for this stripe. TIM2 commits it
        // during the next line's horizontal blanking, before X=193.
        let line_offset =
            stripe as u32 * STRIPE_HEIGHT as u32 * FRAMEBUFFER_ROW_BYTES as u32;
        let framebuffer = buffer.wrapping_sub(line_offset);
        PENDING_CFBAR.store(framebuffer, Ordering::Release);
    }
}
