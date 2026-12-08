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
mod dvk_terminal;
mod ps2_keyboard;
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


    // PS/2 keyboard uses PB15 (CLK) and PB14 (DATA), matching the files branch.
    // It is polled in the foreground; no additional interrupt or timer is used.
    ps2_keyboard::init();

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

    // Mount the read-only FAT volume only after video and CPU smoke tests are active.
    // DiskImages::mount reads filesystem metadata; validate_kmd0 checks the image
    // directory entry and exact length without reading image data sectors.
    let disk_images = if pdp_core_passed {
        dvk_disk::DiskImages::mount(sdmmc).ok()
    } else {
        None
    };
    let image_valid = disk_images
        .as_ref()
        .map(|images| images.validate_kmd0().is_ok())
        .unwrap_or(false);
    // The handshake test left a real guest-issued KMD READ queued. Complete it
    // against the mounted image and compare the DMA result with a direct sector read.
    let kmd_read_passed = if image_valid {
        disk_images
            .as_ref()
            .map(|images| dvk_cpu::run_kmd_service_smoke_test(images))
            .unwrap_or(false)
    } else {
        false
    };
    // Verify the guest-to-DL11 transmitter path independently before boot.
    // This runs after KMD service, since it resets the emulated device registers.
    let dl11_tto_passed = kmd_read_passed && dvk_cpu::run_dl11_tto_smoke_test();
    // The DL11 smoke test emits a literal 'A' to verify the transmitter. Clear
    // that test byte and reset the device before guest boot so it is not shown
    // as the first character of the RT-11 terminal session.
    if dl11_tto_passed {
        dvk_qbus::reset_devices();
    }
    // Load the real KMD bootstrap sector only after the register/DMA read test.
    // This mirrors SIMH kmd_boot(): sector 0 -> physical 0, R0=unit, PC=0.
    let boot_loaded = if dl11_tto_passed {
        if let Some(images) = disk_images.as_ref() {
            // The DL11 smoke test has already reset the Qbus. Do not reset it
            // again here: preserve its transmitter-write count into boot
            // diagnostics, and there is no pending KMD operation at this point.
            dvk_cpu::load_boot_sector(images, 0)
        } else {
            false
        }
    } else {
        false
    };

    let status: &[u8] = if !pdp_core_passed {
        b"PDP-11 CPU/QBUS: FAIL"
    } else if boot_loaded {
        b"PDP BOOT - SECTOR LOADED; STARTING"
    } else if kmd_read_passed && !dl11_tto_passed {
        b"PDP FAIL - DL11 TTO TEST"
    } else if kmd_read_passed {
        b"PDP PASS - KMD READ OK; BOOT FAIL"
    } else if image_valid {
        b"PDP PASS - KMD IMAGE OK; READ FAIL"
    } else {
        b"PDP PASS - KMD IMAGE FAIL"
    };
    let status_color = if pdp_core_passed && boot_loaded { 0x07E0 } else { 0xF800 };
    for (column, character) in status.iter().copied().enumerate() {
        text::set_cell(
            3 * text::TEXT_COLUMNS + column,
            character,
            status_color,
            0x001F,
        );
    }

    // Draw the centered 80x24 DVK terminal and its pseudo-graphic border.
    // Keep the terminal state alive while the PDP-11 runs.
    let mut terminal = dvk_terminal::Terminal::new();

    // Start the guest only after the boot sector has been copied successfully.
    // The foreground loop executes bounded CPU slices and services KMD requests.
    #[cfg(not(feature = "cpu-measurement"))]
    if boot_loaded {
        if let Some(images) = disk_images.as_ref() {
            dvk_cpu::run_boot_loop(images, &mut terminal);
        }
    }

    #[cfg(not(feature = "cpu-measurement"))]
    loop {}

    // Optional benchmark occupies the foreground only when explicitly enabled.
    #[cfg(feature = "cpu-measurement")]
    cpu::run_benchmark()
}
