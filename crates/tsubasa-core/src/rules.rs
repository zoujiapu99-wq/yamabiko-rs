//! The names desk's rules: a small list of domain / address rules the route
//! decision checks before the home-country set (trial's 分流 → 域名规则):
//! `kind|value|action`, one per line, where kind is suffix / exact / keyword /
//! cidr and action is direct / proxy / block.  The Android app stores the
//! rules, passes their text to `nativeStart`, and the stack sniffs a flow's
//! first bytes (TLS SNI, HTTP Host, DNS query) before deciding its way.

use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;
use std::sync::Arc;
use crate::rule_index::KeywordIndex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Suffix,
    Exact,
    Keyword,
    Cidr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Direct,
    Tunnel,
    Block,
    Lane(u8),
}

#[derive(Clone, Debug)]
pub struct Rule {
    pub kind: Kind,
    pub value: String,
    pub action: Action,
}

#[derive(Default, Clone, Debug)]
pub struct RuleSet(Arc<CompiledRules>);

impl std::ops::Deref for RuleSet {
    type Target = CompiledRules;
    fn deref(&self) -> &Self::Target { &self.0 }
}

#[derive(Default, Debug)]
pub struct CompiledRules {
    keyword_index: KeywordIndex,
    cidr_index: HashMap<(u32, u32), usize>,
    exact: HashMap<String, (Action, usize)>,
    suffix: HashMap<String, (Action, usize)>,
    keywords: Vec<(String, Action, usize)>,
    cidrs: Vec<(u32, u32, Action, usize)>, // (network, mask, action, line)
    /// Per-kind hit counts recorded during parse, for the diagnostics view.
    dup_lines: Vec<usize>,
    bad_lines: Vec<usize>,
}

impl RuleSet {
    /// Parse the rules text (`kind|value|action` lines); bad lines are
    /// skipped so a typo in the editor never takes the tunnel down.  The
    /// maps keep a 360k-line rule pack cheap: a host is a few hash lookups.
    pub fn parse(text: &str) -> RuleSet {
        Self::parse_with_lanes(text, &HashMap::new())
    }

    /// Parse rules, mapping an action that names a lane to its lane index;
    /// unknown actions are skipped (a typo never takes the tunnel down).
    pub fn parse_with_lanes(text: &str, lanes: &HashMap<String, u8>) -> RuleSet {
        // Lane names are looked up in lower case (the action text is
        // lower-cased before lookup), so normalise the map keys here: the
        // host may store display names like `Game` — the old code stored
        // them verbatim and the rule silently never matched.
        let lanes: HashMap<String, u8> = lanes
            .iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), *v))
            .collect();
        let mut set = CompiledRules::default();
        let mut keywords = HashSet::new();
        let mut cidrs = HashSet::new();
        for (line_no, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut it = line.split('|');
            let (Some(k), Some(v), Some(a)) = (it.next(), it.next(), it.next()) else {
                set.bad_lines.push(line_no + 1);
                continue;
            };
            let value = v.trim().trim_end_matches('.').to_ascii_lowercase();
            if value.is_empty() || it.next().is_some() {
                set.bad_lines.push(line_no + 1);
                continue;
            }
            let action = match a.trim().to_ascii_lowercase().as_str() {
                "direct" => Action::Direct,
                "proxy" | "tunnel" => Action::Tunnel,
                "block" => Action::Block,
                name => match lanes.get(name) {
                    Some(&idx) => Action::Lane(idx),
                    None => { set.bad_lines.push(line_no + 1); continue; },
                },
            };
            let kind = k.trim().to_ascii_lowercase();
            match kind.as_str() {
                "exact" => {
                    if set.exact.contains_key(&value) {
                        set.dup_lines.push(line_no + 1);
                    } else {
                        set.exact.insert(value, (action, line_no + 1));
                    }
                }
                "suffix" => {
                    if set.suffix.contains_key(&value) {
                        set.dup_lines.push(line_no + 1);
                    } else {
                        set.suffix.insert(value, (action, line_no + 1));
                    }
                }
                "keyword" => {
                    if !keywords.insert(value.clone()) {
                        set.dup_lines.push(line_no + 1);
                    } else {
                        set.keywords.push((value, action, line_no + 1));
                    }
                }
                "cidr" => {
                    if let Some((net, mask)) = parse_cidr(&value) {
                        if !cidrs.insert((net, mask)) {
                            set.dup_lines.push(line_no + 1);
                        } else {
                            set.cidrs.push((net, mask, action, line_no + 1));
                        }
                    } else {
                        set.bad_lines.push(line_no + 1);
                    }
                }
                _ => set.bad_lines.push(line_no + 1),
            }
        }
        set.keyword_index = KeywordIndex::new(set.keywords.iter().map(|k| k.0.as_str()));
        set.cidr_index = set.cidrs.iter().enumerate().map(|(i, (net, mask, _, _))| ((*net, *mask), i)).collect();
        RuleSet(Arc::new(set))
    }

    /// Diagnostic requests carry configured lane names in a comment, preserving
    /// rule line numbers and the stable single-string platform ABI.
    pub fn diagnose(text: &str) -> Self {
        let mut lanes = HashMap::new();
        for name in text.lines().filter_map(|l| l.strip_prefix("# yamabiko-lanes:")).flat_map(|l| l.split(',')) {
            if !name.is_empty() && lanes.len() < 255 {
                let id = (lanes.len() + 1) as u8;
                lanes.entry(name.to_ascii_lowercase()).or_insert(id);
            }
        }
        Self::parse_with_lanes(text, &lanes)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn len(&self) -> usize {
        self.exact.len() + self.suffix.len() + self.keywords.len() + self.cidrs.len()
    }

    /// The first matching domain rule for `host` (lowercased, port removed):
    /// exact name, then the longest matching suffix (walking the labels),
    /// then keywords.
    pub fn domain(&self, host: &str) -> Option<Action> {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if let Some((a, _)) = self.exact.get(&host) {
            return Some(*a);
        }
        let mut cur = host.as_str();
        loop {
            if let Some((a, _)) = self.suffix.get(cur) {
                return Some(*a);
            }
            match cur.find('.') {
                Some(i) => cur = &cur[i + 1..],
                None => break,
            }
        }
        self.keyword_index.first(&host).map(|i| self.keywords[i].1)
    }

    /// The first matching IP-CIDR rule for an IPv4 destination. Order is
    /// the order of the rule text; the most specific prefix wins only when
    /// it comes first, matching the "first match" semantics of the pack.
    pub fn ipv4(&self, ip: Ipv4Addr) -> Option<Action> {
        self.ipv4_trace(ip).map(|(_, _, action)| action)
    }

    fn ipv4_trace(&self, ip: Ipv4Addr) -> Option<(usize, u8, Action)> {
        let addr = u32::from(ip);
        // Source order wins, NOT longest-prefix. At most 33 hash lookups.
        (0..=32).filter_map(|bits| {
            let mask = if bits == 0 { 0 } else { !0u32 << (32 - bits) };
            self.cidr_index.get(&(addr & mask, mask)).copied()
        }).min().map(|i| (i, self.cidrs[i].1.count_ones() as u8, self.cidrs[i].2))
    }

    /// Explain why `host` (and its destination address when known) routes
    /// the way it does: which rule kind and value matched, and the action.
    /// `None` when only the country / default route applies.
    pub fn trace_domain(&self, host: &str) -> Option<RuleTrace> {
        let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
        if let Some((a, ln)) = self.exact.get(&host) {
            return Some(RuleTrace {
                kind: Kind::Exact,
                value: host.clone(),
                action: *a,
                line: *ln,
            });
        }
        let mut cur = host.as_str();
        loop {
            if let Some((a, ln)) = self.suffix.get(cur) {
                return Some(RuleTrace {
                    kind: Kind::Suffix,
                    value: cur.to_string(),
                    action: *a,
                    line: *ln,
                });
            }
            match cur.find('.') {
                Some(i) => cur = &cur[i + 1..],
                None => break,
            }
        }
        self.keyword_index.first(&host).map(|i| {
            let (k, a, ln) = &self.keywords[i];
            RuleTrace { kind: Kind::Keyword, value: k.clone(), action: *a, line: *ln }
        })
    }

    /// Explain the IP-CIDR rule that matches `ip`, if any.
    pub fn trace_ipv4(&self, ip: Ipv4Addr) -> Option<RuleTrace> {
        let (i, prefix, action) = self.ipv4_trace(ip)?;
        Some(RuleTrace {
            kind: Kind::Cidr,
            value: format!("{}/{prefix}", Ipv4Addr::from(self.cidrs[i].0)),
            action,
            line: self.cidrs.get(i).map(|c| c.3).unwrap_or(0),
        })
    }

    /// Diagnostics for the rule editor: duplicate rule lines (which are
    /// dropped, the first occurrence wins) and malformed lines (bad kind
    /// or unparseable CIDR). Returned as `{"dup":[..],"bad":[..]}`.
    pub fn diagnostics_json(&self) -> String {
        fn arr(v: &[usize]) -> String {
            v.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(",")
        }
        format!("{{\"dup\":[{}],\"bad\":[{}]}}", arr(&self.dup_lines), arr(&self.bad_lines))
    }
}

/// One rule-match answer for the rule-trace UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleTrace {
    pub kind: Kind,
    pub value: String,
    pub action: Action,
    /// 1-based line number of the matching rule in the rules text (0 when
    /// the rule came from a synthetic source such as a fallback).
    pub line: usize,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Suffix => "suffix",
            Kind::Exact => "exact",
            Kind::Keyword => "keyword",
            Kind::Cidr => "cidr",
        }
    }
}

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Action::Direct => "direct",
            Action::Tunnel => "proxy",
            Action::Block => "block",
            Action::Lane(_) => "lane",
        }
    }
}

fn parse_cidr(s: &str) -> Option<(u32, u32)> {
    let (addr, bits) = s.split_once('/')?;
    let ip: Ipv4Addr = addr.parse().ok()?;
    let bits: u32 = bits.parse().ok()?;
    if bits > 32 {
        return None;
    }
    let mask = if bits == 0 { 0 } else { !0u32 << (32 - bits) };
    Some((u32::from(ip) & mask, mask))
}

/// What a flow's first bytes say about its name.
pub enum Sniff {
    /// Not enough bytes yet; wait for the app to send more.
    NeedMore,
    /// Done: Some(host) found, or None for a protocol without a host name.
    Done(Option<String>),
}

/// Look for a host name in a flow's first bytes: TLS ClientHello SNI, an
/// HTTP request's Host header, or a DNS-over-TCP query's question name.
pub fn sniff(bytes: &[u8], port: u16) -> Sniff {
    if bytes.is_empty() {
        return Sniff::NeedMore;
    }
    match bytes[0] {
        0x16 if bytes.len() >= 2 && bytes[1] == 0x03 => sniff_tls(bytes),
        _ if port == 53 => sniff_dns_tcp(bytes),
        b if matches!(
            b,
            b'G' | b'P' | b'H' | b'C' | b'O' | b'D'
        ) => sniff_http(bytes),
        _ => Sniff::Done(None),
    }
}

fn sniff_http(b: &[u8]) -> Sniff {
    let head_end = b.windows(4).position(|w| w == b"\r\n\r\n");
    if head_end.is_none() && b.len() < 8192 {
        return Sniff::NeedMore;
    }
    let end = head_end.unwrap_or(b.len());
    let head = &b[..end];
    let text = String::from_utf8_lossy(head);
    for line in text.split("\r\n").skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("host") {
                let host = v.trim().split(':').next().unwrap_or("").trim().to_string();
                if !host.is_empty() {
                    return Sniff::Done(Some(host));
                }
            }
        }
    }
    Sniff::Done(None)
}

fn sniff_tls(b: &[u8]) -> Sniff {
    if b.len() < 5 {
        return Sniff::NeedMore;
    }
    let rec_len = u16::from_be_bytes([b[3], b[4]]) as usize;
    if b.len() < 5 + rec_len {
        if rec_len > 16384 {
            return Sniff::Done(None);
        }
        return Sniff::NeedMore;
    }
    let rec = &b[5..5 + rec_len];
    if rec.is_empty() || rec[0] != 0x01 {
        return Sniff::Done(None);
    }
    if rec.len() < 4 {
        return Sniff::Done(None);
    }
    let len = ((rec[1] as usize) << 16) | ((rec[2] as usize) << 8) | rec[3] as usize;
    if rec.len() < 4 + len {
        return Sniff::Done(None);
    }
    let ch = &rec[4..4 + len];
    if ch.len() < 38 {
        return Sniff::Done(None);
    }
    let mut p = 34;
    let sid = ch[p] as usize;
    p += 1 + sid;
    if p + 2 > ch.len() {
        return Sniff::Done(None);
    }
    let csl = u16::from_be_bytes([ch[p], ch[p + 1]]) as usize;
    p += 2 + csl;
    if p >= ch.len() {
        return Sniff::Done(None);
    }
    let cml = ch[p] as usize;
    p += 1 + cml;
    if p + 2 > ch.len() {
        return Sniff::Done(None);
    }
    let ext_len = u16::from_be_bytes([ch[p], ch[p + 1]]) as usize;
    p += 2;
    let end = (p + ext_len).min(ch.len());
    while p + 4 <= end {
        let et = u16::from_be_bytes([ch[p], ch[p + 1]]);
        let el = u16::from_be_bytes([ch[p + 2], ch[p + 3]]) as usize;
        p += 4;
        if p + el > end {
            break;
        }
        if et == 0x0000 {
            let e = &ch[p..p + el];
            if e.len() >= 5 {
                let list_len = u16::from_be_bytes([e[0], e[1]]) as usize;
                let mut q = 2;
                let list_end = (2 + list_len).min(e.len());
                while q + 3 <= list_end {
                    let nt = e[q];
                    let nl = u16::from_be_bytes([e[q + 1], e[q + 2]]) as usize;
                    q += 3;
                    if q + nl > list_end {
                        break;
                    }
                    if nt == 0 {
                        let host = String::from_utf8_lossy(&e[q..q + nl]).to_string();
                        if !host.is_empty() {
                            return Sniff::Done(Some(host));
                        }
                    }
                    q += nl;
                }
            }
            return Sniff::Done(None);
        }
        p += el;
    }
    Sniff::Done(None)
}

fn sniff_dns_tcp(b: &[u8]) -> Sniff {
    if b.len() < 3 {
        return Sniff::NeedMore;
    }
    let len = u16::from_be_bytes([b[0], b[1]]) as usize;
    if b.len() < 2 + len {
        return Sniff::NeedMore;
    }
    let msg = &b[2..2 + len];
    if msg.len() < 12 {
        return Sniff::Done(None);
    }
    let qd = u16::from_be_bytes([msg[4], msg[5]]) as usize;
    if qd == 0 {
        return Sniff::Done(None);
    }
    let mut p = 12;
    let mut labels = Vec::new();
    while p < msg.len() {
        let l = msg[p] as usize;
        p += 1;
        if l == 0 {
            break;
        }
        if l & 0xc0 != 0 || p + l > msg.len() {
            return Sniff::Done(None);
        }
        labels.push(String::from_utf8_lossy(&msg[p..p + l]).to_string());
        p += l;
    }
    if labels.is_empty() {
        return Sniff::Done(None);
    }
    Sniff::Done(Some(labels.join(".")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rules_and_matches() {
        let r = RuleSet::parse(
            "suffix|Example.com|direct\nkeyword|ads|block\nexact|a.b.c|proxy\ncidr|10.0.0.0/8|direct\n",
        );
        assert_eq!(r.len(), 4);
        assert_eq!(r.domain("www.example.com"), Some(Action::Direct));
        assert_eq!(r.domain("example.com"), Some(Action::Direct));
        assert_eq!(r.domain("notexample.com"), None);
        assert_eq!(r.domain("x.ads.y"), Some(Action::Block));
        assert_eq!(r.domain("a.b.c"), Some(Action::Tunnel));
        assert_eq!(r.ipv4("10.1.2.3".parse().unwrap()), Some(Action::Direct));
        assert_eq!(r.ipv4("11.1.2.3".parse().unwrap()), None);
    }

    #[test]
    fn custom_rule_set_converter_wire_is_accepted() {
        // Lines emitted by rule_set_convert.dart for RuleFormat.wire.
        let wire = "suffix|example.com|direct\nexact|www.example.org|direct\nkeyword|ads.tracker|block\ncidr|203.0.113.0/24|proxy\n";
        let r = RuleSet::parse(wire);
        assert_eq!(r.len(), 4);
        assert_eq!(r.domain("www.example.org"), Some(Action::Direct));
        assert_eq!(r.domain("x.example.com"), Some(Action::Direct));
        assert_eq!(r.domain("ads.tracker.something"), Some(Action::Block));
        assert_eq!(r.ipv4("203.0.113.9".parse().unwrap()), Some(Action::Tunnel));
    }

    #[test]
    fn sniffs_http_host() {
        let req = b"GET / HTTP/1.1\r\nHost: www.Example.org:8080\r\n\r\n";
        match sniff(req, 80) {
            Sniff::Done(Some(h)) => assert_eq!(h, "www.Example.org"),
            _ => panic!("no host"),
        }
    }

    #[test]
    fn sniffs_tls_sni() {
        // Minimal ClientHello with one extension: server_name = example.net.
        let host = b"example.net";
        let ll = (host.len() + 3) as u16;
        let mut sn = ll.to_be_bytes().to_vec();
        sn.push(0);
        sn.extend_from_slice(&(host.len() as u16).to_be_bytes());
        sn.extend_from_slice(host);
        let mut ext = Vec::new();
        ext.extend_from_slice(&0u16.to_be_bytes()); // server_name type
        ext.extend_from_slice(&(sn.len() as u16).to_be_bytes());
        ext.extend_from_slice(&sn);
        let mut body = vec![0x03, 0x03];
        body.extend_from_slice(&[0u8; 32]);
        body.push(0); // session id
        body.extend_from_slice(&[0, 2, 0, 0]); // cipher suites
        body.push(1);
        body.push(0); // compression
        body.extend_from_slice(&(ext.len() as u16).to_be_bytes());
        body.extend_from_slice(&ext);
        let mut rec = vec![0x01];
        rec.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
        rec.extend_from_slice(&body);
        let mut msg = vec![0x16, 0x03, 0x01];
        msg.extend_from_slice(&(rec.len() as u16).to_be_bytes());
        msg.extend_from_slice(&rec);
        match sniff(&msg, 443) {
            Sniff::Done(Some(h)) => assert_eq!(h, "example.net"),
            other => panic!("no sni: {}", matches!(other, Sniff::NeedMore)),
        }
    }
    #[test]
    fn trace_reports_exact_suffix_keyword_cidr() {
        let set = RuleSet::parse("exact|a.com|direct\nsuffix|b.com|proxy\nkeyword|track|block\ncidr|10.1.0.0/16|direct\n");
        let t = set.trace_domain("A.com.").unwrap();
        assert_eq!((t.kind, t.value.as_str(), t.action), (Kind::Exact, "a.com", Action::Direct));
        let t = set.trace_domain("x.y.b.com").unwrap();
        assert_eq!((t.kind, t.value.as_str(), t.action), (Kind::Suffix, "b.com", Action::Tunnel));
        let t = set.trace_domain("tracker.example").unwrap();
        assert_eq!((t.kind, t.value.as_str(), t.action), (Kind::Keyword, "track", Action::Block));
        assert!(set.trace_domain("other.org").is_none());
        let t = set.trace_ipv4(Ipv4Addr::new(10, 1, 7, 9)).unwrap();
        assert_eq!((t.kind, t.action), (Kind::Cidr, Action::Direct));
        assert_eq!(t.value, "10.1.0.0/16");
        assert!(set.trace_ipv4(Ipv4Addr::new(10, 2, 0, 1)).is_none());
    }

    #[test]
    fn cidr_first_match_wins() {
        let set = RuleSet::parse("cidr|10.0.0.0/8|proxy\ncidr|10.1.0.0/16|direct\n");
        assert_eq!(set.ipv4(Ipv4Addr::new(10, 1, 2, 3)), Some(Action::Tunnel));
    }

    #[test]
    fn trace_carries_the_rule_line_number() {
        let set = RuleSet::parse(
            "# comment\nsuffix|b.com|proxy\nexact|a.com|direct\ncidr|10.1.0.0/16|direct\n",
        );
        assert_eq!(set.trace_domain("a.com").unwrap().line, 3);
        assert_eq!(set.trace_domain("x.b.com").unwrap().line, 2);
        assert_eq!(set.trace_ipv4(Ipv4Addr::new(10, 1, 7, 9)).unwrap().line, 4);
    }

    #[test]
    fn diagnostics_reports_duplicate_and_bad_lines() {
        let set = RuleSet::parse(
            "suffix|b.com|proxy\nsuffix|b.com|direct\nbad|line|direct\ncidr|10.0.0.0/33|direct\n",
        );
        let d = set.diagnostics_json();
        assert_eq!(d, "{\"dup\":[2],\"bad\":[3,4]}");
    }
}

#[cfg(test)]
mod diagnostic_regression {
    use super::*;
    #[test]
    fn configured_lanes_and_all_malformed_lines() {
        let r = RuleSet::diagnose("exact|ok|Game\nexact||proxy\nwrong\nexact|x|unknown\nexact|x|proxy|extra\n# yamabiko-lanes:game");
        assert_eq!(r.domain("ok"), Some(Action::Lane(1)));
        assert_eq!(r.bad_lines, vec![2, 3, 4, 5]);
    }
    #[test]
    fn normalized_duplicates_keep_first_action() {
        let r = RuleSet::parse("keyword|Foo|direct\nkeyword|foo|block\ncidr|10.1.0.1/16|proxy\ncidr|10.1.0.0/16|block");
        assert_eq!(r.dup_lines, vec![2, 4]);
        assert_eq!(r.domain("food"), Some(Action::Direct));
        assert_eq!(r.ipv4("10.1.2.3".parse().unwrap()), Some(Action::Tunnel));
    }
    #[test]
    fn indexes_preserve_priority_and_share_storage() {
        let r = RuleSet::parse("keyword|late|block\nkeyword|early|direct\ncidr|10.0.0.0/8|block\ncidr|10.2.0.0/16|direct");
        assert_eq!(r.domain("early.late"), Some(Action::Block));
        assert_eq!(r.trace_domain("early.late").unwrap().line, 1);
        assert_eq!(r.ipv4("10.2.3.4".parse().unwrap()), Some(Action::Block));
        assert_eq!(r.trace_ipv4("10.2.3.4".parse().unwrap()).unwrap().value, "10.0.0.0/8");
        assert!(Arc::ptr_eq(&r.0, &r.clone().0));
        for n in 0..=255 {
            let ip = Ipv4Addr::new(n, 2, 3, 4);
            let linear = r.cidrs.iter().find(|(net, mask, _, _)| u32::from(ip) & mask == *net).map(|r| r.2);
            assert_eq!(r.ipv4(ip), linear);
        }
    }

}
