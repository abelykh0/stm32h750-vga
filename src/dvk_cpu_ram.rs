//! Fixed physical RAM backing store for the embedded PDP-11 CPU.

/// DVK-2 "56K" configuration: 56 KiB of physical guest memory.
pub(crate) const PDP11_MEMORY_BYTES: usize = 56 * 1024;
const PDP11_MEMORY_WORDS: usize = PDP11_MEMORY_BYTES / 2;

/// The linker reserves this object in SRAM1, outside DTCM and the display's
/// AXI-SRAM buffers. The C CPU port will assign its SIMH-compatible M
/// pointer to this array instead of calling hosted calloc().
///
/// The section is NOLOAD, so initialize it explicitly before CPU startup.
#[repr(C, align(4))]
struct Pdp11Memory([u16; PDP11_MEMORY_WORDS]);

#[unsafe(link_section = ".sram1")]
#[unsafe(no_mangle)]
pub static mut pdp11_embedded_ram: Pdp11Memory =
    Pdp11Memory([0; PDP11_MEMORY_WORDS]);

/// Clear guest RAM during foreground startup, before the PDP-11 is started.
pub(crate) fn initialize() {
    let base = core::ptr::addr_of_mut!(pdp11_embedded_ram).cast::<u8>();
    // SAFETY: this is the exclusive startup initialization of the reserved
    // SRAM1 object; no CPU or DMA user is active yet.
    unsafe { core::ptr::write_bytes(base, 0, PDP11_MEMORY_BYTES) };
}
