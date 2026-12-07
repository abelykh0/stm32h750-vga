#![no_std]
#![no_main]

mod board;
mod ltdc;
mod text;
mod renderer;
mod font_data;
mod demo;
mod dma2d;
mod mdma;
mod rtc;
mod sdcard;
#[cfg(feature = "ps2-keyboard")]
mod ps2_keyboard;
#[cfg(all(not(feature = "ps2-keyboard"), feature = "usb-hal-host-test"))]
mod usb_hal_host;
#[cfg(all(not(feature = "ps2-keyboard"), not(feature = "usb-hal-host-test"), any(feature = "usb-device-test", feature = "usb-hs-device-test")))]
mod usb_device;
#[cfg(all(not(feature = "ps2-keyboard"), not(feature = "usb-hal-host-test"), not(any(feature = "usb-device-test", feature = "usb-hs-device-test"))))]
mod usb_host;
#[cfg(feature = "cpu-measurement")]
mod cpu;

use cortex_m_rt::entry;
use panic_halt as _;
use stm32h7xx_hal::pac;

const ENABLE_DEMO_SCREEN: bool = false;

#[entry]
fn main() -> ! {
    let dp = pac::Peripherals::take().unwrap();

    // Enable the Cortex-M7 cycle counter for startup benchmark calibration.
    let mut core = cortex_m::Peripherals::take().unwrap();
    // Keep instruction caching enabled, but disable D-cache for the framebuffer test.
    core.SCB.disable_dcache(&mut core.CPUID);
    core.SCB.enable_icache();
    core.DCB.enable_trace();
    core.DWT.enable_cycle_counter();

    // Board power, PLLs, and system/peripheral clocks.
    let ccdr = board::init(dp.RCC, dp.PWR, &dp.SYSCFG);
    let rtc_ready = rtc::initialize();

    // Initialize DMA2D before the LTDC renderer starts using it.
    dma2d::init(dp.DMA2D, &mut core.NVIC);

    // Build the fixed MDMA linked-list nodes once, before video interrupts start.
    mdma::init();

    // Populate the text grid before LTDC starts rendering.
    text::init();
    text::init_blue_background();
    if ENABLE_DEMO_SCREEN {
        demo::init();
    }

    // Calibrate only when the optional foreground-throughput measurement is enabled.
    #[cfg(feature = "cpu-measurement")]
    cpu::calibrate();

    // Initialize video before USB so the display is already running during USB bring-up.
    let _led = ltdc::init(
        dp.GPIOA,
        dp.GPIOB,
        dp.GPIOC,
        dp.GPIOD,
        dp.GPIOE,
        dp.SDMMC1,
        dp.LTDC,
        ccdr,
        rtc_ready,
        &mut core.NVIC,
    );

    // Default input: PS/2 keyboard on PB15 (CLK) and PB14 (DATA).
    #[cfg(feature = "ps2-keyboard")]
    ps2_keyboard::init();
    #[cfg(feature = "ps2-keyboard")]
    sdcard::show_ps2_keyboard_status();

    #[cfg(all(not(feature = "ps2-keyboard"), feature = "usb-hal-host-test"))]
    let usb_ready = usb_hal_host::init(&mut core.NVIC);
    #[cfg(all(not(feature = "ps2-keyboard"), not(feature = "usb-hal-host-test"), any(feature = "usb-device-test", feature = "usb-hs-device-test")))]
    let usb_ready = usb_device::init(&mut core.NVIC);
    #[cfg(all(not(feature = "ps2-keyboard"), not(feature = "usb-hal-host-test"), not(any(feature = "usb-device-test", feature = "usb-hs-device-test"))))]
    let usb_ready = usb_host::init(&mut core.NVIC);

    #[cfg(all(not(feature = "cpu-measurement"), feature = "ps2-keyboard"))]
    let mut last_ps2_diag = cortex_m::peripheral::DWT::cycle_count();
    loop {
        ps2_keyboard::poll();
        let now = cortex_m::peripheral::DWT::cycle_count();
        if now.wrapping_sub(last_ps2_diag) >= 48_000_000 {
            last_ps2_diag = now;
            let (edges, frames, raw, byte, parity, parity_ok, stop, parity_errors) =
                ps2_keyboard::diagnostics();
            sdcard::show_ps2_keyboard_diag(
                edges, frames, raw, byte, parity, parity_ok, stop, parity_errors,
            );
        }
        while let Some(key) = ps2_keyboard::take_key_event() {
            sdcard::show_keyboard_key(key);
        }
        core::hint::spin_loop();
    }

    #[cfg(all(not(feature = "cpu-measurement"), not(feature = "ps2-keyboard")))]
    loop {
        if usb_ready {
            #[cfg(feature = "usb-hal-host-test")]
            usb_hal_host::task();

            #[cfg(all(not(feature = "usb-hal-host-test"), any(feature = "usb-device-test", feature = "usb-hs-device-test")))]
            usb_device::task();

            #[cfg(all(not(feature = "usb-hal-host-test"), not(any(feature = "usb-device-test", feature = "usb-hs-device-test"))))]
            {
                usb_host::task();
                while let Some(key) = usb_host::take_key_event() {
                    sdcard::show_keyboard_key(key);
                }
            }
        } else {
            core::hint::spin_loop();
        }
    }

    // Optional benchmark occupies the foreground only when explicitly enabled.
    #[cfg(feature = "cpu-measurement")]
    cpu::run_benchmark()
}
