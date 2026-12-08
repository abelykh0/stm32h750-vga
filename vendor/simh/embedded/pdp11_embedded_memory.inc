/*
 * Include this file from pdp11_cpu.c after pdp11_defs.h has been included and
 * after the CPU memory globals/macros are available. It intentionally is an
 * include fragment, not a standalone translation unit: M, MEMSIZE, ADDR_IS_MEM,
 * RdMemW, and WrMemB belong to the upstream CPU memory implementation.
 */

#include <stddef.h>
#include "pdp11_embedded_memory.h"

uint32_t pdp11_embedded_memory_size(void)
{
    return (uint32_t)MEMSIZE;
}

int pdp11_embedded_read_word(uint32_t physical_address, uint16_t *value)
{
    uint32_t memory_size = (uint32_t)MEMSIZE;

    if ((value == NULL) || (M == NULL) ||
        ((physical_address & 1u) != 0u) ||
        (physical_address > memory_size) ||
        (memory_size - physical_address < 2u) ||
        !ADDR_IS_MEM(physical_address)) {
        return 0;
    }

    *value = (uint16_t)RdMemW(physical_address);
    return 1;
}

int pdp11_embedded_write_bytes(uint32_t physical_address,
                               const uint8_t *source,
                               uint32_t length)
{
    uint32_t memory_size = (uint32_t)MEMSIZE;
    uint32_t index;

    if ((M == NULL) || ((length != 0u) && (source == NULL)) ||
        (physical_address > memory_size) ||
        (length > (memory_size - physical_address))) {
        return 0;
    }

    /* Validate the entire range above before writing any byte. */
    for (index = 0; index < length; ++index) {
        WrMemB(physical_address + index, source[index]);
    }

    return 1;
}
