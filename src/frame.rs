//! Tunnel frames (specification §7.1).
//!
//! Every frame has a 5-byte header: 1 byte type and a big endian u32
//! payload length, followed by the payload.
//!
//! | Type       | Value  | Direction        | Payload         |
//! |------------|-------:|------------------|-----------------|
//! | `OPEN`     | `0x01` | server -> worker | none            |
//! | `OPEN_OK`  | `0x02` | worker -> server | none            |
//! | `OPEN_ERR` | `0x03` | worker -> server | 1 byte code     |
//! | `DATA`     | `0x10` | both             | 1..=65536 bytes |
//! | `FIN`      | `0x11` | both             | none            |
//!
//! The header is validated *before* the payload is read, so a corrupt or
//! hostile length can never trigger a large allocation: all buffers are
//! fixed size (64 KiB + header) and reused for the lifetime of a P2P
//! connection.

use std::fmt;
use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const HEADER_LEN: usize = 5;
pub const MAX_DATA: usize = 65536;
/// Size of the fixed, reused frame buffers.
pub const FRAME_BUF_LEN: usize = HEADER_LEN + MAX_DATA;

pub const T_OPEN: u8 = 0x01;
pub const T_OPEN_OK: u8 = 0x02;
pub const T_OPEN_ERR: u8 = 0x03;
pub const T_DATA: u8 = 0x10;
pub const T_FIN: u8 = 0x11;

/// `OPEN_ERR` codes (1 byte payload).
pub mod open_err {
    /// The RPC target refused the connection.
    pub const REFUSED: u8 = 0x01;
    /// Connecting to the RPC target timed out.
    pub const TIMEOUT: u8 = 0x02;
    /// Any other error while connecting to the RPC target.
    pub const OTHER: u8 = 0x03;

    pub fn describe(code: u8) -> &'static str {
        match code {
            REFUSED => "connection refused by the RPC target",
            TIMEOUT => "connection to the RPC target timed out",
            OTHER => "the RPC target could not be connected",
            _ => "unknown error code",
        }
    }
}

/// A decoded frame. `Data` borrows the reader's internal buffer.
#[derive(Debug, PartialEq, Eq)]
pub enum Frame<'a> {
    Open,
    OpenOk,
    OpenErr(u8),
    Data(&'a [u8]),
    Fin,
}

impl Frame<'_> {
    pub fn name(&self) -> &'static str {
        match self {
            Frame::Open => "OPEN",
            Frame::OpenOk => "OPEN_OK",
            Frame::OpenErr(_) => "OPEN_ERR",
            Frame::Data(_) => "DATA",
            Frame::Fin => "FIN",
        }
    }
}

#[derive(Debug)]
pub enum FrameError {
    /// Unknown frame type.
    UnknownType(u8),
    /// `DATA` longer than [`MAX_DATA`].
    TooLarge(u32),
    /// A frame whose payload length is invalid for its type.
    BadLength { frame_type: u8, len: u32 },
    /// The connection ended in the middle of a frame.
    UnexpectedEof,
    /// Reading from the P2P connection failed.
    Io(io::Error),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FrameError::UnknownType(t) => write!(f, "invalid frame: unknown frame type 0x{t:02x}"),
            FrameError::TooLarge(len) => {
                write!(
                    f,
                    "frame too large: DATA payload of {len} bytes (max {MAX_DATA})"
                )
            }
            FrameError::BadLength { frame_type, len } => write!(
                f,
                "invalid frame: type 0x{frame_type:02x} with payload length {len}"
            ),
            FrameError::UnexpectedEof => {
                f.write_str("invalid frame: P2P connection closed in the middle of a frame")
            }
            FrameError::Io(e) => write!(f, "P2P read failed: {e}"),
        }
    }
}

impl std::error::Error for FrameError {}

/// Checks a frame header before its payload is read.
pub fn validate_header(frame_type: u8, len: u32) -> Result<(), FrameError> {
    let ok = match frame_type {
        T_OPEN | T_OPEN_OK | T_FIN => len == 0,
        T_OPEN_ERR => len == 1,
        T_DATA => {
            if len as usize > MAX_DATA {
                return Err(FrameError::TooLarge(len));
            }
            len >= 1
        }
        other => return Err(FrameError::UnknownType(other)),
    };
    if ok {
        Ok(())
    } else {
        Err(FrameError::BadLength { frame_type, len })
    }
}

/// Encodes a frame header.
pub fn encode_header(frame_type: u8, len: u32) -> [u8; HEADER_LEN] {
    let l = len.to_be_bytes();
    [frame_type, l[0], l[1], l[2], l[3]]
}

/// Reads frames from the P2P connection.
///
/// [`FrameReader::read_frame`] is cancel safe: all partial state is kept in
/// the reader, so it can be used as a `tokio::select!` branch (for example
/// while the server waits for a local client and must also notice that the
/// P2P connection went away).
pub struct FrameReader<R> {
    inner: R,
    buf: Box<[u8]>,
    start: usize,
    end: usize,
}

impl<R: AsyncRead + Unpin> FrameReader<R> {
    pub fn new(inner: R) -> Self {
        FrameReader {
            inner,
            buf: vec![0u8; FRAME_BUF_LEN].into_boxed_slice(),
            start: 0,
            end: 0,
        }
    }

    /// Reads the next frame. `Ok(None)` means the peer closed the
    /// connection cleanly at a frame boundary.
    pub async fn read_frame(&mut self) -> Result<Option<Frame<'_>>, FrameError> {
        let (frame_type, payload_len) = loop {
            let avail = self.end - self.start;
            if avail >= HEADER_LEN {
                let h = &self.buf[self.start..self.start + HEADER_LEN];
                let frame_type = h[0];
                let len = u32::from_be_bytes([h[1], h[2], h[3], h[4]]);
                validate_header(frame_type, len)?;
                if avail >= HEADER_LEN + len as usize {
                    break (frame_type, len as usize);
                }
            }
            // Need more bytes. Make room at the tail if the buffer is full;
            // a complete frame always fits once the pending bytes are moved
            // to the front.
            if self.start == self.end {
                self.start = 0;
                self.end = 0;
            } else if self.end == self.buf.len() {
                self.buf.copy_within(self.start..self.end, 0);
                self.end -= self.start;
                self.start = 0;
            }
            let n = self
                .inner
                .read(&mut self.buf[self.end..])
                .await
                .map_err(FrameError::Io)?;
            if n == 0 {
                return if avail == 0 {
                    Ok(None)
                } else {
                    Err(FrameError::UnexpectedEof)
                };
            }
            self.end += n;
        };
        let payload_start = self.start + HEADER_LEN;
        self.start = payload_start + payload_len;
        let payload = &self.buf[payload_start..payload_start + payload_len];
        Ok(Some(match frame_type {
            T_OPEN => Frame::Open,
            T_OPEN_OK => Frame::OpenOk,
            T_OPEN_ERR => Frame::OpenErr(payload[0]),
            T_DATA => Frame::Data(payload),
            _ => Frame::Fin, // validate_header admits no other type
        }))
    }
}

/// Writes frames to the P2P connection.
pub struct FrameWriter<W> {
    inner: W,
    buf: Box<[u8]>,
}

impl<W: AsyncWrite + Unpin> FrameWriter<W> {
    pub fn new(inner: W) -> Self {
        FrameWriter {
            inner,
            buf: vec![0u8; FRAME_BUF_LEN].into_boxed_slice(),
        }
    }

    async fn write_frame(&mut self, frame_type: u8, payload: &[u8]) -> io::Result<()> {
        debug_assert!(payload.len() <= 1);
        let mut out = [0u8; HEADER_LEN + 1];
        out[..HEADER_LEN].copy_from_slice(&encode_header(frame_type, payload.len() as u32));
        out[HEADER_LEN..HEADER_LEN + payload.len()].copy_from_slice(payload);
        self.inner
            .write_all(&out[..HEADER_LEN + payload.len()])
            .await?;
        self.inner.flush().await
    }

    pub async fn send_open(&mut self) -> io::Result<()> {
        self.write_frame(T_OPEN, &[]).await
    }

    pub async fn send_open_ok(&mut self) -> io::Result<()> {
        self.write_frame(T_OPEN_OK, &[]).await
    }

    pub async fn send_open_err(&mut self, code: u8) -> io::Result<()> {
        self.write_frame(T_OPEN_ERR, &[code]).await
    }

    pub async fn send_fin(&mut self) -> io::Result<()> {
        self.write_frame(T_FIN, &[]).await
    }

    /// Reads up to 64 KiB from `src` into the internal buffer, directly
    /// behind the space reserved for the header. Cancel safe as long as
    /// `src.read` is. Returns the number of bytes read (0 = EOF).
    pub async fn fill_from<S: AsyncRead + Unpin>(&mut self, src: &mut S) -> io::Result<usize> {
        src.read(&mut self.buf[HEADER_LEN..]).await
    }

    /// Sends the `n` bytes previously stored by [`FrameWriter::fill_from`]
    /// as one `DATA` frame with a single write call.
    pub async fn send_filled(&mut self, n: usize) -> io::Result<()> {
        assert!(
            (1..=MAX_DATA).contains(&n),
            "DATA payload length out of range"
        );
        self.buf[..HEADER_LEN].copy_from_slice(&encode_header(T_DATA, n as u32));
        self.inner.write_all(&self.buf[..HEADER_LEN + n]).await?;
        self.inner.flush().await
    }

    /// Sends arbitrary bytes as one or more `DATA` frames.
    pub async fn send_data(&mut self, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            let n = data.len().min(MAX_DATA);
            self.buf[HEADER_LEN..HEADER_LEN + n].copy_from_slice(&data[..n]);
            self.send_filled(n).await?;
            data = &data[n..];
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncWriteExt, duplex};

    #[test]
    fn header_is_big_endian() {
        assert_eq!(
            encode_header(T_DATA, 0x0001_0000),
            [0x10, 0x00, 0x01, 0x00, 0x00]
        );
        assert_eq!(encode_header(T_OPEN_ERR, 1), [0x03, 0, 0, 0, 1]);
    }

    #[test]
    fn header_validation() {
        assert!(validate_header(T_OPEN, 0).is_ok());
        assert!(validate_header(T_OPEN_OK, 0).is_ok());
        assert!(validate_header(T_FIN, 0).is_ok());
        assert!(validate_header(T_OPEN_ERR, 1).is_ok());
        assert!(validate_header(T_DATA, 1).is_ok());
        assert!(validate_header(T_DATA, MAX_DATA as u32).is_ok());

        assert!(matches!(
            validate_header(T_OPEN, 1),
            Err(FrameError::BadLength { .. })
        ));
        assert!(matches!(
            validate_header(T_FIN, 4),
            Err(FrameError::BadLength { .. })
        ));
        assert!(matches!(
            validate_header(T_OPEN_ERR, 0),
            Err(FrameError::BadLength { .. })
        ));
        assert!(matches!(
            validate_header(T_OPEN_ERR, 2),
            Err(FrameError::BadLength { .. })
        ));
        assert!(matches!(
            validate_header(T_DATA, 0),
            Err(FrameError::BadLength { .. })
        ));
        assert!(matches!(
            validate_header(T_DATA, MAX_DATA as u32 + 1),
            Err(FrameError::TooLarge(65537))
        ));
        assert!(matches!(
            validate_header(T_DATA, u32::MAX),
            Err(FrameError::TooLarge(_))
        ));
        assert!(matches!(
            validate_header(0x00, 0),
            Err(FrameError::UnknownType(0))
        ));
        assert!(matches!(
            validate_header(0x12, 0),
            Err(FrameError::UnknownType(0x12))
        ));
    }

    #[tokio::test]
    async fn roundtrip_all_frame_types_through_tiny_pipe() {
        // A 7-byte pipe forces partial reads and writes everywhere.
        let (a, b) = duplex(7);
        let payload: Vec<u8> = (0..200_000u32).map(|i| (i * 31 % 251) as u8).collect();
        let expected = payload.clone();
        let writer = tokio::spawn(async move {
            let mut w = FrameWriter::new(a);
            w.send_open().await.unwrap();
            w.send_open_ok().await.unwrap();
            w.send_open_err(open_err::REFUSED).await.unwrap();
            w.send_data(&payload).await.unwrap();
            w.send_fin().await.unwrap();
        });
        let mut r = FrameReader::new(b);
        assert_eq!(r.read_frame().await.unwrap(), Some(Frame::Open));
        assert_eq!(r.read_frame().await.unwrap(), Some(Frame::OpenOk));
        assert_eq!(
            r.read_frame().await.unwrap(),
            Some(Frame::OpenErr(open_err::REFUSED))
        );
        let mut got = Vec::new();
        let mut frames = 0;
        loop {
            match r.read_frame().await.unwrap() {
                Some(Frame::Data(d)) => {
                    assert!(d.len() <= MAX_DATA);
                    got.extend_from_slice(d);
                    frames += 1;
                }
                Some(Frame::Fin) => break,
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(frames, 4); // 65536 * 3 + 3392
        assert_eq!(got, expected);
        assert_eq!(r.read_frame().await.unwrap(), None);
        writer.await.unwrap();
    }

    #[tokio::test]
    async fn many_frames_in_one_read_and_buffer_compaction() {
        // Write everything first through a large pipe so single reads
        // return several frames and frames straddle the buffer end.
        let (mut a, b) = duplex(1 << 20);
        let mut raw = Vec::new();
        let mut expected = Vec::new();
        for i in 0..40u32 {
            let len = 1 + (i as usize * 7919) % MAX_DATA;
            let data: Vec<u8> = (0..len).map(|j| (j as u32 ^ i) as u8).collect();
            raw.extend_from_slice(&encode_header(T_DATA, len as u32));
            raw.extend_from_slice(&data);
            expected.push(data);
        }
        raw.extend_from_slice(&encode_header(T_FIN, 0));
        tokio::spawn(async move {
            a.write_all(&raw).await.unwrap();
        });
        let mut r = FrameReader::new(b);
        for exp in &expected {
            match r.read_frame().await.unwrap() {
                Some(Frame::Data(d)) => assert_eq!(d, &exp[..]),
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(r.read_frame().await.unwrap(), Some(Frame::Fin));
    }

    #[tokio::test]
    async fn oversized_frame_is_rejected_before_payload() {
        let (mut a, b) = duplex(64);
        // Only the header is sent; the reader must fail without waiting
        // for (or allocating) the 1 GiB payload.
        a.write_all(&encode_header(T_DATA, 1 << 30)).await.unwrap();
        let mut r = FrameReader::new(b);
        let err = r.read_frame().await.unwrap_err();
        assert!(matches!(err, FrameError::TooLarge(_)));
        assert!(err.to_string().starts_with("frame too large"));
    }

    #[tokio::test]
    async fn unknown_type_is_rejected() {
        let (mut a, b) = duplex(64);
        a.write_all(&[0x7f, 0, 0, 0, 0]).await.unwrap();
        let mut r = FrameReader::new(b);
        let err = r.read_frame().await.unwrap_err();
        assert!(matches!(err, FrameError::UnknownType(0x7f)));
        assert!(err.to_string().starts_with("invalid frame"));
    }

    #[tokio::test]
    async fn truncated_frame_is_an_error() {
        let (mut a, b) = duplex(64);
        a.write_all(&[T_DATA, 0, 0, 0, 10, 1, 2, 3]).await.unwrap();
        drop(a);
        let mut r = FrameReader::new(b);
        assert!(matches!(
            r.read_frame().await,
            Err(FrameError::UnexpectedEof)
        ));

        let (mut a, b) = duplex(64);
        a.write_all(&[T_FIN, 0]).await.unwrap();
        drop(a);
        let mut r = FrameReader::new(b);
        assert!(matches!(
            r.read_frame().await,
            Err(FrameError::UnexpectedEof)
        ));
    }

    #[tokio::test]
    async fn read_frame_is_cancel_safe() {
        let (mut a, b) = duplex(64);
        let mut r = FrameReader::new(b);
        // Deliver a frame byte by byte, cancelling read_frame in between.
        let frame = [T_DATA, 0, 0, 0, 3, b'a', b'b', b'c'];
        for byte in frame {
            a.write_all(&[byte]).await.unwrap();
            tokio::task::yield_now().await;
            let res =
                tokio::time::timeout(std::time::Duration::from_millis(5), r.read_frame()).await;
            if let Ok(f) = res {
                assert_eq!(f.unwrap(), Some(Frame::Data(b"abc")));
                return;
            }
        }
        panic!("frame never completed");
    }
}
