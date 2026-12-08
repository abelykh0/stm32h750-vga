#![no_std]
#![no_main]

mod board;
mod ltdc;
mod text;
mod dvk_terminal;
mod ps2_keyboard;
mod dvk_disk;
mod dvk_kmd;
mod dvk_qbus;
mod dvk_cpu_ram;
mod dvk_cpu;
mod renderer;
mod font_data;
mod demo;
mod dma2d;
mod mdma;
mod rtc;
#[cfg(feature = "cpu-measurement")]
mod cpu;

use cortex_m_rt::entry;
use panic_halt as _;
use stm32h7xx_hal::pac;

#[entry]
fn main() -> ! {
    let dp = pac::Peripherals::take().unwrap();

    // Enable the Cortex-M7 cycle counter for startup benchmark calibration.
    let mut core = cortex_m::Peripherals::take().unwrap();
    // Keep instruction caching enabled, but disable D-cache for the framebuffer test.
    core.SCB.disable_dcache(&mut core.CPUID);
    core.SCB.enable_icache();

    // Initialize the dedicated SRAM1 guest-memory region before peripherals
    // or the future PDP-11 CPU can access it.
    dvk_cpu_ram::initialize();
    if !dvk_cpu::initialize() {
        panic!();
    }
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

    // Execute the opt-in two-instruction PDP-11 smoke test before the
    // display starts scanning. This validates real interpreter execution
    // without starting a guest program or enabling any device interrupts.
    let cpu_smoke_ok = dvk_cpu::run_instruction_smoke_test();
    let smoke_label: &[u8] = if cpu_smoke_ok {
        b"PDP-11 CORE: PASS"
    } else {
        b"PDP-11 CORE: FAIL"
    };
    let smoke_color = if cpu_smoke_ok { 0x07E0 } else { 0xF800 };
    for (column, character) in smoke_label.iter().copied().enumerate() {
        text::set_cell(44 * text::TEXT_COLUMNS + column, character, smoke_color, 0x0000);
    }

    if rtc_ready {
        if let Some((hours, minutes, seconds)) = rtc::read_time() {
            text::set_clock_time(hours, minutes, seconds);
        }
    }

    // Calibrate only when the optional foreground-throughput measurement is enabled.
    #[cfg(feature = "cpu-measurement")]
    cpu::calibrate();

    // VGA scheduling and text updates remain entirely interrupt-driven.
    let (_led, sdmmc) = ltdc::init(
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

    // Mount the FAT volume for read-only KMD image access in the foreground.
    let _disk_images = dvk_disk::DiskImages::mount(sdmmc);

    // The default foreground loop is intentionally empty.
    #[cfg(not(feature = "cpu-measurement"))]
    loop {}

    // Optional benchmark occupies the foreground only when explicitly enabled.
    #[cfg(feature = "cpu-measurement")]
    cpu::run_benchmark()
}
