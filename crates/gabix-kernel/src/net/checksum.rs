//! Internet checksum helpers used by IPv4, ICMP, UDP, and TCP.

const IPV4_PSEUDO_HEADER_LEN: usize = 12;

pub(super) fn internet_checksum(data: &[u8]) -> u16 {
    internet_checksum_parts(&[data])
}

/// Compute the RFC 1071 checksum over an IPv4 pseudo-header and transport segment.
pub(super) fn ipv4_transport_checksum(
    src_ip: [u8; 4],
    dst_ip: [u8; 4],
    protocol: u8,
    segment: &[u8],
) -> u16 {
    let mut pseudo = [0u8; IPV4_PSEUDO_HEADER_LEN];
    pseudo[0..4].copy_from_slice(&src_ip);
    pseudo[4..8].copy_from_slice(&dst_ip);
    pseudo[9] = protocol;
    pseudo[10..12].copy_from_slice(&(segment.len() as u16).to_be_bytes());
    internet_checksum_parts(&[&pseudo, segment])
}

pub(super) fn internet_checksum_parts(parts: &[&[u8]]) -> u16 {
    let mut sum = 0u32;
    // A part can end after the high byte of a word. Carry that byte into
    // the next part so splitting a buffer does not change its checksum.
    let mut pending_high_byte = None;

    for part in parts {
        let mut i = 0;
        if let Some(high) = pending_high_byte.take() {
            if let Some(&low) = part.first() {
                sum += u16::from_be_bytes([high, low]) as u32;
                sum = fold_carry_once(sum);
                i = 1;
            } else {
                pending_high_byte = Some(high);
            }
        }
        while i + 1 < part.len() {
            sum += u16::from_be_bytes([part[i], part[i + 1]]) as u32;
            sum = fold_carry_once(sum);
            i += 2;
        }
        if i < part.len() {
            pending_high_byte = Some(part[i]);
        }
    }

    // An odd final byte is the high half of a word with a zero low half.
    if let Some(high) = pending_high_byte {
        sum += (high as u32) << 8;
    }
    while sum > 0xffff {
        sum = fold_carry_once(sum);
    }
    !(sum as u16)
}

// One's-complement addition adds overflow back into the low 16 bits (RFC 1071).
fn fold_carry_once(sum: u32) -> u32 {
    (sum & 0xffff) + (sum >> 16)
}
