//! Synchronous DMA2D operations for the RGB565 stripe buffers.
//!
//! This module provides synchronous solid fills and A8 glyph compositing.
//! It does not alter LTDC configuration or own any framebuffer memory.

use core::ptr::{read_volatile, write_volatile};
use stm32h7xx_hal::pac;

const CR: usize = 0x00;
const ISR: usize = 0x04;
const IFCR: usize = 0x08;
const FGMAR: usize = 0x0C;
const FGOR: usize = 0x10;
const FGPFCCR: usize = 0x1C;
const FGCOLR: usize = 0x20;
const BGPFCCR: usize = 0x24;
const BGMAR: usize = 0x14;
const BGOR: usize = 0x18;

// RM0433 DMA2D_CR.MODE = 010: memory-to-memory with PFC and blending.
const CR_MODE_MEMORY_TO_MEMORY_BLEND: u32 = 0b010 << 16;
const INPUT_FORMAT_A8: u32 = 0b1001;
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

#[repr(align(32))]
struct GlyphBackground([u16; 12 * 24]);

// One glyph-sized background snapshot avoids an in-place DMA2D read/write.
#[unsafe(link_section = ".axisram")]
static mut GLYPH_BACKGROUND: GlyphBackground = GlyphBackground([0; 12 * 24]);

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
    write_register(OOR, (destination_pitch - width) as u32);
    write_register(NLR, ((height as u32) << 16) | width as u32);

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

/// Composite an A8 glyph over an RGB565 background using normal DMA2D blending.
///
/// The existing destination rectangle is copied to a small AXI-SRAM snapshot
/// first. DMA2D then reads that snapshot as its background layer and writes
/// the blended result to the destination, avoiding overlapping DMA2D reads
/// and writes. This is intentionally a diagnostic implementation.
pub fn blend_a8_glyph(
    source: *const u8,
    destination: *mut u16,
    width: u16,
    height: u16,
    destination_pitch: u16,
    foreground: u16,
    _background: u16,
) -> bool {
    if source.is_null()
        || destination.is_null()
        || width != 12
        || height != 24
        || destination_pitch < width
    {
        return false;
    }

    while read_register(CR) & CR_START != 0 {
        core::hint::spin_loop();
    }

    let scratch = unsafe { core::ptr::addr_of_mut!(GLYPH_BACKGROUND.0).cast::<u16>() };
    for y in 0..height as usize {
        unsafe {
            core::ptr::copy_nonoverlapping(
                destination.add(y * destination_pitch as usize),
                scratch.add(y * width as usize),
                width as usize,
            );
        }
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
    write_register(CR, CR_MODE_MEMORY_TO_MEMORY_BLEND);
    write_register(FGMAR, source as u32);
    write_register(FGOR, 0);
    write_register(FGPFCCR, INPUT_FORMAT_A8);
    write_register(FGCOLR, rgb888(foreground));
    write_register(BGMAR, scratch as u32);
    write_register(BGOR, 0);
    write_register(BGPFCCR, OUTPUT_FORMAT_RGB565);
    write_register(OPFCCR, OUTPUT_FORMAT_RGB565);
    write_register(OMAR, destination as u32);
    write_register(OOR, (destination_pitch - width) as u32);
    write_register(NLR, ((height as u32) << 16) | width as u32);

    cortex_m::asm::dsb();
    write_register(CR, CR_MODE_MEMORY_TO_MEMORY_BLEND | CR_START);

    loop {
        let status = read_register(ISR);
        if status & (ISR_TRANSFER_ERROR | ISR_CONFIGURATION_ERROR) != 0 {
            write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
            return false;
        }
        if status & ISR_TRANSFER_COMPLETE != 0 {
            write_register(IFCR, IFCR_CLEAR_GLYPH_FLAGS);
            cortex_m::asm::dsb();
            return true;
        }
        core::hint::spin_loop();
    }
}
