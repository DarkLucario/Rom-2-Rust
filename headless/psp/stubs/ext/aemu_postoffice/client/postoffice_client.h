/* Not in the zip: online play. Nobody answers here. */
#pragma once
#define AEMU_POSTOFFICE_PORT 27313
#define AEMU_POSTOFFICE_ID_BASE 0
inline int init_aemu_postoffice(bool) { return -1; }
inline void deinit_aemu_postoffice() {}
inline void set_close_delay_aemu_postoffice(int) {}
inline int pump_enet_aemu_postoffice() { return -1; }
