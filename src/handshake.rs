//! 12-byte HELLO exchanged right after the P2P TCP connection is established
//! (specification §6.2).
//!
//! | Offset | Size | Field    | Value                         |
//! |-------:|-----:|----------|-------------------------------|
//! | 0      | 8    | magic    | ASCII `LLMPIPE1`              |
//! | 8      | 2    | version  | big endian `0x0001`           |
//! | 10     | 1    | role     | server = `0x01`, worker = `0x02` |
//! | 11     | 1    | reserved | `0x00`                        |
//!
//! Both sides send first and then receive, so neither can deadlock waiting
//! for the other. This is a protection against wrong connections, not a
//! cryptographic authentication.

use std::fmt;
use std::io;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAGIC: [u8; 8] = *b"LLMPIPE1";
pub const PROTOCOL_VERSION: u16 = 1;
pub const HELLO_LEN: usize = 12;
/// Time allowed for the whole HELLO exchange.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_millis(5000);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Server,
    Worker,
}

impl Role {
    pub fn code(self) -> u8 {
        match self {
            Role::Server => 0x01,
            Role::Worker => 0x02,
        }
    }

    pub fn from_code(code: u8) -> Option<Role> {
        match code {
            0x01 => Some(Role::Server),
            0x02 => Some(Role::Worker),
            _ => None,
        }
    }

    /// The role the other end of the tunnel must have.
    pub fn peer(self) -> Role {
        match self {
            Role::Server => Role::Worker,
            Role::Worker => Role::Server,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Role::Server => "server",
            Role::Worker => "worker",
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Debug)]
pub enum HandshakeError {
    Magic([u8; 8]),
    Version(u16),
    Role { expected: Role, got: u8 },
    Reserved(u8),
    Io(io::Error),
    Timeout,
}

impl fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HandshakeError::Magic(m) => write!(
                f,
                "handshake magic mismatch: received {:02x?} (peer is not llampipe)",
                m
            ),
            HandshakeError::Version(v) => write!(
                f,
                "handshake version mismatch: peer protocol={v}, this llampipe uses protocol={PROTOCOL_VERSION}"
            ),
            HandshakeError::Role { expected, got } => {
                let got_name = Role::from_code(*got).map_or("unknown", Role::name);
                write!(
                    f,
                    "handshake role mismatch: expected {expected}, peer is {got_name} (0x{got:02x}); is the other side started with the right subcommand?"
                )
            }
            HandshakeError::Reserved(b) => {
                write!(
                    f,
                    "handshake reserved byte mismatch: expected 0x00, received 0x{b:02x}"
                )
            }
            HandshakeError::Io(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
                f.write_str("handshake failed: connection closed by peer")
            }
            HandshakeError::Io(e) => write!(f, "handshake failed: {e}"),
            HandshakeError::Timeout => write!(
                f,
                "handshake timeout: no HELLO from peer within {} ms",
                HANDSHAKE_TIMEOUT.as_millis()
            ),
        }
    }
}

impl std::error::Error for HandshakeError {}

/// Encodes the HELLO message for `role`.
pub fn encode(role: Role) -> [u8; HELLO_LEN] {
    let mut buf = [0u8; HELLO_LEN];
    buf[..8].copy_from_slice(&MAGIC);
    buf[8..10].copy_from_slice(&PROTOCOL_VERSION.to_be_bytes());
    buf[10] = role.code();
    buf[11] = 0;
    buf
}

/// Validates a received HELLO; `expected` is the role the peer must have.
pub fn decode(buf: &[u8; HELLO_LEN], expected: Role) -> Result<Role, HandshakeError> {
    let mut magic = [0u8; 8];
    magic.copy_from_slice(&buf[..8]);
    if magic != MAGIC {
        return Err(HandshakeError::Magic(magic));
    }
    let version = u16::from_be_bytes([buf[8], buf[9]]);
    if version != PROTOCOL_VERSION {
        return Err(HandshakeError::Version(version));
    }
    if buf[10] != expected.code() {
        return Err(HandshakeError::Role {
            expected,
            got: buf[10],
        });
    }
    if buf[11] != 0 {
        return Err(HandshakeError::Reserved(buf[11]));
    }
    Ok(expected)
}

/// Sends our HELLO, then receives and validates the peer's HELLO, all
/// within [`HANDSHAKE_TIMEOUT`].
pub async fn exchange<S>(stream: &mut S, me: Role) -> Result<Role, HandshakeError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    exchange_with_timeout(stream, me, HANDSHAKE_TIMEOUT).await
}

pub async fn exchange_with_timeout<S>(
    stream: &mut S,
    me: Role,
    limit: Duration,
) -> Result<Role, HandshakeError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let work = async {
        stream
            .write_all(&encode(me))
            .await
            .map_err(HandshakeError::Io)?;
        stream.flush().await.map_err(HandshakeError::Io)?;
        let mut buf = [0u8; HELLO_LEN];
        stream
            .read_exact(&mut buf)
            .await
            .map_err(HandshakeError::Io)?;
        decode(&buf, me.peer())
    };
    match tokio::time::timeout(limit, work).await {
        Ok(result) => result,
        Err(_) => Err(HandshakeError::Timeout),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_layout() {
        let hello = encode(Role::Server);
        assert_eq!(&hello, b"LLMPIPE1\x00\x01\x01\x00");
        let hello = encode(Role::Worker);
        assert_eq!(&hello, b"LLMPIPE1\x00\x01\x02\x00");
    }

    #[test]
    fn decode_accepts_expected_peer() {
        assert_eq!(
            decode(&encode(Role::Worker), Role::Worker).unwrap(),
            Role::Worker
        );
        assert_eq!(
            decode(&encode(Role::Server), Role::Server).unwrap(),
            Role::Server
        );
    }

    #[test]
    fn decode_rejects_mismatches() {
        let mut m = encode(Role::Worker);
        m[0] = b'X';
        assert!(matches!(
            decode(&m, Role::Worker),
            Err(HandshakeError::Magic(_))
        ));

        let mut m = encode(Role::Worker);
        m[9] = 2;
        assert!(matches!(
            decode(&m, Role::Worker),
            Err(HandshakeError::Version(2))
        ));

        let m = encode(Role::Server);
        let err = decode(&m, Role::Worker).unwrap_err();
        assert!(matches!(
            err,
            HandshakeError::Role {
                expected: Role::Worker,
                got: 1
            }
        ));
        assert!(err.to_string().contains("role mismatch"));

        let mut m = encode(Role::Worker);
        m[10] = 7;
        assert!(matches!(
            decode(&m, Role::Worker),
            Err(HandshakeError::Role { got: 7, .. })
        ));

        let mut m = encode(Role::Worker);
        m[11] = 1;
        assert!(matches!(
            decode(&m, Role::Worker),
            Err(HandshakeError::Reserved(1))
        ));
    }

    #[tokio::test]
    async fn exchange_between_server_and_worker() {
        // Each side writes its 12 bytes before reading; any real TCP
        // connection buffers that much, so the pipe only needs to as well.
        let (mut a, mut b) = tokio::io::duplex(HELLO_LEN);
        let (ra, rb) = tokio::join!(
            exchange(&mut a, Role::Server),
            exchange(&mut b, Role::Worker)
        );
        assert_eq!(ra.unwrap(), Role::Worker);
        assert_eq!(rb.unwrap(), Role::Server);
    }

    #[tokio::test]
    async fn exchange_detects_same_roles() {
        let (mut a, mut b) = tokio::io::duplex(64);
        let (ra, rb) = tokio::join!(
            exchange(&mut a, Role::Server),
            exchange(&mut b, Role::Server)
        );
        assert!(matches!(ra, Err(HandshakeError::Role { .. })));
        assert!(matches!(rb, Err(HandshakeError::Role { .. })));
    }

    #[tokio::test]
    async fn exchange_times_out_on_silent_peer() {
        let (mut a, _b) = tokio::io::duplex(64);
        let r = exchange_with_timeout(&mut a, Role::Server, Duration::from_millis(50)).await;
        assert!(matches!(r, Err(HandshakeError::Timeout)));
    }

    #[tokio::test]
    async fn exchange_reports_eof() {
        let (mut a, b) = tokio::io::duplex(64);
        drop(b);
        let r = exchange(&mut a, Role::Server).await;
        assert!(matches!(r, Err(HandshakeError::Io(_))), "{r:?}");
    }
}
