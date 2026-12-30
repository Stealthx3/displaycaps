// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from InputCaps (commit a4430a8, MIT OR Apache-2.0) crates/inputcaps-backends/src/evdev.rs
// (`dac_allows_read`, `read_acl`, `parse_acl`, `dac_read`): generalised to read and write access,
// for the refinement pass of 30 Dec 2026 (C-18).
//! Why an open was refused: the account's file permissions, or a sandbox.
//!
//! The kernel refuses an `open` with `EACCES` both when the file's mode and ACL don't let the
//! account in and when a security module (a strict snap's AppArmor profile) stands in the way.
//! Only the second is a sandbox permission ([`UnknownReason::NotGranted`]). The file's mode and ACL
//! can still be read when the open is refused, so the two are told apart by evaluating them the way
//! the kernel does: if they allow the access, something else refused it.
//!
//! Device nodes are read directly, never through [`crate::SystemRoot`] (it refuses `/dev`).
// getxattr has no safe wrapper in nix; the one call is checked below.
#![allow(unsafe_code)]

use displaycaps_model::UnknownReason;

/// The access an open needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Want {
    /// `O_RDONLY`.
    Read,
    /// `O_RDWR` (or connecting to a socket, which needs write permission).
    ReadWrite,
}

impl Want {
    fn bits(self) -> u16 {
        match self {
            Self::Read => 4,
            Self::ReadWrite => 6,
        }
    }
}

/// The reason for an `EACCES`/`EPERM` on `path`: [`UnknownReason::NotGranted`] when the file's
/// permissions allow `want` (a sandbox refused it), else [`UnknownReason::PermissionDenied`].
pub(crate) fn refused_reason(path: &str, want: Want) -> UnknownReason {
    if dac_allows(path, want) {
        UnknownReason::NotGranted
    } else {
        UnknownReason::PermissionDenied
    }
}

/// Whether the file permissions (mode bits and POSIX ACL, the way the kernel checks them) let this
/// process have `want` on `path`. A strict snap's AppArmor profile refuses `open`, but not `stat`
/// or reading the ACL.
pub(crate) fn dac_allows(path: &str, want: Want) -> bool {
    use nix::unistd::{getegid, geteuid, getgroups};
    let Ok(st) = nix::sys::stat::stat(path) else {
        return false;
    };
    let uid = geteuid().as_raw();
    let mut groups: Vec<u32> = getgroups()
        .unwrap_or_default()
        .iter()
        .map(|g| g.as_raw())
        .collect();
    groups.push(getegid().as_raw());
    let acl = read_acl(path);
    dac(
        st.st_mode,
        st.st_uid,
        st.st_gid,
        uid,
        &groups,
        acl.as_deref(),
        want.bits(),
    )
}

/// `system.posix_acl_access` as (tag, perm, id) entries, when the file has one. A long ACL
/// (more than the first buffer holds) is read again at the size the kernel reports.
fn read_acl(path: &str) -> Option<Vec<(u16, u16, u32)>> {
    let c = std::ffi::CString::new(path).ok()?;
    let name = c"system.posix_acl_access";
    let get = |buf: &mut [u8]| {
        // SAFETY: `c` and `name` are NUL-terminated; `buf` is writable for its full length (a
        // zero length asks only for the size and writes nothing).
        unsafe {
            nix::libc::getxattr(
                c.as_ptr(),
                name.as_ptr(),
                buf.as_mut_ptr().cast(),
                buf.len(),
            )
        }
    };
    let mut buf = vec![0u8; 512];
    let mut n = get(&mut buf);
    if n < 0 && nix::errno::Errno::last() == nix::errno::Errno::ERANGE {
        let size = usize::try_from(get(&mut [])).ok()?;
        buf = vec![0u8; size];
        n = get(&mut buf);
    }
    let n = usize::try_from(n).ok()?;
    parse_acl(buf.get(..n)?)
}

fn parse_acl(b: &[u8]) -> Option<Vec<(u16, u16, u32)>> {
    // Version 2 header, then 8-byte entries: tag u16, perm u16, id u32 (little-endian).
    let (head, rest) = b.split_first_chunk::<4>()?;
    if u32::from_le_bytes(*head) != 2 {
        return None;
    }
    let (entries, _) = rest.as_chunks::<8>();
    Some(
        entries
            .iter()
            .map(|e| {
                (
                    u16::from_le_bytes([e[0], e[1]]),
                    u16::from_le_bytes([e[2], e[3]]),
                    u32::from_le_bytes([e[4], e[5], e[6], e[7]]),
                )
            })
            .collect(),
    )
}

/// The kernel's permission check for the access bits `want` (4 read, 2 write): owner, named
/// users, groups, other; the ACL mask limits named users and every group.
fn dac(
    mode: u32,
    owner: u32,
    group: u32,
    uid: u32,
    groups: &[u32],
    acl: Option<&[(u16, u16, u32)]>,
    want: u16,
) -> bool {
    const USER: u16 = 0x02;
    const GROUP_OBJ: u16 = 0x04;
    const GROUP: u16 = 0x08;
    const MASK: u16 = 0x10;
    let has = |bits: u16| bits & want == want;
    if uid == 0 {
        return true;
    }
    let class = |shift: u32| ((mode >> shift) & 0o7) as u16;
    if uid == owner {
        return has(class(6));
    }
    let Some(acl) = acl else {
        if groups.contains(&group) {
            return has(class(3));
        }
        return has(class(0));
    };
    let mask = acl.iter().find(|e| e.0 == MASK).map_or(0o7, |e| e.1);
    if let Some(e) = acl.iter().find(|e| e.0 == USER && e.2 == uid) {
        return has(e.1 & mask);
    }
    // With an ACL the owning group's class is the GROUP_OBJ entry, masked.
    let group_obj = acl
        .iter()
        .find(|e| e.0 == GROUP_OBJ)
        .map_or(class(3), |e| e.1);
    let mut matched = false;
    if groups.contains(&group) {
        matched = true;
        if has(group_obj & mask) {
            return true;
        }
    }
    for e in acl.iter().filter(|e| e.0 == GROUP && groups.contains(&e.2)) {
        matched = true;
        if has(e.1 & mask) {
            return true;
        }
    }
    if matched {
        return false;
    }
    has(class(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dac_follows_the_kernel() {
        // crw-rw---- root:video (44), user 1000 in video.
        assert!(dac(0o20660, 0, 44, 1000, &[1000, 44], None, 6));
        assert!(!dac(0o20660, 0, 44, 1000, &[1000], None, 6));
        assert!(!dac(0o20660, 0, 44, 1000, &[1000], None, 4));
        // crw-r--r--: read for others, not write.
        assert!(dac(0o20644, 0, 44, 1000, &[1000], None, 4));
        assert!(!dac(0o20644, 0, 44, 1000, &[1000], None, 6));
        // uaccess: user:1000:rw- with mask rw-.
        let acl = [
            (0x01, 6, u32::MAX),
            (0x02, 6, 1000),
            (0x04, 6, u32::MAX),
            (0x10, 6, u32::MAX),
            (0x20, 0, u32::MAX),
        ];
        assert!(dac(0o20660, 0, 44, 1000, &[1000], Some(&acl), 6));
        assert!(!dac(0o20660, 0, 44, 1001, &[1001], Some(&acl), 4));
        // A mask with read only limits the named user to read.
        let masked = [
            (0x01, 6, u32::MAX),
            (0x02, 6, 1000),
            (0x04, 6, u32::MAX),
            (0x10, 4, u32::MAX),
            (0x20, 0, u32::MAX),
        ];
        assert!(dac(0o20660, 0, 44, 1000, &[1000], Some(&masked), 4));
        assert!(!dac(0o20660, 0, 44, 1000, &[1000], Some(&masked), 6));
        let mut raw = 2u32.to_le_bytes().to_vec();
        for (t, p, i) in acl {
            raw.extend_from_slice(&u16::to_le_bytes(t));
            raw.extend_from_slice(&u16::to_le_bytes(p));
            raw.extend_from_slice(&u32::to_le_bytes(i));
        }
        assert_eq!(parse_acl(&raw).unwrap(), acl);
        assert!(parse_acl(&[1, 0, 0, 0]).is_none());
    }

    #[test]
    fn a_long_acl_is_read_in_full() {
        // 80 named-group entries make the ACL 4 + 85 * 8 = 684 bytes, past the first buffer.
        let dir = std::env::temp_dir().join(format!("dc-acl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("node");
        std::fs::write(&f, "").unwrap();
        let mut entries = vec![(0x01u16, 6u16, u32::MAX), (0x04, 0, u32::MAX)];
        entries.extend((0..80).map(|g| (0x08, 4, 50_000 + g)));
        entries.extend([(0x10, 6, u32::MAX), (0x20, 0, u32::MAX)]);
        let mut raw = 2u32.to_le_bytes().to_vec();
        for (t, p, i) in &entries {
            raw.extend_from_slice(&t.to_le_bytes());
            raw.extend_from_slice(&p.to_le_bytes());
            raw.extend_from_slice(&i.to_le_bytes());
        }
        let path = std::ffi::CString::new(f.to_str().unwrap()).unwrap();
        // SAFETY: NUL-terminated strings and a buffer valid for its length.
        let rc = unsafe {
            nix::libc::setxattr(
                path.as_ptr(),
                c"system.posix_acl_access".as_ptr(),
                raw.as_ptr().cast(),
                raw.len(),
                0,
            )
        };
        if rc != 0 {
            // A filesystem without POSIX ACLs (tmpfs without the option): nothing to check.
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let got = read_acl(f.to_str().unwrap()).expect("the whole ACL");
        assert_eq!(got.len(), entries.len());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_file_is_not_a_sandbox_refusal() {
        assert_eq!(
            refused_reason("/nonexistent/node", Want::Read),
            UnknownReason::PermissionDenied
        );
    }
}
