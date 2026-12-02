//! Object identifiers and small utilities shared by the protocol code.

/// CRC-32 (IEEE 802.3, the zlib `crc32`), computed bitwise to avoid a table.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Device id as computed by libmapper's `mpr_id_from_str`: the CRC-32 of the
/// full device name in the upper 32 bits.
pub fn id_from_name(name: &str) -> u64 {
    (crc32(name.as_bytes()) as u64) << 32
}

/// Tiny xorshift PRNG; good enough for protocol jitter and ordinal hopping.
#[derive(Clone, Debug)]
pub struct Rng(u32);

impl Rng {
    pub fn new(seed: u32) -> Self {
        Rng(if seed == 0 { 0x9E37_79B9 } else { seed })
    }

    pub fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    /// Uniform-ish value in `0..n`; returns 0 when `n` is 0.
    pub fn below(&mut self, n: u32) -> u32 {
        if n == 0 { 0 } else { self.next_u32() % n }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    /// Value reported by C libmapper 2.6.1 for a device named `cdev.1`.
    #[test]
    fn matches_libmapper_device_id() {
        assert_eq!(id_from_name("cdev.1"), 6146594488342020096);
    }
}
