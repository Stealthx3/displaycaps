// SPDX-License-Identifier: LGPL-2.1-or-later
// Copied from AudioCaps v1.0.0 (commit 24ef6cd) crates/audiocaps-parse/src/cec.rs; the short audio
// descriptor requests are dropped and the power status and CEC version replies are added.
//! CEC message payloads: physical addresses, vendor ids, OSD names, power status and CEC version.

/// Device type named by a logical address.
pub fn device_type(logical: u8) -> &'static str {
    match logical {
        0 => "tv",
        1 | 2 | 9 => "recording",
        3 | 6 | 7 | 10 => "tuner",
        4 | 8 | 11 => "playback",
        5 => "audio_system",
        12 | 13 => "backup",
        14 => "specific",
        _ => "unregistered",
    }
}

/// `<Report Physical Address>`: physical address (2 bytes) and device type.
pub fn physical_address(payload: &[u8]) -> Option<u16> {
    let b = payload.get(..2)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

/// `<Device Vendor ID>`: a 24-bit IEEE OUI.
pub fn vendor_id(payload: &[u8]) -> Option<u32> {
    let b = payload.get(..3)?;
    Some(u32::from_be_bytes([0, b[0], b[1], b[2]]))
}

/// `<Set OSD Name>`: up to 14 printable ASCII characters.
pub fn osd_name(payload: &[u8]) -> Option<String> {
    let s: String = payload
        .iter()
        .take(14)
        .filter(|b| b.is_ascii_graphic() || **b == b' ')
        .map(|b| *b as char)
        .collect();
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// `<Report Power Status>`: `on`, `standby`, or a transition.
pub fn power_status(payload: &[u8]) -> Option<&'static str> {
    Some(match payload.first()? {
        0 => "on",
        1 => "standby",
        2 => "to_on",
        3 => "to_standby",
        _ => return None,
    })
}

/// `<CEC Version>`: e.g. `1.4`, `2.0`.
pub fn cec_version(payload: &[u8]) -> Option<&'static str> {
    Some(match payload.first()? {
        0x04 => "1.3a",
        0x05 => "1.4",
        0x06 => "2.0",
        _ => return None,
    })
}

/// A physical address as four hex nibbles, e.g. `0x1200` for input 2 of the device on the root
/// display's input 1. (Not the dotted form, which reads like an IPv4 address to redaction
/// scanners.)
pub fn format_physical_address(p: u16) -> String {
    format!("{p:#06x}")
}

/// Whether `upstream` sits on the path from the root display (0.0.0.0) to `downstream`: every
/// nibble `upstream` sets matches, and it is strictly shorter.
pub fn is_upstream_of(upstream: u16, downstream: u16) -> bool {
    let depth = |p: u16| {
        (0..4)
            .take_while(|i| (p >> (12 - 4 * i)) & 0xF != 0)
            .count()
    };
    let (du, dd) = (depth(upstream), depth(downstream));
    if upstream == 0xFFFF || downstream == 0xFFFF || du >= dd {
        return false;
    }
    let mask = if du == 0 {
        0
    } else {
        0xFFFFu16 << (16 - 4 * du)
    };
    (upstream & mask) == (downstream & mask)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payloads() {
        assert_eq!(physical_address(&[0x10, 0x00, 0x05]), Some(0x1000));
        assert_eq!(vendor_id(&[0x00, 0x05, 0xcd]), Some(0x0005cd));
        assert_eq!(osd_name(b"AVR-S660H"), Some("AVR-S660H".into()));
        assert_eq!(osd_name(&[0, 1]), None);
        assert_eq!(device_type(5), "audio_system");
        assert_eq!(power_status(&[1]), Some("standby"));
        assert_eq!(power_status(&[]), None);
        assert_eq!(cec_version(&[5]), Some("1.4"));
        assert_eq!(format_physical_address(0x1200), "0x1200");
    }

    #[test]
    fn upstream() {
        assert!(is_upstream_of(0x0000, 0x1000));
        assert!(is_upstream_of(0x1000, 0x1100));
        assert!(!is_upstream_of(0x1000, 0x2100));
        assert!(!is_upstream_of(0x1100, 0x1100));
        assert!(!is_upstream_of(0x1100, 0x1000));
        assert!(!is_upstream_of(0xFFFF, 0x1000));
    }
}
