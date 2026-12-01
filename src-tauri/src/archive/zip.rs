//! Zip minimal sans dépendance (J21) : écriture Deflate (LZ77, codes de
//! Huffman dynamiques, RFC 1951 §3.2.7) ou stockée, lecture Deflate complète
//! (blocs stockés, fixes et dynamiques), CRC-32, horodatage étendu (`UT`,
//! 0x5455). Pas de Zip64 : une entrée ou une archive de 4 Gio et plus, ou
//! plus de 65 534 entrées, est refusée.
//!
//! Pourquoi pas une crate (`zip`, `flate2`) : `Cargo.toml` et `Cargo.lock`
//! font partie de l'empreinte de l'hôte de sessions (`HOST_FILES` de
//! `build.rs`) ; une dépendance de plus changerait `host_fp` et forcerait
//! le repli (arrêt puis `--resume`) à la mise à jour suivante. Le format est
//! standard : l'Explorateur, `tar.exe` et `Expand-Archive` le lisent (test
//! `explorer_compatible`). Chaque archive est relue et vérifiée (CRC-32 et
//! SHA-256) par [`read_zip`] avant la suppression des originaux.

use std::io;

// --- CRC-32 (polynôme 0xEDB88320) ---

fn crc_table() -> &'static [u32; 256] {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *slot = c;
        }
        t
    })
}

/// CRC-32 de `data` (celui du zip et de gzip).
pub fn crc32(data: &[u8]) -> u32 {
    let t = crc_table();
    let mut c = 0xFFFF_FFFFu32;
    for b in data {
        c = t[((c ^ u32::from(*b)) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFF
}

// --- Tables de Deflate ---

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

// --- Compression ---

struct BitWriter {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}

impl BitWriter {
    fn new(cap: usize) -> Self {
        BitWriter {
            out: Vec::with_capacity(cap),
            acc: 0,
            n: 0,
        }
    }

    /// `n` bits de `v`, poids faible d'abord.
    fn bits(&mut self, v: u32, n: u32) {
        self.acc |= u64::from(v) << self.n;
        self.n += n;
        while self.n >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.n > 0 {
            self.out.push(self.acc as u8);
        }
        self.out
    }
}

/// Symbole de longueur (257..=285) et rang dans `LEN_BASE`.
fn len_index(len: usize) -> usize {
    LEN_BASE
        .iter()
        .rposition(|b| usize::from(*b) <= len)
        .unwrap()
}

fn dist_index(dist: usize) -> usize {
    DIST_BASE
        .iter()
        .rposition(|b| usize::from(*b) <= dist)
        .unwrap()
}

/// Longueurs de Huffman (au plus `max_bits`) des fréquences `freq`. Arbre
/// trop profond : fréquences divisées par deux (au moins 1) et reprise.
fn huff_lengths(freq: &[u32], max_bits: u8) -> Vec<u8> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    let mut f: Vec<u64> = freq.iter().map(|x| u64::from(*x)).collect();
    loop {
        let mut lens = vec![0u8; f.len()];
        let used: Vec<usize> = (0..f.len()).filter(|&s| f[s] > 0).collect();
        match used.len() {
            0 => return lens,
            1 => {
                lens[used[0]] = 1;
                return lens;
            }
            _ => {}
        }
        // Nœuds : feuilles puis nœuds internes ; `parent` de chacun.
        let mut parent: Vec<usize> = vec![usize::MAX; used.len()];
        let mut heap: BinaryHeap<Reverse<(u64, usize)>> = used
            .iter()
            .enumerate()
            .map(|(i, &s)| Reverse((f[s], i)))
            .collect();
        while heap.len() > 1 {
            let Reverse((wa, a)) = heap.pop().unwrap();
            let Reverse((wb, b)) = heap.pop().unwrap();
            let n = parent.len();
            parent.push(usize::MAX);
            parent[a] = n;
            parent[b] = n;
            heap.push(Reverse((wa + wb, n)));
        }
        let mut ok = true;
        for (i, &s) in used.iter().enumerate() {
            let mut d = 0u32;
            let mut x = i;
            while parent[x] != usize::MAX {
                x = parent[x];
                d += 1;
            }
            if d > u32::from(max_bits) {
                ok = false;
                break;
            }
            lens[s] = d as u8;
        }
        if ok {
            return lens;
        }
        for x in f.iter_mut().filter(|x| **x > 0) {
            *x = (*x).div_ceil(2);
        }
    }
}

/// Codes canoniques (RFC 1951 §3.2.2), déjà inversés pour l'écriture
/// poids faible d'abord : (code, longueur).
fn canonical(lens: &[u8]) -> Vec<(u32, u32)> {
    let mut count = [0u32; 16];
    for l in lens {
        count[usize::from(*l)] += 1;
    }
    count[0] = 0;
    let mut next = [0u32; 16];
    let mut code = 0;
    for b in 1..16 {
        code = (code + count[b - 1]) << 1;
        next[b] = code;
    }
    lens.iter()
        .map(|&l| {
            if l == 0 {
                return (0, 0);
            }
            let c = next[usize::from(l)];
            next[usize::from(l)] += 1;
            let mut r = 0;
            for i in 0..u32::from(l) {
                r |= ((c >> i) & 1) << (u32::from(l) - 1 - i);
            }
            (r, u32::from(l))
        })
        .collect()
}

/// Un symbole LZ77 : littéral (`dist == 0`, `len` = octet) ou copie.
#[derive(Clone, Copy)]
struct Token {
    len: u16,
    dist: u16,
}

/// Écrit un bloc à codes de Huffman dynamiques (RFC 1951 §3.2.7).
fn write_block(w: &mut BitWriter, tokens: &[Token], last: bool) {
    let mut lf = vec![0u32; 286];
    let mut df = vec![0u32; 30];
    for t in tokens {
        if t.dist == 0 {
            lf[usize::from(t.len)] += 1;
        } else {
            lf[257 + len_index(usize::from(t.len))] += 1;
            df[dist_index(usize::from(t.dist))] += 1;
        }
    }
    lf[256] = 1;
    let ll = huff_lengths(&lf, 15);
    let mut dl = huff_lengths(&df, 15);
    if dl.iter().all(|l| *l == 0) {
        dl[0] = 1; // aucune distance : un code d'un bit, jamais utilisé
    }
    let nlit = 257.max(ll.iter().rposition(|l| *l != 0).map_or(0, |p| p + 1));
    let ndist = 1.max(dl.iter().rposition(|l| *l != 0).map_or(0, |p| p + 1));
    // Longueurs concaténées, codées en plages (16, 17, 18).
    let all: Vec<u8> = ll[..nlit].iter().chain(&dl[..ndist]).copied().collect();
    let mut rle: Vec<(u8, u8)> = Vec::new(); // (symbole, bits supplémentaires)
    let mut i = 0;
    while i < all.len() {
        let v = all[i];
        let mut run = 1;
        while i + run < all.len() && all[i + run] == v {
            run += 1;
        }
        let mut left = run;
        if v == 0 {
            while left >= 11 {
                let n = left.min(138);
                rle.push((18, (n - 11) as u8));
                left -= n;
            }
            if left >= 3 {
                rle.push((17, (left - 3) as u8));
                left = 0;
            }
        } else {
            rle.push((v, 0));
            left -= 1;
            while left >= 3 {
                let n = left.min(6);
                rle.push((16, (n - 3) as u8));
                left -= n;
            }
        }
        for _ in 0..left {
            rle.push((v, 0));
        }
        i += run;
    }
    let mut cf = vec![0u32; 19];
    for (s, _) in &rle {
        cf[usize::from(*s)] += 1;
    }
    let cl = huff_lengths(&cf, 7);
    const ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let ncl = 4.max(ORDER.iter().rposition(|&o| cl[o] != 0).map_or(0, |p| p + 1));
    let cc = canonical(&cl);
    let lc = canonical(&ll);
    let dc = canonical(&dl);

    w.bits(u32::from(last), 1);
    w.bits(2, 2); // BTYPE = 10
    w.bits((nlit - 257) as u32, 5);
    w.bits((ndist - 1) as u32, 5);
    w.bits((ncl - 4) as u32, 4);
    for o in ORDER.iter().take(ncl) {
        w.bits(u32::from(cl[*o]), 3);
    }
    for (s, x) in &rle {
        let (c, n) = cc[usize::from(*s)];
        w.bits(c, n);
        match s {
            16 => w.bits(u32::from(*x), 2),
            17 => w.bits(u32::from(*x), 3),
            18 => w.bits(u32::from(*x), 7),
            _ => {}
        }
    }
    for t in tokens {
        if t.dist == 0 {
            let (c, n) = lc[usize::from(t.len)];
            w.bits(c, n);
        } else {
            let len = usize::from(t.len);
            let li = len_index(len);
            let (c, n) = lc[257 + li];
            w.bits(c, n);
            w.bits(
                (len - usize::from(LEN_BASE[li])) as u32,
                u32::from(LEN_EXTRA[li]),
            );
            let dist = usize::from(t.dist);
            let di = dist_index(dist);
            let (c, n) = dc[di];
            w.bits(c, n);
            w.bits(
                (dist - usize::from(DIST_BASE[di])) as u32,
                u32::from(DIST_EXTRA[di]),
            );
        }
    }
    let (c, n) = lc[256];
    w.bits(c, n);
}

const WINDOW: usize = 32 * 1024;
const HASH_BITS: u32 = 15;
const MAX_CHAIN: usize = 48;
const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 258;
/// Symboles par bloc (une table de Huffman par bloc).
const BLOCK_TOKENS: usize = 1 << 16;

fn hash3(d: &[u8], i: usize) -> usize {
    let v = u32::from(d[i]) | (u32::from(d[i + 1]) << 8) | (u32::from(d[i + 2]) << 16);
    (v.wrapping_mul(0x9E37_79B1) >> (32 - HASH_BITS)) as usize
}

/// Flux Deflate brut (sans en-tête zlib) de `data` : correspondances LZ77
/// par chaînes de hachage, blocs à codes de Huffman dynamiques.
pub fn deflate(data: &[u8]) -> Vec<u8> {
    let mut w = BitWriter::new(data.len() / 3 + 16);
    let mut tokens: Vec<Token> = Vec::with_capacity(BLOCK_TOKENS);
    let mut head = vec![usize::MAX; 1 << HASH_BITS];
    let mut prev = vec![usize::MAX; WINDOW];
    let insert = |head: &mut Vec<usize>, prev: &mut Vec<usize>, i: usize| {
        if i + MIN_MATCH <= data.len() {
            let h = hash3(data, i);
            prev[i % WINDOW] = head[h];
            head[h] = i;
        }
    };
    let mut i = 0;
    while i < data.len() {
        let mut best_len = 0;
        let mut best_dist = 0;
        if i + MIN_MATCH <= data.len() {
            let max = (data.len() - i).min(MAX_MATCH);
            let mut cand = head[hash3(data, i)];
            let mut chain = 0;
            while cand != usize::MAX && chain < MAX_CHAIN && cand < i && i - cand <= WINDOW {
                if data[cand + best_len.min(max - 1)] == data[i + best_len.min(max - 1)] {
                    let mut l = 0;
                    while l < max && data[cand + l] == data[i + l] {
                        l += 1;
                    }
                    if l > best_len {
                        best_len = l;
                        best_dist = i - cand;
                        if l == max {
                            break;
                        }
                    }
                }
                let next = prev[cand % WINDOW];
                if next == usize::MAX || next >= cand {
                    break;
                }
                cand = next;
                chain += 1;
            }
        }
        if best_len >= MIN_MATCH {
            tokens.push(Token {
                len: best_len as u16,
                dist: best_dist as u16,
            });
            for k in i..i + best_len {
                insert(&mut head, &mut prev, k);
            }
            i += best_len;
        } else {
            tokens.push(Token {
                len: u16::from(data[i]),
                dist: 0,
            });
            insert(&mut head, &mut prev, i);
            i += 1;
        }
        if tokens.len() == BLOCK_TOKENS && i < data.len() {
            write_block(&mut w, &tokens, false);
            tokens.clear();
        }
    }
    write_block(&mut w, &tokens, true);
    w.finish()
}

// --- Décompression ---

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("zip : {msg}"))
}

struct BitReader<'a> {
    d: &'a [u8],
    pos: usize,
    acc: u64,
    n: u32,
}

impl<'a> BitReader<'a> {
    fn need(&mut self, n: u32) -> io::Result<()> {
        while self.n < n {
            let b = *self.d.get(self.pos).ok_or_else(|| bad("flux tronqué"))?;
            self.pos += 1;
            self.acc |= u64::from(b) << self.n;
            self.n += 8;
        }
        Ok(())
    }

    fn bits(&mut self, n: u32) -> io::Result<u32> {
        if n == 0 {
            return Ok(0);
        }
        self.need(n)?;
        let v = (self.acc & ((1u64 << n) - 1)) as u32;
        self.acc >>= n;
        self.n -= n;
        Ok(v)
    }

    fn align(&mut self) {
        let r = self.n % 8;
        self.acc >>= r;
        self.n -= r;
    }
}

/// Table de Huffman canonique (méthode de `puff.c`).
struct Huffman {
    count: [u16; 16],
    symbol: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> io::Result<Self> {
        let mut count = [0u16; 16];
        for l in lengths {
            count[usize::from(*l)] += 1;
        }
        count[0] = 0;
        let mut left: i32 = 1;
        for c in &count[1..] {
            left = (left << 1) - i32::from(*c);
            if left < 0 {
                return Err(bad("table de Huffman sur-souscrite"));
            }
        }
        let mut offs = [0u16; 16];
        for l in 1..15 {
            offs[l + 1] = offs[l] + count[l];
        }
        let mut symbol = vec![0u16; lengths.len()];
        for (s, l) in lengths.iter().enumerate() {
            if *l != 0 {
                symbol[usize::from(offs[usize::from(*l)])] = s as u16;
                offs[usize::from(*l)] += 1;
            }
        }
        Ok(Huffman { count, symbol })
    }

    fn decode(&self, r: &mut BitReader) -> io::Result<u16> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= r.bits(1)? as i32;
            let count = i32::from(self.count[len]);
            if code - count < first {
                return Ok(self.symbol[(index + (code - first)) as usize]);
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err(bad("code de Huffman invalide"))
    }
}

fn inflate_codes(
    r: &mut BitReader,
    out: &mut Vec<u8>,
    lit: &Huffman,
    dist: &Huffman,
    limit: usize,
) -> io::Result<()> {
    loop {
        let sym = lit.decode(r)?;
        match sym {
            0..=255 => out.push(sym as u8),
            256 => return Ok(()),
            _ => {
                let li = usize::from(sym - 257);
                if li >= 29 {
                    return Err(bad("longueur invalide"));
                }
                let len = usize::from(LEN_BASE[li]) + r.bits(u32::from(LEN_EXTRA[li]))? as usize;
                let di = usize::from(dist.decode(r)?);
                if di >= 30 {
                    return Err(bad("distance invalide"));
                }
                let d = usize::from(DIST_BASE[di]) + r.bits(u32::from(DIST_EXTRA[di]))? as usize;
                if d > out.len() {
                    return Err(bad("distance trop loin"));
                }
                let start = out.len() - d;
                for k in 0..len {
                    out.push(out[start + k]);
                }
            }
        }
        if out.len() > limit {
            return Err(bad("données plus longues qu'annoncé"));
        }
    }
}

/// Décompresse un flux Deflate brut. `limit` : taille attendue (garde contre
/// une archive qui gonflerait sans fin).
pub fn inflate(data: &[u8], limit: usize) -> io::Result<Vec<u8>> {
    let mut r = BitReader {
        d: data,
        pos: 0,
        acc: 0,
        n: 0,
    };
    let mut out = Vec::with_capacity(limit.min(1 << 28));
    loop {
        let last = r.bits(1)?;
        match r.bits(2)? {
            0 => {
                r.align();
                let len = r.bits(16)?;
                let nlen = r.bits(16)?;
                if len != !nlen & 0xFFFF {
                    return Err(bad("bloc stocké invalide"));
                }
                for _ in 0..len {
                    out.push(r.bits(8)? as u8);
                }
            }
            1 => {
                let mut l = [0u8; 288];
                l[..144].fill(8);
                l[144..256].fill(9);
                l[256..280].fill(7);
                l[280..].fill(8);
                let lit = Huffman::new(&l)?;
                let dist = Huffman::new(&[5u8; 30])?;
                inflate_codes(&mut r, &mut out, &lit, &dist, limit)?;
            }
            2 => {
                let nlen = r.bits(5)? as usize + 257;
                let ndist = r.bits(5)? as usize + 1;
                let ncode = r.bits(4)? as usize + 4;
                if nlen > 286 || ndist > 30 {
                    return Err(bad("en-tête dynamique invalide"));
                }
                const ORDER: [usize; 19] = [
                    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
                ];
                let mut cl = [0u8; 19];
                for o in ORDER.iter().take(ncode) {
                    cl[*o] = r.bits(3)? as u8;
                }
                let clh = Huffman::new(&cl)?;
                let mut lens = vec![0u8; nlen + ndist];
                let mut i = 0;
                while i < nlen + ndist {
                    let sym = clh.decode(&mut r)?;
                    let (val, rep) = match sym {
                        0..=15 => (sym as u8, 1),
                        16 => {
                            if i == 0 {
                                return Err(bad("répétition sans longueur"));
                            }
                            (lens[i - 1], 3 + r.bits(2)? as usize)
                        }
                        17 => (0, 3 + r.bits(3)? as usize),
                        _ => (0, 11 + r.bits(7)? as usize),
                    };
                    if i + rep > nlen + ndist {
                        return Err(bad("trop de longueurs"));
                    }
                    lens[i..i + rep].fill(val);
                    i += rep;
                }
                let lit = Huffman::new(&lens[..nlen])?;
                let dist = Huffman::new(&lens[nlen..])?;
                inflate_codes(&mut r, &mut out, &lit, &dist, limit)?;
            }
            _ => return Err(bad("type de bloc invalide")),
        }
        if out.len() > limit {
            return Err(bad("données plus longues qu'annoncé"));
        }
        if last == 1 {
            return Ok(out);
        }
    }
}

// --- Conteneur zip ---

/// Une entrée à écrire.
pub struct ZipInput<'a> {
    /// Nom dans l'archive (séparateur `/`).
    pub name: &'a str,
    pub data: &'a [u8],
    /// Date de modification (secondes Unix) : champ DOS et champ `UT`.
    pub mtime_secs: u64,
}

/// Une entrée lue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZipEntry {
    pub name: String,
    pub data: Vec<u8>,
    pub crc32: u32,
    /// Date `UT` si présente, sinon `None`.
    pub mtime_secs: Option<u64>,
}

fn le16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}
fn le32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

/// Date et heure DOS (UTC : le zip n'a pas de fuseau ; la date exacte est
/// dans le champ `UT` et dans le manifeste).
fn dos_datetime(secs: u64) -> (u16, u16) {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Jours depuis 1970 -> date civile (algorithme de H. Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    let y = y.clamp(1980, 2107);
    let date = (((y - 1980) as u16) << 9) | ((m as u16) << 5) | d as u16;
    let time = (((rem / 3600) as u16) << 11)
        | ((((rem % 3600) / 60) as u16) << 5)
        | ((rem % 60) / 2) as u16;
    (time, date)
}

/// Écrit une archive zip en mémoire.
pub fn write_zip(entries: &[ZipInput]) -> io::Result<Vec<u8>> {
    if entries.len() >= 0xFFFF {
        return Err(bad("trop d'entrées (pas de Zip64)"));
    }
    let mut out = Vec::new();
    let mut central = Vec::new();
    for e in entries {
        if e.data.len() >= u32::MAX as usize {
            return Err(bad("entrée de 4 Gio ou plus (pas de Zip64)"));
        }
        let name = e.name.as_bytes();
        let crc = crc32(e.data);
        let packed = deflate(e.data);
        let (method, body): (u16, &[u8]) = if packed.len() < e.data.len() {
            (8, &packed)
        } else {
            (0, e.data)
        };
        let (time, date) = dos_datetime(e.mtime_secs);
        let mtime = u32::try_from(e.mtime_secs).unwrap_or(u32::MAX);
        let mut extra = Vec::new();
        le16(&mut extra, 0x5455);
        le16(&mut extra, 5);
        extra.push(1);
        le32(&mut extra, mtime);
        let offset = u32::try_from(out.len()).map_err(|_| bad("archive de 4 Gio ou plus"))?;
        // En-tête local.
        le32(&mut out, 0x0403_4b50);
        le16(&mut out, 20);
        le16(&mut out, 0x0800); // noms en UTF-8
        le16(&mut out, method);
        le16(&mut out, time);
        le16(&mut out, date);
        le32(&mut out, crc);
        le32(&mut out, body.len() as u32);
        le32(&mut out, e.data.len() as u32);
        le16(&mut out, name.len() as u16);
        le16(&mut out, extra.len() as u16);
        out.extend_from_slice(name);
        out.extend_from_slice(&extra);
        out.extend_from_slice(body);
        // Entrée du répertoire central.
        le32(&mut central, 0x0201_4b50);
        le16(&mut central, 20);
        le16(&mut central, 20);
        le16(&mut central, 0x0800);
        le16(&mut central, method);
        le16(&mut central, time);
        le16(&mut central, date);
        le32(&mut central, crc);
        le32(&mut central, body.len() as u32);
        le32(&mut central, e.data.len() as u32);
        le16(&mut central, name.len() as u16);
        le16(&mut central, extra.len() as u16);
        le16(&mut central, 0); // commentaire
        le16(&mut central, 0); // disque
        le16(&mut central, 0); // attributs internes
        le32(&mut central, 0); // attributs externes
        le32(&mut central, offset);
        central.extend_from_slice(name);
        central.extend_from_slice(&extra);
    }
    let cd_offset = u32::try_from(out.len()).map_err(|_| bad("archive de 4 Gio ou plus"))?;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    le32(&mut out, 0x0605_4b50);
    le16(&mut out, 0);
    le16(&mut out, 0);
    le16(&mut out, entries.len() as u16);
    le16(&mut out, entries.len() as u16);
    le32(&mut out, cd_size);
    le32(&mut out, cd_offset);
    le16(&mut out, 0);
    if out.len() >= u32::MAX as usize {
        return Err(bad("archive de 4 Gio ou plus"));
    }
    Ok(out)
}

fn rd16(d: &[u8], at: usize) -> io::Result<u16> {
    d.get(at..at + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or_else(|| bad("en-tête tronqué"))
}
fn rd32(d: &[u8], at: usize) -> io::Result<u32> {
    d.get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| bad("en-tête tronqué"))
}

fn ut_mtime(extra: &[u8]) -> Option<u64> {
    let mut i = 0;
    while i + 4 <= extra.len() {
        let id = u16::from_le_bytes([extra[i], extra[i + 1]]);
        let len = usize::from(u16::from_le_bytes([extra[i + 2], extra[i + 3]]));
        let body = extra.get(i + 4..i + 4 + len)?;
        if id == 0x5455 && body.len() >= 5 && body[0] & 1 != 0 {
            return Some(u64::from(u32::from_le_bytes([
                body[1], body[2], body[3], body[4],
            ])));
        }
        i += 4 + len;
    }
    None
}

/// Lit toutes les entrées d'une archive (stockées ou Deflate), CRC-32 et
/// tailles vérifiés. `max_total` : plafond de la taille décompressée totale.
pub fn read_zip(d: &[u8], max_total: u64) -> io::Result<Vec<ZipEntry>> {
    if d.len() < 22 {
        return Err(bad("archive trop courte"));
    }
    let from = d.len().saturating_sub(22 + 0xFFFF);
    let eocd = (from..=d.len() - 22)
        .rev()
        .find(|&i| rd32(d, i).ok() == Some(0x0605_4b50))
        .ok_or_else(|| bad("fin du répertoire central absente"))?;
    let count = usize::from(rd16(d, eocd + 10)?);
    let mut at = rd32(d, eocd + 16)? as usize;
    let mut out = Vec::with_capacity(count);
    let mut total = 0u64;
    for _ in 0..count {
        if rd32(d, at)? != 0x0201_4b50 {
            return Err(bad("entrée centrale invalide"));
        }
        let flags = rd16(d, at + 8)?;
        let method = rd16(d, at + 10)?;
        let crc = rd32(d, at + 16)?;
        let csize = rd32(d, at + 20)? as usize;
        let usize_ = rd32(d, at + 24)? as usize;
        let nlen = usize::from(rd16(d, at + 28)?);
        let xlen = usize::from(rd16(d, at + 30)?);
        let clen = usize::from(rd16(d, at + 32)?);
        let local = rd32(d, at + 42)? as usize;
        let name_b = d
            .get(at + 46..at + 46 + nlen)
            .ok_or_else(|| bad("nom tronqué"))?;
        let extra = d
            .get(at + 46 + nlen..at + 46 + nlen + xlen)
            .ok_or_else(|| bad("champ supplémentaire tronqué"))?;
        if flags & 1 != 0 {
            return Err(bad("entrée chiffrée"));
        }
        let name = String::from_utf8(name_b.to_vec()).map_err(|_| bad("nom non UTF-8"))?;
        total += usize_ as u64;
        if total > max_total {
            return Err(bad("contenu plus gros que prévu"));
        }
        if rd32(d, local)? != 0x0403_4b50 {
            return Err(bad("en-tête local invalide"));
        }
        let lstart =
            local + 30 + usize::from(rd16(d, local + 26)?) + usize::from(rd16(d, local + 28)?);
        let body = d
            .get(lstart..lstart + csize)
            .ok_or_else(|| bad("données tronquées"))?;
        let data = match method {
            0 => body.to_vec(),
            8 => inflate(body, usize_)?,
            m => return Err(bad(&format!("méthode {m} non prise en charge"))),
        };
        if data.len() != usize_ {
            return Err(bad(&format!(
                "{name} : taille {} au lieu de {usize_}",
                data.len()
            )));
        }
        if crc32(&data) != crc {
            return Err(bad(&format!("{name} : CRC-32 faux")));
        }
        out.push(ZipEntry {
            name,
            data,
            crc32: crc,
            mtime_secs: ut_mtime(extra),
        });
        at += 46 + nlen + xlen + clen;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(n: usize, seed: u32) -> Vec<u8> {
        let mut s = seed;
        let words: &[&[u8]] = &[
            b"{\"type\":\"assistant\",",
            b"\"message\":{\"content\":[",
            b"le fil ",
            b"agent ",
            b"\\\\tool-results\\\\",
            b"\n",
        ];
        let mut v = Vec::new();
        while v.len() < n {
            s = s.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            if s.is_multiple_of(7) {
                v.push((s >> 16) as u8);
            } else {
                v.extend_from_slice(words[(s >> 16) as usize % words.len()]);
            }
        }
        v.truncate(n);
        v
    }

    #[test]
    fn crc32_known_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn deflate_roundtrip() {
        for (n, seed) in [(0, 1), (1, 2), (2, 3), (300, 4), (70_000, 5), (400_000, 6)] {
            let d = sample(n, seed);
            let z = deflate(&d);
            assert_eq!(inflate(&z, d.len()).unwrap(), d, "n={n}");
        }
        // Long run d'un seul octet (distance 1, longueur 258).
        let d = vec![b'a'; 100_000];
        let z = deflate(&d);
        assert!(z.len() < 1_000, "{}", z.len());
        assert_eq!(inflate(&z, d.len()).unwrap(), d);
        // JSON répétitif : compression réelle.
        let d = sample(200_000, 9);
        assert!(deflate(&d).len() < d.len() / 2);
    }

    /// Fréquences de Fibonacci : arbre naturel de profondeur > 15, limité.
    #[test]
    fn huffman_depth_is_limited() {
        let mut f = vec![1u32, 1];
        while f.len() < 30 {
            let n = f[f.len() - 1] + f[f.len() - 2];
            f.push(n);
        }
        let l = huff_lengths(&f, 15);
        assert!(l.iter().all(|x| (1..=15).contains(x)), "{l:?}");
        // Kraft : code complet ou incomplet, jamais sur-souscrit.
        let k: f64 = l.iter().map(|x| 0.5f64.powi(i32::from(*x))).sum();
        assert!(k <= 1.0 + 1e-9, "{k}");
        // Un octet de chaque valeur, en plusieurs blocs.
        let d: Vec<u8> = (0..300_000u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        assert_eq!(inflate(&deflate(&d), d.len()).unwrap(), d);
    }

    #[test]
    fn inflate_refuses_overflow() {
        let d = vec![b'a'; 10_000];
        let z = deflate(&d);
        assert!(inflate(&z, 100).is_err());
        assert!(inflate(&z[..z.len() / 2], 10_000).is_err());
    }

    #[test]
    fn zip_roundtrip_and_tampering() {
        let a = sample(50_000, 11);
        let b = vec![0u8, 1, 2, 3, 255];
        let z = write_zip(&[
            ZipInput {
                name: "subagents/agent-a1.jsonl",
                data: &a,
                mtime_secs: 1_790_000_000,
            },
            ZipInput {
                name: "tool-results/x.txt",
                data: &b,
                mtime_secs: 0,
            },
        ])
        .unwrap();
        let e = read_zip(&z, 1 << 30).unwrap();
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].name, "subagents/agent-a1.jsonl");
        assert_eq!(e[0].data, a);
        assert_eq!(e[0].mtime_secs, Some(1_790_000_000));
        assert_eq!(e[1].data, b);
        assert!(read_zip(&z, 1000).is_err(), "plafond");
        // Un octet changé dans les données : refusé (CRC ou flux).
        let mut t = z.clone();
        t[100] ^= 0x55;
        assert!(read_zip(&t, 1 << 30).is_err());
        assert!(read_zip(&z[..z.len() - 30], 1 << 30).is_err());
    }

    #[test]
    fn dos_dates() {
        // 2026-12-01 15:57:01 UTC.
        let (t, d) = dos_datetime(1_796_140_621);
        assert_eq!(d >> 9, 2026 - 1980);
        assert_eq!((d >> 5) & 0xF, 12);
        assert_eq!(d & 0x1F, 1);
        assert_eq!(t >> 11, 15);
        assert_eq!((t >> 5) & 0x3F, 57);
    }

    /// L'archive se lit avec les outils de Windows (`tar.exe`, bsdtar) :
    /// format standard. Sauté si `tar` manque.
    #[test]
    fn explorer_compatible() {
        let dir = std::env::temp_dir().join(format!("orch-j21-zip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("out")).unwrap();
        let a = sample(80_000, 21);
        let z = write_zip(&[ZipInput {
            name: "subagents/agent-b2.jsonl",
            data: &a,
            mtime_secs: 1_700_000_000,
        }])
        .unwrap();
        let zp = dir.join("a.zip");
        std::fs::write(&zp, &z).unwrap();
        let Ok(st) = std::process::Command::new("tar")
            .arg("-xf")
            .arg(&zp)
            .arg("-C")
            .arg(dir.join("out"))
            .status()
        else {
            eprintln!("tar absent : test sauté");
            return;
        };
        assert!(st.success());
        let got = std::fs::read(dir.join("out/subagents/agent-b2.jsonl")).unwrap();
        assert_eq!(got, a);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Mesure manuelle (J21) : `ORCH_J21_SAMPLE=<fichier> cargo test --release
/// --lib archive::zip::bench -- --ignored --nocapture`.
#[cfg(test)]
#[test]
#[ignore]
fn bench() {
    let Some(p) = std::env::var_os("ORCH_J21_SAMPLE") else {
        return;
    };
    let d = std::fs::read(p).unwrap();
    let t = std::time::Instant::now();
    let z = deflate(&d);
    let c = t.elapsed();
    let t = std::time::Instant::now();
    assert_eq!(inflate(&z, d.len()).unwrap(), d);
    eprintln!(
        "{} -> {} octets ({:.1} %), compression {:?}, décompression {:?}",
        d.len(),
        z.len(),
        100.0 * z.len() as f64 / d.len() as f64,
        c,
        t.elapsed()
    );
}
