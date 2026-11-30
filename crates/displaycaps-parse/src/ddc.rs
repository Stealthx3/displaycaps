// SPDX-License-Identifier: LGPL-2.1-or-later
//! DDC/CI (VESA DDC/CI 1.1, MCCS 2.2): the bytes of the two read requests DisplayCaps sends
//! (Get VCP Feature and Capabilities Request), their replies, the capabilities string and the
//! names of the features and values it reports.
//!
//! Only read requests are built here: there is no Set VCP Feature, Save Current Settings or any
//! other request that changes the monitor.

/// The monitor's 7-bit I2C address for DDC/CI (8-bit 0x6E/0x6F).
pub const DDC_CI_ADDRESS: u16 = 0x37;
/// The EDID's I2C address, which DisplayCaps never uses.
pub const EDID_ADDRESS: u16 = 0x50;

const DEST_WRITE: u8 = 0x6E;
const HOST: u8 = 0x51;
const HOST_VIRTUAL: u8 = 0x50;

/// Bytes to read for a Get VCP Feature reply.
pub const VCP_REPLY_LEN: usize = 11;
/// Bytes to read for a capabilities fragment (up to 32 data bytes).
pub const CAPS_REPLY_LEN: usize = 38;

fn frame(payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(payload.len() + 3);
    v.push(HOST);
    v.push(0x80 | payload.len() as u8);
    v.extend_from_slice(payload);
    let chk = v.iter().fold(DEST_WRITE, |a, b| a ^ b);
    v.push(chk);
    v
}

/// The bytes written to address 0x37 to ask for one VCP feature's value.
pub fn get_vcp_request(code: u8) -> Vec<u8> {
    frame(&[0x01, code])
}

/// The bytes written to ask for the capabilities string from `offset`.
pub fn capabilities_request(offset: u16) -> Vec<u8> {
    let [h, l] = offset.to_be_bytes();
    frame(&[0xF3, h, l])
}

/// Why a reply couldn't be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyError {
    /// The monitor sent the null message: busy, or it doesn't answer this request.
    Null,
    /// Too short, a bad length byte or a bad checksum (worth one retry).
    Malformed(String),
    /// A reply to a different request.
    Unexpected(String),
}

impl std::fmt::Display for ReplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Null => f.write_str("null message (busy or not answered)"),
            Self::Malformed(s) => write!(f, "malformed reply: {s}"),
            Self::Unexpected(s) => write!(f, "unexpected reply: {s}"),
        }
    }
}

/// Checks a reply's frame and returns its payload.
fn payload(b: &[u8]) -> Result<&[u8], ReplyError> {
    if b.len() < 3 {
        return Err(ReplyError::Malformed(format!("{} bytes", b.len())));
    }
    if b[0] != DEST_WRITE {
        return Err(ReplyError::Malformed(format!("source byte {:#04x}", b[0])));
    }
    if b[1] & 0x80 == 0 {
        return Err(ReplyError::Malformed(format!("length byte {:#04x}", b[1])));
    }
    let n = usize::from(b[1] & 0x7F);
    if n == 0 {
        return Err(ReplyError::Null);
    }
    let Some(chk) = b.get(2 + n) else {
        return Err(ReplyError::Malformed(format!(
            "length {n} past the {} bytes read",
            b.len()
        )));
    };
    let want = b[..2 + n].iter().fold(HOST_VIRTUAL, |a, x| a ^ x);
    if *chk != want {
        return Err(ReplyError::Malformed(format!(
            "checksum {chk:#04x}, expected {want:#04x}"
        )));
    }
    Ok(&b[2..2 + n])
}

/// A Get VCP Feature reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VcpReply {
    /// The monitor doesn't support the feature.
    Unsupported,
    /// Current and maximum value.
    Value {
        /// `type` byte: 0 set parameter, 1 momentary.
        momentary: bool,
        /// Maximum value (`mh`, `ml`).
        maximum: u16,
        /// Current value (`sh`, `sl`).
        current: u16,
    },
}

/// Parses a Get VCP Feature reply for `code`.
pub fn parse_vcp_reply(code: u8, b: &[u8]) -> Result<VcpReply, ReplyError> {
    let p = payload(b)?;
    if p.first() != Some(&0x02) {
        return Err(ReplyError::Unexpected(format!(
            "opcode {:#04x}",
            p.first().copied().unwrap_or(0)
        )));
    }
    if p.len() < 8 {
        return Err(ReplyError::Malformed(format!(
            "payload of {} bytes",
            p.len()
        )));
    }
    if p[2] != code {
        return Err(ReplyError::Unexpected(format!(
            "feature {:#04x} instead of {code:#04x}",
            p[2]
        )));
    }
    match p[1] {
        0 => Ok(VcpReply::Value {
            momentary: p[3] == 1,
            maximum: u16::from_be_bytes([p[4], p[5]]),
            current: u16::from_be_bytes([p[6], p[7]]),
        }),
        1 => Ok(VcpReply::Unsupported),
        r => Err(ReplyError::Unexpected(format!("result code {r:#04x}"))),
    }
}

/// Parses a capabilities fragment asked for at `offset`; returns its data (empty at the end).
pub fn parse_capabilities_fragment(offset: u16, b: &[u8]) -> Result<Vec<u8>, ReplyError> {
    let p = payload(b)?;
    if p.first() != Some(&0xE3) || p.len() < 3 {
        return Err(ReplyError::Unexpected(format!(
            "opcode {:#04x}",
            p.first().copied().unwrap_or(0)
        )));
    }
    let got = u16::from_be_bytes([p[1], p[2]]);
    if got != offset {
        return Err(ReplyError::Unexpected(format!(
            "offset {got} instead of {offset}"
        )));
    }
    Ok(p[3..].to_vec())
}

/// A parsed capabilities string.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// `type(...)`, e.g. `LCD`.
    pub display_type: Option<String>,
    /// `model(...)`.
    pub model: Option<String>,
    /// `mccs_ver(...)`, e.g. `2.2`.
    pub mccs_version: Option<String>,
    /// `cmds(...)`: the DDC/CI commands the monitor accepts.
    pub commands: Vec<u8>,
    /// `vcp(...)`: features, with the values listed for non-continuous ones.
    pub vcp: Vec<(u8, Vec<u8>)>,
}

/// Top-level `key(value)` pairs of a capabilities string (values with their nested parentheses).
fn segments(s: &str) -> Vec<(String, String)> {
    let s = s.trim().trim_matches('\0').trim();
    let inner = s
        .strip_prefix('(')
        .and_then(|t| t.strip_suffix(')'))
        .unwrap_or(s);
    let mut out = vec![];
    let mut key = String::new();
    let mut val = String::new();
    let mut depth = 0usize;
    for c in inner.chars() {
        match c {
            '(' => {
                if depth > 0 {
                    val.push(c);
                }
                depth += 1;
            }
            ')' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    out.push((key.trim().to_ascii_lowercase(), val.trim().to_string()));
                    key.clear();
                    val.clear();
                } else {
                    val.push(c);
                }
            }
            _ if depth == 0 => key.push(c),
            _ => val.push(c),
        }
    }
    out
}

fn hex_bytes(s: &str) -> Vec<u8> {
    let mut out = vec![];
    let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if s.split_whitespace().all(|t| t.len() == 2) {
        for t in s.split_whitespace() {
            if let Ok(b) = u8::from_str_radix(t, 16) {
                out.push(b);
            }
        }
    } else {
        // Some monitors run codes together ("0204").
        let b = compact.as_bytes();
        for pair in b.chunks(2) {
            if let Ok(t) = std::str::from_utf8(pair)
                && let Ok(v) = u8::from_str_radix(t, 16)
            {
                out.push(v);
            }
        }
    }
    out
}

/// Parses the `vcp(...)` list: codes, each optionally followed by `(values)`.
fn vcp_list(s: &str) -> Vec<(u8, Vec<u8>)> {
    let mut out: Vec<(u8, Vec<u8>)> = vec![];
    let mut tok = String::new();
    let mut chars = s.chars().peekable();
    let flush = |tok: &mut String, out: &mut Vec<(u8, Vec<u8>)>| {
        for c in hex_bytes(tok) {
            out.push((c, vec![]));
        }
        tok.clear();
    };
    while let Some(c) = chars.next() {
        match c {
            '(' => {
                flush(&mut tok, &mut out);
                let mut depth = 1;
                let mut inner = String::new();
                for d in chars.by_ref() {
                    match d {
                        '(' => depth += 1,
                        ')' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    inner.push(d);
                }
                if let Some(last) = out.last_mut() {
                    // Nested lists (e.g. 0x60 on some monitors) keep only the top-level values.
                    let top: String = {
                        let mut d = 0;
                        inner
                            .chars()
                            .filter(|c| {
                                match c {
                                    '(' => d += 1,
                                    ')' => d -= 1,
                                    _ => {}
                                }
                                d == 0 && *c != ')'
                            })
                            .collect()
                    };
                    last.1 = hex_bytes(&top);
                }
            }
            c if c.is_ascii_hexdigit() => tok.push(c),
            _ => flush(&mut tok, &mut out),
        }
    }
    flush(&mut tok, &mut out);
    out
}

/// Parses a capabilities string; unknown keys are ignored.
pub fn parse_capabilities(s: &str) -> Capabilities {
    let mut c = Capabilities::default();
    for (k, v) in segments(s) {
        let some = |v: String| (!v.is_empty()).then_some(v);
        match k.as_str() {
            "type" => c.display_type = some(v),
            "model" => c.model = some(v),
            "mccs_ver" => c.mccs_version = some(v),
            "cmds" => c.commands = hex_bytes(&v),
            "vcp" => c.vcp = vcp_list(&v),
            _ => {}
        }
    }
    c
}

/// The features read when the application names none: MCCS version, input source,
/// brightness, contrast, colour preset, display mode, power mode and firmware level.
pub const DEFAULT_CODES: [u8; 8] = [0xDF, 0x60, 0x10, 0x12, 0x14, 0xDC, 0xD6, 0xC9];

/// MCCS 2.2 feature name for a VCP code.
pub fn feature_name(code: u8) -> Option<&'static str> {
    Some(match code {
        0x02 => "new_control_value",
        0x04 => "restore_factory_defaults",
        0x05 => "restore_factory_brightness_contrast",
        0x08 => "restore_factory_color",
        0x0B => "color_temperature_increment",
        0x0C => "color_temperature_request",
        0x10 => "brightness",
        0x12 => "contrast",
        0x14 => "color_preset",
        0x16 => "video_gain_red",
        0x18 => "video_gain_green",
        0x1A => "video_gain_blue",
        0x52 => "active_control",
        0x60 => "input_source",
        0x62 => "audio_speaker_volume",
        0x6C => "video_black_level_red",
        0x6E => "video_black_level_green",
        0x70 => "video_black_level_blue",
        0x72 => "gamma",
        0x86 => "display_scaling",
        0x87 => "sharpness",
        0x8D => "audio_mute",
        0xAA => "screen_orientation",
        0xAC => "horizontal_frequency",
        0xAE => "vertical_frequency",
        0xB2 => "flat_panel_subpixel_layout",
        0xB6 => "display_technology_type",
        0xC0 => "display_usage_time",
        0xC6 => "application_enable_key",
        0xC8 => "display_controller_type",
        0xC9 => "display_firmware_level",
        0xCA => "osd",
        0xCC => "osd_language",
        0xD6 => "power_mode",
        0xDC => "display_mode",
        0xDF => "vcp_version",
        _ => return None,
    })
}

/// Whether a feature is continuous (a level between 0 and its maximum).
pub fn is_continuous(code: u8) -> Option<bool> {
    match code {
        0x10 | 0x12 | 0x16 | 0x18 | 0x1A | 0x62 | 0x6C | 0x6E | 0x70 | 0x87 => Some(true),
        0x14 | 0x60 | 0x8D | 0xAA | 0xB2 | 0xB6 | 0xCA | 0xCC | 0xD6 | 0xDC => Some(false),
        _ => None,
    }
}

/// The meaning of a non-continuous feature's value, or a formatted value for version-like
/// features (`0xDF`, `0xC9`: `major.minor`).
pub fn value_meaning(code: u8, current: u16) -> Option<String> {
    let [sh, sl] = current.to_be_bytes();
    let name = |s: &str| Some(s.to_string());
    match code {
        0xDF | 0xC9 => Some(format!("{sh}.{sl}")),
        0x60 => match sl {
            0x01 => name("vga_1"),
            0x02 => name("vga_2"),
            0x03 => name("dvi_1"),
            0x04 => name("dvi_2"),
            0x05 => name("composite_1"),
            0x06 => name("composite_2"),
            0x07 => name("s_video_1"),
            0x08 => name("s_video_2"),
            0x09 => name("tuner_1"),
            0x0A => name("tuner_2"),
            0x0B => name("tuner_3"),
            0x0C => name("component_1"),
            0x0D => name("component_2"),
            0x0E => name("component_3"),
            0x0F => name("displayport_1"),
            0x10 => name("displayport_2"),
            0x11 => name("hdmi_1"),
            0x12 => name("hdmi_2"),
            _ => None,
        },
        0x14 => match sl {
            0x01 => name("srgb"),
            0x02 => name("native"),
            0x03 => name("4000k"),
            0x04 => name("5000k"),
            0x05 => name("6500k"),
            0x06 => name("7500k"),
            0x07 => name("8200k"),
            0x08 => name("9300k"),
            0x09 => name("10000k"),
            0x0A => name("11500k"),
            0x0B => name("user_1"),
            0x0C => name("user_2"),
            0x0D => name("user_3"),
            _ => None,
        },
        0xD6 => match sl {
            0x01 => name("on"),
            0x02 => name("standby"),
            0x03 => name("suspend"),
            0x04 => name("off"),
            0x05 => name("off_hard"),
            _ => None,
        },
        0xDC => match sl {
            0x00 => name("standard"),
            0x01 => name("productivity"),
            0x02 => name("mixed"),
            0x03 => name("movie"),
            0x04 => name("user_defined"),
            0x05 => name("games"),
            0x06 => name("sports"),
            0x07 => name("professional"),
            0x08 => name("standard_intermediate_power"),
            0x09 => name("standard_low_power"),
            0x0A => name("demonstration"),
            0xF0 => name("dynamic_contrast"),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(payload: &[u8]) -> Vec<u8> {
        let mut v = vec![0x6E, 0x80 | payload.len() as u8];
        v.extend_from_slice(payload);
        let chk = v.iter().fold(0x50, |a, b| a ^ b);
        v.push(chk);
        v
    }

    #[test]
    fn requests_match_the_standard() {
        // ddcutil's Get VCP for brightness: 51 82 01 10 ac.
        assert_eq!(get_vcp_request(0x10), vec![0x51, 0x82, 0x01, 0x10, 0xAC]);
        // Capabilities request at offset 0: 51 83 f3 00 00 4f.
        assert_eq!(
            capabilities_request(0),
            vec![0x51, 0x83, 0xF3, 0x00, 0x00, 0x4F]
        );
        assert_eq!(capabilities_request(32)[3..5], [0x00, 0x20]);
    }

    #[test]
    fn vcp_replies() {
        let r = reply(&[0x02, 0x00, 0x10, 0x00, 0x00, 0x64, 0x00, 0x32]);
        assert_eq!(
            parse_vcp_reply(0x10, &r),
            Ok(VcpReply::Value {
                momentary: false,
                maximum: 100,
                current: 50
            })
        );
        let mut padded = r.clone();
        padded.extend_from_slice(&[0, 0]);
        assert!(parse_vcp_reply(0x10, &padded).is_ok());
        let u = reply(&[0x02, 0x01, 0x10, 0, 0, 0, 0, 0]);
        assert_eq!(parse_vcp_reply(0x10, &u), Ok(VcpReply::Unsupported));
        assert_eq!(
            parse_vcp_reply(0x10, &[0x6E, 0x80, 0xBE]),
            Err(ReplyError::Null)
        );
        let mut bad = r.clone();
        bad[10] ^= 1;
        assert!(matches!(
            parse_vcp_reply(0x10, &bad),
            Err(ReplyError::Malformed(_))
        ));
        assert!(matches!(
            parse_vcp_reply(0x12, &r),
            Err(ReplyError::Unexpected(_))
        ));
        assert!(parse_vcp_reply(0x10, &[]).is_err());
        assert!(parse_vcp_reply(0x10, &[0x6E, 0xFF, 0]).is_err());
    }

    #[test]
    fn capabilities_fragments_and_string() {
        let f = reply(&[0xE3, 0x00, 0x00, b'(', b'a', b')']);
        assert_eq!(parse_capabilities_fragment(0, &f), Ok(b"(a)".to_vec()));
        assert!(parse_capabilities_fragment(32, &f).is_err());
        let end = reply(&[0xE3, 0x00, 0x03]);
        assert_eq!(parse_capabilities_fragment(3, &end), Ok(vec![]));

        let s = "(prot(monitor)type(LCD)model(ABC27)cmds(01 02 03 0C E3 F3)vcp(02 04 10 12 14(01 05 08 0B) 60(0F 11 12) D6(01 04) DC(00 03 05) DF)mccs_ver(2.2))\0";
        let c = parse_capabilities(s);
        assert_eq!(c.display_type.as_deref(), Some("LCD"));
        assert_eq!(c.model.as_deref(), Some("ABC27"));
        assert_eq!(c.mccs_version.as_deref(), Some("2.2"));
        assert_eq!(c.commands, vec![0x01, 0x02, 0x03, 0x0C, 0xE3, 0xF3]);
        assert_eq!(c.vcp[0], (0x02, vec![]));
        assert!(c.vcp.contains(&(0x60, vec![0x0F, 0x11, 0x12])));
        assert!(c.vcp.contains(&(0x14, vec![0x01, 0x05, 0x08, 0x0B])));
        assert_eq!(c.vcp.last(), Some(&(0xDF, vec![])));
        // Run-together codes, nested value lists and junk don't break it.
        let c = parse_capabilities("vcp(1012 60(0F(1 2) 11))cmds(0102");
        assert_eq!(c.vcp[0], (0x10, vec![]));
        assert_eq!(c.vcp[2], (0x60, vec![0x0F, 0x11]));
        assert_eq!(parse_capabilities(")))(((").vcp, vec![]);
    }

    #[test]
    fn names_and_values() {
        assert_eq!(feature_name(0x60), Some("input_source"));
        assert_eq!(value_meaning(0x60, 0x0011), Some("hdmi_1".into()));
        assert_eq!(value_meaning(0xDF, 0x0202), Some("2.2".into()));
        assert_eq!(value_meaning(0xD6, 0x0001), Some("on".into()));
        assert_eq!(value_meaning(0x10, 50), None);
        assert_eq!(is_continuous(0x10), Some(true));
        for c in DEFAULT_CODES {
            assert!(feature_name(c).is_some());
        }
    }
}
