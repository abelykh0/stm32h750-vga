MEMORY
{
  FLASH   : ORIGIN = 0x08000000, LENGTH = 128K

  /* Tightly-coupled memories: CPU-accessible, not general-purpose DMA RAM. */
  ITCM    : ORIGIN = 0x00000100, LENGTH = 64K - 256
  /* CPU stack and ordinary .data/.bss remain in DTCM. */
  RAM     : ORIGIN = 0x20000000, LENGTH = 128K

  /* AXI SRAM: LTDC framebuffer stripes and graphics data. */
  AXISRAM : ORIGIN = 0x24000000, LENGTH = 512K

  /* D2-domain AHB SRAM: accessible to system bus masters and suitable for DMA. */
  SRAM1   : ORIGIN = 0x30000000, LENGTH = 128K
  SRAM2   : ORIGIN = 0x30020000, LENGTH = 128K
  SRAM3   : ORIGIN = 0x30040000, LENGTH = 32K

  /* D3-domain SRAM and backup SRAM. */
  SRAM4   : ORIGIN = 0x38000000, LENGTH = 64K
  BKPSRAM : ORIGIN = 0x38800000, LENGTH = 4K
}

SECTIONS
{
  .axisram (NOLOAD) : ALIGN(32)
  {
    *(.axisram .axisram.*);
    . = ALIGN(32);
  } > AXISRAM

  /* MDMA command images and linked-list nodes. */
  .sram2 (NOLOAD) : ALIGN(32)
  {
    *(.sram2 .sram2.*);
    . = ALIGN(32);
  } > SRAM2

  /* Fixed 56 KiB guest RAM for the embedded PDP-11 CPU. */
  .sram1 (NOLOAD) : ALIGN(4)
  {
    __pdp11_ram_start = .;
    KEEP(*(.sram1 .sram1.*));
    . = ALIGN(4);
    __pdp11_ram_end = .;
  } > SRAM1

}

/* Insert after .data so the ITCM load image follows the normal Flash image
   rather than overlapping the vector table or .text sections. */
SECTIONS
{
  .itcm : ALIGN(4)
  {
    __itcm_start = .;
    KEEP(*(.itcm .itcm.*));
    . = ALIGN(4);
    __itcm_end = .;
  } > ITCM AT> FLASH
  __itcm_load = LOADADDR(.itcm);
} INSERT AFTER .data;
