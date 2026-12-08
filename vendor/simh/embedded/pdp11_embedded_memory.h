#ifndef PDP11_EMBEDDED_MEMORY_H
#define PDP11_EMBEDDED_MEMORY_H

#include <stdint.h>

#define PDP11_EMBEDDED_MEMORY_BYTES (56u * 1024u)

/*
 * Fixed 56 KiB physical RAM supplied by the firmware linker section.
 * The embedded CPU port assigns its SIMH-compatible M pointer to this array.
 */
extern uint16_t pdp11_embedded_ram[PDP11_EMBEDDED_MEMORY_BYTES / 2u];

/* Configure the number of instructions executed by the next sim_instr() call. */
void pdp11_embedded_set_instruction_budget(uint32_t instructions);

/*
 * Checked physical-RAM access for firmware-side DMA devices.
 *
 * Return 1 on success and 0 on invalid arguments, unavailable RAM, or a range
 * outside the configured PDP-11 physical memory. These functions do not
 * perform virtual-address relocation and never dispatch into the Qbus I/O page.
 */
uint32_t pdp11_embedded_memory_size(void);
int pdp11_embedded_read_word(uint32_t physical_address, uint16_t *value);
int pdp11_embedded_write_bytes(uint32_t physical_address,
                               const uint8_t *source,
                               uint32_t length);

#endif
