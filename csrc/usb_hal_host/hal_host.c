#include <stdint.h>
#include "stm32h7xx_hal.h"

uint32_t SystemCoreClock = 480000000UL;

static HCD_HandleTypeDef hcd_fs;
static volatile uint32_t connect_callback_count;
static volatile uint8_t initialization_status;

/*
 * The project already enables DWT->CYCCNT before USB initialization.
 * ST's USB_SetCurrentMode() uses HAL_Delay(); keep this delay independent
 * of SysTick so the display timer/interrupt setup remains untouched.
 */
void HAL_Delay(uint32_t delay_ms) {
  const uint32_t start = DWT->CYCCNT;
  const uint32_t cycles = (SystemCoreClock / 1000UL) * delay_ms;
  while ((uint32_t)(DWT->CYCCNT - start) < cycles) {
    __NOP();
  }
}

uint8_t stm32_hal_host_init(void) {
  hcd_fs.Instance = USB_OTG_FS;
  hcd_fs.Init.dev_endpoints = 4U;
  hcd_fs.Init.Host_channels = 8U;
  hcd_fs.Init.dma_enable = 0U;
  hcd_fs.Init.speed = HCD_SPEED_FULL;
  hcd_fs.Init.ep0_mps = 64U;
  hcd_fs.Init.phy_itface = HCD_PHY_EMBEDDED;
  hcd_fs.Init.Sof_enable = 0U;
  hcd_fs.Init.low_power_enable = 0U;
  hcd_fs.Init.lpm_enable = 0U;
  hcd_fs.Init.battery_charging_enable = 0U;
  hcd_fs.Init.vbus_sensing_enable = 0U;
  hcd_fs.Init.use_dedicated_ep1 = 0U;
  hcd_fs.Init.use_external_vbus = 0U;

  connect_callback_count = 0U;
  initialization_status = 0U;

  if (HAL_HCD_Init(&hcd_fs) != HAL_OK) {
    return initialization_status;
  }

  /*
   * STM32H7 HAL HCD initialization does not call USB_InitFSLSPClkSel().
   * Select the embedded FS PHY's 48 MHz host clock and matching 1 ms
   * frame interval explicitly (HCFG.FSLSPCS=01, HFIR=48000).
   */
  {
    USB_OTG_HostTypeDef *host =
        (USB_OTG_HostTypeDef *)((uint32_t)USB_OTG_FS + USB_OTG_HOST_BASE);
    host->HCFG = (host->HCFG & ~0x3U) | 0x1U;
    host->HFIR = 48000U;
  }

  initialization_status = 1U;
  if (HAL_HCD_Start(&hcd_fs) != HAL_OK) {
    return initialization_status;
  }

  initialization_status = 2U;
  return initialization_status;
}

void stm32_hal_host_irq(void) {
  HAL_HCD_IRQHandler(&hcd_fs);
}

uint8_t stm32_hal_host_init_status(void) {
  return initialization_status;
}

uint32_t stm32_hal_host_connect_callbacks(void) {
  return connect_callback_count;
}

uint32_t stm32_hal_host_hprt(void) {
  uint32_t USBx_BASE = (uint32_t)USB_OTG_FS;
  return USBx_HPRT0;
}

uint32_t stm32_hal_host_gintsts(void) {
  return USB_OTG_FS->GINTSTS;
}

uint32_t stm32_hal_host_gintmsk(void) {
  return USB_OTG_FS->GINTMSK;
}

uint32_t stm32_hal_host_gccfg(void) {
  return USB_OTG_FS->GCCFG;
}

uint32_t stm32_hal_host_gusbcfg(void) {
  return USB_OTG_FS->GUSBCFG;
}

uint32_t stm32_hal_host_pcgcctl(void) {
  volatile uint32_t *pcgcctl = (volatile uint32_t *)((uint32_t)USB_OTG_FS + USB_OTG_PCGCCTL_BASE);
  return *pcgcctl;
}

uint32_t stm32_hal_host_hcfg(void) {
  USB_OTG_HostTypeDef *host = (USB_OTG_HostTypeDef *)((uint32_t)USB_OTG_FS + USB_OTG_HOST_BASE);
  return host->HCFG;
}

uint32_t stm32_hal_host_hfir(void) {
  USB_OTG_HostTypeDef *host = (USB_OTG_HostTypeDef *)((uint32_t)USB_OTG_FS + USB_OTG_HOST_BASE);
  return host->HFIR;
}

uint32_t stm32_hal_host_gpioa_idr(void) {
  return GPIOA->IDR;
}

uint32_t stm32_hal_host_gpioa_afrh(void) {
  return GPIOA->AFR[1];
}

uint32_t stm32_hal_host_usbsel(void) {
  return RCC->D2CCIP2R & (3U << 20);
}

uint8_t stm32_hal_host_port_connected(void) {
  return (stm32_hal_host_hprt() & USB_OTG_HPRT_PCSTS) != 0U;
}

/* Strong application callback overrides the HAL's weak default. */
void HAL_HCD_Connect_Callback(HCD_HandleTypeDef *hhcd) {
  (void)hhcd;
  connect_callback_count++;
}
