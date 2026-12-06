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
const ENABLE_USB_KEYBOARD: bool = true;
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
    // Keep RTC initialization, but omit its text overlay during the plain-screen test.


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

    // Reintroduce USB controller/host initialization only. Keep TinyUSB's
    // foreground task paused for this test so initialization and enumeration
    // can be isolated. Diagnostic stage remains visible in the VGA header.
    // USB IRQ priority remains 3, below TIM2 (0), LTDC (1), and DMA2D (2).
    let usb_host_ready = ENABLE_USB_KEYBOARD && usb_host::init(&mut core.NVIC);

    // Run TinyUSB's non-blocking host task only after the host core initializes.
    // This enables enumeration and boot-keyboard detection without touching VGA IRQs.
    #[cfg(not(feature = "cpu-measurement"))]
    loop {
        if usb_host_ready {
            usb_host::task();

            if let Some(connected) = usb_host::take_keyboard_status() {
                sdcard::show_keyboard_status(connected);
            }

            while let Some(key) = usb_host::take_key_event() {
                sdcard::show_keyboard_key(key);
            }
        } else {
            core::hint::spin_loop();
        }
    }

    // Optional benchmark occupies the foreground only when explicitly enabled.
    #[cfg(feature = "cpu-measurement")]
    cpu::run_benchmark()
}
