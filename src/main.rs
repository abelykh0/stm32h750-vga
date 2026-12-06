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
mod usb_host;
#[cfg(feature = "cpu-measurement")]
mod cpu;

use cortex_m_rt::entry;
use panic_halt as _;
use stm32h7xx_hal::pac;

// Temporarily disable USB host startup while validating VGA output.
const ENABLE_USB_KEYBOARD: bool = false;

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
    demo::init();
    if rtc_ready {
        if let Some((hours, minutes, seconds)) = rtc::read_time() {
            text::set_clock_time(hours, minutes, seconds);
        }
    }

    // Calibrate only when the optional foreground-throughput measurement is enabled.
    #[cfg(feature = "cpu-measurement")]
    cpu::calibrate();

    // SDMMC1 mounts the read-only TF-card filesystem before display interrupts start.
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

    // USB host initialization is temporarily gated off while validating VGA output.
    // All USB host implementation and keyboard handling code remain intact.
    // When re-enabled, USB IRQ priority stays below TIM2 (0), LTDC (1), and DMA2D (2).
    let usb_host_ready = if ENABLE_USB_KEYBOARD {
        usb_host::init(&mut core.NVIC)
    } else {
        false
    };
    sdcard::show_usb_host_status(usb_host_ready, false);

    // The default foreground loop services USB only when keyboard support is enabled.
    // VGA work remains entirely interrupt-driven.
    #[cfg(not(feature = "cpu-measurement"))]
    loop {
        if ENABLE_USB_KEYBOARD {
            usb_host::task();

            if let Some(connected) = usb_host::take_keyboard_status() {
                sdcard::show_keyboard_status(connected);
            }

            while let Some(key) = usb_host::take_key_event() {
                sdcard::show_keyboard_key(key);
            }
        }
    }

    // Optional benchmark occupies the foreground only when explicitly enabled.
    #[cfg(feature = "cpu-measurement")]
    cpu::run_benchmark()
}
