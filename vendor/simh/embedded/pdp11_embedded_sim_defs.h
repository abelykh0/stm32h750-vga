/*
 * Minimal SIMH compatibility surface for the embedded PDP-11 interpreter.
 * This deliberately excludes SCP, hosted I/O, device descriptors and OS APIs.
 */
#ifndef PDP11_EMBEDDED_SIM_DEFS_H
#define PDP11_EMBEDDED_SIM_DEFS_H

#include <stddef.h>
#include <stdint.h>
#include <string.h>

typedef int8_t int8;
typedef uint8_t uint8;
typedef int16_t int16;
typedef uint16_t uint16;
typedef int32_t int32;
typedef uint32_t uint32;
typedef int32_t t_stat;
typedef int32_t t_bool;
typedef uint32_t t_addr;
typedef uint32_t t_value;
typedef int32_t t_svalue;

/*
 * GCC's target-independent setjmp builtins avoid pulling a hosted libc
 * implementation into the bare-metal firmware. The buffer is the five-word
 * format required by __builtin_setjmp/__builtin_longjmp.
 */
typedef intptr_t pdp11_embedded_jmp_buf[5];
#define jmp_buf pdp11_embedded_jmp_buf
extern volatile int32 pdp11_embedded_abort_reason;
#define setjmp(env) __builtin_setjmp((void **)(env))
#define longjmp(env, value) \
    (pdp11_embedded_abort_reason = (value), \
     __builtin_longjmp((void **)(env), 1))

#ifndef TRUE
#define TRUE 1
#define FALSE 0
#endif
#ifndef CONST
#define CONST const
#endif

#define SCPE_OK       0
#define SCPE_NXM      64
#define SCPE_STOP     1
#define SCPE_ARG      2
#define SCPE_IERR     3
#define SCPE_NOFNC    4
#define SCPE_MEM      5
#define SCPE_REL      6

#define SWMASK(x) (1u << ((int)(x) - (int)'A'))
/* Breakpoint testing is absent in the embedded interpreter. */
#define sim_brk_test(addr, type) (0)

/* Opaque hosted descriptors: embedded code does not instantiate them. */
typedef struct DEVICE DEVICE;
typedef struct REG REG;
typedef struct pdp_dib DIB;
typedef struct FILE FILE;

/* The CPU only needs the configured physical-memory capacity. */
typedef struct UNIT {
    uint32 capac;
} UNIT;

/* PC queue metadata is retained as CPU state but never linked to an SCP REG. */
struct REG {
    void *loc;
    int32 qptr;
};

#endif
