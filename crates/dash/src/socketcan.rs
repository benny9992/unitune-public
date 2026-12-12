//! Reading CAN frames from a Linux SocketCAN interface (can0 on the dash,
//! vcan0 at the desk).

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::mpsc::Sender;
use std::time::Duration;

use crate::clock::Clock;
use crate::frame::Frame;
use crate::live::Event;

pub struct CanSocket {
    fd: OwnedFd,
}

fn check(result: libc::c_int) -> io::Result<libc::c_int> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

impl CanSocket {
    pub fn open(interface: &str) -> io::Result<Self> {
        let name = std::ffi::CString::new(interface)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "bad interface name"))?;
        // SAFETY: plain socket calls on a descriptor this function owns;
        // every struct passed is zeroed and sized for the call.
        unsafe {
            let raw = check(libc::socket(
                libc::PF_CAN,
                libc::SOCK_RAW | libc::SOCK_CLOEXEC,
                libc::CAN_RAW,
            ))?;
            let fd = OwnedFd::from_raw_fd(raw);
            let index = libc::if_nametoindex(name.as_ptr());
            if index == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut address: libc::sockaddr_can = std::mem::zeroed();
            address.can_family = libc::AF_CAN as libc::sa_family_t;
            address.can_ifindex = index as libc::c_int;
            check(libc::bind(
                fd.as_raw_fd(),
                (&address as *const libc::sockaddr_can).cast(),
                std::mem::size_of::<libc::sockaddr_can>() as libc::socklen_t,
            ))?;
            let wait = libc::timeval {
                tv_sec: 0,
                tv_usec: 200_000,
            };
            check(libc::setsockopt(
                fd.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_RCVTIMEO,
                (&wait as *const libc::timeval).cast(),
                std::mem::size_of::<libc::timeval>() as libc::socklen_t,
            ))?;
            // A bigger receive buffer, so a slow moment in the app does not
            // drop frames; the kernel caps it at its own limit.
            let size: libc::c_int = 1 << 20;
            let _ = libc::setsockopt(
                fd.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_RCVBUF,
                (&size as *const libc::c_int).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
            Ok(Self { fd })
        }
    }

    /// The next data frame, or `None` after 0.2 s with nothing.
    pub fn read(&self) -> io::Result<Option<Frame>> {
        loop {
            // SAFETY: reads at most one can_frame into a zeroed one.
            let (count, frame) = unsafe {
                let mut frame: libc::can_frame = std::mem::zeroed();
                let count = libc::read(
                    self.fd.as_raw_fd(),
                    (&mut frame as *mut libc::can_frame).cast(),
                    std::mem::size_of::<libc::can_frame>(),
                );
                (count, frame)
            };
            if count < 0 {
                let error = io::Error::last_os_error();
                return match error.kind() {
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => Ok(None),
                    io::ErrorKind::Interrupted => continue,
                    _ => Err(error),
                };
            }
            if (count as usize) < std::mem::size_of::<libc::can_frame>() {
                continue;
            }
            if frame.can_id & (libc::CAN_ERR_FLAG | libc::CAN_RTR_FLAG) != 0 {
                continue;
            }
            let extended = frame.can_id & libc::CAN_EFF_FLAG != 0;
            let id = if extended {
                frame.can_id & libc::CAN_EFF_MASK
            } else {
                frame.can_id & libc::CAN_SFF_MASK
            };
            let len = usize::from(frame.can_dlc.min(8));
            return Ok(Some(Frame::new(id, extended, &frame.data[..len])));
        }
    }
}

/// Pass on every frame from the interface until the app closes. Tries to
/// open it again every second while it is missing or down.
pub fn run(interface: String, clock: Clock, events: Sender<Event>) {
    loop {
        match CanSocket::open(&interface) {
            Ok(socket) => {
                let _ = events.send(Event::CanNote(format!("Reading {interface}.")));
                loop {
                    match socket.read() {
                        Ok(Some(frame)) => {
                            if events.send(Event::Can(clock.micros(), frame)).is_err() {
                                return;
                            }
                        }
                        Ok(None) => {}
                        Err(error) => {
                            let _ = events
                                .send(Event::CanNote(format!("{interface} stopped: {error}")));
                            break;
                        }
                    }
                }
            }
            Err(error) => {
                if events
                    .send(Event::CanNote(format!(
                        "{interface} could not be opened: {error}"
                    )))
                    .is_err()
                {
                    return;
                }
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// How many frames the CAN chip or Linux dropped, from the interface's own
/// counters. The MCP2515 holds only two frames, so `rx_over_errors`
/// counting up means it is not keeping up with the bus.
pub fn missed(interface: &str) -> Option<(u64, u64)> {
    let read = |name: &str| {
        std::fs::read_to_string(format!("/sys/class/net/{interface}/statistics/{name}"))
            .ok()?
            .trim()
            .parse::<u64>()
            .ok()
    };
    Some((read("rx_over_errors")?, read("rx_dropped")?))
}

/// The bitrate the interface is set to, from `ip -details link show`.
pub fn bitrate(interface: &str) -> Option<u32> {
    let output = std::process::Command::new("ip")
        .args(["-details", "link", "show", interface])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut words = text.split_whitespace();
    while let Some(word) = words.next() {
        if word == "bitrate" {
            return words.next()?.parse().ok();
        }
    }
    None
}
