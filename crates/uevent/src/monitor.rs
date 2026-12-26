// Clean-room libudev replacement: the hotplug monitor (`struct
// udev_monitor`) on a NETLINK_KOBJECT_UEVENT socket (netlink(7) and the
// kernel's hotplug documentation). No upstream file is translated.

//! Hotplug monitor.

use std::io::{self, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};

use rustix::io::Errno;
use rustix::net::netlink::{self, SocketAddrNetlink};
use rustix::net::{
    AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SocketFlags,
    SocketType, bind, recvmsg, socket_with, sockopt,
};

use crate::device::Device;
use crate::udev::Udev;
use crate::wire;

/// Which events a monitor receives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MonitorSource {
    /// Raw kernel uevents (multicast group 1). Device nodes exist, but a
    /// udev daemon, if any, may not have processed the device yet.
    Kernel,
    /// Events re-broadcast by a udev daemon after processing (group 2).
    Udev,
}

impl MonitorSource {
    fn group(self) -> u32 {
        match self {
            Self::Kernel => wire::KERNEL_GROUP,
            Self::Udev => wire::UDEV_GROUP,
        }
    }
}

/// Size of the receive buffer for one message. Kernel uevents are at most
/// 2 KiB; daemon messages carry more properties.
const MESSAGE_BUFFER_SIZE: usize = 16 * 1024;

/// Socket receive buffer requested for netlink monitors, so bursts of
/// events (docking stations, module loads) are not dropped.
const SOCKET_RECEIVE_BUFFER_SIZE: usize = 128 * 1024 * 1024;

/// A hotplug monitor, the counterpart of libudev's `struct udev_monitor`.
#[derive(Debug)]
pub struct Monitor {
    udev: Udev,
    fd: OwnedFd,
    source: MonitorSource,
    netlink: bool,
    bound: bool,
    subsystem_filters: Vec<(String, Option<String>)>,
    tag_filters: Vec<String>,
}

impl Monitor {
    /// Creates a netlink monitor. `name` is `"udev"` for events processed
    /// by a udev daemon or `"kernel"` for raw kernel events. When no udev
    /// daemon runs, `"udev"` falls back to the kernel group, and devices
    /// received from it get the computed input classification, so callers
    /// see the same properties either way.
    pub fn new_from_netlink(udev: &Udev, name: &str) -> io::Result<Self> {
        let source = match name {
            "udev" if udev.daemon_running() => MonitorSource::Udev,
            "udev" | "kernel" => MonitorSource::Kernel,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "monitor name must be \"udev\" or \"kernel\"",
                ));
            }
        };
        let fd = socket_with(
            AddressFamily::NETLINK,
            SocketType::RAW,
            SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
            Some(netlink::KOBJECT_UEVENT),
        )?;
        sockopt::set_socket_passcred(&fd, true)?;
        // Forcing needs CAP_NET_ADMIN; fall back to the unprivileged limit.
        if sockopt::set_socket_recv_buffer_size_force(&fd, SOCKET_RECEIVE_BUFFER_SIZE).is_err() {
            let _ = sockopt::set_socket_recv_buffer_size(&fd, SOCKET_RECEIVE_BUFFER_SIZE);
        }
        Ok(Self {
            udev: udev.clone(),
            fd,
            source,
            netlink: true,
            bound: false,
            subsystem_filters: Vec::new(),
            tag_filters: Vec::new(),
        })
    }

    /// Wraps an already connected datagram or seqpacket socket that
    /// delivers messages in the `source` format (tests and mock servers use
    /// one end of a socketpair). Sender checks only apply to netlink
    /// sockets; the socket is already receiving.
    pub fn from_fd(udev: &Udev, fd: OwnedFd, source: MonitorSource) -> Self {
        Self {
            udev: udev.clone(),
            fd,
            source,
            netlink: false,
            bound: true,
            subsystem_filters: Vec::new(),
            tag_filters: Vec::new(),
        }
    }

    /// The event source in use.
    pub fn source(&self) -> MonitorSource {
        self.source
    }

    /// Only pass devices of `subsystem` (and `devtype`, when given). Several
    /// filters are combined with OR.
    pub fn filter_add_match_subsystem_devtype(&mut self, subsystem: &str, devtype: Option<&str>) {
        self.subsystem_filters
            .push((subsystem.to_owned(), devtype.map(str::to_owned)));
    }

    /// Only pass devices with `tag`. Several filters are combined with OR.
    pub fn filter_add_match_tag(&mut self, tag: &str) {
        self.tag_filters.push(tag.to_owned());
    }

    /// Removes all filters.
    pub fn filter_remove(&mut self) {
        self.subsystem_filters.clear();
        self.tag_filters.clear();
    }

    /// Filters are applied in user space after each message is decoded, so
    /// there is nothing to install; kept for libudev parity.
    pub fn filter_update(&self) {}

    /// Joins the multicast group. Idempotent.
    pub fn enable_receiving(&mut self) -> io::Result<()> {
        if self.bound {
            return Ok(());
        }
        bind(&self.fd, &SocketAddrNetlink::new(0, self.source.group()))?;
        self.bound = true;
        Ok(())
    }

    /// Changes the socket receive buffer size.
    pub fn set_receive_buffer_size(&self, size: usize) -> io::Result<()> {
        if sockopt::set_socket_recv_buffer_size_force(&self.fd, size).is_ok() {
            return Ok(());
        }
        Ok(sockopt::set_socket_recv_buffer_size(&self.fd, size)?)
    }

    /// The socket to poll for readability.
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    fn passes_filters(&self, dev: &Device) -> bool {
        let subsystem_ok = self.subsystem_filters.is_empty()
            || self.subsystem_filters.iter().any(|(s, t)| {
                dev.subsystem() == Some(s.as_str())
                    && (t.is_none() || dev.devtype() == t.as_deref())
            });
        let tag_ok = self.tag_filters.is_empty() || self.tag_filters.iter().any(|t| dev.has_tag(t));
        subsystem_ok && tag_ok
    }

    /// Whether a netlink sender may feed this monitor: kernel events come
    /// from port 0, daemon events from a user-space port with root
    /// credentials.
    fn sender_trusted(&self, address: Option<SocketAddrNetlink>, uid: Option<u32>) -> bool {
        let Some(address) = address else {
            return false;
        };
        match self.source {
            MonitorSource::Kernel => address.pid() == 0,
            MonitorSource::Udev => address.pid() != 0 && uid == Some(0),
        }
    }

    /// Receives the next device that passes the filters, without blocking.
    /// Returns `None` when no further message is queued. Messages that are
    /// malformed, truncated, from an untrusted sender or filtered out are
    /// skipped.
    pub fn receive_device(&self) -> Option<Device> {
        let mut buf = vec![0u8; MESSAGE_BUFFER_SIZE];
        loop {
            let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmCredentials(1))];
            let mut control = RecvAncillaryBuffer::new(&mut space);
            let msg = match recvmsg(
                &self.fd,
                &mut [IoSliceMut::new(&mut buf)],
                &mut control,
                RecvFlags::DONTWAIT,
            ) {
                Ok(msg) => msg,
                Err(Errno::INTR) => continue,
                // The kernel reports that the socket queue overflowed once; later messages are fine.
                Err(Errno::NOBUFS) if self.netlink => continue,
                Err(_) => return None,
            };
            if msg.bytes == 0 {
                // On a stream or seqpacket peer this is the hangup; an empty
                // netlink datagram is just junk to skip.
                if self.netlink {
                    continue;
                }
                return None;
            }
            let mut uid = None;
            for m in control.drain() {
                if let RecvAncillaryMessage::ScmCredentials(cred) = m {
                    uid = Some(cred.uid.as_raw());
                }
            }
            if msg.flags.contains(ReturnFlags::TRUNC) || msg.bytes > buf.len() {
                continue;
            }
            if self.netlink {
                let address = msg
                    .address
                    .and_then(|a| SocketAddrNetlink::try_from(a).ok());
                if !self.sender_trusted(address, uid) {
                    continue;
                }
            }
            let data = &buf[..msg.bytes];
            let props = match self.source {
                MonitorSource::Kernel => wire::decode_kernel(data),
                MonitorSource::Udev => wire::decode_udev(data),
            };
            let Some(props) = props else {
                continue;
            };
            let Some(dev) = Device::from_properties(&self.udev, self.source, props) else {
                continue;
            };
            if self.passes_filters(&dev) {
                return Some(dev);
            }
        }
    }
}

impl AsFd for Monitor {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }
}

impl AsRawFd for Monitor {
    fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(source: MonitorSource) -> Monitor {
        let (fd, _peer) = rustix::net::socketpair(
            AddressFamily::UNIX,
            SocketType::SEQPACKET,
            SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        Monitor::from_fd(&Udev::new(), fd, source)
    }

    #[test]
    fn monitor_kernel_messages_only_come_from_port_zero() {
        let m = monitor(MonitorSource::Kernel);
        assert!(m.sender_trusted(Some(SocketAddrNetlink::new(0, 1)), None));
        assert!(m.sender_trusted(Some(SocketAddrNetlink::new(0, 0)), Some(0)));
        // A user-space process spoofing a kernel event, with or without root credentials.
        assert!(!m.sender_trusted(Some(SocketAddrNetlink::new(4242, 1)), Some(0)));
        assert!(!m.sender_trusted(Some(SocketAddrNetlink::new(4242, 1)), None));
        assert!(!m.sender_trusted(None, None));
    }

    #[test]
    fn monitor_daemon_messages_need_a_root_user_space_sender() {
        let m = monitor(MonitorSource::Udev);
        assert!(m.sender_trusted(Some(SocketAddrNetlink::new(4242, 2)), Some(0)));
        // The kernel is not the daemon; an unprivileged or unknown sender is not either.
        assert!(!m.sender_trusted(Some(SocketAddrNetlink::new(0, 2)), Some(0)));
        assert!(!m.sender_trusted(Some(SocketAddrNetlink::new(4242, 2)), Some(1000)));
        assert!(!m.sender_trusted(Some(SocketAddrNetlink::new(4242, 2)), None));
        assert!(!m.sender_trusted(None, Some(0)));
    }
}
