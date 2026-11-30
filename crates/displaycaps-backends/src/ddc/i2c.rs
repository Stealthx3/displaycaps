// SPDX-License-Identifier: LGPL-2.1-or-later
//! `/dev/i2c-N` bound to the DDC/CI address. The only unsafe code is the `I2C_SLAVE` ioctl.
//!
//! The address is always [`DDC_CI_ADDRESS`] (0x37): the EDID's address (0x50) and every other
//! device on the bus are never addressed. `I2C_SLAVE` (not `I2C_SLAVE_FORCE`) fails with `EBUSY`
//! when a kernel driver owns the address, and then nothing is sent.
#![allow(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::time::Duration;

use displaycaps_parse::ddc::DDC_CI_ADDRESS;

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
        let f = OpenOptions::new().read(true).write(true).open(dev)?;
        // SAFETY: `f` is an open i2c-dev file descriptor for the call's duration, and I2C_SLAVE
        // takes an integer argument (the 7-bit address), not a pointer.
        unsafe { i2c_slave(f.as_raw_fd(), i32::from(DDC_CI_ADDRESS)) }
            .map_err(io::Error::from)?;
        Ok(Self(f))
    }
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
