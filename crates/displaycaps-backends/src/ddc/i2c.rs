// SPDX-License-Identifier: LGPL-2.1-or-later
//! `/dev/i2c-N` bound to one of two addresses. The only unsafe code is the `I2C_SLAVE` ioctl.
//!
//! The address is [`DDC_CI_ADDRESS`] (0x37) for DDC/CI, or [`EDID_ADDRESS`] (0x50) only for
//! [`read_edid_block0`], the bus-matching fallback (a GPU driver that links no bus to its
//! connectors). No other address is ever used. `I2C_SLAVE` (not `I2C_SLAVE_FORCE`) fails with
//! `EBUSY` when a kernel driver owns the address, and then nothing is sent.
#![allow(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::time::Duration;

use displaycaps_parse::ddc::{DDC_CI_ADDRESS, EDID_ADDRESS};

use super::Wire;

// linux/i2c-dev.h: #define I2C_SLAVE 0x0703.
nix::ioctl_write_int_bad!(
    /// Sets the 7-bit address later reads and writes on the descriptor go to.
    i2c_slave,
    0x0703
);

/// An open DDC/CI bus.
pub(super) struct Bus(File);

impl Bus {
    /// Opens `dev` and binds it to 0x37.
    pub(super) fn open(dev: &str) -> io::Result<Self> {
        open_at(dev, DDC_CI_ADDRESS).map(Self)
    }
}

fn open_at(dev: &str, addr: u16) -> io::Result<File> {
    let f = OpenOptions::new().read(true).write(true).open(dev)?;
    // SAFETY: `f` is an open i2c-dev file descriptor for the call's duration, and I2C_SLAVE
    // takes an integer argument (the 7-bit address), not a pointer.
    unsafe { i2c_slave(f.as_raw_fd(), i32::from(addr)) }.map_err(io::Error::from)?;
    Ok(f)
}

/// Reads EDID block 0 from the monitor on `dev`: sets the EEPROM's address pointer to 0 (a
/// one-byte write, which stores nothing) and reads 128 bytes. Used only to find which of a GPU's
/// buses a connector's monitor is on.
pub(super) fn read_edid_block0(dev: &str) -> io::Result<Vec<u8>> {
    let mut f = open_at(dev, EDID_ADDRESS)?;
    f.write_all(&[0x00])?;
    let mut b = vec![0; 128];
    f.read_exact(&mut b)?;
    Ok(b)
}

impl Wire for Bus {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.write_all(bytes)
    }

    fn read(&mut self, len: usize) -> io::Result<Vec<u8>> {
        let mut v = vec![0; len];
        let n = self.0.read(&mut v)?;
        v.truncate(n);
        Ok(v)
    }

    fn wait(&mut self, d: Duration) {
        std::thread::sleep(d);
    }
}
