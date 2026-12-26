//! Shared, versioned configuration at native boundaries.
#[derive(Clone, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TunnelConfig {
    pub schema_version: u32,
    pub server: String,
    pub password: String,
    pub sni: String,
    pub split: String,
    pub tun_addr: String,
    pub domestic: String,
    pub paths: usize,
    #[serde(rename = "rules")]
    pub rules_text: String,
    pub fallback: String,
    #[serde(rename = "lanes")]
    pub lanes_text: String,
    pub mtu: usize,
    pub fec: bool,
    pub look: String,
    pub transport: String,
}

impl Default for TunnelConfig {
    fn default() -> Self {
        TunnelConfig {
            schema_version: 1,
            server: String::new(),
            password: String::new(),
            sni: "www.cloudflare.com".into(),
            split: "rule".into(),
            tun_addr: String::new(),
            domestic: "cn".into(),
            paths: 1,
            rules_text: String::new(),
            fallback: String::new(),
            lanes_text: String::new(),
            mtu: 1380,
            fec: true,
            look: "quic".into(),
            transport: "auto".into(),
        }
    }
}

pub fn parse_tunnel_config(json: &str) -> Result<TunnelConfig, String> {
    let mut cfg: TunnelConfig = serde_json::from_str(json).map_err(|_| "invalid tunnel JSON")?;
    if cfg.schema_version > 1 { return Err("unsupported config schema".into()); }
    cfg.schema_version = 1;
    if cfg.server.trim().is_empty() || cfg.password.is_empty() {
        return Err("server and password are required".into());
    }
    if cfg.sni.trim().is_empty() { cfg.sni = TunnelConfig::default().sni; }
    if cfg.split.trim().is_empty() { cfg.split = "rule".into(); }
    cfg.paths = cfg.paths.clamp(1, crate::tunnel::MAX_PATHS);
    cfg.mtu = cfg.mtu.clamp(576, 1500);
    Ok(cfg)
}

#[derive(Clone)]
pub struct LaneConfig {
    pub fec: bool,
    pub name: String,
    pub server: String,
    pub password: String,
    pub sni: String,
    pub paths: usize,
}

pub fn parse_lanes(text: &str) -> Vec<LaneConfig> {
    let mut out = Vec::new();
    let mut names = std::collections::HashSet::new();
    for line in text.lines() {
        let mut it = line.split('\u{1f}');
        let (Some(name), Some(server), Some(password), Some(sni), Some(paths)) =
            (it.next(), it.next(), it.next(), it.next(), it.next())
        else {
            continue;
        };
        if name.trim().is_empty() || server.trim().is_empty() || password.is_empty() {
            continue;
        }
        let name = name.trim().to_ascii_lowercase();
        if matches!(name.as_str(), "direct" | "proxy" | "tunnel" | "block") || !names.insert(name.clone()) || out.len() >= 255 { continue; }
        out.push(LaneConfig {
            fec: it.next() != Some("false"),
            name,
            server: server.trim().to_string(),
            password: password.to_string(),
            sni: if sni.trim().is_empty() { "www.cloudflare.com".into() } else { sni.trim().to_string() },
            paths: paths.trim().parse().unwrap_or(1).clamp(1, crate::tunnel::MAX_PATHS),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_and_versioned_configs() {
        let c = parse_tunnel_config(r#"{"server":"example.com:15300","password":"test","schemaVersion":0,"paths":99}"#).unwrap();
        assert_eq!(c.schema_version, 1);
        assert_eq!(c.paths, crate::tunnel::MAX_PATHS);
        assert!(parse_tunnel_config(r#"{"schemaVersion":99}"#).is_err());
    }
    #[test]
    fn lane_fec_defaults_and_normalized_collisions() {
        let lanes = parse_lanes("Game\u{1f}host\u{1f}pass\u{1f}sni\u{1f}2\u{1f}false\ngame\u{1f}other\u{1f}pass\u{1f}sni\u{1f}1\nwork\u{1f}host\u{1f}pass\u{1f}sni\u{1f}1");
        assert_eq!(lanes.len(), 2);
        assert_eq!(lanes[0].name, "game");
        assert!(!lanes[0].fec);
        assert!(lanes[1].fec);
    }
}
