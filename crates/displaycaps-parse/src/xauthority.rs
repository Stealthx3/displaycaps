// SPDX-License-Identifier: LGPL-2.1-or-later
//! `.Xauthority` files: the entry an X11 connection authenticates with.
//!
//! The file is a list of entries, each a big-endian family and four counted strings: address,
//! display number, protocol name and data. [`mit_cookie`] picks an entry by the rules of libXau's
//! `XauGetBestAuthByAddr`. It borrows from the input and copies nothing, so a caller that
//! overwrites its buffer leaves no second copy of the cookie.

/// An IPv4 address (4 bytes).
pub const FAMILY_INTERNET: u16 = 0;
/// An IPv6 address (16 bytes).
pub const FAMILY_INTERNET6: u16 = 6;
/// This machine: the address is its host name.
pub const FAMILY_LOCAL: u16 = 256;
/// Matches every address.
pub const FAMILY_WILD: u16 = 65535;

/// The one protocol DisplayCaps offers.
pub const MIT_MAGIC_COOKIE: &[u8] = b"MIT-MAGIC-COOKIE-1";

struct Entry<'a> {
    family: u16,
    address: &'a [u8],
    number: &'a [u8],
    name: &'a [u8],
    data: &'a [u8],
}

fn short(rest: &mut &[u8]) -> Option<u16> {
    let (v, r) = rest.split_first_chunk::<2>()?;
    *rest = r;
    Some(u16::from_be_bytes(*v))
}

fn counted<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let len = usize::from(short(rest)?);
    let (v, r) = rest.split_at_checked(len)?;
    *rest = r;
    Some(v)
}

fn entry<'a>(rest: &mut &'a [u8]) -> Option<Entry<'a>> {
    Some(Entry {
        family: short(rest)?,
        address: counted(rest)?,
        number: counted(rest)?,
        name: counted(rest)?,
        data: counted(rest)?,
    })
}

/// The `MIT-MAGIC-COOKIE-1` data for a server at `address` of `family` with the display `number`
/// (decimal digits), or `None` when no entry fits.
///
/// As in libXau: the first fitting entry counts; an entry of [`FAMILY_WILD`] fits every address, and
/// one without a number every display; reading stops at the first incomplete entry. An entry
/// without data means no authorization, as in libxcb.
pub fn mit_cookie<'a>(
    file: &'a [u8],
    family: u16,
    address: &[u8],
    number: &[u8],
) -> Option<&'a [u8]> {
    let mut rest = file;
    while let Some(e) = entry(&mut rest) {
        let address_fits =
            e.family == FAMILY_WILD || (e.family == family && e.address == address);
        let number_fits = e.number.is_empty() || e.number == number;
        if address_fits && number_fits && e.name == MIT_MAGIC_COOKIE {
            return (!e.data.is_empty()).then_some(e.data);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(out: &mut Vec<u8>, family: u16, parts: [&[u8]; 4]) {
        out.extend(family.to_be_bytes());
        for p in parts {
            out.extend(u16::try_from(p.len()).unwrap().to_be_bytes());
            out.extend(p);
        }
    }

    fn file(entries: &[(u16, [&[u8]; 4])]) -> Vec<u8> {
        let mut f = vec![];
        for (family, parts) in entries {
            put(&mut f, *family, *parts);
        }
        f
    }

    fn local<'a>(f: &'a [u8]) -> Option<&'a [u8]> {
        mit_cookie(f, FAMILY_LOCAL, b"box", b"7")
    }

    const M: &[u8] = MIT_MAGIC_COOKIE;

    #[test]
    fn address_number_and_wildcards() {
        let f = file(&[
            (FAMILY_LOCAL, [b"other", b"7", M, b"a"]),
            (FAMILY_LOCAL, [b"box", b"70", M, b"b"]),
            (FAMILY_INTERNET, [b"box", b"7", M, b"c"]),
            (FAMILY_LOCAL, [b"box", b"7", b"SOMETHING-ELSE", b"d"]),
            (FAMILY_LOCAL, [b"box", b"7", M, b"\0\xff\0"]),
            (FAMILY_LOCAL, [b"box", b"7", M, b"later"]),
        ]);
        assert_eq!(local(&f), Some(&b"\0\xff\0"[..]));
        assert_eq!(
            mit_cookie(&f, FAMILY_INTERNET, &[192, 0, 2, 1], b"7"),
            None
        );
        let wild = file(&[(FAMILY_WILD, [b"x", b"", M, b"w"])]);
        assert_eq!(local(&wild), Some(&b"w"[..]));
        let no_number = file(&[(FAMILY_LOCAL, [b"box", b"", M, b"n"])]);
        assert_eq!(local(&no_number), Some(&b"n"[..]));
    }

    #[test]
    fn a_fitting_entry_without_data_means_none() {
        let f = file(&[
            (FAMILY_LOCAL, [b"box", b"7", M, b""]),
            (FAMILY_LOCAL, [b"box", b"7", M, b"second"]),
        ]);
        assert_eq!(local(&f), None);
    }

    #[test]
    fn broken_files() {
        let good = file(&[(FAMILY_LOCAL, [b"box", b"7", M, b"0123456789abcdef"])]);
        for n in 0..good.len() {
            assert_eq!(local(&good[..n]), None, "cut at {n}");
        }
        assert_eq!(local(&good), Some(&b"0123456789abcdef"[..]));
        // A length past the end stops the reading; what came before still counts.
        let mut f = good.clone();
        f.extend([1, 0, 0xff, 0xff, 1, 2, 3]);
        assert!(local(&f).is_some());
        let mut f = vec![1, 0, 0xff, 0xff, 1, 2, 3];
        f.extend(&good);
        assert_eq!(local(&f), None);
        assert_eq!(local(&[0xff; 4096]), None);
        assert_eq!(local(&[0; 4096]), None);
    }
}
