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

/* Set/read the committed 16-bit guest PC. Set rejects odd or out-of-RAM PCs. */
int pdp11_embedded_set_pc(uint16_t address);
uint16_t pdp11_embedded_get_pc(void);
int pdp11_embedded_get_register(uint32_t register_number, uint16_t *value);
/* Prepare SIMH's equivalent of KMD BOOT: R0=unit, PSW=0340, PC=0. */
int pdp11_embedded_prepare_boot(uint16_t unit);

/* Publish one pending device interrupt; vector is the assigned PDP-11 vector. */
void pdp11_embedded_set_interrupt(uint8_t priority_level, uint16_t vector);
void pdp11_embedded_clear_interrupt(void);
/* Assert the hardware STOP input; the CPU takes vector 000004. */
void pdp11_embedded_request_halt(void);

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

/* Reset the target's currently mapped device models for the PDP-11 RESET
   instruction. Implemented by the Rust Qbus owner. */
void pdp11_embedded_reset_devices(void);

#endif
