//! Fixed physical RAM backing store for the embedded PDP-11 CPU.

/// DVK-2 "56K" configuration: 56 KiB of physical guest memory.
pub(crate) const PDP11_MEMORY_BYTES: usize = 56 * 1024;
const PDP11_MEMORY_WORDS: usize = PDP11_MEMORY_BYTES / 2;

/// The linker reserves this object in SRAM1, outside DTCM and the display's
/// AXI-SRAM buffers. The C CPU port will assign its SIMH-compatible M
/// pointer to this array instead of calling hosted calloc().
///
/// The section is NOLOAD, so initialize it explicitly before CPU startup.
#[unsafe(link_section = ".sram1")]
#[unsafe(no_mangle)]
pub static mut pdp11_embedded_ram: [u16; PDP11_MEMORY_WORDS] =
    [0; PDP11_MEMORY_WORDS];

/// Clear guest RAM during foreground startup, before the PDP-11 is started.
pub(crate) fn initialize() {
    let base = core::ptr::addr_of_mut!(pdp11_embedded_ram).cast::<u8>();
    // SAFETY: this is the exclusive startup initialization of the reserved
    // SRAM1 object; no CPU or DMA user is active yet.
    unsafe { core::ptr::write_bytes(base, 0, PDP11_MEMORY_BYTES) };
}


/// Raw MC1201.02 monitor ROM image (КР1801РЕ2-055), loaded once from FAT.
pub(crate) const MONITOR_ROM_BYTES: usize = 8 * 1024;

/// Keep the immutable monitor image in SRAM1, separate from the guest RAM.
#[unsafe(link_section = ".sram1")]
#[unsafe(no_mangle)]
pub static mut pdp11_embedded_rom: [u8; MONITOR_ROM_BYTES] =
    [0; MONITOR_ROM_BYTES];

/// Exclusive startup access before the guest CPU starts.
pub(crate) fn monitor_rom_buffer() -> &'static mut [u8; MONITOR_ROM_BYTES] {
    // SAFETY: called once during startup, before CPU execution; no other
    // code mutates the ROM buffer after the load completes.
    unsafe { &mut *core::ptr::addr_of_mut!(pdp11_embedded_rom) }
}
