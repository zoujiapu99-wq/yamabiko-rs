//! tsubasa session layer: one-round-trip authenticated key exchange followed
//! by an AES-256-GCM data channel. Port of the Go reference (`crypto/crypto.go`,
//! tsubasa 1.0.0-rc.3) and of PROTOCOL.md sections 2-4.
//!
//! ```text
//! Handshake-Init (C->S): 00000000 | ephC[32] | nonce[12] | GCM(ts | fields | pad)
//! Handshake-Resp (S->C):            ephS[32] | nonce[12] | GCM(ts | sid | fields | pad)
//! Data           (both): sid[4] | counter[8] | GCM(frame)          (overhead 28)
//! ```

use ring::aead::{Aad, LessSafeKey, Nonce as RingNonce, UnboundKey, AES_256_GCM};
use std::sync::Arc;
use hkdf::Hkdf;
use rand::rngs::OsRng;
use rand::{Rng, RngCore};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use x25519_dalek::{PublicKey, StaticSecret};

pub const PSK_SIZE: usize = 32;
pub const OVERHEAD: usize = 28;
pub const HSPAD_TO: usize = 128;
pub const HS_MAX: usize = 280;

pub(crate) const NONCE_SIZE: usize = 12;
pub(crate) const TAG_SIZE: usize = 16;
pub(crate) const MAX_SKEW_S: i64 = 120;

const HS_INIT_HEAD: usize = 4 + 32 + NONCE_SIZE; // 48
const HS_RESP_HEAD: usize = 32 + NONCE_SIZE; // 44
const HS_INIT_MIN: usize = HS_INIT_HEAD + 8 + TAG_SIZE; // 72
const HS_RESP_MIN: usize = HS_RESP_HEAD + 8 + 4 + TAG_SIZE; // 72

pub const VERSION: u8 = 2;
pub const MIN_VERSION: u8 = 2;

/// Capabilities (PROTOCOL.md 3.3).
pub const CAP_PQ: u64 = 1 << 0;
pub const CAP_STREAM: u64 = 1 << 3;
pub const CAP_DATAGRAM: u64 = 1 << 4;
pub const CAP_CARRY: u64 = 1 << 5;
/// What the Go build announces.  A peer that announces CAP_PQ must run the
/// ML-KEM exchange next; this crate can leave it out (`Initiator::announce`).
pub const CAPABILITIES: u64 = CAP_PQ | CAP_STREAM | CAP_DATAGRAM;

const FIELD_VERSIONS: u8 = 1;
const FIELD_CAPS: u8 = 2;

/// A session numbers at most this many paths (PROTOCOL.md 4.1).
pub const MAX_PATHS: usize = 16;
const PATH_SHIFT: u32 = 56;
const NUMBER_MASK: u64 = (1u64 << PATH_SHIFT) - 1;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("short packet")]
    Short,
    #[error("not a handshake-init")]
    NotInit,
    #[error("authentication failed")]
    Auth,
    #[error("stale handshake timestamp")]
    Stale,
    #[error("replayed packet")]
    Replay,
    #[error("packet counter older than the replay window")]
    ReplayTooOld,
    #[error("wrong session id")]
    WrongSession,
    #[error("malformed handshake")]
    Malformed,
    #[error("path out of range")]
    BadPath,
    #[error("packet numbers exhausted")]
    NumbersExhausted,
    #[error("the session takes no upgrade")]
    NoUpgrade,
    #[error("wire protocol mismatch: node speaks {peer_min}-{peer_max}, client speaks {min}-{max}")]
    Version { peer_min: u8, peer_max: u8, min: u8, max: u8 },
}

/// Argon2id (RFC 9106 second recommended option), salt "tsubasa-psk-v1\0\0".
pub fn derive_psk(password: &[u8]) -> [u8; PSK_SIZE] {
    let params = argon2::Params::new(64 * 1024, 3, 4, Some(PSK_SIZE)).expect("argon2 params");
    let a2 = argon2::Argon2::new(
        argon2::Algorithm::Argon2id,
        argon2::Version::V0x13,
        params,
    );
    let mut out = [0u8; PSK_SIZE];
    a2.hash_password_into(password, b"tsubasa-psk-v1\x00\x00", &mut out)
        .expect("argon2");
    out
}

fn expand(prk: &[u8], info: &[u8]) -> [u8; PSK_SIZE] {
    let hk = Hkdf::<Sha256>::from_prk(prk).expect("prk length");
    let mut okm = [0u8; PSK_SIZE];
    hk.expand(info, &mut okm).expect("hkdf expand");
    okm
}

fn extract(salt: &[u8], ikm: &[u8]) -> [u8; PSK_SIZE] {
    let (prk, _) = Hkdf::<Sha256>::extract(Some(salt), ikm);
    let mut out = [0u8; PSK_SIZE];
    out.copy_from_slice(&prk);
    out
}

/// Per-handshake AEAD key bound to the in-clear ephemeral key(s).
pub(crate) fn handshake_key(psk: &[u8; PSK_SIZE], bind: &[u8]) -> [u8; PSK_SIZE] {
    let mut info = b"tsubasa-handshake-v1|".to_vec();
    info.extend_from_slice(bind);
    expand(psk, &info)
}

/// AES-256-GCM via ring: on ARM64 this uses AES instructions and PMULL
/// GHASH (unlike the software ghash behind aes-gcm), and runtime-detects
/// the CPU features. ring's AES-GCM is wire-identical.
#[derive(Clone)]
pub struct AeadKey(Arc<LessSafeKey>);

pub(crate) fn gcm(key: &[u8; PSK_SIZE]) -> AeadKey {
    let uk = UnboundKey::new(&AES_256_GCM, key).expect("aes-256-gcm key");
    AeadKey(Arc::new(LessSafeKey::new(uk)))
}

pub(crate) fn seal_gcm(c: &AeadKey, nonce: &[u8; NONCE_SIZE], pt: &[u8], aad: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pt.len() + TAG_SIZE);
    out.extend_from_slice(pt);
    c.0.seal_in_place_append_tag(
        RingNonce::assume_unique_for_key(*nonce),
        Aad::from(aad),
        &mut out,
    )
    .expect("aes-gcm seal");
    out
}

pub(crate) fn open_gcm(c: &AeadKey, nonce: &[u8; NONCE_SIZE], ct: &[u8], aad: &[u8]) -> Result<Vec<u8>, Error> {
    let mut buf = ct.to_vec();
    let pt = c
        .0
        .open_in_place(
            RingNonce::assume_unique_for_key(*nonce),
            Aad::from(aad),
            &mut buf,
        )
        .map_err(|_| Error::Auth)?;
    Ok(pt.to_vec())
}

pub(crate) fn nonce_for(ctr: u64) -> [u8; NONCE_SIZE] {
    let mut n = [0u8; NONCE_SIZE];
    n[4..].copy_from_slice(&ctr.to_be_bytes());
    n
}

pub(crate) fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub(crate) fn random_u32_nonzero() -> u32 {
    loop {
        let mut b = [0u8; 4];
        OsRng.fill_bytes(&mut b);
        let v = u32::from_be_bytes(b);
        if v != 0 {
            return v;
        }
    }
}

/// Length a handshake datagram is sent at: drawn afresh, 128..=280.
pub fn handshake_size() -> usize {
    HSPAD_TO + rand::thread_rng().gen_range(0..=(HS_MAX - HSPAD_TO))
}

/// Optional fields: type[1] | length[1] | value, ended by the zero padding.
pub(crate) fn put_fields(b: &mut [u8], versions: &[u8], caps: u64) {
    b[0] = FIELD_VERSIONS;
    b[1] = versions.len() as u8;
    b[2..2 + versions.len()].copy_from_slice(versions);
    let n = 2 + versions.len();
    b[n] = FIELD_CAPS;
    b[n + 1] = 8;
    b[n + 2..n + 10].copy_from_slice(&caps.to_le_bytes());
}

pub(crate) fn parse_fields(mut b: &[u8]) -> Result<(Vec<u8>, u64), Error> {
    let mut versions = Vec::new();
    let mut caps = 0u64;
    while b.len() >= 2 && b[0] != 0 {
        let t = b[0];
        let l = b[1] as usize;
        if 2 + l > b.len() {
            return Err(Error::Malformed);
        }
        let v = &b[2..2 + l];
        match t {
            FIELD_VERSIONS => versions = v.to_vec(),
            FIELD_CAPS => {
                let mut c = [0u8; 8];
                let n = v.len().min(8);
                c[..n].copy_from_slice(&v[..n]);
                caps = u64::from_le_bytes(c);
            }
            _ => {}
        }
        b = &b[2 + l..];
    }
    Ok((versions, caps))
}

/// The 8-byte counter of a data packet: phase | path | number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packet {
    pub path: u8,
    pub upgraded: bool,
    pub number: u64,
}

pub fn parse_counter(ctr: u64) -> Packet {
    Packet {
        path: ((ctr >> PATH_SHIFT) & 0x7f) as u8,
        upgraded: ctr & (1u64 << 63) != 0,
        number: ctr & NUMBER_MASK,
    }
}

/// RFC 6479 anti-replay filter, 8128 counters (128 blocks of 64).
const REPLAY_BLOCK_BITS: u64 = 64;
const REPLAY_RING_BLOCKS: usize = 128;
const REPLAY_WINDOW_SIZE: u64 = (REPLAY_RING_BLOCKS as u64 - 1) * REPLAY_BLOCK_BITS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Accepted,
    Duplicate,
    TooOld,
}

#[derive(Debug, Clone)]
pub struct ReplayWindow {
    last: u64,
    ring: [u64; REPLAY_RING_BLOCKS],
    init: bool,
    got: u64,
}

impl Default for ReplayWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplayWindow {
    pub fn new() -> Self {
        Self {
            last: 0,
            ring: [0; REPLAY_RING_BLOCKS],
            init: false,
            got: 0,
        }
    }

    pub fn got(&self) -> u64 {
        self.got
    }

    pub fn last(&self) -> u64 {
        self.last
    }

    fn mark(&mut self, ctr: u64) {
        let blk = ((ctr / REPLAY_BLOCK_BITS) as usize) % REPLAY_RING_BLOCKS;
        self.ring[blk] |= 1u64 << (ctr % REPLAY_BLOCK_BITS);
    }

    fn verdict(&mut self, ctr: u64) -> Verdict {
        if !self.init {
            self.init = true;
            self.last = ctr;
            self.mark(ctr);
            return Verdict::Accepted;
        }
        if ctr > self.last {
            let cur = self.last / REPLAY_BLOCK_BITS;
            let next = ctr / REPLAY_BLOCK_BITS;
            let mut b = cur + 1;
            let mut n = 0usize;
            while b <= next && n < REPLAY_RING_BLOCKS {
                self.ring[(b as usize) % REPLAY_RING_BLOCKS] = 0;
                b += 1;
                n += 1;
            }
            self.last = ctr;
            self.mark(ctr);
            return Verdict::Accepted;
        }
        if self.last - ctr >= REPLAY_WINDOW_SIZE {
            return Verdict::TooOld;
        }
        let blk = ((ctr / REPLAY_BLOCK_BITS) as usize) % REPLAY_RING_BLOCKS;
        let bit = 1u64 << (ctr % REPLAY_BLOCK_BITS);
        if self.ring[blk] & bit != 0 {
            return Verdict::Duplicate;
        }
        self.ring[blk] |= bit;
        Verdict::Accepted
    }

    pub fn admit(&mut self, ctr: u64) -> Verdict {
        let v = self.verdict(ctr);
        if v == Verdict::Accepted {
            self.got += 1;
        }
        v
    }
}

/// A pair of AEADs for one direction each (`send` outbound, `recv` inbound).
#[derive(Clone)]
pub struct Keys {
    pub send: AeadKey,
    pub recv: AeadKey,
}

/// An established, keyed channel.
pub struct Session {
    id: u32,
    initiator: bool,
    version: u8,
    caps: u64,
    peer_caps: u64,
    /// The two key phases: [0] the handshake's, [1] after `upgrade`.
    phase: std::cell::RefCell<[Option<Keys>; 2]>,
    send_num: std::cell::Cell<[[u64; MAX_PATHS]; 2]>,
    windows: std::cell::RefCell<Vec<Vec<Option<ReplayWindow>>>>,
    upgraded: std::cell::Cell<bool>,
    /// What `upgrade` derives the second phase from; kept only on a session
    /// whose two ends both announced CAP_PQ.
    chain: std::cell::RefCell<Option<[u8; PSK_SIZE]>>,
}

impl Session {
    pub(crate) fn new(
        psk: &[u8; PSK_SIZE],
        dh: &[u8; 32],
        eph_c: &[u8],
        eph_s: &[u8],
        sid: u32,
        initiator: bool,
        version: u8,
        mine: u64,
        peer: u64,
    ) -> Result<Self, Error> {
        let caps = mine & peer;
        let prk = extract(psk, dh);
        let mut transcript = Vec::with_capacity(65);
        transcript.extend_from_slice(eph_c);
        transcript.extend_from_slice(eph_s);
        transcript.push(version);
        let k = directional_keys(&prk, &transcript_suffix("v0|", &transcript), initiator);
        let chain = if caps & CAP_PQ != 0 {
            // The capabilities are part of what this key says was agreed, so
            // two ends that disagree about them derive different chains.
            let mut info = b"tsubasa chain v1|".to_vec();
            info.extend_from_slice(&transcript);
            info.extend_from_slice(&caps.to_le_bytes());
            Some(expand(&prk, &info))
        } else {
            None
        };
        let mut windows = Vec::with_capacity(2);
        for _ in 0..2 {
            let mut row = Vec::with_capacity(MAX_PATHS);
            for _ in 0..MAX_PATHS {
                row.push(None);
            }
            windows.push(row);
        }
        Ok(Session {
            id: sid,
            initiator,
            version,
            caps,
            peer_caps: peer,
            phase: std::cell::RefCell::new([Some(k), None]),
            send_num: std::cell::Cell::new([[0u64; MAX_PATHS]; 2]),
            windows: std::cell::RefCell::new(windows),
            upgraded: std::cell::Cell::new(false),
            chain: std::cell::RefCell::new(chain),
        })
    }

    /// A dead placeholder session with no keys: used by `Tunnel::dead()`
    /// for recycled lane slots. `id()` is 0 and every send fails (no phase
    /// keys), so nothing can leave it.
    pub fn dead() -> Session {
        let mut windows = Vec::with_capacity(2);
        for _ in 0..2 {
            let mut row = Vec::with_capacity(MAX_PATHS);
            for _ in 0..MAX_PATHS {
                row.push(None);
            }
            windows.push(row);
        }
        Session {
            id: 0,
            initiator: true,
            version: 0,
            caps: 0,
            peer_caps: 0,
            phase: std::cell::RefCell::new([None, None]),
            send_num: std::cell::Cell::new([[0u64; MAX_PATHS]; 2]),
            windows: std::cell::RefCell::new(windows),
            upgraded: std::cell::Cell::new(true),
            chain: std::cell::RefCell::new(None),
        }
    }

    pub fn id(&self) -> u32 {
        self.id
    }
    pub fn version(&self) -> u8 {
        self.version
    }
    pub fn is_initiator(&self) -> bool {
        self.initiator
    }
    pub fn caps(&self) -> u64 {
        self.caps
    }
    pub fn peer_caps(&self) -> u64 {
        self.peer_caps
    }
    pub fn has(&self, c: u64) -> bool {
        self.caps & c == c
    }
    pub fn is_upgraded(&self) -> bool {
        self.upgraded.get()
    }

    /// Give the session its second set of keys, derived from the first
    /// handshake's chain key and a secret agreed on since (PROTOCOL.md 6).
    /// `transcript` is the public material of that exchange.
    pub fn upgrade(&self, shared: &[u8], transcript: &[u8]) -> Result<(), Error> {
        let chain = self.chain.borrow_mut().take().ok_or(Error::NoUpgrade)?;
        let prk = extract(&chain, shared);
        let h = Sha256::digest(transcript);
        let mut ctx = b"pq v1|".to_vec();
        ctx.extend_from_slice(&h);
        let k = directional_keys(&prk, &ctx, self.initiator);
        self.phase.borrow_mut()[1] = Some(k);
        self.upgraded.set(true);
        Ok(())
    }

    /// Drop the first phase's keys: for a session that starts out upgraded
    /// (the hybrid handshake), where nothing is ever sent under them.
    pub fn drop_first_phase(&self) {
        self.phase.borrow_mut()[0] = None;
    }

    fn seal_phase(&self, ph: usize, path: u8, frame: &[u8]) -> Result<Vec<u8>, Error> {
        if path as usize >= MAX_PATHS {
            return Err(Error::BadPath);
        }
        let mut nums = self.send_num.get();
        let num = nums[ph][path as usize];
        if num > NUMBER_MASK {
            return Err(Error::NumbersExhausted);
        }
        nums[ph][path as usize] = num + 1;
        self.send_num.set(nums);
        let phase = self.phase.borrow();
        let k = phase[ph].as_ref().ok_or(Error::Auth)?;
        let ctr = (if ph == 1 { 1u64 << 63 } else { 0 }) | (path as u64) << PATH_SHIFT | num;
        let mut out = Vec::with_capacity(12 + frame.len() + TAG_SIZE);
        out.extend_from_slice(&self.id.to_be_bytes());
        out.extend_from_slice(&ctr.to_be_bytes());
        let ct = seal_gcm(&k.send, &nonce_for(ctr), frame, &out[..12]);
        out.extend_from_slice(&ct);
        Ok(out)
    }

    /// Wrap an inner frame into a wire data packet on a path, under the
    /// session's current keys.
    pub fn seal_path(&self, path: u8, frame: &[u8]) -> Result<Vec<u8>, Error> {
        let ph = if self.upgraded.get() { 1 } else { 0 };
        self.seal_phase(ph, path, frame)
    }

    /// Seal under the handshake's keys whatever the session's phase: for
    /// frames a peer that has not finished the exchange must still read.
    pub fn seal_initial(&self, frame: &[u8]) -> Result<Vec<u8>, Error> {
        self.seal_phase(0, 0, frame)
    }

    pub fn seal(&self, frame: &[u8]) -> Result<Vec<u8>, Error> {
        self.seal_path(0, frame)
    }

    /// Authenticate and decrypt a wire data packet.
    pub fn open(&self, wire: &[u8]) -> Result<(Vec<u8>, Packet), Error> {
        if wire.len() < 12 + TAG_SIZE {
            return Err(Error::Short);
        }
        if u32::from_be_bytes(wire[0..4].try_into().unwrap()) != self.id {
            return Err(Error::WrongSession);
        }
        let ctr = u64::from_be_bytes(wire[4..12].try_into().unwrap());
        let pk = parse_counter(ctr);
        if pk.path as usize >= MAX_PATHS {
            return Err(Error::Auth);
        }
        let ph = if pk.upgraded { 1 } else { 0 };
        let pt = {
            let phase = self.phase.borrow();
            let k = phase[ph].as_ref().ok_or(Error::Auth)?;
            open_gcm(&k.recv, &nonce_for(ctr), &wire[12..], &wire[..12])?
        };
        let mut wins = self.windows.borrow_mut();
        let w = &mut wins[ph][pk.path as usize];
        if w.is_none() {
            *w = Some(ReplayWindow::new());
        }
        let v = w.as_mut().unwrap().admit(pk.number);
        match v {
            Verdict::Accepted => Ok((pt, pk)),
            Verdict::Duplicate => Err(Error::Replay),
            Verdict::TooOld => Err(Error::ReplayTooOld),
        }
    }
}

fn transcript_suffix(prefix: &str, transcript: &[u8]) -> Vec<u8> {
    let mut v = prefix.as_bytes().to_vec();
    v.extend_from_slice(transcript);
    v
}

fn directional_keys(prk: &[u8; PSK_SIZE], context: &[u8], initiator: bool) -> Keys {
    let mut c2s = b"tsubasa key c2s ".to_vec();
    c2s.extend_from_slice(context);
    let mut s2c = b"tsubasa key s2c ".to_vec();
    s2c.extend_from_slice(context);
    let k_c2s = expand(prk, &c2s);
    let k_s2c = expand(prk, &s2c);
    let (send_key, recv_key) = if initiator {
        (k_c2s, k_s2c)
    } else {
        (k_s2c, k_c2s)
    };
    Keys {
        send: gcm(&send_key),
        recv: gcm(&recv_key),
    }
}

// ---- Handshake: initiator (client) ---------------------------------------

pub struct Initiator {
    psk: [u8; PSK_SIZE],
    secret: StaticSecret,
    public: [u8; 32],
    min: u8,
    max: u8,
    caps: u64,
}

impl Initiator {
    pub fn new(psk: [u8; PSK_SIZE]) -> Self {
        let secret = StaticSecret::random_from_rng(OsRng);
        let public = PublicKey::from(&secret).to_bytes();
        Initiator {
            psk,
            secret,
            public,
            min: MIN_VERSION,
            max: VERSION,
            caps: CAPABILITIES,
        }
    }

    pub fn announce(&mut self, caps: u64) {
        self.caps = caps;
    }

    /// The Handshake-Init datagram to send to the server.
    pub fn hello(&self) -> Vec<u8> {
        let eph_c = self.public;
        let key = handshake_key(&self.psk, &eph_c);
        let aead = gcm(&key);
        let mut nonce = [0u8; NONCE_SIZE];
        OsRng.fill_bytes(&mut nonce);
        let size = handshake_size();
        let mut pt = vec![0u8; size - HS_INIT_HEAD - TAG_SIZE];
        pt[..8].copy_from_slice(&(now_unix() as u64).to_be_bytes());
        put_fields(&mut pt[8..], &[self.min, self.max], self.caps);
        let mut out = Vec::with_capacity(size);
        out.extend_from_slice(&[0u8; 4]);
        out.extend_from_slice(&eph_c);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&seal_gcm(&aead, &nonce, &pt, &eph_c));
        out
    }

    /// Consume the server's Handshake-Resp and return the live session.
    pub fn finish(&self, resp: &[u8]) -> Result<Session, Error> {
        if resp.len() < HS_RESP_MIN {
            return Err(Error::Short);
        }
        let eph_s = &resp[0..32];
        let nonce: [u8; NONCE_SIZE] = resp[32..44].try_into().unwrap();
        let ct = &resp[44..];
        let mut bind = Vec::with_capacity(64);
        bind.extend_from_slice(&self.public);
        bind.extend_from_slice(eph_s);
        let key = handshake_key(&self.psk, &bind);
        let aead = gcm(&key);
        let pt = open_gcm(&aead, &nonce, ct, eph_s)?;
        if pt.len() < 12 {
            return Err(Error::Malformed);
        }
        let raw_ts = u64::from_be_bytes(pt[0..8].try_into().unwrap());
        if raw_ts > i64::MAX as u64 {
            return Err(Error::Stale);
        }
        let ts = raw_ts as i64;
        let now = now_unix();
        if ts < now - MAX_SKEW_S || ts > now + MAX_SKEW_S {
            return Err(Error::Stale);
        }
        let sid = u32::from_be_bytes(pt[8..12].try_into().unwrap());
        let (versions, peer_caps) = parse_fields(&pt[12..])?;
        if sid == 0 {
            if versions.len() == 2 {
                return Err(Error::Version {
                    peer_min: versions[0], peer_max: versions[1],
                    min: self.min, max: self.max,
                });
            }
            return Err(Error::Malformed);
        }
        if versions.len() != 1 || versions[0] < self.min || versions[0] > self.max {
            return Err(Error::Version {
                peer_min: versions.first().copied().unwrap_or(0),
                peer_max: versions.last().copied().unwrap_or(0),
                min: self.min, max: self.max,
            });
        }
        let peer = PublicKey::from(*array32(eph_s)?);
        let shared = self.secret.diffie_hellman(&peer);
        Session::new(
            &self.psk,
            shared.as_bytes(),
            &self.public,
            eph_s,
            sid,
            true,
            versions[0],
            self.caps,
            peer_caps,
        )
    }
}

fn array32(b: &[u8]) -> Result<&[u8; 32], Error> {
    b.try_into().map_err(|_| Error::Malformed)
}

// ---- Handshake: responder (server) ---------------------------------------

pub struct Responder {
    pub(crate) psk: [u8; PSK_SIZE],
    pub(crate) min: u8,
    pub(crate) max: u8,
    pub(crate) caps: u64,
}

impl Responder {
    pub fn new(psk: [u8; PSK_SIZE]) -> Self {
        Responder {
            psk,
            min: MIN_VERSION,
            max: VERSION,
            caps: CAPABILITIES,
        }
    }

    pub fn announce(&mut self, caps: u64) {
        self.caps = caps;
    }

    /// Validate a Handshake-Init and return (response datagram, session).
    pub fn accept(&self, pkt: &[u8]) -> Result<(Vec<u8>, Session), Error> {
        if pkt.len() < HS_INIT_MIN {
            return Err(Error::Short);
        }
        if u32::from_be_bytes(pkt[0..4].try_into().unwrap()) != 0 {
            return Err(Error::NotInit);
        }
        let eph_c = &pkt[4..36];
        let nonce: [u8; NONCE_SIZE] = pkt[36..48].try_into().unwrap();
        let ct = &pkt[48..];
        let key = handshake_key(&self.psk, eph_c);
        let aead = gcm(&key);
        let pt = open_gcm(&aead, &nonce, ct, eph_c)?;
        if pt.len() < 8 {
            return Err(Error::Malformed);
        }
        let raw_ts = u64::from_be_bytes(pt[0..8].try_into().unwrap());
        if raw_ts > i64::MAX as u64 {
            return Err(Error::Stale);
        }
        let ts = raw_ts as i64;
        let now = now_unix();
        if ts < now - MAX_SKEW_S || ts > now + MAX_SKEW_S {
            return Err(Error::Stale);
        }
        let (versions, peer_caps) = parse_fields(&pt[8..])?;
        if versions.len() != 2 || versions[0] > versions[1] {
            return Err(Error::Malformed);
        }
        let version = versions[1].min(self.max);
        if version < versions[0] || version < self.min {
            return Err(Error::Malformed);
        }
        let secret = StaticSecret::random_from_rng(OsRng);
        let eph_s = PublicKey::from(&secret).to_bytes();
        let peer = PublicKey::from(*array32(eph_c)?);
        let shared = secret.diffie_hellman(&peer);
        let sid = random_u32_nonzero();
        let session = Session::new(
            &self.psk,
            shared.as_bytes(),
            eph_c,
            &eph_s,
            sid,
            false,
            version,
            self.caps,
            peer_caps,
        )?;
        // respond: ts | sid | fields | padding
        let size = handshake_size();
        let mut pt = vec![0u8; size - HS_RESP_HEAD - TAG_SIZE];
        pt[..8].copy_from_slice(&(now as u64).to_be_bytes());
        pt[8..12].copy_from_slice(&sid.to_be_bytes());
        put_fields(&mut pt[12..], &[version], self.caps);
        let mut nonce = [0u8; NONCE_SIZE];
        OsRng.fill_bytes(&mut nonce);
        let mut bind = Vec::with_capacity(64);
        bind.extend_from_slice(eph_c);
        bind.extend_from_slice(&eph_s);
        let key = handshake_key(&self.psk, &bind);
        let aead = gcm(&key);
        let mut resp = Vec::with_capacity(size);
        resp.extend_from_slice(&eph_s);
        resp.extend_from_slice(&nonce);
        resp.extend_from_slice(&seal_gcm(&aead, &nonce, &pt, &eph_s));
        Ok((resp, session))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn psk_is_stable() {
        // Argon2id is deterministic; just make sure the parameters run and the
        // output is 32 bytes. (64 MiB / 3 passes takes a moment.)
        let a = derive_psk(b"password");
        let b = derive_psk(b"password");
        assert_eq!(a, b);
        assert_eq!(a.len(), PSK_SIZE);
    }

    #[test]
    fn handshake_roundtrip() {
        let psk = derive_psk(b"test-password");
        let mut init = Initiator::new(psk);
        init.announce(CAP_STREAM | CAP_DATAGRAM);
        let hello = init.hello();
        assert!(hello.len() >= HSPAD_TO && hello.len() <= HS_MAX);
        assert_eq!(&hello[0..4], &[0, 0, 0, 0]);

        let mut resp = Responder::new(psk);
        resp.announce(CAPABILITIES);
        let (resp_pkt, server) = resp.accept(&hello).expect("accept");
        let client = init.finish(&resp_pkt).expect("finish");

        assert_eq!(client.id(), server.id());
        assert_eq!(client.caps(), CAP_STREAM | CAP_DATAGRAM);
        assert_eq!(client.version(), 2);

        let wire = client.seal(b"\x03").unwrap();
        let (pt, pk) = server.open(&wire).unwrap();
        assert_eq!(pt, b"\x03");
        assert_eq!(pk.path, 0);
        assert_eq!(pk.number, 0);

        let back = server.seal(b"hello").unwrap();
        let (pt2, pk2) = client.open(&back).unwrap();
        assert_eq!(pt2, b"hello");
        assert_eq!(pk2.number, 0);

        // replay refused
        assert_eq!(client.open(&back), Err(Error::Replay));
    }

    #[test]
    fn version_mismatch_names_the_ranges() {
        let psk = derive_psk(b"test-password");
        let init = Initiator::new(psk);
        let hello = init.hello();
        let eph_c = &hello[4..36];
        let secret = StaticSecret::random_from_rng(OsRng);
        let eph_s = PublicKey::from(&secret).to_bytes();
        let mut bind = Vec::new();
        bind.extend_from_slice(eph_c);
        bind.extend_from_slice(&eph_s);
        let key = handshake_key(&psk, &bind);
        let aead = gcm(&key);
        let mut nonce = [0u8; NONCE_SIZE];
        OsRng.fill_bytes(&mut nonce);
        let mut pts = vec![0u8; 12 + 14];
        pts[..8].copy_from_slice(&(now_unix() as u64).to_be_bytes());
        pts[8..12].fill(0); // sid 0: no common version, versions carry the peer's range
        put_fields(&mut pts[12..], &[1, 1], 0);
        let mut resp = Vec::new();
        resp.extend_from_slice(&eph_s);
        resp.extend_from_slice(&nonce);
        resp.extend_from_slice(&seal_gcm(&aead, &nonce, &pts, &eph_s));
        match init.finish(&resp) {
            Err(e) => assert_eq!(e, Error::Version { peer_min: 1, peer_max: 1, min: 2, max: 2 }),
            Ok(_) => panic!("a version-less reply must not open a session"),
        }
    }

    #[test]
    fn replay_window_slides() {
        let mut w = ReplayWindow::new();
        assert_eq!(w.admit(0), Verdict::Accepted);
        assert_eq!(w.admit(0), Verdict::Duplicate);
        assert_eq!(w.admit(1), Verdict::Accepted);
        assert_eq!(w.admit(5), Verdict::Accepted);
        assert_eq!(w.admit(3), Verdict::Accepted);
        assert_eq!(w.admit(3), Verdict::Duplicate);
        // a jump far ahead clears old blocks
        assert_eq!(w.admit(9000), Verdict::Accepted);
        assert_eq!(w.admit(1), Verdict::TooOld);
        assert_eq!(w.admit(9000), Verdict::Duplicate);
        assert_eq!(w.admit(8999), Verdict::Accepted);
    }
}
