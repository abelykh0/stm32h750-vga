#ifndef STM32H7XX_HAL_CONF_H
#define STM32H7XX_HAL_CONF_H

#define HAL_MODULE_ENABLED
#define HAL_HCD_MODULE_ENABLED

#define HSE_VALUE                 25000000UL
#define HSE_STARTUP_TIMEOUT       100UL
#define CSI_VALUE                4000000UL
#define HSI_VALUE               64000000UL
#define LSI_VALUE                  32000UL
#define LSE_VALUE                  32768UL
#define LSE_STARTUP_TIMEOUT        5000UL
#define EXTERNAL_CLOCK_VALUE    12288000UL
#define VDD_VALUE                  3300UL
#define TICK_INT_PRIORITY            0x0FU
#define USE_RTOS                        0U
#define PREFETCH_ENABLE                 0U
#define USE_HAL_HCD_REGISTER_CALLBACKS  0U

#ifndef assert_param
#define assert_param(expr) ((void)0U)
#endif

#include "stm32h7xx_hal_hcd.h"

#endif
