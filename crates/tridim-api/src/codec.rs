//! Length-prefixed JSON framing with `SCM_RIGHTS` file-descriptor passing.
//!
//! Wire format: one big-endian `u32` payload length followed by that many
//! bytes of UTF-8 JSON. Descriptors are ancillary data on the message that
//! contains the header. A frame carries at most [`MAX_FDS`] descriptors and
//! [`MAX_FRAME_BYTES`] bytes. This is intentionally not a byte-stream protocol
//! that clients can parse without framing: the length prefix is mandatory.

use std::fs;
use std::io::{self, Read, Write};
use std::mem::size_of;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;

use serde::de::DeserializeOwned;
use serde::Serialize;
use thiserror::Error;

use crate::types::{ClientMessage, ServerMessage, MAX_FDS, MAX_FRAME_BYTES};

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("frame is {size} bytes, limit is {limit}")]
    FrameTooLarge { size: usize, limit: usize },
    #[error("message carries more than {MAX_FDS} file descriptors")]
    TooManyFds,
    #[error("peer credentials unavailable: {0}")]
    PeerCredentials(io::Error),
    #[error("protocol error: {0}")]
    Protocol(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerCredentials {
    pub uid: u32,
    pub gid: u32,
    pub pid: u32,
}

/// One authenticated Unix-socket peer. Both client and server use this type.
#[derive(Debug)]
pub struct Connection {
    stream: UnixStream,
    peer: PeerCredentials,
}

impl Connection {
    pub fn connect(path: impl AsRef<Path>) -> Result<Self, TransportError> {
        let stream = UnixStream::connect(path)?;
        let peer = peer_credentials(&stream)?;
        Ok(Self { stream, peer })
    }

    pub fn from_stream(stream: UnixStream) -> Result<Self, TransportError> {
        let peer = peer_credentials(&stream)?;
        Ok(Self { stream, peer })
    }

    pub fn accept(listener: &UnixListener) -> Result<Self, TransportError> {
        let (stream, _addr) = listener.accept()?;
        let peer = peer_credentials(&stream)?;
        Ok(Self { stream, peer })
    }

    pub fn peer(&self) -> PeerCredentials {
        self.peer
    }

    pub fn set_read_timeout(&self, timeout: Option<std::time::Duration>) -> io::Result<()> {
        self.stream.set_read_timeout(timeout)
    }

    pub fn set_write_timeout(&self, timeout: Option<std::time::Duration>) -> io::Result<()> {
        self.stream.set_write_timeout(timeout)
    }

    pub fn send<M: Serialize>(&mut self, message: &M) -> Result<(), TransportError> {
        self.send_with_fds(message, &[])
    }

    pub fn send_with_fds<M: Serialize>(
        &mut self,
        message: &M,
        fds: &[RawFd],
    ) -> Result<(), TransportError> {
        let bytes = serde_json::to_vec(message)?;
        write_frame(&mut self.stream, &bytes, fds)
    }

    pub fn recv<M: DeserializeOwned>(&mut self) -> Result<(M, Vec<OwnedFd>), TransportError> {
        let (bytes, fds) = read_frame(&mut self.stream)?;
        let message = serde_json::from_slice(&bytes)?;
        Ok((message, fds))
    }

    pub fn recv_client(&mut self) -> Result<(ClientMessage, Vec<OwnedFd>), TransportError> {
        self.recv()
    }

    pub fn recv_server(&mut self) -> Result<(ServerMessage, Vec<OwnedFd>), TransportError> {
        self.recv()
    }

    pub fn send_server(&mut self, message: &ServerMessage) -> Result<(), TransportError> {
        self.send(message)
    }

    pub fn send_client(&mut self, message: &ClientMessage) -> Result<(), TransportError> {
        self.send(message)
    }

    pub fn shutdown(&mut self) -> io::Result<()> {
        self.stream.shutdown(std::net::Shutdown::Both)
    }

    pub fn raw(&self) -> &UnixStream {
        &self.stream
    }
}

/// Creates a user-only (0600) session socket, replacing a stale socket.
pub fn bind_session_socket(path: impl AsRef<Path>) -> io::Result<UnixListener> {
    let path = path.as_ref();
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_socket() {
            fs::remove_file(path)?;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} exists and is not a socket", path.display()),
            ));
        }
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

pub fn peer_credentials(stream: &UnixStream) -> Result<PeerCredentials, TransportError> {
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut libc::ucred as *mut libc::c_void,
            &mut len,
        )
    };
    if rc != 0 {
        return Err(TransportError::PeerCredentials(io::Error::last_os_error()));
    }
    Ok(PeerCredentials {
        uid: cred.uid,
        gid: cred.gid,
        pid: cred.pid as u32,
    })
}

/// Writes one framed payload. FDs, if any, are attached to the header/body
/// sendmsg and remain valid as long as the receiver keeps them open.
pub fn write_frame(
    stream: &mut UnixStream,
    payload: &[u8],
    fds: &[RawFd],
) -> Result<(), TransportError> {
    if payload.len() > MAX_FRAME_BYTES as usize {
        return Err(TransportError::FrameTooLarge {
            size: payload.len(),
            limit: MAX_FRAME_BYTES as usize,
        });
    }
    if fds.len() > MAX_FDS {
        return Err(TransportError::TooManyFds);
    }
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    frame.extend_from_slice(payload);
    send_bytes(stream, &frame, fds)
}

fn send_bytes(stream: &mut UnixStream, bytes: &[u8], fds: &[RawFd]) -> Result<(), TransportError> {
    let fd = stream.as_raw_fd();
    let mut iov = libc::iovec {
        iov_base: bytes.as_ptr() as *mut libc::c_void,
        iov_len: bytes.len(),
    };
    let fd_bytes = std::mem::size_of_val(fds);
    let control_len = if fds.is_empty() {
        0
    } else {
        unsafe { libc::CMSG_SPACE(fd_bytes as u32) as usize }
    };
    let mut control = vec![0u8; control_len];
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    if !fds.is_empty() {
        msg.msg_control = control.as_mut_ptr() as *mut libc::c_void;
        msg.msg_controllen = control_len;
        unsafe {
            let cmsg = libc::CMSG_FIRSTHDR(&msg);
            if cmsg.is_null() {
                return Err(TransportError::Protocol("CMSG_FIRSTHDR failed".into()));
            }
            (*cmsg).cmsg_level = libc::SOL_SOCKET;
            (*cmsg).cmsg_type = libc::SCM_RIGHTS;
            (*cmsg).cmsg_len = libc::CMSG_LEN(fd_bytes as u32) as usize;
            std::ptr::copy_nonoverlapping(
                fds.as_ptr(),
                libc::CMSG_DATA(cmsg) as *mut RawFd,
                fds.len(),
            );
        }
    }
    let sent = loop {
        let n = unsafe { libc::sendmsg(fd, &msg, libc::MSG_NOSIGNAL) };
        if n >= 0 {
            break n as usize;
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        return Err(TransportError::Io(err));
    };
    if sent < bytes.len() {
        stream.write_all(&bytes[sent..])?;
    }
    stream.flush()?;
    Ok(())
}

/// Reads one framed payload and any attached descriptors.
pub fn read_frame(stream: &mut UnixStream) -> Result<(Vec<u8>, Vec<OwnedFd>), TransportError> {
    let mut header = [0u8; 4];
    let mut fds = Vec::new();
    let mut control =
        vec![0u8; unsafe { libc::CMSG_SPACE((MAX_FDS * size_of::<RawFd>()) as u32) as usize }];
    let mut iov = libc::iovec {
        iov_base: header.as_mut_ptr() as *mut libc::c_void,
        iov_len: header.len(),
    };
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control.as_mut_ptr() as *mut libc::c_void;
    msg.msg_controllen = control.len();
    let n = loop {
        let n = unsafe { libc::recvmsg(stream.as_raw_fd(), &mut msg, libc::MSG_CMSG_CLOEXEC) };
        if n >= 0 {
            break n as usize;
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        return Err(TransportError::Io(err));
    };
    if n == 0 {
        return Err(TransportError::Io(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "peer closed the connection",
        )));
    }
    if msg.msg_flags & libc::MSG_CTRUNC != 0 {
        return Err(TransportError::Protocol(
            "ancillary data was truncated (too many descriptors)".into(),
        ));
    }
    unsafe {
        let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let bytes = (*cmsg).cmsg_len.saturating_sub(libc::CMSG_LEN(0) as usize);
                let count = bytes / size_of::<RawFd>();
                if fds.len() + count > MAX_FDS {
                    return Err(TransportError::TooManyFds);
                }
                let data = libc::CMSG_DATA(cmsg) as *const RawFd;
                for i in 0..count {
                    let raw = *data.add(i);
                    fds.push(OwnedFd::from_raw_fd(raw));
                }
            }
            cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
        }
    }
    if n < 4 {
        stream.read_exact(&mut header[n..])?;
    }
    let len = u32::from_be_bytes(header) as usize;
    if len > MAX_FRAME_BYTES as usize {
        return Err(TransportError::FrameTooLarge {
            size: len,
            limit: MAX_FRAME_BYTES as usize,
        });
    }
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload)?;
    Ok((payload, fds))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Hello, Version};
    use std::os::unix::net::UnixStream;

    fn hello() -> ClientMessage {
        ClientMessage::Hello(Hello {
            client_name: "test".into(),
            client_version: "0.1".into(),
            protocol: Version::V1_0,
            capabilities: Default::default(),
            instance_key: None,
        })
    }

    #[test]
    fn round_trip_message() {
        let (a, b) = UnixStream::pair().unwrap();
        let mut a = Connection::from_stream(a).unwrap();
        let mut b = Connection::from_stream(b).unwrap();
        a.send_client(&hello()).unwrap();
        let (msg, fds) = b.recv_client().unwrap();
        assert_eq!(msg, hello());
        assert!(fds.is_empty());
        assert_eq!(a.peer().uid, b.peer().uid);
    }

    #[test]
    fn descriptors_round_trip() {
        let (a, b) = UnixStream::pair().unwrap();
        let mut a = Connection::from_stream(a).unwrap();
        let mut b = Connection::from_stream(b).unwrap();
        let file = tempfile::tempfile().unwrap();
        let raw = file.as_raw_fd();
        a.send_with_fds(&hello(), &[raw]).unwrap();
        let (msg, fds) = b.recv_client().unwrap();
        assert_eq!(msg, hello());
        assert_eq!(fds.len(), 1);
        // The received descriptor is a different fd number but the same file.
        let mut received = std::fs::File::from(fds.into_iter().next().unwrap());
        received.write_all(b"tridim").unwrap();
        let mut file = file;
        use std::io::{Seek, SeekFrom};
        file.seek(SeekFrom::Start(0)).unwrap();
        let mut content = String::new();
        file.read_to_string(&mut content).unwrap();
        assert_eq!(content, "tridim");
    }

    #[test]
    fn oversized_frame_is_rejected_before_io() {
        let (a, _b) = UnixStream::pair().unwrap();
        let mut a = Connection::from_stream(a).unwrap();
        let huge = vec![b' '; MAX_FRAME_BYTES as usize + 1];
        let err = write_frame(&mut a.stream, &huge, &[]).unwrap_err();
        assert!(matches!(err, TransportError::FrameTooLarge { .. }));
    }

    #[test]
    fn session_socket_has_user_only_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.sock");
        let _listener = bind_session_socket(&path).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
