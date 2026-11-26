//! Ed25519（RFC 8032）最小实现 —— 零第三方依赖。
//!
//! 为什么自己写：本仓库的离线 vendor 目录里没有 ed25519 相关 crate，而更新校验
//! 必须"绝不跳过校验"，且不允许为此新增依赖。本文件是按公开领域参考实现
//! TweetNaCl（tweetnacl.cr.yp.to，2014-04-27 版）的域运算/点运算逐函数移植，
//! 哈希用本仓库已在用的 `sha2`（SHA-512）。
//!
//! 正确性由 RFC 8032 §7.1 官方测试向量（TEST 1/2/3）与内建自检保证（见下方
//! 单元测试与 `HuaiDJUpdate selftest`）。**本实现只用于更新包验签，不作为通用
//! 加密库使用**：不提供常量时间保证之外的旁路防护承诺，也不处理密钥存储。
//!
//! 与 TweetNaCl 的差异：
//! - 追加 RFC 8032 要求但 TweetNaCl 省略的 `S < L`（S 的规范编码）检查；
//! - 曲线常量（d、2d、sqrt(-1)、基点 B）在运行期由数学定义推导，而不是抄写常数表，
//!   避免抄错且便于审计；
//! - `verify` 返回 bool、不 panic，全部失败路径都返回 false。

use sha2::{Digest, Sha512};

type Gf = [i64; 16]; // 16 个 16 位 limb，允许中间值为负数（与 TweetNaCl 相同）

const GF0: Gf = [0; 16];
const GF1: Gf = [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

/// 群阶 L = 2^252 + 27742317777372353535851937790883648493 的小端字节。
const L_BYTES: [u8; 32] = [
    0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde, 0x14,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10,
];

// ---------------------------------------------------------------------------
// 域运算 mod p = 2^255 - 19
// ---------------------------------------------------------------------------

fn car25519(o: &mut Gf) {
    for i in 0..16 {
        o[i] += 1 << 16;
        let c = o[i] >> 16;
        if i < 15 {
            o[i + 1] += c - 1;
        } else {
            o[0] += 38 * (c - 1);
        }
        o[i] -= c << 16;
    }
}

fn sel25519(p: &mut Gf, q: &mut Gf, b: i64) {
    let c = !(b - 1);
    for i in 0..16 {
        let t = c & (p[i] ^ q[i]);
        p[i] ^= t;
        q[i] ^= t;
    }
}

fn pack25519(o: &mut [u8; 32], n: &Gf) {
    let mut t = *n;
    car25519(&mut t);
    car25519(&mut t);
    car25519(&mut t);
    for _ in 0..2 {
        let mut m = GF0;
        let mut i = 1;
        m[0] = t[0] - 0xffed;
        while i < 15 {
            m[i] = t[i] - 0xffff - ((m[i - 1] >> 16) & 1);
            m[i - 1] &= 0xffff;
            i += 1;
        }
        m[15] = t[15] - 0x7fff - ((m[14] >> 16) & 1);
        let b = (m[15] >> 16) & 1;
        m[14] &= 0xffff;
        sel25519(&mut t, &mut m, 1 - b);
    }
    for i in 0..16 {
        o[2 * i] = (t[i] & 0xff) as u8;
        o[2 * i + 1] = (t[i] >> 8) as u8;
    }
}

fn unpack25519(o: &mut Gf, n: &[u8; 32]) {
    for i in 0..16 {
        o[i] = (n[2 * i] as i64) + ((n[2 * i + 1] as i64) << 8);
    }
    o[15] &= 0x7fff;
}

fn gf_a(o: &mut Gf, a: &Gf, b: &Gf) {
    for i in 0..16 {
        o[i] = a[i] + b[i];
    }
}

fn gf_z(o: &mut Gf, a: &Gf, b: &Gf) {
    for i in 0..16 {
        o[i] = a[i] - b[i];
    }
}

fn gf_m(o: &mut Gf, a: &Gf, b: &Gf) {
    let mut t = [0i64; 31];
    for i in 0..16 {
        for j in 0..16 {
            t[i + j] += a[i] * b[j];
        }
    }
    for i in 0..15 {
        t[i] += 38 * t[i + 16];
    }
    for i in 0..16 {
        o[i] = t[i];
    }
    car25519(o);
    car25519(o);
}

fn gf_s(o: &mut Gf, a: &Gf) {
    gf_m(o, a, a);
}

// 值风格的小工具（避免同一变量同时被可变/不可变借用）

fn v_add(a: &Gf, b: &Gf) -> Gf {
    let mut o = GF0;
    gf_a(&mut o, a, b);
    o
}

fn v_sub(a: &Gf, b: &Gf) -> Gf {
    let mut o = GF0;
    gf_z(&mut o, a, b);
    o
}

fn v_mul(a: &Gf, b: &Gf) -> Gf {
    let mut o = GF0;
    gf_m(&mut o, a, b);
    o
}

fn v_sq(a: &Gf) -> Gf {
    let mut o = GF0;
    gf_s(&mut o, a);
    o
}

fn v_inv(a: &Gf) -> Gf {
    let mut o = GF0;
    inv25519(&mut o, a);
    o
}

fn v_pow2523(a: &Gf) -> Gf {
    let mut o = GF0;
    pow2523(&mut o, a);
    o
}

/// o = i^(p-2) = 1/i (mod p)
fn inv25519(o: &mut Gf, i: &Gf) {
    let mut c = *i;
    for a in (0..=253).rev() {
        c = v_sq(&c);
        if a != 2 && a != 4 {
            c = v_mul(&c, i);
        }
    }
    *o = c;
}

/// o = i^(2^252 - 3) (mod p)
fn pow2523(o: &mut Gf, i: &Gf) {
    let mut c = *i;
    for a in (0..=250).rev() {
        c = v_sq(&c);
        if a != 1 {
            c = v_mul(&c, i);
        }
    }
    *o = c;
}

fn neq25519(a: &Gf, b: &Gf) -> bool {
    let mut c = [0u8; 32];
    let mut d = [0u8; 32];
    pack25519(&mut c, a);
    pack25519(&mut d, b);
    c != d
}

fn par25519(a: &Gf) -> u8 {
    let mut d = [0u8; 32];
    pack25519(&mut d, a);
    d[0] & 1
}

fn gf_from_u32(x: u32) -> Gf {
    let mut o = GF0;
    o[0] = x as i64;
    o
}

// ---------------------------------------------------------------------------
// 群运算（扩展坐标 X:Y:Z:T）
// ---------------------------------------------------------------------------

/// 预计算的曲线常量（d、2d、sqrt(-1) 与基点）。
pub struct Curve {
    d: Gf,
    d2: Gf,
    sqrt_m1: Gf,
    base: [Gf; 4],
}

/// `[S]B = R + [k]A` 的验证所需常量与基点，运行期由定义推导一次。
impl Curve {
    pub fn new() -> Curve {
        // d = -121665 / 121666 (mod p)
        let d = {
            let den_inv = v_inv(&gf_from_u32(121666));
            let ratio = v_mul(&gf_from_u32(121665), &den_inv);
            v_sub(&GF0, &ratio) // 取负
        };
        let d2 = v_add(&d, &d);

        // sqrt(-1) = 2^((p-1)/4) = (2^(2^252-3))^2 * 2
        let sqrt_m1 = {
            let two = gf_from_u32(2);
            let t = v_pow2523(&two);
            v_mul(&v_sq(&t), &two)
        };

        // 基点：y = 4/5，编码时符号位（x 的奇偶）为 0 → 取符号位为 0 的那个 x。
        // 注意 point_decompress 沿用 TweetNaCl unpackneg 语义，返回的是 -A，因此这里取反。
        let base = {
            let five_inv = v_inv(&gf_from_u32(5));
            let y = v_mul(&gf_from_u32(4), &five_inv);
            let mut enc = [0u8; 32];
            pack25519(&mut enc, &y);
            let mut p =
                point_decompress(&d, &sqrt_m1, &enc).expect("基点必须可解压（曲线定义保证）");
            p[0] = v_sub(&GF0, &p[0]);
            p[3] = v_sub(&GF0, &p[3]);
            p
        };

        Curve {
            d,
            d2,
            sqrt_m1,
            base,
        }
    }

    /// 自检：I² = -1、基点满足曲线方程（-x² + y² = 1 + d·x²·y²）。
    pub fn self_check(&self) -> Result<(), String> {
        let mut t = GF0;
        gf_s(&mut t, &self.sqrt_m1);
        let mut sum = GF0;
        gf_a(&mut sum, &t, &GF1);
        let zero = GF0;
        if neq25519(&sum, &zero) {
            return Err("sqrt(-1) 平方不为 -1".into());
        }
        let (x, y) = (&self.base[0], &self.base[1]);
        // -x² + y² - 1 - d·x²·y² == 0
        let mut x2 = GF0;
        gf_s(&mut x2, x);
        let mut y2 = GF0;
        gf_s(&mut y2, y);
        let mut lhs = GF0;
        gf_z(&mut lhs, &y2, &x2);
        let mut one = GF0;
        gf_a(&mut one, &lhs, &GF0);
        lhs = one;
        let mut tmp = GF0;
        gf_m(&mut tmp, &x2, &y2);
        let mut dterm = GF0;
        gf_m(&mut dterm, &self.d, &tmp);
        let mut rhs = GF0;
        gf_a(&mut rhs, &GF1, &dterm);
        if neq25519(&lhs, &rhs) {
            return Err("基点不在曲线上".into());
        }
        Ok(())
    }
}

/// 从 32 字节编码解压点；失败（非曲线点）返回 None。
/// 对应 TweetNaCl 的 `unpackneg`（返回的是 -A）。
fn point_decompress(d: &Gf, sqrt_m1: &Gf, p: &[u8; 32]) -> Option<[Gf; 4]> {
    let mut r = [GF0; 4];
    r[2] = GF1;
    unpack25519(&mut r[1], p);

    let num = v_sub(&v_sq(&r[1]), &GF1); // y² - 1
    let den = v_add(&GF1, &v_mul(d, &v_sq(&r[1]))); // 1 + d·y²

    // x = (u/v)^((p+3)/8) = u·v³·(u·v⁷)^((p-5)/8)
    let den2 = v_sq(&den);
    let den4 = v_sq(&den2);
    let den6 = v_mul(&den4, &den2);
    let mut t = v_mul(&den6, &num);
    t = v_mul(&t, &den);
    t = v_pow2523(&t);
    t = v_mul(&t, &num);
    t = v_mul(&t, &den);
    t = v_mul(&t, &den);
    r[0] = v_mul(&t, &den);

    let chk = v_mul(&v_sq(&r[0]), &den);
    if neq25519(&chk, &num) {
        r[0] = v_mul(&r[0], sqrt_m1);
    }
    let chk = v_mul(&v_sq(&r[0]), &den);
    if neq25519(&chk, &num) {
        return None;
    }
    if par25519(&r[0]) == (p[31] >> 7) {
        r[0] = v_sub(&GF0, &r[0]);
    }
    r[3] = v_mul(&r[0], &r[1]);
    Some(r)
}

fn point_add(p: &mut [Gf; 4], q: &[Gf; 4], d2: &Gf) {
    let a = v_mul(&v_sub(&p[1], &p[0]), &v_sub(&q[1], &q[0]));
    let b = v_mul(&v_add(&p[0], &p[1]), &v_add(&q[0], &q[1]));
    let c = v_mul(&v_mul(&p[3], &q[3]), d2);
    let dd = v_mul(&p[2], &q[2]);
    let d = v_add(&dd, &dd); // 2 * p[2] * q[2]
    let e = v_sub(&b, &a);
    let f = v_sub(&d, &c);
    let g = v_add(&d, &c);
    let h = v_add(&b, &a);

    p[0] = v_mul(&e, &f);
    p[1] = v_mul(&h, &g);
    p[2] = v_mul(&g, &f);
    p[3] = v_mul(&e, &h);
}

fn point_cswap(p: &mut [Gf; 4], q: &mut [Gf; 4], b: i64) {
    for i in 0..4 {
        let (mut pi, mut qi) = (p[i], q[i]);
        sel25519(&mut pi, &mut qi, b);
        p[i] = pi;
        q[i] = qi;
    }
}

fn scalarmult(p: &mut [Gf; 4], q: &mut [Gf; 4], s: &[u8; 32], curve: &Curve) {
    *p = [GF0; 4];
    p[1] = GF1;
    p[2] = GF1;
    for i in (0..=255).rev() {
        let b = ((s[i / 8] >> (i & 7)) & 1) as i64;
        point_cswap(p, q, b);
        point_add(q, p, &curve.d2);
        let self_copy = *p;
        point_add(p, &self_copy, &curve.d2);
        point_cswap(p, q, b);
    }
}

fn scalarbase(p: &mut [Gf; 4], s: &[u8; 32], curve: &Curve) {
    let mut q = curve.base;
    scalarmult(p, &mut q, s, curve);
}

fn pack_point(r: &mut [u8; 32], p: &[Gf; 4]) {
    let mut zi = GF0;
    inv25519(&mut zi, &p[2]);
    let mut tx = GF0;
    gf_m(&mut tx, &p[0], &zi);
    let mut ty = GF0;
    gf_m(&mut ty, &p[1], &zi);
    pack25519(r, &ty);
    r[31] ^= par25519(&tx) << 7;
}

// ---------------------------------------------------------------------------
// 标量模 L
// ---------------------------------------------------------------------------

fn mod_l(r: &mut [u8; 32], x: &mut [i64; 64]) {
    for i in (32..64).rev() {
        let mut carry: i64 = 0;
        let mut j = i - 32;
        while j < i - 12 {
            x[j] += carry - 16 * x[i] * L_BYTES[j - (i - 32)] as i64;
            carry = (x[j] + 128) >> 8;
            x[j] -= carry << 8;
            j += 1;
        }
        x[j] += carry;
        x[i] = 0;
    }
    let mut carry: i64 = 0;
    for j in 0..32 {
        x[j] += carry - (x[31] >> 4) * L_BYTES[j] as i64;
        carry = x[j] >> 8;
        x[j] &= 255;
    }
    for j in 0..32 {
        x[j] -= carry * L_BYTES[j] as i64;
    }
    for i in 0..32 {
        x[i + 1] += x[i] >> 8;
        r[i] = (x[i] & 255) as u8;
    }
}

fn reduce(r: &mut [u8; 32], wide: &[u8; 64]) {
    let mut x = [0i64; 64];
    for i in 0..64 {
        x[i] = wide[i] as i64;
    }
    mod_l(r, &mut x);
}

/// S 是否为规范小端编码（S < L）——RFC 8032 §5.1.7 要求。
pub fn scalar_is_canonical(s: &[u8; 32]) -> bool {
    for i in (0..32).rev() {
        if s[i] != L_BYTES[i] {
            return s[i] < L_BYTES[i];
        }
    }
    false
}

// ---------------------------------------------------------------------------
// 密钥 / 签名 / 验签
// ---------------------------------------------------------------------------

fn sha512(parts: &[&[u8]]) -> [u8; 64] {
    let mut h = Sha512::new();
    for p in parts {
        h.update(p);
    }
    let out = h.finalize();
    let mut buf = [0u8; 64];
    buf.copy_from_slice(&out);
    buf
}

/// 从 32 字节私钥种子推导公钥。
pub fn public_key_from_seed(seed: &[u8; 32]) -> [u8; 32] {
    let curve = Curve::new();
    public_key_from_seed_with(&curve, seed)
}

fn public_key_from_seed_with(curve: &Curve, seed: &[u8; 32]) -> [u8; 32] {
    let mut d = sha512(&[seed]);
    d[0] &= 248;
    d[31] &= 127;
    d[31] |= 64;
    let mut scalar = [0u8; 32];
    scalar.copy_from_slice(&d[0..32]);
    let mut p = [GF0; 4];
    scalarbase(&mut p, &scalar, curve);
    let mut pk = [0u8; 32];
    pack_point(&mut pk, &p);
    pk
}

/// 签名（用于测试夹具与维护者签名工具；发布流程之外不参与运行期路径）。
pub fn sign(message: &[u8], seed: &[u8; 32]) -> [u8; 64] {
    let curve = Curve::new();
    let mut d = sha512(&[seed]);
    d[0] &= 248;
    d[31] &= 127;
    d[31] |= 64;
    let pk = public_key_from_seed_with(&curve, seed);

    // r = H(prefix || M) mod L
    let mut wide = sha512(&[&d[32..64], message]);
    let mut r = [0u8; 32];
    reduce(&mut r, &wide);
    let mut big_r = [GF0; 4];
    scalarbase(&mut big_r, &r, &curve);

    let mut sig = [0u8; 64];
    let mut r_enc = [0u8; 32];
    pack_point(&mut r_enc, &big_r);
    sig[0..32].copy_from_slice(&r_enc);
    sig[32..64].copy_from_slice(&pk);

    // h = H(R || A || M) mod L
    wide = sha512(&[&sig[0..32], &pk, message]);
    let mut k = [0u8; 32];
    reduce(&mut k, &wide);

    // S = r + k*a mod L
    let mut x = [0i64; 64];
    for i in 0..32 {
        x[i] = r[i] as i64;
    }
    for i in 0..32 {
        for j in 0..32 {
            x[i + j] += (k[i] as i64) * (d[j] as i64);
        }
    }
    let mut s = [0u8; 32];
    mod_l(&mut s, &mut x);
    sig[32..64].copy_from_slice(&s);
    sig
}

/// 验签：任何解析失败 / S 非规范 / 等式不成立都返回 false（不 panic）。
pub fn verify(signature: &[u8], message: &[u8], public_key: &[u8; 32]) -> bool {
    if signature.len() != 64 {
        return false;
    }
    let mut sig = [0u8; 64];
    sig.copy_from_slice(signature);
    let s_bytes: [u8; 32] = sig[32..64].try_into().unwrap();
    if !scalar_is_canonical(&s_bytes) {
        return false;
    }
    let curve = Curve::new();
    let q = match point_decompress(&curve.d, &curve.sqrt_m1, public_key) {
        Some(q) => q,
        None => return false,
    };
    let wide = sha512(&[&sig[0..32], public_key, message]);
    let mut k = [0u8; 32];
    reduce(&mut k, &wide);

    let mut p = [GF0; 4];
    let mut q_neg = q;
    scalarmult(&mut p, &mut q_neg, &k, &curve);

    let mut q_b = [GF0; 4];
    scalarbase(&mut q_b, &s_bytes, &curve);
    point_add(&mut p, &q_b, &curve.d2);

    let mut check = [0u8; 32];
    pack_point(&mut check, &p);
    check == sig[0..32]
}

/// 内建自检：曲线常量 + RFC 8032 §7.1 测试向量（TEST 1/2/3）。
pub fn self_test() -> Result<(), String> {
    let curve = Curve::new();
    curve.self_check()?;
    let cases: [(&str, &str, &str, &str); 3] = [
        (
            "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
            "",
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
        ),
        (
            "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
            "72",
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
        ),
        (
            "c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7",
            "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025",
            "af82",
            "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
        ),
    ];
    for (i, (seed_hex, pk_hex, msg_hex, sig_hex)) in cases.iter().enumerate() {
        let seed = hex_decode(seed_hex)?;
        let pk_expect = hex_decode(pk_hex)?;
        let msg = hex_decode(msg_hex)?;
        let sig_expect = hex_decode(sig_hex)?;
        let seed: [u8; 32] = seed.as_slice().try_into().map_err(|_| "种子长度错误")?;
        let pk = public_key_from_seed(&seed);
        if pk.to_vec() != pk_expect {
            return Err(format!("RFC 8032 TEST {} 公钥不匹配", i + 1));
        }
        let sig = sign(&msg, &seed);
        if sig.to_vec() != sig_expect {
            return Err(format!("RFC 8032 TEST {} 签名不匹配", i + 1));
        }
        if !verify(&sig, &msg, &pk) {
            return Err(format!("RFC 8032 TEST {} 自验签失败", i + 1));
        }
        // 篡改消息必须拒绝
        let mut bad = msg.clone();
        bad.push(0x01);
        if verify(&sig, &bad, &pk) {
            return Err(format!("RFC 8032 TEST {} 篡改消息未被拒绝", i + 1));
        }
    }
    Ok(())
}

/// 十六进制解码（大小写均可，长度必须为偶数）。
pub fn hex_decode(s: &str) -> Result<Vec<u8>, String> {
    let s = s.trim();
    if s.len() % 2 != 0 {
        return Err("十六进制字符串长度必须为偶数".into());
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let hi = (bytes[i] as char)
            .to_digit(16)
            .ok_or_else(|| format!("非法十六进制字符 '{}'", bytes[i] as char))?;
        let lo = (bytes[i + 1] as char)
            .to_digit(16)
            .ok_or_else(|| format!("非法十六进制字符 '{}'", bytes[i + 1] as char))?;
        out.push(((hi << 4) | lo) as u8);
        i += 2;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc8032_vectors_and_selftest() {
        self_test().expect("内置自检必须通过");
    }

    #[test]
    fn curve_constants_make_sense() {
        let curve = Curve::new();
        curve.self_check().unwrap();
    }

    #[test]
    fn rejects_tampered_signature_and_key() {
        let seed = [7u8; 32];
        let pk = public_key_from_seed(&seed);
        let msg = b"mixtape update manifest";
        let mut sig = sign(msg, &seed);
        assert!(verify(&sig, msg, &pk));
        sig[40] ^= 0x40;
        assert!(!verify(&sig, msg, &pk), "篡改签名必须拒绝");
        let other = public_key_from_seed(&[9u8; 32]);
        assert!(!verify(&sign(msg, &seed), msg, &other), "换公钥必须拒绝");
    }

    #[test]
    fn rejects_non_canonical_s_and_bad_length() {
        let seed = [3u8; 32];
        let pk = public_key_from_seed(&seed);
        let msg = b"x";
        let sig = sign(msg, &seed);
        // S = L 非规范
        let mut bad = sig;
        bad[32..64].copy_from_slice(&L_BYTES);
        assert!(!verify(&bad, msg, &pk));
        assert!(!verify(&sig[0..63], msg, &pk));
        assert!(!verify(&sig, msg, &[0u8; 32]), "全零公钥不是合法点");
    }

    #[test]
    fn signing_and_verifying_longer_payload() {
        let seed = [11u8; 32];
        let pk = public_key_from_seed(&seed);
        let payload = vec![0xABu8; 4096];
        let sig = sign(&payload, &seed);
        assert!(verify(&sig, &payload, &pk));
        let mut tampered = payload.clone();
        tampered[2048] ^= 1;
        assert!(!verify(&sig, &tampered, &pk));
    }
}
