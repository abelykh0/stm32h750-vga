#![no_std]
#![no_main]

mod board;
mod ltdc;
mod text;
mod renderer;
mod font_data;
mod dma2d;
mod mdma;
mod rtc;
mod dvk_cpu_ram;
mod dvk_cpu;
mod dvk_cpu_memory;
mod dvk_kmd;
mod dvk_qbus;
mod dvk_disk;
#[cfg(feature = "cpu-measurement")]
mod cpu;

use cortex_m_rt::entry;
use panic_halt as _;
use stm32h7xx_hal::{pac, prelude::*};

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
    // Solid RGB565 blue test screen: spaces with a blue cell background.
    for index in 0..(text::TEXT_COLUMNS * text::TEXT_ROWS) {
        text::set_cell(index, b' ', 0xFFFF, 0x001F);
    }

    // Calibrate only when the optional foreground-throughput measurement is enabled.
    #[cfg(feature = "cpu-measurement")]
    cpu::calibrate();

    // VGA scheduling and text updates remain entirely interrupt-driven.
    let (_led, mut sdmmc) = ltdc::init(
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

    // Initialize the SD card only after LTDC is running, so card startup cannot delay video.
    let _card_init = sdmmc.init(10.MHz());

    // Run the bounded PDP-11 instruction test only after video is active.
    // Guest RAM is reserved in SRAM1; KMD storage is serviced from foreground context.
    dvk_cpu_ram::initialize();
    let cpu_test_passed =
        dvk_cpu::initialize() && dvk_cpu::run_instruction_smoke_test();
    let memory_test_passed = cpu_test_passed && dvk_cpu_memory::smoke_test();
    let qbus_test_passed = memory_test_passed && dvk_qbus::smoke_test();
    let guest_qbus_read_passed =
        qbus_test_passed && dvk_cpu::run_qbus_read_smoke_test();
    let guest_qbus_write_passed =
        guest_qbus_read_passed && dvk_cpu::run_qbus_write_smoke_test();
    let kmd_handshake_passed =
        guest_qbus_write_passed && dvk_cpu::run_kmd_command_handshake_smoke_test();
    let pdp_core_passed =
        cpu_test_passed && memory_test_passed && qbus_test_passed
            && guest_qbus_read_passed && guest_qbus_write_passed
            && kmd_handshake_passed;
    let (sd_mount_passed, kmd_sd_read_passed) = match dvk_disk::DiskImages::mount(sdmmc) {
        Ok(disks) => (true, pdp_core_passed && dvk_cpu::run_kmd_service_smoke_test(&disks)),
        Err(()) => (false, false),
    };
    let pdp_test_passed = pdp_core_passed && sd_mount_passed && kmd_sd_read_passed;

    let status: &[u8] = if !pdp_core_passed {
        b"PDP-11 CPU/QBUS: FAIL"
    } else if !sd_mount_passed {
        b"SD CARD MOUNT: FAIL"
    } else if !kmd_sd_read_passed {
        b"KMD SD READ: FAIL"
    } else {
        b"PDP-11 KMD SD: PASS"
    };
    let status_color = if pdp_test_passed { 0xFFFF } else { 0xF800 };
    for (column, character) in status.iter().copied().enumerate() {
        text::set_cell(
            3 * text::TEXT_COLUMNS + column,
            character,
            status_color,
            0x001F,
        );
    }

    // The default foreground loop is intentionally empty.
    #[cfg(not(feature = "cpu-measurement"))]
    loop {}

    // Optional benchmark occupies the foreground only when explicitly enabled.
    #[cfg(feature = "cpu-measurement")]
    cpu::run_benchmark()
}
