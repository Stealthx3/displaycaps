// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from AudioCaps v1.0.0 (commit 24ef6cd) crates/audiocaps-backends/src/lib.rs.
//! DisplayCaps system access.
//!
//! - [`root::SystemRoot`]: every reader works on the live system or a captured fixture tree.
//! - [`manifest`]: the capture manifest shared with the capture tool.
//! - [`runtime::Runtime`]: the probe thread with per-backend deadlines and snapshot generations.
//! - [`probe::probe`]: one scoped probe without deadlines (fixtures, tests, tools).
//! - [`watch`]: change events for a watched scope (manual or timed triggers; hotplug and
//!   compositor event sources arrive with their backends).
//!
//! The environment layer (os-release, kernel, sandbox, display session), the sysfs DRM layers
//! (sink chain, host hardware, kernel driver), read-only KMS and the link inferred from it, the
//! compositor and, when the application opts in, the decode layer and the sink chain's DDC/CI
//! and CEC reads are done here. Nothing outside
//! the probe scope is read or reported.
//!
//! On Windows, [`windows`] reads the environment layer and, for `displaycaps windows-facts`, the
//! displays; the readers above exist on Linux only and their layers are `unknown`.

#[cfg(target_os = "linux")]
mod access;
/// Permission bits and ACLs of device nodes are Linux'; elsewhere no reader opens one.
#[cfg(not(target_os = "linux"))]
mod access {
    use displaycaps_model::UnknownReason;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Want {
        Read,
        ReadWrite,
    }

    /// No permission check outside Linux yet; the OS error codes there aren't errno.
    pub(crate) fn refused_reason(_: &str, _: Want) -> UnknownReason {
        UnknownReason::NotExposed
    }
}
pub mod cec;
pub mod compositor;
pub mod ddc;
pub mod decode;
pub(crate) mod drm;
mod environment;
pub mod manifest;
pub mod probe;
pub mod root;
pub mod runtime;
mod sandbox;
pub mod sink;
pub mod watch;
pub mod windows;

/// Whether a captured value is masked already: a hash, or a capture's number.
pub(crate) fn is_masked(s: &str) -> bool {
    s.starts_with("sha256:")
        || s.starts_with("redacted-serial-")
        || s.strip_prefix("container")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// A serial, or another id of one unit. What a capture masked is passed on as it is: hashed, one
/// capture's `container1` would match everyone's.
pub(crate) fn serial(s: &str) -> displaycaps_model::Sensitive {
    use displaycaps_model::{Sensitive, SensitiveKind, SensitiveValue};
    let mut id = Sensitive::new(SensitiveKind::Serial, s);
    if is_masked(s) {
        id.value = SensitiveValue::Redacted(s.to_string());
    }
    id
}

pub use drm::kms_facts;
#[doc(hidden)]
pub use drm::link::{
    Scenario as LinkScenario, explain as explain_link, scenario_endpoint as link_scenario_endpoint,
};

/// Entry points for the fuzz targets (`fuzz/`): the backends' parsers of untrusted bytes. Not
/// part of the API.
#[doc(hidden)]
pub mod fuzzing {
    /// `drm_info -j` output (fixtures).
    pub fn drm_info(data: &[u8]) {
        if let Ok(cards) = crate::drm::kms::from_drm_info(data) {
            for c in &cards {
                for k in &c.connectors {
                    let _ = crate::drm::kms::kms_state(c, k, &displaycaps_model::Selection::All, 0);
                    let _ = crate::drm::kms::modes(k);
                }
            }
        }
    }

    /// A kernel uevent message.
    pub fn uevent(data: &[u8]) {
        let _ = crate::drm::uevent::parse(data);
    }

    /// Compositor facts JSON, through the compositor layer for a few DRM-like endpoints.
    pub fn compositor(data: &[u8]) {
        crate::compositor::fuzz(data);
    }

    /// Decode facts JSON, through the decode layer for a DRM endpoint and a compositor one.
    pub fn decode(data: &[u8]) {
        crate::decode::fuzz(data);
    }

    /// DDC/CI facts JSON, through the sink chain layer.
    pub fn ddc(data: &[u8]) {
        crate::ddc::fuzz(data);
    }

    /// CEC facts JSON, through the sink chain layer of two HDMI endpoints.
    pub fn cec(data: &[u8]) {
        crate::cec::fuzz(data);
    }

    /// DDC/CI replies and capabilities strings (the bytes a monitor sends).
    pub fn ddc_parse(data: &[u8]) {
        use displaycaps_parse::ddc as p;
        // The first byte picks the feature; the rest is the reply.
        let (code, reply) = data.split_first().map_or((0x10, data), |(c, r)| (*c, r));
        if let Ok(p::VcpReply::Value { current, .. }) = p::parse_vcp_reply(code, reply) {
            let _ = p::value_meaning(code, current);
        }
        let _ = p::parse_capabilities_fragment(0, data);
        let _ = p::parse_capabilities(&String::from_utf8_lossy(data));
    }

    /// An `HDR_OUTPUT_METADATA` blob.
    pub fn hdr_metadata(data: &[u8]) {
        let _ = crate::drm::kms::decode_hdr_metadata(data);
    }
}
pub use probe::{probe, probe_with};
pub use root::SystemRoot;
pub use runtime::{Backend, ProbeOptions, Runtime};

#[cfg(test)]
pub(crate) mod testutil {
    //! A throwaway fixture directory for tests.

    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    use crate::manifest::{CAPTURE_FORMAT, CapturedSandbox, Manifest};

    static N: AtomicU32 = AtomicU32::new(0);

    /// A fixture directory removed on drop.
    pub(crate) struct TempFixture {
        pub dir: PathBuf,
    }

    impl TempFixture {
        /// Creates a fixture whose `/etc/os-release` is `os_release`.
        pub(crate) fn new(os_release: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "displaycaps-fixture-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::SeqCst)
            ));
            std::fs::create_dir_all(dir.join("root/etc")).expect("create fixture");
            std::fs::create_dir_all(dir.join("commands")).expect("create fixture");
            let manifest = Manifest {
                format: CAPTURE_FORMAT,
                tool_version: "test".into(),
                captured_at_ms: 1_000,
                sandbox: CapturedSandbox::default(),
                file_count: 1,
                commands: vec![],
                redaction: vec![],
                notes: vec![],
            };
            std::fs::write(
                dir.join("manifest.json"),
                serde_json::to_vec(&manifest).expect("manifest"),
            )
            .expect("write manifest");
            let f = Self { dir };
            f.set_os_release(os_release);
            f
        }

        /// Replaces `/etc/os-release` in the fixture.
        pub(crate) fn set_os_release(&self, text: &str) {
            std::fs::write(self.path().join("root/etc/os-release"), text).expect("write");
        }

        pub(crate) fn path(&self) -> &Path {
            &self.dir
        }
    }

    impl Drop for TempFixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}
