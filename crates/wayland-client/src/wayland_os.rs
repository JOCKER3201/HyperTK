// Ported from libwayland 1.26.0 (MIT):
//   src/wayland-os.c (wl_os_socket_cloexec, wl_os_dupfd_cloexec, wl_os_recvmsg_cloexec,
//                     set_cloexec_or_close, recvmsg_cloexec_fallback)
// See LICENSES/MIT-wayland.txt.
//
// PORT: only the functions the client uses; the server's (epoll, accept, peercred) are HyperWM's.
// PORT: rustix's `recvmsg` hands over received fds as OwnedFd, so the fallback sets CLOEXEC on those.

use std::io::{self, IoSliceMut};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use rustix::io::{Errno, FdFlags};
use rustix::net::{
    AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, RecvMsg, SocketFlags,
    SocketType,
};

/// Port of `set_cloexec_or_close` (the fd is closed by dropping it on error).
fn set_cloexec_or_close(fd: OwnedFd) -> io::Result<OwnedFd> {
    let flags = rustix::io::fcntl_getfd(&fd)?;
    rustix::io::fcntl_setfd(&fd, flags | FdFlags::CLOEXEC)?;
    Ok(fd)
}

/// Port of `wl_os_socket_cloexec`.
pub(crate) fn socket_cloexec(domain: AddressFamily, type_: SocketType) -> io::Result<OwnedFd> {
    match rustix::net::socket_with(domain, type_, SocketFlags::CLOEXEC, None) {
        Ok(fd) => return Ok(fd),
        Err(e) if e != Errno::INVAL => return Err(e.into()),
        Err(_) => {}
    }

    let fd = rustix::net::socket(domain, type_, None)?;
    set_cloexec_or_close(fd)
}

/// Port of `wl_os_dupfd_cloexec` with `minfd` 0.
pub(crate) fn dupfd_cloexec(fd: BorrowedFd<'_>) -> io::Result<OwnedFd> {
    match rustix::io::fcntl_dupfd_cloexec(fd, 0) {
        Ok(newfd) => return Ok(newfd),
        Err(e) if e != Errno::INVAL => return Err(e.into()),
        Err(_) => {}
    }

    // PORT: F_DUPFD with minfd 0 is dup(2).
    let newfd = rustix::io::dup(fd)?;
    set_cloexec_or_close(newfd)
}

/// Port of `recvmsg_cloexec_fallback`: received fds get CLOEXEC afterwards.
fn recvmsg_cloexec_fallback(
    sockfd: BorrowedFd<'_>,
    iov: &mut [IoSliceMut<'_>],
    control: &mut RecvAncillaryBuffer<'_>,
    flags: RecvFlags,
    fds: &mut Vec<Vec<OwnedFd>>,
) -> io::Result<RecvMsg> {
    let msg = rustix::net::recvmsg(sockfd, iov, control, flags)?;
    for cmsg in control.drain() {
        if let RecvAncillaryMessage::ScmRights(received) = cmsg {
            // PORT: upstream stores -1 for an fd it failed to mark; it is dropped here.
            fds.push(
                received
                    .filter_map(|fd| set_cloexec_or_close(fd).ok())
                    .collect(),
            );
        }
    }
    Ok(msg)
}

/// Port of `wl_os_recvmsg_cloexec`. The fds that arrived with the message
/// are appended to `fds`, one `Vec` per `SCM_RIGHTS` control message.
pub(crate) fn recvmsg_cloexec(
    sockfd: BorrowedFd<'_>,
    iov: &mut [IoSliceMut<'_>],
    control: &mut RecvAncillaryBuffer<'_>,
    flags: RecvFlags,
    fds: &mut Vec<Vec<OwnedFd>>,
) -> io::Result<RecvMsg> {
    match rustix::net::recvmsg(sockfd, iov, control, flags | RecvFlags::CMSG_CLOEXEC) {
        Ok(msg) => {
            for cmsg in control.drain() {
                if let RecvAncillaryMessage::ScmRights(received) = cmsg {
                    fds.push(received.collect());
                }
            }
            return Ok(msg);
        }
        Err(e) if e != Errno::INVAL => return Err(e.into()),
        Err(_) => {}
    }
    recvmsg_cloexec_fallback(sockfd.as_fd(), iov, control, flags, fds)
}
