#import "GeneratedPluginRegistrant.h"

// Derive the Argon2 PSK in the app's process: NetworkExtension's per-process
// limit cannot hold Argon2's 64 MiB working set.
const char *ym_derive_psk(const char *password);
const char *ym_probe_name(const char *host);
int32_t ym_probe(const char *server, const char *password, const char *sni);
const char *ym_try_name(const char *rules, const char *host);
const char *ym_rules_diag(const char *rules);
const char *ym_countries(void);
const char *ym_domestic_info(const char *cc);
const char *ym_fetch(const char *addr, const char *request, int32_t max_bytes,
                     int32_t timeout_ms, const char *tls_host);
