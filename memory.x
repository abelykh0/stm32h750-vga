MEMORY
{
  FLASH  : ORIGIN = 0x08000000, LENGTH = 128K
  /* CPU stack and ordinary .data/.bss remain in DTCM. */
  RAM    : ORIGIN = 0x20000000, LENGTH = 128K
  /* LTDC can fetch framebuffer data from AXI SRAM. */
  AXISRAM : ORIGIN = 0x24000000, LENGTH = 512K
}

SECTIONS
{
  .axisram (NOLOAD) : ALIGN(32)
  {
    *(.axisram .axisram.*);
    . = ALIGN(32);
  } > AXISRAM
}
