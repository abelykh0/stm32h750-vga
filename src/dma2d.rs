//! Synchronous DMA2D operations for the RGB565 stripe buffers.
//!
//! This module provides synchronous solid fills and A4 glyph compositing.
//! It does not alter LTDC configuration or own any framebuffer memory.

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicU32, Ordering};
use stm32h7xx_hal::{interrupt, pac};

const CR: usize = 0x00;
const ISR: usize = 0x04;
const IFCR: usize = 0x08;
const FGMAR: usize = 0x0C;
const FGOR: usize = 0x10;
const FGPFCCR: usize = 0x1C;
const FGCOLR: usize = 0x20;
const BGPFCCR: usize = 0x24;
const BGCOLR: usize = 0x28;

// RM0433 DMA2D_CR.MODE = 101: memory-to-memory blend with fixed BG.
const CR_MODE_MEMORY_TO_MEMORY: u32 = 0b000 << 16;
const CR_MODE_MEMORY_TO_MEMORY_BLEND_FIXED_BG: u32 = 0b101 << 16;
const INPUT_FORMAT_A8: u32 = 0b1001;
const INPUT_FORMAT_A4: u32 = 0b1010;
const INPUT_FORMAT_RGB565: u32 = 0b0010;
const INPUT_FORMAT_RGB888: u32 = 0b0001;
const OPFCCR: usize = 0x34;
const OCOLR: usize = 0x38;
const OMAR: usize = 0x3C;
const OOR: usize = 0x40;
const NLR: usize = 0x44;

const CR_START: u32 = 1 << 0;
const CR_MODE_REGISTER_TO_MEMORY: u32 = 0b011 << 16;
const ISR_TRANSFER_COMPLETE: u32 = 1 << 1;
const ISR_TRANSFER_ERROR: u32 = 1 << 0;
const ISR_CONFIGURATION_ERROR: u32 = 1 << 5;
const IFCR_CLEAR_TRANSFER_FLAGS: u32 = ISR_TRANSFER_COMPLETE | ISR_TRANSFER_ERROR;
const IFCR_CLEAR_GLYPH_FLAGS: u32 = IFCR_CLEAR_TRANSFER_FLAGS | ISR_CONFIGURATION_ERROR;
const OUTPUT_FORMAT_RGB565: u32 = 0b0010;

static GLYPH_SUCCESS_COUNT: AtomicU32 = AtomicU32::new(0);
static GLYPH_FAILURE_COUNT: AtomicU32 = AtomicU32::new(0);
static LAST_GLYPH_IRQ_STATUS: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);

static LAST_GLYPH_ERROR_STATUS: AtomicU32 = AtomicU32::new(0);

/// Return cumulative DMA2D glyph results and the most recent captured error ISR.
pub fn glyph_diagnostics() -> (u32, u32, u32) {
    (
        GLYPH_SUCCESS_COUNT.load(Ordering::Relaxed),
        GLYPH_FAILURE_COUNT.load(Ordering::Relaxed),
        LAST_GLYPH_ERROR_STATUS.load(Ordering::Relaxed),
    )
}

#[repr(align(32))]
struct GlyphBackground([u16; 12 * 24]);

// One glyph-sized background snapshot avoids an in-place DMA2D read/write.
#[unsafe(link_section = ".axisram")]
static mut GLYPH_BACKGROUND: GlyphBackground = GlyphBackground([0; 12 * 24]);

#[repr(align(32))]
struct GlyphOutput([u16; 12 * 24]);

// Contiguous DMA2D test output; CPU copies rows into the pitched framebuffer.
#[unsafe(link_section = ".axisram")]
static mut GLYPH_OUTPUT: GlyphOutput = GlyphOutput([0; 12 * 24]);

#[inline]
fn register(offset: usize) -> *mut u32 {
    unsafe { (pac::DMA2D::ptr() as *mut u8).add(offset).cast::<u32>() }
}

#[inline]
fn write_register(offset: usize, value: u32) {
    unsafe { write_volatile(register(offset), value) };
}

#[inline]
fn read_register(offset: usize) -> u32 {
    unsafe { read_volatile(register(offset)) }
}

/// Enable the DMA2D bus clock and select RGB565 as its output format.
pub fn init(_peripheral: pac::DMA2D) {
    let rcc = unsafe { &*pac::RCC::ptr() };
    rcc.ahb3enr.modify(|_, w| w.dma2den().set_bit());
    let _ = rcc.ahb3enr.read();

    while read_register(CR) & CR_START != 0 {
        core::hint::spin_loop();
    }
    write_register(CR, CR_MODE_REGISTER_TO_MEMORY);
    write_register(OPFCCR, OUTPUT_FORMAT_RGB565);
    write_register(IFCR, IFCR_CLEAR_TRANSFER_FLAGS);

    // DMA2D glyph transfers complete asynchronously; keep its IRQ below the
    // raster-switch interrupts and enable it only after the peripheral is ready.
    unsafe {
        let mut core_peripherals = cortex_m::Peripherals::steal();
        core_peripherals.NVIC.set_priority(pac::Interrupt::DMA2D, 2);
        cortex_m::peripheral::NVIC::unmask(pac::Interrupt::DMA2D);
    }
}

/// Fill a tightly packed RGB565 rectangle using DMA2D.
///
/// Returns false if DMA2D reports a transfer error. The caller may then
/// fall back to a CPU fill. Destination must point to writable AXI SRAM.
pub fn fill_rgb565(
    destination: *mut u16,
    width: u16,
    height: u16,
    color: u16,
) -> bool {
    fill_rgb565_pitched(destination, width, height, width, color)
}

/// Fill an RGB565 rectangle whose destination rows have the given pixel pitch.
/// DMA2D's output offset skips the unused pixels at the end of each row.
pub fn fill_rgb565_pitched(
    destination: *mut u16,
    width: u16,
    height: u16,
    destination_pitch: u16,
    color: u16,
) -> bool {
    if destination.is_null()
        || width == 0
        || height == 0
        || destination_pitch < width
        || width > 0x3FFF
        || height > 0x1FFF
        || destination_pitch - width > 0x3FFF
    {
        return false;
    }

    while read_register(CR) & CR_START != 0 {
        core::hint::spin_loop();
    }

    // In RGB565 output mode OCOLR contains the packed 16-bit pixel.
    let output_color = color as u32;

    write_register(IFCR, IFCR_CLEAR_TRANSFER_FLAGS);
    write_register(CR, CR_MODE_REGISTER_TO_MEMORY);
    write_register(OPFCCR, OUTPUT_FORMAT_RGB565);
    write_register(OCOLR, output_color);
    write_register(OMAR, destination as u32);
    // LOM=0: OOR is measured in pixels, not bytes.
    write_register(OOR, (destination_pitch - width) as u32);
    write_register(NLR, ((width as u32) << 16) | height as u32);

    cortex_m::asm::dsb();
    write_register(CR, CR_MODE_REGISTER_TO_MEMORY | CR_START);

    loop {
        let status = read_register(ISR);
        if status & ISR_TRANSFER_ERROR != 0 {
            write_register(IFCR, IFCR_CLEAR_TRANSFER_FLAGS);
            return false;
        }
        if status & ISR_TRANSFER_COMPLETE != 0 {
            write_register(IFCR, IFCR_CLEAR_TRANSFER_FLAGS);
            cortex_m::asm::dsb();
            return true;
        }
        core::hint::spin_loop();
    }
}

/// Fill a pitched RGB565 rectangle with DMA2D line offsets expressed in bytes.
/// This is the same operation as fill_rgb565_pitched, but explicitly tests CR.LOM=1.
pub fn fill_rgb565_pitched_bytes(
    destination: *mut u16,
    width: u16,
    height: u16,
    destination_pitch: u16,
    color: u16,
) -> bool {
    if destination.is_null()
        || width == 0
        || height == 0
        || destination_pitch < width
        || width > 0x3FFF
        || height > 0x1FFF
        || (destination_pitch - width) as u32 * 2 > 0xFFFF
    {
        return false;
    }

    while read_register(CR) & CR_START != 0 {
        core::hint::spin_loop();
    }

    write_register(IFCR, IFCR_CLEAR_TRANSFER_FLAGS);
    let mode = CR_MODE_REGISTER_TO_MEMORY | (1 << 6); // LOM: OOR is bytes.
    write_register(CR, mode);
    write_register(OPFCCR, OUTPUT_FORMAT_RGB565);
    write_register(OCOLR, color as u32);
    write_register(OMAR, destination as u32);
    // LOM=0: OOR is the pixel gap after the 12-pixel glyph.
    // 1920-pixel framebuffer: (12 + 1908) * 2 = 3840 bytes per row.
    write_register(OOR, (destination_pitch - width) as u32);
    write_register(NLR, ((width as u32) << 16) | height as u32);

    cortex_m::asm::dsb();
    // LOM=1: OOR is bytes. (12 * 2) + 3816 = 3840 bytes per row.
    write_register(CR, mode | CR_START);

    loop {
        let status = read_register(ISR);
        if status & ISR_TRANSFER_ERROR != 0 {
            write_register(IFCR, IFCR_CLEAR_TRANSFER_FLAGS);
            return false;
        }
        if status & ISR_TRANSFER_COMPLETE != 0 {
            write_register(IFCR, IFCR_CLEAR_TRANSFER_FLAGS);
            cortex_m::asm::dsb();
            return true;
        }
        core::hint::spin_loop();
    }
}

/// Test DMA2D's 12x24 output geometry without a nonzero output offset.
/// DMA2D fills a contiguous scratch tile; the CPU then places its rows in the
/// pitched framebuffer. This isolates NLR geometry from OOR/address stepping.
pub fn fill_glyph_contiguous_then_copy(
    destination: *mut u16,
    destination_pitch: usize,
    color: u16,
) -> bool {
    if destination.is_null() || destination_pitch < 12 {
        return false;
    }

    let scratch = unsafe { core::ptr::addr_of_mut!(GLYPH_OUTPUT.0).cast::<u16>() };
    if !fill_rgb565_pitched(scratch, 12, 24, 12, color) {
        return false;
    }

    // DMA2D has completed; CPU row copies now provide the framebuffer stride.
    cortex_m::asm::dsb();
    for y in 0..24 {
        unsafe {
            core::ptr::copy_nonoverlapping(
                scratch.add(y * 12),
                destination.add(y * destination_pitch),
                12,
            );
        }
    }
    cortex_m::asm::dsb();
    true
}

/// Composite an A8 glyph into a contiguous scratch tile, then copy its rows
/// into a pitched framebuffer. This keeps DMA2D output offset at zero while
/// retaining DMA2D glyph expansion and per-cell foreground/background colors.
pub fn blend_a8_glyph_contiguous_then_copy(
    source: *const u8,
    destination: *mut u16,
    destination_pitch: usize,
    foreground: u16,
    background: u16,
) -> bool {
    if source.is_null() || destination.is_null() || destination_pitch < 12 {
        return false;
    }

    let scratch = unsafe { core::ptr::addr_of_mut!(GLYPH_OUTPUT.0).cast::<u16>() };
    if !blend_a8_glyph(source, scratch, 12, 24, 12, foreground, background) {
        return false;
    }

    cortex_m::asm::dsb();
    for y in 0..24 {
        unsafe {
            core::ptr::copy_nonoverlapping(
                scratch.add(y * 12),
                destination.add(y * destination_pitch),
                12,
            );
        }
    }
    cortex_m::asm::dsb();
    true
}

/// Copy a tightly packed RGB565 tile with DMA2D, then place its rows in
/// a wider framebuffer with the CPU. This isolates M2M source/format handling
/// from DMA2D's output line-offset address generation.
pub fn copy_rgb565_contiguous_then_copy(
    source: *const u16,
    destination: *mut u16,
    width: u16,
    height: u16,
    destination_pitch: usize,
) -> bool {
    if source.is_null()
        || destination.is_null()
        || width != 12
        || height != 24
        || destination_pitch < width as usize
    {
        return false;
    }

    let scratch = unsafe { core::ptr::addr_of_mut!(GLYPH_OUTPUT.0).cast::<u16>() };
    while read_register(CR) & CR_START != 0 {
        core::hint::spin_loop();
    }

    write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
    write_register(CR, 0);
    write_register(FGMAR, source as u32);
    write_register(FGOR, 0);
    write_register(FGPFCCR, INPUT_FORMAT_RGB565);
    write_register(OPFCCR, OUTPUT_FORMAT_RGB565);
    write_register(OMAR, scratch as u32);
    write_register(OOR, 0);
    write_register(NLR, ((width as u32) << 16) | height as u32);

    cortex_m::asm::dsb();
    write_register(CR, CR_MODE_MEMORY_TO_MEMORY | CR_START);

    loop {
        let status = read_register(ISR);
        if status & (ISR_TRANSFER_ERROR | ISR_CONFIGURATION_ERROR) != 0 {
            write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
            return false;
        }
        if status & ISR_TRANSFER_COMPLETE != 0 {
            write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
            cortex_m::asm::dsb();
            break;
        }
        core::hint::spin_loop();
    }

    for y in 0..height as usize {
        unsafe {
            core::ptr::copy_nonoverlapping(
                scratch.add(y * width as usize),
                destination.add(y * destination_pitch),
                width as usize,
            );
        }
    }
    cortex_m::asm::dsb();
    true
}

/// Copy an RGB565 image into a wider RGB565 framebuffer using DMA2D M2M.
/// Both source and destination use the same pixel format; no PFC or blending.
pub fn copy_rgb565_pitched(
    source: *const u16,
    destination: *mut u16,
    width: u16,
    height: u16,
    destination_pitch: u16,
) -> bool {
    if source.is_null()
        || destination.is_null()
        || width == 0
        || height == 0
        || destination_pitch < width
        || width > 0x3FFF
        || height > 0x1FFF
        || destination_pitch - width > 0x3FFF
    {
        return false;
    }

    // Reproduce the third-party _DMA2D_Copy sequence:
    // https://forum.anfulai.cn/forum.php?mod=viewthread&tid=112084
    // RGB565 M2M, packed source (FGOR=0), pitched destination (OOR=pitch-width).
    // LOM remains 0, so both offsets are measured in pixels.
    while read_register(CR) & CR_START != 0 {
        core::hint::spin_loop();
    }
    write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);

    // The example enables transfer-complete interrupt generation (bit 9),
    // then polls CR.START synchronously rather than using an ISR.
    const CR_TRANSFER_COMPLETE_INTERRUPT: u32 = 1 << 9;

    write_register(CR, CR_TRANSFER_COMPLETE_INTERRUPT);
    write_register(FGMAR, source as u32);
    write_register(OMAR, destination as u32);
    write_register(FGOR, 0);
    write_register(OOR, (destination_pitch - width) as u32);
    write_register(FGPFCCR, INPUT_FORMAT_RGB565);
    write_register(OPFCCR, OUTPUT_FORMAT_RGB565);

    // Match the third-party _DMA2D_Copy() literally: xSize in the upper
    // halfword and ySize in the lower halfword.
    write_register(NLR, ((width as u32) << 16) | height as u32);

    cortex_m::asm::dsb();
    write_register(CR, CR_TRANSFER_COMPLETE_INTERRUPT | CR_START);

    while read_register(CR) & CR_START != 0 {
        let status = read_register(ISR);
        if status & (ISR_TRANSFER_ERROR | ISR_CONFIGURATION_ERROR) != 0 {
            write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
            return false;
        }
        core::hint::spin_loop();
    }

    let status = read_register(ISR);
    write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
    cortex_m::asm::dsb();
    status & (ISR_TRANSFER_ERROR | ISR_CONFIGURATION_ERROR) == 0
}

/// DMA2D control word used by the MDMA start sequencer.
pub fn async_a4_glyph_start_word(complete_interrupt: bool) -> u32 {
    let mut control = CR_MODE_MEMORY_TO_MEMORY_BLEND_FIXED_BG
        | CR_TRANSFER_ERROR_INTERRUPT
        | CR_START;
    if complete_interrupt {
        control |= CR_TRANSFER_COMPLETE_INTERRUPT;
    }
    control
}

/// Build the 18-word DMA2D register image used by the MDMA handoff.
///
/// Words are ordered from NLR (0x44) down to CR (0x00), so a decrementing
/// MDMA destination writes CR.START last.
pub fn build_async_a4_glyph_command(
    source: *const u8,
    destination: *mut u16,
    width: u16,
    height: u16,
    destination_pitch: u16,
    foreground: u16,
    background: u16,
    complete_interrupt: bool,
) -> [u32; 18] {
    let rgb888 = |color: u16| -> u32 {
        let red5 = ((color >> 11) & 0x1F) as u32;
        let green6 = ((color >> 5) & 0x3F) as u32;
        let blue5 = (color & 0x1F) as u32;
        let red = (red5 << 3) | (red5 >> 2);
        let green = (green6 << 2) | (green6 >> 4);
        let blue = (blue5 << 3) | (blue5 >> 2);
        (red << 16) | (green << 8) | blue
    };

    const CR_TRANSFER_COMPLETE_INTERRUPT: u32 = 1 << 9;
    let mut control = CR_MODE_MEMORY_TO_MEMORY_BLEND_FIXED_BG
        | CR_TRANSFER_ERROR_INTERRUPT
        | CR_START;
    if complete_interrupt {
        control |= CR_TRANSFER_COMPLETE_INTERRUPT;
    }

    [
        ((width as u32) << 16) | height as u32, // NLR
        (destination_pitch - width) as u32,     // OOR
        destination as u32,                    // OMAR
        0,                                      // OCOLR
        OUTPUT_FORMAT_RGB565,                   // OPFCCR
        0,                                      // BGCMAR
        0,                                      // FGCMAR
        rgb888(background),                     // BGCOLR
        INPUT_FORMAT_RGB888,                    // BGPFCCR
        rgb888(foreground),                     // FGCOLR
        INPUT_FORMAT_A4,                        // FGPFCCR
        0,                                      // BGOR
        0,                                      // BGMAR
        0,                                      // FGOR
        source as u32,                          // FGMAR
        IFCR_CLEAR_GLYPH_FLAGS,                 // IFCR
        0,                                      // ISR (read-only; write ignored)
        control,                                // CR: deliberately last
    ]
}

/// Composite an A8 glyph over a solid RGB565 background using DMA2D's
/// fixed-background blend mode. A8 supplies per-pixel coverage; FGCOLR and
/// BGCOLR supply the two colors. This avoids a second memory fetch and any
/// CPU snapshot of the destination rectangle.
pub fn blend_a8_glyph(
    source: *const u8,
    destination: *mut u16,
    width: u16,
    height: u16,
    destination_pitch: u16,
    foreground: u16,
    background: u16,
) -> bool {
    if source.is_null()
        || destination.is_null()
        || width != 12
        || height != 24
        || destination_pitch < width
    {
        GLYPH_FAILURE_COUNT.fetch_add(1, Ordering::Relaxed);
        LAST_GLYPH_ERROR_STATUS.store(0x0000_8000, Ordering::Relaxed);
        return false;
    }

    while read_register(CR) & CR_START != 0 {
        core::hint::spin_loop();
    }

    let rgb888 = |color: u16| -> u32 {
        let red5 = ((color >> 11) & 0x1F) as u32;
        let green6 = ((color >> 5) & 0x3F) as u32;
        let blue5 = (color & 0x1F) as u32;
        let red = (red5 << 3) | (red5 >> 2);
        let green = (green6 << 2) | (green6 >> 4);
        let blue = (blue5 << 3) | (blue5 >> 2);
        (red << 16) | (green << 8) | blue
    };

    write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
    // Keep DMA2D disabled while programming the transfer. Set MODE and
    // LOM together only after all address, format, and geometry registers.
    let mode = CR_MODE_MEMORY_TO_MEMORY_BLEND_FIXED_BG | (1 << 6);
    write_register(CR, 0);
    write_register(FGMAR, source as u32);
    write_register(FGOR, 0);
    write_register(FGPFCCR, INPUT_FORMAT_A8);
    write_register(FGCOLR, rgb888(foreground));
    write_register(BGPFCCR, INPUT_FORMAT_RGB888);
    write_register(BGCOLR, rgb888(background));
    write_register(OPFCCR, OUTPUT_FORMAT_RGB565);
    write_register(OMAR, destination as u32);
    write_register(OOR, ((destination_pitch - width) as u32) * 2);
    write_register(NLR, ((width as u32) << 16) | height as u32);

    cortex_m::asm::dsb();
    write_register(CR, mode | CR_START);

    loop {
        let status = read_register(ISR);
        if status & (ISR_TRANSFER_ERROR | ISR_CONFIGURATION_ERROR) != 0 {
            LAST_GLYPH_ERROR_STATUS.store(status, Ordering::Relaxed);
            GLYPH_FAILURE_COUNT.fetch_add(1, Ordering::Relaxed);
            write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
            return false;
        }
        if status & ISR_TRANSFER_COMPLETE != 0 {
            GLYPH_SUCCESS_COUNT.fetch_add(1, Ordering::Relaxed);
            write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
            cortex_m::asm::dsb();
            return true;
        }
        core::hint::spin_loop();
    }
}



/// Composite an A4 glyph into a contiguous scratch tile, then copy its rows
/// into a pitched RGB565 framebuffer. This isolates A4 decoding/blending from
/// DMA2D output-offset address generation.
pub fn blend_a4_glyph_contiguous_then_copy(
    source: *const u8,
    destination: *mut u16,
    destination_pitch: usize,
    foreground: u16,
    background: u16,
) -> bool {
    const WIDTH: usize = 12;
    const HEIGHT: usize = 24;
    if source.is_null() || destination.is_null() || destination_pitch < WIDTH {
        GLYPH_FAILURE_COUNT.fetch_add(1, Ordering::Relaxed);
        LAST_GLYPH_ERROR_STATUS.store(0x0000_8000, Ordering::Relaxed);
        return false;
    }

    while read_register(CR) & CR_START != 0 {
        core::hint::spin_loop();
    }

    let rgb888 = |color: u16| -> u32 {
        let red5 = ((color >> 11) & 0x1F) as u32;
        let green6 = ((color >> 5) & 0x3F) as u32;
        let blue5 = (color & 0x1F) as u32;
        let red = (red5 << 3) | (red5 >> 2);
        let green = (green6 << 2) | (green6 >> 4);
        let blue = (blue5 << 3) | (blue5 >> 2);
        (red << 16) | (green << 8) | blue
    };

    let scratch = unsafe { core::ptr::addr_of_mut!(GLYPH_OUTPUT.0).cast::<u16>() };
    write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
    write_register(CR, 0);
    write_register(FGMAR, source as u32);
    write_register(FGOR, 0);
    write_register(FGPFCCR, INPUT_FORMAT_A4);
    write_register(FGCOLR, rgb888(foreground));
    // Fixed background is supplied by BGCOLR; explicitly clear the unused
    // memory-background address and offset to avoid stale register state.
    write_register(0x14, 0); // BGMAR
    write_register(0x18, 0); // BGOR
    write_register(BGPFCCR, INPUT_FORMAT_RGB888);
    write_register(BGCOLR, rgb888(background));
    write_register(OPFCCR, OUTPUT_FORMAT_RGB565);
    write_register(OMAR, scratch as u32);
    write_register(OOR, 0);
    write_register(NLR, ((WIDTH as u32) << 16) | HEIGHT as u32);

    cortex_m::asm::dsb();
    write_register(CR, CR_MODE_MEMORY_TO_MEMORY_BLEND_FIXED_BG | CR_START);

    loop {
        let status = read_register(ISR);
        if status & (ISR_TRANSFER_ERROR | ISR_CONFIGURATION_ERROR) != 0 {
            LAST_GLYPH_ERROR_STATUS.store(status, Ordering::Relaxed);
            GLYPH_FAILURE_COUNT.fetch_add(1, Ordering::Relaxed);
            write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
            return false;
        }
        if status & ISR_TRANSFER_COMPLETE != 0 {
            GLYPH_SUCCESS_COUNT.fetch_add(1, Ordering::Relaxed);
            write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
            cortex_m::asm::dsb();
            break;
        }
        core::hint::spin_loop();
    }

    for y in 0..HEIGHT {
        unsafe {
            core::ptr::copy_nonoverlapping(
                scratch.add(y * WIDTH),
                destination.add(y * destination_pitch),
                WIDTH,
            );
        }
    }
    cortex_m::asm::dsb();
    true
}

/// Composite a flash-resident A4 glyph over a solid RGB565 background.
/// A4 provides 4-bit per-pixel coverage; DMA2D expands and blends it directly
/// into the pitched RGB565 framebuffer. No CPU pixel staging or row copies.
pub fn blend_a4_glyph_pitched(
    source: *const u8,
    destination: *mut u16,
    width: u16,
    height: u16,
    destination_pitch: u16,
    foreground: u16,
    background: u16,
) -> bool {
    if source.is_null()
        || destination.is_null()
        || width != 12
        || height != 24
        || destination_pitch < width
        || destination_pitch - width > 0x3FFF
    {
        GLYPH_FAILURE_COUNT.fetch_add(1, Ordering::Relaxed);
        LAST_GLYPH_ERROR_STATUS.store(0x0000_8000, Ordering::Relaxed);
        return false;
    }

    while read_register(CR) & CR_START != 0 {
        core::hint::spin_loop();
    }

    let rgb888 = |color: u16| -> u32 {
        let red5 = ((color >> 11) & 0x1F) as u32;
        let green6 = ((color >> 5) & 0x3F) as u32;
        let blue5 = (color & 0x1F) as u32;
        let red = (red5 << 3) | (red5 >> 2);
        let green = (green6 << 2) | (green6 >> 4);
        let blue = (blue5 << 3) | (blue5 >> 2);
        (red << 16) | (green << 8) | blue
    };

    write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
    // Keep LOM=0: FGOR and OOR are measured in pixels. A4 source rows
    // are tightly packed (12 pixels = 6 bytes), so FGOR=0. The RGB565
    // destination skips 1908 pixels after each 12-pixel row.
    let mode = CR_MODE_MEMORY_TO_MEMORY_BLEND_FIXED_BG;
    write_register(CR, 0);
    write_register(FGMAR, source as u32);
    write_register(FGOR, 0);
    write_register(FGPFCCR, INPUT_FORMAT_A4);
    write_register(FGCOLR, rgb888(foreground));
    // Fixed-color background does not fetch BGMAR, but clear both memory
    // background registers to match the validated contiguous configuration.
    write_register(0x14, 0); // BGMAR
    write_register(0x18, 0); // BGOR
    write_register(BGPFCCR, INPUT_FORMAT_RGB888);
    write_register(BGCOLR, rgb888(background));
    write_register(OPFCCR, OUTPUT_FORMAT_RGB565);
    write_register(OMAR, destination as u32);
    // LOM=0: OOR is the 1908-pixel gap after each 12-pixel glyph row.
    write_register(OOR, (destination_pitch - width) as u32);
    write_register(NLR, ((width as u32) << 16) | height as u32);

    cortex_m::asm::dsb();
    write_register(CR, mode | CR_START);

    loop {
        let status = read_register(ISR);
        if status & (ISR_TRANSFER_ERROR | ISR_CONFIGURATION_ERROR) != 0 {
            LAST_GLYPH_ERROR_STATUS.store(status, Ordering::Relaxed);
            GLYPH_FAILURE_COUNT.fetch_add(1, Ordering::Relaxed);
            write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
            return false;
        }
        if status & ISR_TRANSFER_COMPLETE != 0 {
            GLYPH_SUCCESS_COUNT.fetch_add(1, Ordering::Relaxed);
            write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
            cortex_m::asm::dsb();
            return true;
        }
        core::hint::spin_loop();
    }
}

/// Nonblocking A4 glyph transfer state:
/// 0 = idle, 1 = transfer active, 2 = completed, 3 = transfer/configuration error.
static ASYNC_GLYPH_STATE: core::sync::atomic::AtomicU32 =
    core::sync::atomic::AtomicU32::new(0);

const CR_TRANSFER_ERROR_INTERRUPT: u32 = 1 << 8;
const CR_TRANSFER_COMPLETE_INTERRUPT: u32 = 1 << 9;

/// Configure the fixed A4-to-RGB565 glyph pipeline once.
/// Per glyph, only FGMAR and OMAR are changed; CR.START launches it.
pub fn configure_async_a4_glyph_pitched(
    width: u16,
    height: u16,
    destination_pitch: u16,
    foreground: u16,
    background: u16,
) -> bool {
    if width != 12 || height != 24 || destination_pitch < width
        || destination_pitch - width > 0x3FFF
    {
        return false;
    }
    if ASYNC_GLYPH_STATE.load(Ordering::Acquire) != 0
        || read_register(CR) & CR_START != 0
    {
        return false;
    }

    let rgb888 = |color: u16| -> u32 {
        let red5 = ((color >> 11) & 0x1F) as u32;
        let green6 = ((color >> 5) & 0x3F) as u32;
        let blue5 = (color & 0x1F) as u32;
        let red = (red5 << 3) | (red5 >> 2);
        let green = (green6 << 2) | (green6 >> 4);
        let blue = (blue5 << 3) | (blue5 >> 2);
        (red << 16) | (green << 8) | blue
    };

    write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
    write_register(CR, 0);
    write_register(FGOR, 0);
    write_register(FGPFCCR, INPUT_FORMAT_A4);
    write_register(FGCOLR, rgb888(foreground));
    write_register(0x14, 0); // BGMAR: fixed-color background does not fetch memory.
    write_register(0x18, 0); // BGOR
    write_register(BGPFCCR, INPUT_FORMAT_RGB888);
    write_register(BGCOLR, rgb888(background));
    write_register(OPFCCR, OUTPUT_FORMAT_RGB565);
    write_register(OOR, (destination_pitch - width) as u32);
    write_register(NLR, ((width as u32) << 16) | height as u32);
    cortex_m::asm::dsb();
    write_register(
        CR,
        CR_MODE_MEMORY_TO_MEMORY_BLEND_FIXED_BG
            | CR_TRANSFER_ERROR_INTERRUPT
            | CR_TRANSFER_COMPLETE_INTERRUPT,
    );
    true
}

/// Start a glyph using the previously configured fixed pipeline.
pub fn start_async_a4_glyph(
    source: *const u8,
    destination: *mut u16,
    foreground: u16,
    background: u16,
) -> bool {
    start_async_a4_glyph_with_tc_interrupt(
        source, destination, foreground, background, true,
    )
}

/// Start the first glyph in an MDMA handoff; only transfer errors interrupt.
pub fn start_async_a4_glyph_without_tc_interrupt(
    source: *const u8,
    destination: *mut u16,
    foreground: u16,
    background: u16,
) -> bool {
    start_async_a4_glyph_with_tc_interrupt(
        source, destination, foreground, background, false,
    )
}

fn start_async_a4_glyph_with_tc_interrupt(
    source: *const u8,
    destination: *mut u16,
    foreground: u16,
    background: u16,
    complete_interrupt: bool,
) -> bool {
    if source.is_null() || destination.is_null()
        || ASYNC_GLYPH_STATE
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        return false;
    }
    if read_register(CR) & CR_START != 0 {
        ASYNC_GLYPH_STATE.store(0, Ordering::Release);
        return false;
    }

    let rgb888 = |color: u16| -> u32 {
        let red5 = ((color >> 11) & 0x1F) as u32;
        let green6 = ((color >> 5) & 0x3F) as u32;
        let blue5 = (color & 0x1F) as u32;
        let red = (red5 << 3) | (red5 >> 2);
        let green = (green6 << 2) | (green6 >> 4);
        let blue = (blue5 << 3) | (blue5 >> 2);
        (red << 16) | (green << 8) | blue
    };
    write_register(FGCOLR, rgb888(foreground));
    write_register(BGCOLR, rgb888(background));
    write_register(FGMAR, source as u32);
    write_register(OMAR, destination as u32);
    cortex_m::asm::dsb();
    let mut control = CR_MODE_MEMORY_TO_MEMORY_BLEND_FIXED_BG
        | CR_TRANSFER_ERROR_INTERRUPT
        | CR_START;
    if complete_interrupt {
        control |= CR_TRANSFER_COMPLETE_INTERRUPT;
    }
    write_register(CR, control);
    true
}

/// Mark the final DMA2D glyph as pending before MDMA launches the clear command.
pub fn mark_async_glyph_chain_started() -> bool {
    ASYNC_GLYPH_STATE
        .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

/// Reset software state after an aborted asynchronous transfer and fallback.
pub fn reset_async_glyph_state() {
    ASYNC_GLYPH_STATE.store(0, Ordering::Release);
}

/// Consume the result of the asynchronous glyph transfer.
/// Returns None while idle or while DMA2D is still working.
pub fn take_async_glyph_result() -> Option<bool> {
    match ASYNC_GLYPH_STATE.load(Ordering::Acquire) {
        2 => {
            ASYNC_GLYPH_STATE.store(0, Ordering::Release);
            Some(true)
        }
        3 => {
            ASYNC_GLYPH_STATE.store(0, Ordering::Release);
            Some(false)
        }
        _ => None,
    }
}

/// Snapshot DMA2D state for the on-screen renderer diagnostic.
static LAST_FGMAR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static MDMA_FGPFCCR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static MDMA_FGOR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static MDMA_FGCOLR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static MDMA_OOR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static MDMA_NLR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static MDMA_OPFCCR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_FGPFCCR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_FGOR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_FGCOLR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_OMAR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_OOR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_NLR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_OPFCCR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_CR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_PIXEL_0: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_PIXEL_1: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_PIXEL_2: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_PIXEL_3: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_PIXEL_4: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_PIXEL_5: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_PIXEL_6: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static LAST_PIXEL_7: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static EXPECTED_FGMAR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static EXPECTED_COLUMN: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static MDMA_DIAGNOSTIC_ACTIVE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Limit the FGMAR/OMAR snapshot to a DMA2D transfer launched through MDMA.
pub fn set_mdma_diagnostic_active(active: bool) {
    MDMA_DIAGNOSTIC_ACTIVE.store(active, Ordering::Release);
}

/// Snapshot DMA2D addresses immediately after the MDMA register-write transfer.
pub fn capture_after_mdma_write() {
    LAST_FGMAR.store(read_register(0x0C), Ordering::Relaxed);
    LAST_OMAR.store(read_register(0x3C), Ordering::Relaxed);
    MDMA_FGPFCCR.store(read_register(0x1C), Ordering::Relaxed);
    MDMA_FGOR.store(read_register(0x10), Ordering::Relaxed);
    MDMA_FGCOLR.store(read_register(0x20), Ordering::Relaxed);
    MDMA_OOR.store(read_register(0x40), Ordering::Relaxed);
    MDMA_NLR.store(read_register(0x44), Ordering::Relaxed);
    MDMA_OPFCCR.store(read_register(0x34), Ordering::Relaxed);
}

/// Record the source address and column requested for the next MDMA glyph.
pub fn set_expected_glyph(source: *const u8, column: usize) {
    EXPECTED_FGMAR.store(source as u32, Ordering::Relaxed);
    EXPECTED_COLUMN.store(column as u32, Ordering::Relaxed);
}

pub fn diagnostic_registers() -> [u32; 8] {
    [
        LAST_FGMAR.load(Ordering::Relaxed),
        LAST_OMAR.load(Ordering::Relaxed),
        MDMA_FGPFCCR.load(Ordering::Relaxed),
        MDMA_FGOR.load(Ordering::Relaxed),
        MDMA_FGCOLR.load(Ordering::Relaxed),
        MDMA_OOR.load(Ordering::Relaxed),
        MDMA_NLR.load(Ordering::Relaxed),
        MDMA_OPFCCR.load(Ordering::Relaxed),
    ]
}

/// DMA2D transfer-complete/error interrupt. The ISR only acknowledges the
/// hardware event and publishes its result; foreground code schedules work.
#[allow(non_snake_case)]
#[interrupt]
fn DMA2D() {
    let irq_start = cortex_m::peripheral::DWT::cycle_count();
    let status = read_register(ISR);
    LAST_GLYPH_IRQ_STATUS.store(status, Ordering::Relaxed);
    let output = read_register(OMAR) as *const u16;
    LAST_PIXEL_0.store(unsafe { read_volatile(output.add(0 * 1920 + 0)) } as u32, Ordering::Relaxed);
    LAST_PIXEL_1.store(unsafe { read_volatile(output.add(0 * 1920 + 5)) } as u32, Ordering::Relaxed);
    LAST_PIXEL_2.store(unsafe { read_volatile(output.add(0 * 1920 + 11)) } as u32, Ordering::Relaxed);
    LAST_PIXEL_3.store(unsafe { read_volatile(output.add(12 * 1920 + 0)) } as u32, Ordering::Relaxed);
    LAST_PIXEL_4.store(unsafe { read_volatile(output.add(12 * 1920 + 5)) } as u32, Ordering::Relaxed);
    LAST_PIXEL_5.store(unsafe { read_volatile(output.add(12 * 1920 + 11)) } as u32, Ordering::Relaxed);
    LAST_PIXEL_6.store(unsafe { read_volatile(output.add(23 * 1920 + 0)) } as u32, Ordering::Relaxed);
    LAST_PIXEL_7.store(unsafe { read_volatile(output.add(23 * 1920 + 11)) } as u32, Ordering::Relaxed);
    if MDMA_DIAGNOSTIC_ACTIVE.load(Ordering::Acquire) {
        LAST_FGMAR.store(read_register(0x0C), Ordering::Relaxed);
        LAST_OMAR.store(read_register(0x3C), Ordering::Relaxed);
    }
    LAST_FGPFCCR.store(read_register(0x1C), Ordering::Relaxed);
    LAST_FGOR.store(read_register(0x10), Ordering::Relaxed);
    LAST_FGCOLR.store(read_register(0x20), Ordering::Relaxed);
    LAST_OOR.store(read_register(0x40), Ordering::Relaxed);
    LAST_NLR.store(read_register(0x44), Ordering::Relaxed);
    LAST_OPFCCR.store(read_register(0x34), Ordering::Relaxed);
    LAST_CR.store(read_register(CR), Ordering::Relaxed);
    if status & (ISR_TRANSFER_ERROR | ISR_CONFIGURATION_ERROR) != 0 {
        LAST_GLYPH_ERROR_STATUS.store(status, Ordering::Relaxed);
        GLYPH_FAILURE_COUNT.fetch_add(1, Ordering::Relaxed);
        write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
        ASYNC_GLYPH_STATE.store(3, Ordering::Release);
    } else if status & ISR_TRANSFER_COMPLETE != 0 {
        GLYPH_SUCCESS_COUNT.fetch_add(1, Ordering::Relaxed);
        write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
        cortex_m::asm::dsb();
        ASYNC_GLYPH_STATE.store(2, Ordering::Release);
    } else {
        // Clear any unexpected enabled DMA2D interrupt source to avoid
        // repeatedly entering the handler without a recognized event.
        write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
    }
    crate::cpu::record_interrupt(irq_start);
}
