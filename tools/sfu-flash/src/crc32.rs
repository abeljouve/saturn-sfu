//! CRC-32 with the reflected IEEE 802.3 polynomial.

const POLY: u32 = 0xedb8_8320;

const TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ POLY
            } else {
                crc >> 1
            };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

/// Feeds `data` into a running register value, without any inversion.
pub fn update(mut crc: u32, data: &[u8]) -> u32 {
    for &b in data {
        crc = TABLE[((crc ^ b as u32) & 0xff) as usize] ^ (crc >> 8);
    }
    crc
}

/// The usual CRC-32: register preset to all ones, result inverted.
pub fn ieee(data: &[u8]) -> u32 {
    !update(!0, data)
}

/// CRC-32 with the register preset to all ones and no final inversion.
pub fn uninverted(data: &[u8]) -> u32 {
    update(!0, data)
}

/// CRC-32 with a zero preset and no final inversion.
pub fn raw(data: &[u8]) -> u32 {
    update(0, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_values() {
        assert_eq!(ieee(b"123456789"), 0xcbf4_3926);
        assert_eq!(uninverted(b"123456789"), !0xcbf4_3926);
        assert_eq!(raw(b"123456789"), 0x2dfd_2d88);
        assert_eq!(ieee(b""), 0);
    }
}
