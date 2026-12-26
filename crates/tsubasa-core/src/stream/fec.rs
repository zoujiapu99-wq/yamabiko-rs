//! GF(256) block coding for stream repair: `internal/fec` (block.go, gf.go and
//! the rebuild parts of fec.go).

use std::sync::OnceLock;

pub const SYM_LEN_HDR: usize = 2;

struct Gf {
    exp: [u8; 512],
    log: [u8; 256],
}

fn gf() -> &'static Gf {
    static GF: OnceLock<Gf> = OnceLock::new();
    GF.get_or_init(|| {
        let mut exp = [0u8; 512];
        let mut log = [0u8; 256];
        let mut x: u32 = 1;
        for i in 0..255 {
            exp[i] = x as u8;
            log[x as usize] = i as u8;
            x <<= 1;
            if x & 0x100 != 0 {
                x ^= 0x11d;
            }
        }
        for i in 255..512 {
            exp[i] = exp[i - 255];
        }
        Gf { exp, log }
    })
}

/// All 255 multiplication tables, one per non-zero coefficient: 64 KiB, built
/// once. A table lookup per byte replaces the branch, log and exp lookup of
/// the scalar path; repairs and rebuilds are the RPC's hottest byte loops.
#[cfg(not(target_arch = "aarch64"))]
fn mul_tables() -> &'static [u8] {
    static T: OnceLock<Vec<u8>> = OnceLock::new();
    T.get_or_init(|| {
        let g = gf();
        let mut t = vec![0u8; 256 * 256];
        for c in 1..=255u16 {
            for x in 1..=255u16 {
                let v = g.exp[g.log[c as usize] as usize + g.log[x as usize] as usize];
                t[(c as usize) << 8 | x as usize] = v;
            }
        }
        t
    })
}

#[inline]
pub fn gmul(a: u8, b: u8) -> u8 {
    if a == 0 || b == 0 {
        return 0;
    }
    let g = gf();
    g.exp[g.log[a as usize] as usize + g.log[b as usize] as usize]
}

#[inline]
pub fn ginv(a: u8) -> u8 {
    let g = gf();
    g.exp[255 - g.log[a as usize] as usize]
}

/// The same tables split into low/high nibble lookups (32 bytes per
/// coefficient): 16 bytes of c×0..15 and 16 of c×(0..15<<4). One 16-byte
/// SIMD lookup gives a whole block's product without branches.
fn nibble_tables() -> &'static [u8] {
    static T: OnceLock<Vec<u8>> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = vec![0u8; 256 * 32];
        for c in 1..=255u16 {
            for x in 0..16u16 {
                t[(c as usize) * 32 + x as usize] = gmul(c as u8, x as u8);
                t[(c as usize) * 32 + 16 + x as usize] =
                    gmul(c as u8, (x as u8) << 4);
            }
        }
        t
    })
}

#[cfg(target_arch = "aarch64")]
#[inline]
unsafe fn add_mul_neon(dst: *mut u8, src: *const u8, n: usize, c: u8) {
    use core::arch::aarch64::*;
    let t = nibble_tables();
    let tp = t.as_ptr().add((c as usize) * 32);
    let lo_t = vld1q_u8(tp);
    let hi_t = vld1q_u8(tp.add(16));
    let mask = vdupq_n_u8(0x0f);
    let mut i = 0usize;
    // Upstream 301.01: two independent 16-byte runs per turn, so the
    // processor can overlap the table lookups and XORs.
    while i + 32 <= n {
        let d0 = vld1q_u8(dst.add(i));
        let s0 = vld1q_u8(src.add(i));
        let d1 = vld1q_u8(dst.add(i + 16));
        let s1 = vld1q_u8(src.add(i + 16));
        let lo0 = vqtbl1q_u8(lo_t, vandq_u8(s0, mask));
        let hi0 = vqtbl1q_u8(hi_t, vshrq_n_u8::<4>(s0));
        let lo1 = vqtbl1q_u8(lo_t, vandq_u8(s1, mask));
        let hi1 = vqtbl1q_u8(hi_t, vshrq_n_u8::<4>(s1));
        vst1q_u8(dst.add(i), veorq_u8(d0, veorq_u8(lo0, hi0)));
        vst1q_u8(dst.add(i + 16), veorq_u8(d1, veorq_u8(lo1, hi1)));
        i += 32;
    }
    while i + 16 <= n {
        let d = vld1q_u8(dst.add(i));
        let s = vld1q_u8(src.add(i));
        let lo = vqtbl1q_u8(lo_t, vandq_u8(s, mask));
        let hi = vqtbl1q_u8(hi_t, vshrq_n_u8::<4>(s));
        vst1q_u8(dst.add(i), veorq_u8(d, veorq_u8(lo, hi)));
        i += 16;
    }
    while i < n {
        *dst.add(i) ^= gmul(*src.add(i), c);
        i += 1;
    }
}

#[cfg(target_arch = "aarch64")]
#[inline]
unsafe fn scale_neon(v: *mut u8, n: usize, c: u8) {
    use core::arch::aarch64::*;
    let t = nibble_tables();
    let tp = t.as_ptr().add((c as usize) * 32);
    let lo_t = vld1q_u8(tp);
    let hi_t = vld1q_u8(tp.add(16));
    let mask = vdupq_n_u8(0x0f);
    let mut i = 0usize;
    while i + 32 <= n {
        let s0 = vld1q_u8(v.add(i));
        let s1 = vld1q_u8(v.add(i + 16));
        let lo0 = vqtbl1q_u8(lo_t, vandq_u8(s0, mask));
        let hi0 = vqtbl1q_u8(hi_t, vshrq_n_u8::<4>(s0));
        let lo1 = vqtbl1q_u8(lo_t, vandq_u8(s1, mask));
        let hi1 = vqtbl1q_u8(hi_t, vshrq_n_u8::<4>(s1));
        vst1q_u8(v.add(i), veorq_u8(lo0, hi0));
        vst1q_u8(v.add(i + 16), veorq_u8(lo1, hi1));
        i += 32;
    }
    while i + 16 <= n {
        let s = vld1q_u8(v.add(i));
        let lo = vqtbl1q_u8(lo_t, vandq_u8(s, mask));
        let hi = vqtbl1q_u8(hi_t, vshrq_n_u8::<4>(s));
        vst1q_u8(v.add(i), veorq_u8(lo, hi));
        i += 16;
    }
    while i < n {
        *v.add(i) = gmul(*v.add(i), c);
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
#[inline]
unsafe fn add_mul_ssse3(dst: *mut u8, src: *const u8, n: usize, c: u8) {
    use core::arch::x86_64::*;
    let t = nibble_tables();
    let tp = t.as_ptr().add((c as usize) * 32);
    let lo_t = _mm_loadu_si128(tp as *const __m128i);
    let hi_t = _mm_loadu_si128(tp.add(16) as *const __m128i);
    let mask = _mm_set1_epi8(0x0f);
    let mut i = 0usize;
    while i + 16 <= n {
        let d = _mm_loadu_si128(dst.add(i) as *const __m128i);
        let s = _mm_loadu_si128(src.add(i) as *const __m128i);
        let lo = _mm_shuffle_epi8(lo_t, _mm_and_si128(s, mask));
        let hi = _mm_shuffle_epi8(
            hi_t,
            _mm_and_si128(_mm_srli_epi16(s, 4), mask),
        );
        let r = _mm_xor_si128(d, _mm_xor_si128(lo, hi));
        _mm_storeu_si128(dst.add(i) as *mut __m128i, r);
        i += 16;
    }
    while i < n {
        *dst.add(i) ^= gmul(*src.add(i), c);
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
#[inline]
unsafe fn scale_ssse3(v: *mut u8, n: usize, c: u8) {
    use core::arch::x86_64::*;
    let t = nibble_tables();
    let tp = t.as_ptr().add((c as usize) * 32);
    let lo_t = _mm_loadu_si128(tp as *const __m128i);
    let hi_t = _mm_loadu_si128(tp.add(16) as *const __m128i);
    let mask = _mm_set1_epi8(0x0f);
    let mut i = 0usize;
    while i + 16 <= n {
        let s = _mm_loadu_si128(v.add(i) as *const __m128i);
        let lo = _mm_shuffle_epi8(lo_t, _mm_and_si128(s, mask));
        let hi = _mm_shuffle_epi8(
            hi_t,
            _mm_and_si128(_mm_srli_epi16(s, 4), mask),
        );
        _mm_storeu_si128(v.add(i) as *mut __m128i, _mm_xor_si128(lo, hi));
        i += 16;
    }
    while i < n {
        *v.add(i) = gmul(*v.add(i), c);
        i += 1;
    }
}

pub fn add_mul(dst: &mut [u8], src: &[u8], c: u8) {
    if c == 0 {
        return;
    }
    let n = dst.len().min(src.len());
    if c == 1 {
        for i in 0..n {
            dst[i] ^= src[i];
        }
        return;
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        add_mul_neon(dst.as_mut_ptr(), src.as_ptr(), n, c);
        return;
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("ssse3") {
            unsafe {
                add_mul_ssse3(dst.as_mut_ptr(), src.as_ptr(), n, c);
            }
            return;
        }
        let table = &mul_tables()[(c as usize) << 8..((c as usize) << 8) + 256];
        for i in 0..n {
            dst[i] ^= table[src[i] as usize];
        }
    }
}

pub fn scale(v: &mut [u8], c: u8) {
    if c == 1 {
        return;
    }
    if c == 0 {
        for x in v.iter_mut() {
            *x = 0;
        }
        return;
    }
    #[cfg(target_arch = "aarch64")]
    unsafe {
        scale_neon(v.as_mut_ptr(), v.len(), c);
        return;
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        #[cfg(target_arch = "x86_64")]
        if std::is_x86_feature_detected!("ssse3") {
            unsafe {
                scale_ssse3(v.as_mut_ptr(), v.len(), c);
            }
            return;
        }
        let table = &mul_tables()[(c as usize) << 8..((c as usize) << 8) + 256];
        for x in v.iter_mut() {
            *x = table[*x as usize];
        }
    }
}

pub fn gen_coeffs_mixed(seed: u32, n: usize) -> Vec<u8> {
    let mut x: u64 = (seed as u64).wrapping_mul(0x9e3779b97f4a7c15);
    let mut out = vec![0u8; n];
    let mut i = 0;
    while i < n {
        x = x.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = x;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^= z >> 31;
        for j in 0..8 {
            if i + j < n {
                let mut c = (z >> (8 * j)) as u8;
                if c == 0 {
                    c = 1;
                }
                out[i + j] = c;
            }
        }
        i += 8;
    }
    out
}

pub fn repair_seed(gen: u32, r: i32) -> u32 {
    let mut z: u64 = ((gen as u64) << 32) | (r as u32 as u64);
    z = (z ^ (z >> 33)).wrapping_mul(0xff51afd7ed558ccd);
    z = (z ^ (z >> 33)).wrapping_mul(0xc4ceb9fe1a85ec53);
    z ^= z >> 33;
    z as u32
}

pub fn symbol_size(src: &[Vec<u8>]) -> usize {
    let mut e = 0usize;
    for s in src {
        e = e.max(s.len() + SYM_LEN_HDR);
    }
    e
}

pub struct Block {
    k: usize,
    e: usize,
    syms: Vec<u8>,
}

impl Block {
    pub fn new(src: &[Vec<u8>]) -> Block {
        let e = symbol_size(src);
        let mut syms = vec![0u8; src.len() * e];
        for (i, s) in src.iter().enumerate() {
            let sym = &mut syms[i * e..(i + 1) * e];
            sym[..SYM_LEN_HDR].copy_from_slice(&(s.len() as u16).to_be_bytes());
            sym[SYM_LEN_HDR..SYM_LEN_HDR + s.len()].copy_from_slice(s);
        }
        Block {
            k: src.len(),
            e,
            syms,
        }
    }
    pub fn k(&self) -> usize {
        self.k
    }
    pub fn e(&self) -> usize {
        self.e
    }
    pub fn repair(&self, r: i32) -> (u32, Vec<u8>) {
        let seed = repair_seed(0, r);
        let coeffs = gen_coeffs_mixed(seed, self.k);
        let mut coded = vec![0u8; self.e];
        for i in 0..self.k {
            add_mul(&mut coded, &self.syms[i * self.e..(i + 1) * self.e], coeffs[i]);
        }
        (seed, coded)
    }
}

#[derive(Debug, Clone)]
pub struct Repair {
    pub seed: u32,
    pub coded: Vec<u8>,
}

struct RepairRow<'a> {
    seed: u32,
    coded: &'a [u8],
}

/// Fill in what is missing among `have` from `repairs`; returns the filled
/// vector, or None if the repairs do not determine it.
pub fn rebuild(have: &[Option<Vec<u8>>], repairs: &[Repair], e: usize) -> Option<Vec<Option<Vec<u8>>>> {
    let missing: Vec<usize> = have
        .iter()
        .enumerate()
        .filter(|(_, p)| p.is_none())
        .map(|(i, _)| i)
        .collect();
    let m = missing.len();
    if m == 0 || repairs.len() < m {
        return None;
    }
    let rows: Vec<RepairRow> = repairs
        .iter()
        .map(|r| RepairRow {
            seed: r.seed,
            coded: &r.coded,
        })
        .collect();
    let mut picked: Vec<&RepairRow> = Vec::new();
    let mut a: Vec<Vec<u8>> = Vec::new();
    let mut basis: Vec<Vec<u8>> = Vec::new();
    let mut lead: Vec<usize> = Vec::new();
    for rp in &rows {
        if rp.coded.len() != e {
            continue;
        }
        let c = gen_coeffs_mixed(rp.seed, have.len());
        let mut row = vec![0u8; m];
        for (t, &i) in missing.iter().enumerate() {
            row[t] = c[i];
        }
        let mut red = row.clone();
        for (j, br) in basis.iter().enumerate() {
            let f = red[lead[j]];
            if f != 0 {
                add_mul(&mut red, br, f);
            }
        }
        let mut col: Option<usize> = None;
        for (t, &v) in red.iter().enumerate() {
            if v != 0 {
                col = Some(t);
                break;
            }
        }
        let col = match col {
            Some(c) => c,
            None => continue,
        };
        let diag = red[col];
        scale(&mut red, ginv(diag));
        basis.push(red);
        lead.push(col);
        picked.push(rp);
        a.push(row);
        if picked.len() == m {
            break;
        }
    }
    if picked.len() < m {
        return None;
    }
    let mut b: Vec<Vec<u8>> = vec![vec![0u8; e]; m];
    for (j, rp) in picked.iter().enumerate() {
        let c = gen_coeffs_mixed(rp.seed, have.len());
        let mut rhs = rp.coded.to_vec();
        for (i, p) in have.iter().enumerate() {
            let f = c[i];
            if p.is_none() || f == 0 {
                continue;
            }
            let p = p.as_ref().unwrap();
            let hdr = (p.len() as u16).to_be_bytes();
            add_mul(&mut rhs[..SYM_LEN_HDR], &hdr, f);
            let n = p.len().min(e - SYM_LEN_HDR);
            if n > 0 {
                add_mul(&mut rhs[SYM_LEN_HDR..SYM_LEN_HDR + n], &p[..n], f);
            }
        }
        b[j] = rhs;
    }
    for col in 0..m {
        let mut sel = col;
        while a[sel][col] == 0 {
            sel += 1;
        }
        a.swap(col, sel);
        b.swap(col, sel);
        let inv = ginv(a[col][col]);
        scale(&mut a[col], inv);
        scale(&mut b[col], inv);
        let acol = a[col].clone();
        let bcol = b[col].clone();
        for i in 0..a.len() {
            if i != col {
                let f = a[i][col];
                if f != 0 {
                    add_mul(&mut a[i], &acol, f);
                    add_mul(&mut b[i], &bcol, f);
                }
            }
        }
    }
    let mut out = have.to_vec();
    for (t, &i) in missing.iter().enumerate() {
        let n = u16::from_be_bytes([b[t][0], b[t][1]]) as usize;
        if SYM_LEN_HDR + n > b[t].len() {
            return None;
        }
        out[i] = Some(b[t][SYM_LEN_HDR..SYM_LEN_HDR + n].to_vec());
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_go_vectors() {
        // From the Go internal/fec test: identical seeds and coded symbols.
        let src: Vec<Vec<u8>> = vec![b"abc".to_vec(), b"defg".to_vec(), b"hijkl".to_vec()];
        let b = Block::new(&src);
        assert_eq!((b.k(), b.e()), (3, 7));
        let (s0, c0) = b.repair(0);
        assert_eq!(s0, 0x00000000);
        assert_eq!(hex(&c0), "0096b98547b708");
        let (s1, c1) = b.repair(1);
        assert_eq!(s1, 0x34c2cb2c);
        assert_eq!(hex(&c1), "005b5ed7780e2c");
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{:02x}", x)).collect()
    }

    #[test]
    fn simd_mul_matches_gmul_for_all_tails() {
        let mut seed: u32 = 7;
        for c in [2u8, 3, 17, 128, 255] {
            for n in 0..130usize {
                let mut src = Vec::with_capacity(n);
                let mut dst = Vec::with_capacity(n);
                for _ in 0..n {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    src.push((seed >> 24) as u8);
                    dst.push((seed >> 16) as u8);
                }
                let want_dst: Vec<u8> = dst
                    .iter()
                    .zip(&src)
                    .map(|(&d, &s)| d ^ gmul(s, c))
                    .collect();
                add_mul(&mut dst, &src, c);
                assert_eq!(dst, want_dst, "add_mul c={c} n={n}");
                let want_scale: Vec<u8> =
                    src.iter().map(|&s| gmul(s, c)).collect();
                let mut scaled = src.clone();
                scale(&mut scaled, c);
                assert_eq!(scaled, want_scale, "scale c={c} n={n}");
            }
        }
    }

    #[test]
    fn rebuild_fills_missing() {
        let src: Vec<Vec<u8>> = (0..10).map(|i| vec![i as u8; 50 + i * 3]).collect();
        let blk = Block::new(&src);
        let repairs: Vec<Repair> = (0..3)
            .map(|r| {
                let (seed, coded) = blk.repair(r);
                Repair { seed, coded }
            })
            .collect();
        // lose three packets: 1, 4, 7
        let mut have: Vec<Option<Vec<u8>>> = src.iter().map(|s| Some(s.clone())).collect();
        for i in [1usize, 4, 7] {
            have[i] = None;
        }
        let filled = rebuild(&have, &repairs, blk.e()).expect("rebuild");
        for i in [1usize, 4, 7] {
            assert_eq!(filled[i].as_ref().unwrap(), &src[i]);
        }
    }
}
