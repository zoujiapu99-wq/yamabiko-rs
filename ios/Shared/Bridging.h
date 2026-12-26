#pragma once
#include <stdint.h>
#include <stddef.h>

int32_t ym_start(const char *server, const char *password, const char *sni,
                 const char *rules, int32_t paths);
int32_t ym_start_ex(const char *server, const char *password, const char *sni,
                    const char *rules, int32_t paths, const char *domestic, const char *lanes, const char *fallback);
int32_t ym_wait_ready(int32_t ms);
int32_t ym_input(const uint8_t *ptr, size_t len);
int32_t ym_take(uint8_t *buf, size_t cap);
void ym_stop(void);
const char *ym_version(void);
const char *ym_error(void);
const char *ym_logs(void);
const char *ym_stats(void);
const char *ym_probe_name(const char *host);
int32_t ym_probe(const char *server, const char *password, const char *sni);
const char *ym_try_name(const char *rules, const char *host);
const char *ym_rules_diag(const char *rules);
void ym_set_fec(int32_t on);
const char *ym_countries(void);
const char *ym_domestic_info(const char *cc);
const char *ym_flows(void);
const char *ym_decisions(void);
const char *ym_hosts(void);
const char *ym_apps(void);
const char *ym_fetch(const char *addr, const char *request, int32_t max_bytes,
                     int32_t timeout_ms, const char *tls_host);
const char *ym_derive_psk(const char *password);
int32_t ym_running(void);

int32_t ym_start_json(const char *json);
