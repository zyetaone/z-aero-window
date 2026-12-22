//! Pure-Rust ISO/IEC 18004 QR Code encoder (Version 3-L, 29×29 modules, Byte mode, up to 53 bytes)
//! plus LAN IPv4 auto-detection for the on-glass `/admin` remote QR overlay.
//!
//! Version 3-L parameters (ISO/IEC 18004 Table 7 & Table 9):
//! - Grid: 29×29 modules (packed as 29 `u32` rows, bit `x` = 1 when module `(x, y)` is dark).
//! - Data codewords: 55 bytes (holds up to 53 UTF-8 bytes in Byte mode).
//! - Error correction: 15 Reed-Solomon codewords over GF(256) (poly 0x11D), 1 single block.
//! - Alignment pattern centre: (22, 22).

use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::process::Command;

pub const SIZE: usize = 29;
const DATA_BYTES: usize = 55;
const ECC_BYTES: usize = 15;

fn is_private_lan_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 10 || (o[0] == 172 && (16..=31).contains(&o[1])) || (o[0] == 192 && o[1] == 168)
}

/// Detect this machine's primary LAN IPv4 address without sending any packets on the wire.
/// Probes RFC1918 LAN targets before `8.8.8.8` so VPN / Tailscale (`100.64.0.0/10`) default routes
/// do not hide the local WiFi / Ethernet address from phones on the same LAN.
pub fn local_lan_ip() -> String {
    let mut fallback: Option<Ipv4Addr> = None;
    for target in ["192.168.1.1:80", "192.168.0.1:80", "10.0.0.1:80", "172.16.0.1:80", "8.8.8.8:80"] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0")
            && sock.connect(target).is_ok()
            && let Ok(addr) = sock.local_addr()
            && let IpAddr::V4(v4) = addr.ip()
            && !v4.is_loopback()
        {
            if is_private_lan_v4(v4) {
                return v4.to_string();
            }
            fallback.get_or_insert(v4);
        }
    }
    fallback.map_or_else(|| "127.0.0.1".into(), |ip| ip.to_string())
}

/// Return this machine's Bonjour / Avahi `.local` hostname (e.g. `aero-center.local` or `ZY-MAC-04.local`)
/// so phones can reach `/admin` via mDNS even when DHCP reassigns IPs.
pub fn local_mdns_host() -> Option<String> {
    let raw = if cfg!(target_os = "macos") {
        Command::new("scutil")
            .args(["--get", "LocalHostName"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8(o.stdout).ok())
    } else {
        std::fs::read_to_string("/etc/hostname").ok()
    }?;
    let clean = raw.trim().trim_end_matches(".local");
    (!clean.is_empty() && clean != "localhost").then(|| format!("{clean}.local"))
}

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            p ^= a;
        }
        let hi = (a & 0x80) != 0;
        a <<= 1;
        if hi {
            a ^= 0x1d; // 0x11d truncated to 8 bits
        }
        b >>= 1;
    }
    p
}

/// Compute `ECC_BYTES` (15) Reed-Solomon check bytes for `data` using generator ∏_{i=0..14}(x - 2^i).
fn rs_ecc(data: &[u8]) -> [u8; ECC_BYTES] {
    let mut poly = [0u8; ECC_BYTES + 1];
    poly[0] = 1;
    let mut alpha = 1u8;
    for step in 0..ECC_BYTES {
        for j in (1..=step + 1).rev() {
            poly[j] = poly[j - 1] ^ gf_mul(poly[j], alpha);
        }
        poly[0] = gf_mul(poly[0], alpha);
        alpha = gf_mul(alpha, 2);
    }
    // poly[ECC_BYTES] is x^15's coefficient (1); remainder division:
    let mut rem = [0u8; ECC_BYTES];
    for &byte in data {
        let lead = byte ^ rem[0];
        rem.copy_within(1..ECC_BYTES, 0);
        rem[ECC_BYTES - 1] = 0;
        for i in 0..ECC_BYTES {
            // poly[ECC_BYTES - 1 - i] corresponds to x^{14 - i}
            rem[i] ^= gf_mul(poly[ECC_BYTES - 1 - i], lead);
        }
    }
    rem
}

/// BCH(15, 5) format bits for ECC Level L (`01`) and 3-bit `mask` (`0..8`), masked with `0x5412`.
fn format_bits_l(mask: u8) -> u16 {
    let data = (0b01u16 << 3) | (mask as u16 & 0b111);
    let mut rem = data << 10;
    for bit in (10..15).rev() {
        if (rem & (1 << bit)) != 0 {
            rem ^= 0x537 << (bit - 10);
        }
    }
    ((data << 10) | rem) ^ 0x5412
}

/// Encode a URL/string (up to 53 ASCII/UTF-8 bytes) into a 29×29 QR matrix packed into `[[u32; 4]; 8]`.
/// `out[y / 4][y % 4]` holds row `y` (`0..29`), where bit `x` (`0..29`) is `1` for a dark module.
/// Returns `None` if `text.len() > 53`.
pub fn encode_uniform(text: &str, visible: bool) -> Option<[[u32; 4]; 8]> {
    let bytes = text.as_bytes();
    if bytes.len() > 53 {
        return None;
    }

    // 1. Build 55 data codewords: Byte mode (0100), 8-bit length, payload, 0000 terminator, 0xEC/0x11 pad.
    let mut bits: Vec<bool> = Vec::with_capacity(DATA_BYTES * 8);
    let push_bits = |out: &mut Vec<bool>, val: u16, count: usize| {
        for i in (0..count).rev() {
            out.push(((val >> i) & 1) != 0);
        }
    };
    push_bits(&mut bits, 0b0100, 4);
    push_bits(&mut bits, bytes.len() as u16, 8);
    for &b in bytes {
        push_bits(&mut bits, b as u16, 8);
    }
    let term = 4.min(DATA_BYTES * 8 - bits.len());
    bits.extend(std::iter::repeat_n(false, term));
    while !bits.len().is_multiple_of(8) {
        bits.push(false);
    }
    let mut pad_idx = 0;
    while bits.len() < DATA_BYTES * 8 {
        push_bits(&mut bits, if pad_idx % 2 == 0 { 0xEC } else { 0x11 }, 8);
        pad_idx += 1;
    }

    let mut codewords = [0u8; DATA_BYTES + ECC_BYTES];
    for i in 0..DATA_BYTES {
        let mut b = 0u8;
        for bit in 0..8 {
            b = (b << 1) | (bits[i * 8 + bit] as u8);
        }
        codewords[i] = b;
    }
    let ecc = rs_ecc(&codewords[..DATA_BYTES]);
    codewords[DATA_BYTES..].copy_from_slice(&ecc);

    // 2. Lay down function patterns on a 29×29 grid (`reserved[y][x]` marks non-data modules).
    let mut dark = [[false; SIZE]; SIZE];
    let mut reserved = [[false; SIZE]; SIZE];
    let mut set_fn = |x: i32, y: i32, val: bool| {
        if (0..SIZE as i32).contains(&x) && (0..SIZE as i32).contains(&y) {
            dark[y as usize][x as usize] = val;
            reserved[y as usize][x as usize] = true;
        }
    };

    // Three 7×7 finder patterns + 1-module white separators
    for &(ox, oy) in &[(0i32, 0i32), (22, 0), (0, 22)] {
        for dy in -1..=7 {
            for dx in -1..=7 {
                let in_7 = (0..=6).contains(&dx) && (0..=6).contains(&dy);
                let ring = dx == 0 || dx == 6 || dy == 0 || dy == 6;
                let core = (2..=4).contains(&dx) && (2..=4).contains(&dy);
                set_fn(ox + dx, oy + dy, in_7 && (ring || core));
            }
        }
    }
    // 5×5 alignment pattern at (22, 22)
    for dy in -2..=2i32 {
        for dx in -2..=2i32 {
            let d = dx.abs().max(dy.abs());
            set_fn(22 + dx, 22 + dy, d == 2 || d == 0);
        }
    }
    // Timing lines on row 6 and col 6
    for i in 8..SIZE - 8 {
        set_fn(i as i32, 6, i % 2 == 0);
        set_fn(6, i as i32, i % 2 == 0);
    }
    // Dark module & reserve format info strips
    set_fn(8, 4 * 3 + 9, true);
    reserved[8][..9].fill(true);
    for row in reserved.iter_mut().take(9) {
        row[8] = true;
    }
    for i in 0..8 {
        reserved[8][SIZE - 1 - i] = true;
        reserved[SIZE - 1 - i][8] = true;
    }

    // 3. Place 70 codewords (560 bits) + 7 remainder zero bits in upward/downward 2-col zig-zag.
    let total_bits = codewords.len() * 8;
    let mut bit_idx = 0usize;
    let mut upward = true;
    let mut col = (SIZE - 1) as i32;
    while col > 0 {
        if col == 6 {
            col -= 1; // skip vertical timing line
        }
        for step in 0..SIZE {
            let y = if upward { SIZE - 1 - step } else { step };
            for dx in 0..2 {
                let x = (col - dx) as usize;
                if !reserved[y][x] {
                    let data_bit = if bit_idx < total_bits {
                        ((codewords[bit_idx / 8] >> (7 - (bit_idx % 8))) & 1) != 0
                    } else {
                        false
                    };
                    bit_idx += 1;
                    // Mask 0: invert when (y + x) % 2 == 0
                    dark[y][x] = data_bit ^ ((y + x).is_multiple_of(2));
                }
            }
        }
        upward = !upward;
        col -= 2;
    }

    // 4. Write Format Information for Level L, Mask 0 (15 bits: bit 14 MSB .. bit 0 LSB).
    let fmt = format_bits_l(0);
    let fbit = |i: usize| ((fmt >> i) & 1) != 0;
    // Around top-left finder: bits 0..5 down col 8 (y = 0..5), bit 6 at (8,7), bit 7 at (8,8), bit 8 at (7,8), bits 9..14 at (5..=0, 8)
    let tl_coords: [(usize, usize); 15] = [
        (8, 0), (8, 1), (8, 2), (8, 3), (8, 4), (8, 5), (8, 7), (8, 8),
        (7, 8), (5, 8), (4, 8), (3, 8), (2, 8), (1, 8), (0, 8),
    ];
    for (bit_i, &(x, y)) in tl_coords.iter().enumerate() {
        // ISO 18004 Figure 25: bit 14 is at (0, 8) and (8, SIZE-1); bit 0 is at (8, 0) and (SIZE-1, 8).
        dark[y][x] = fbit(bit_i);
    }
    // Split copy: bits 0..7 along row 8 right edge (x = SIZE-1 .. SIZE-8), bits 8..14 along col 8 bottom (y = SIZE-7 .. SIZE-1)
    for bit_i in 0..8 {
        dark[8][SIZE - 1 - bit_i] = fbit(bit_i);
    }
    for bit_i in 8..15 {
        dark[SIZE - 15 + bit_i][8] = fbit(bit_i);
    }

    // 5. Pack rows into [[u32; 4]; 8]; slot [7][1] flags visibility.
    let mut out = [[0u32; 4]; 8];
    for (y, row) in dark.iter().enumerate() {
        let mut bits_row = 0u32;
        for (x, &is_dark) in row.iter().enumerate() {
            if is_dark {
                bits_row |= 1u32 << x;
            }
        }
        out[y / 4][y % 4] = bits_row;
    }
    out[7][1] = if visible { 1 } else { 0 };
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_bits_match_iso_18004_annex_c() {
        // ISO/IEC 18004 Annex C: Level L (01) + Mask 0 (000) -> 0b111011111000100 = 0x77C4.
        assert_eq!(format_bits_l(0), 0x77C4);
    }

    #[test]
    fn encodes_admin_url_within_v3_capacity() {
        let m = encode_uniform("http://192.168.1.42:3000/admin", true).expect("fits v3");
        // Top-left finder corner (0,0)..(6,0) must all be dark (bits 0..=6 == 0x7f), bit 7 white separator (0).
        assert_eq!(m[0][0] & 0xff, 0x7f);
        assert_eq!(m[7][1], 1);
        assert!(encode_uniform(&"a".repeat(54), true).is_none());
    }
}
