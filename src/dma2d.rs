//! Synchronous DMA2D operations for the RGB565 stripe buffers.
//!
//! This module deliberately exposes only a register-to-memory solid fill for
//! now. It does not alter LTDC configuration or own any framebuffer memory.

use core::ptr::{read_volatile, write_volatile};
use stm32h7xx_hal::pac;

const CR: usize = 0x00;
const ISR: usize = 0x04;
const IFCR: usize = 0x08;
const OPFCCR: usize = 0x34;
const OCOLR: usize = 0x38;
const OMAR: usize = 0x3C;
const OOR: usize = 0x40;
const NLR: usize = 0x44;

const CR_START: u32 = 1 << 0;
const CR_MODE_REGISTER_TO_MEMORY: u32 = 0b011 << 16;
const ISR_TRANSFER_COMPLETE: u32 = 1 << 1;
const ISR_TRANSFER_ERROR: u32 = 1 << 0;
const IFCR_CLEAR_TRANSFER_FLAGS: u32 = ISR_TRANSFER_COMPLETE | ISR_TRANSFER_ERROR;
const OUTPUT_FORMAT_RGB565: u32 = 0b0010;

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
    if destination.is_null() || width == 0 || height == 0 || width > 0x3FFF || height > 0x1FFF {
        return false;
    }

    while read_register(CR) & CR_START != 0 {
        core::hint::spin_loop();
    }

    // Expand RGB565 to the 8-bit-per-channel OCOLR input representation.
    let red5 = ((color >> 11) & 0x1F) as u32;
    let green6 = ((color >> 5) & 0x3F) as u32;
    let blue5 = (color & 0x1F) as u32;
    let red8 = (red5 * 255 + 15) / 31;
    let green8 = (green6 * 255 + 31) / 63;
    let blue8 = (blue5 * 255 + 15) / 31;
    let output_color = 0xFF00_0000 | (red8 << 16) | (green8 << 8) | blue8;

    write_register(IFCR, IFCR_CLEAR_TRANSFER_FLAGS);
    write_register(CR, CR_MODE_REGISTER_TO_MEMORY);
    write_register(OPFCCR, OUTPUT_FORMAT_RGB565);
    write_register(OCOLR, output_color);
    write_register(OMAR, destination as u32);
    write_register(OOR, 0);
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
