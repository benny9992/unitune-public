//! A raw serial port on Linux (the GPS on ttyAMA0).

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;

pub struct Serial {
    file: File,
}

fn speed_constant(baud: u32) -> io::Result<libc::speed_t> {
    Ok(match baud {
        4800 => libc::B4800,
        9600 => libc::B9600,
        19_200 => libc::B19200,
        38_400 => libc::B38400,
        57_600 => libc::B57600,
        115_200 => libc::B115200,
        230_400 => libc::B230400,
        _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "unusual speed")),
    })
}

fn check(result: libc::c_int) -> io::Result<()> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

impl Serial {
    pub fn open(path: &str, baud: u32) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOCTTY)
            .open(path)?;
        let mut serial = Self { file };
        serial.set_speed(baud)?;
        Ok(serial)
    }

    /// Raw 8N1 at this speed. A read waits up to 0.2 s and may return 0.
    pub fn set_speed(&mut self, baud: u32) -> io::Result<()> {
        let fd = self.file.as_raw_fd();
        // SAFETY: the termios struct is filled by tcgetattr before use and
        // the descriptor is open for the life of `self`.
        unsafe {
            let mut options: libc::termios = std::mem::zeroed();
            check(libc::tcgetattr(fd, &mut options))?;
            libc::cfmakeraw(&mut options);
            options.c_cflag |= libc::CLOCAL | libc::CREAD;
            options.c_cflag &= !(libc::CRTSCTS | libc::CSTOPB | libc::PARENB);
            options.c_cc[libc::VMIN] = 0;
            options.c_cc[libc::VTIME] = 2;
            check(libc::cfsetspeed(&mut options, speed_constant(baud)?))?;
            check(libc::tcsetattr(fd, libc::TCSANOW, &options))?;
            check(libc::tcflush(fd, libc::TCIFLUSH))?;
        }
        Ok(())
    }

    pub fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self.file.read(buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => Ok(0),
            other => other,
        }
    }

    pub fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.write_all(bytes)
    }

    /// Wait until everything written has gone out of the port.
    pub fn drain(&mut self) -> io::Result<()> {
        // SAFETY: the descriptor is open for the life of `self`.
        check(unsafe { libc::tcdrain(self.file.as_raw_fd()) })
    }
}
