#ifndef TUSB_CONFIG_H_
#define TUSB_CONFIG_H_

// STM32H750 OTG_HS1 is used as a Full-Speed host through its integrated PHY.
// TinyUSB maps OTG_HS1 to root port 1 on this dual-instance H7 device.
#define CFG_TUSB_MCU OPT_MCU_STM32H7
#define CFG_TUSB_OS OPT_OS_NONE
#define CFG_TUSB_RHPORT1_MODE (OPT_MODE_HOST | OPT_MODE_FULL_SPEED)

#define CFG_TUH_HID 1
#define CFG_TUH_HID_SET_PROTOCOL_ON_ENUM 1
#define CFG_TUH_HID_EPIN_BUFSIZE 8
#define CFG_TUH_HID_EPOUT_BUFSIZE 8
#define CFG_TUH_DEVICE_MAX 1
#define CFG_TUH_ENUMERATION_BUFSIZE 256
#define CFG_TUH_HUB 0

// Use slave/FIFO mode. USB transfers do not use DMA or the Cortex-M7 D-cache.
#define CFG_TUH_DWC2_SLAVE_ENABLE 1
#define CFG_TUH_DWC2_DMA_ENABLE 0

#define CFG_TUSB_DEBUG 0
#define CFG_TUH_LOG_LEVEL 0

#endif
