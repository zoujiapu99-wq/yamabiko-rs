#pragma once
#ifdef __cplusplus
extern "C" {
#endif
/* Start returns JSON ok/error; stats reports asynchronous handshake status.
 * Returned strings remain valid until the next result call on the same thread. */
const char *ym_desktop_vpn_start(const char *config_json);
const char *ym_desktop_vpn_stats(void);
void ym_desktop_vpn_stop(void);
#ifdef __cplusplus
}
#endif
