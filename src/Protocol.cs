using System.Net.Sockets;

namespace Llampipe;

/// HELLO handshake: 12 bytes = "LLMPIPE1" + version (BE u16) + role + reserved.
public static class Handshake
{
    public const ushort ProtocolVersion = 0x0001;
    public const byte RoleServer = 0x01;
    public const byte RoleWorker = 0x02;

    private static readonly byte[] Magic = "LLMPIPE1"u8.ToArray();

    public static async Task SendHello(NetworkStream stream, byte role, CancellationToken ct)
    {
        var buf = new byte[12];
        Magic.CopyTo(buf, 0);
        buf[8] = (byte)(ProtocolVersion >> 8);
        buf[9] = (byte)(ProtocolVersion & 0xFF);
        buf[10] = role;
        buf[11] = 0;
        await stream.WriteAsync(buf, ct).ConfigureAwait(false);
    }

    public static async Task<(byte role, ushort version)> RecvHello(NetworkStream stream, CancellationToken ct)
    {
        var buf = new byte[12];
        await ReadExact(stream, buf, ct).ConfigureAwait(false);
        for (var i = 0; i < 8; i++)
            if (buf[i] != Magic[i])
                throw new InvalidDataException("handshake magic mismatch (not llampipe?)");
        var version = (ushort)((buf[8] << 8) | buf[9]);
        var role = buf[10];
        if (version != ProtocolVersion)
            throw new InvalidDataException($"protocol version {version} not supported");
        if (role is not (RoleServer or RoleWorker))
            throw new InvalidDataException($"unknown role 0x{role:X2}");
        return (role, version);
    }

    /// Both sides send first, then receive (simultaneous).
    public static async Task<byte> ExchangedHello(NetworkStream stream, byte role, CancellationToken ct)
    {
        var send = SendHello(stream, role, ct);
        var recv = RecvHello(stream, ct);
        await Task.WhenAll(send, recv).WaitAsync(TimeSpan.FromSeconds(5), ct).ConfigureAwait(false);
        return (await recv).role;
    }

    internal static async Task ReadExact(Stream stream, byte[] buffer, CancellationToken ct)
    {
        var offset = 0;
        while (offset < buffer.Length)
        {
            var read = await stream.ReadAsync(buffer.AsMemory(offset), ct).ConfigureAwait(false);
            if (read == 0)
                throw new EndOfStreamException("connection closed during handshake");
            offset += read;
        }
    }
}

/// Frame protocol: 5-byte header (type + BE u32 length) + payload.
///
/// Frame types:
///   0x01 OPEN     server -> worker, no payload
///   0x02 OPEN_OK  worker -> server, no payload
///   0x03 OPEN_ERR worker -> server, 1-byte code
///   0x10 DATA     both, 1..=65536 bytes
///   0x11 FIN      both, no payload
public static class Frames
{
    public const byte Open = 0x01;
    public const byte OpenOk = 0x02;
    public const byte OpenErr = 0x03;
    public const byte Data = 0x10;
    public const byte Fin = 0x11;

    public const int HeaderLen = 5;
    public const int MaxPayload = 65536;
    public const int FrameBufLen = HeaderLen + MaxPayload;

    public const byte ErrRefused = 0x01;
    public const byte ErrTimeout = 0x02;
    public const byte ErrOther = 0x03;

    public static void EncodeHeader(Span<byte> header, byte type, int len)
    {
        header[0] = type;
        header[1] = (byte)(len >> 24);
        header[2] = (byte)(len >> 16);
        header[3] = (byte)(len >> 8);
        header[4] = (byte)len;
    }

    public static (byte type, int len) DecodeHeader(ReadOnlySpan<byte> header)
    {
        var type = header[0];
        var len = (header[1] << 24) | (header[2] << 16) | (header[3] << 8) | header[4];
        return (type, len);
    }

    public static void ValidateHeader(byte type, int len)
    {
        var ok = type switch
        {
            Open or OpenOk or Fin => len == 0,
            OpenErr => len == 1,
            Data => len is >= 1 and <= MaxPayload,
            _ => throw new InvalidDataException($"unknown frame type 0x{type:X2}"),
        };
        if (!ok)
            throw new InvalidDataException($"invalid frame: type 0x{type:X2} with payload length {len}");
    }
}

/// A buffered frame reader over the P2P stream. Reuses a fixed 64 KiB
/// buffer for all frames, like the Rust FrameReader.
///
/// ReadFrame returns (type, payloadOffset, payloadLen). The payload bytes
/// are at buffer[payloadOffset .. payloadOffset+payloadLen] in the internal
/// buffer. They remain valid until the next ReadFrame call.
public sealed class FrameReader
{
    private readonly NetworkStream _stream;
    private readonly byte[] _buf = new byte[Frames.FrameBufLen];
    private int _start;
    private int _end;

    public FrameReader(NetworkStream stream)
    {
        _stream = stream;
    }

    public byte[] Buffer => _buf;

    /// Reads the next frame. Returns (type, payloadOffset, payloadLen).
    /// Payload is at Buffer[payloadOffset .. payloadOffset+payloadLen].
    public async Task<(byte type, int payloadOffset, int payloadLen)> ReadFrame(CancellationToken ct)
    {
        while (true)
        {
            var avail = _end - _start;
            if (avail >= Frames.HeaderLen)
            {
                var (type, len) = Frames.DecodeHeader(_buf.AsSpan(_start, Frames.HeaderLen));
                Frames.ValidateHeader(type, len);
                if (avail >= Frames.HeaderLen + len)
                {
                    var payloadStart = _start + Frames.HeaderLen;
                    _start = payloadStart + len;
                    return (type, payloadStart, len);
                }
            }

            // Need more bytes. Compact the buffer if full.
            if (_start == _end)
            {
                _start = 0;
                _end = 0;
            }
            else if (_end == _buf.Length)
            {
                System.Buffer.BlockCopy(_buf, _start, _buf, 0, _end - _start);
                _end -= _start;
                _start = 0;
            }

            var n = await _stream.ReadAsync(_buf.AsMemory(_end), ct).ConfigureAwait(false);
            if (n == 0)
            {
                if (avail == 0)
                    throw new EndOfStreamException("P2P connection closed");
                throw new InvalidDataException("P2P connection closed in the middle of a frame");
            }
            _end += n;
        }
    }
}

/// A tunnel over the P2P connection: relays one local TCP session at a time.
public sealed class TcpTunnel : IDisposable
{
    private readonly Socket _socket;
    private readonly NetworkStream _stream;
    private readonly FrameReader _reader;
    private readonly SemaphoreSlim _sendLock = new(1, 1);
    private readonly byte[] _writeBuf = new byte[Frames.FrameBufLen];

    public TcpTunnel(Socket socket)
    {
        _socket = socket;
        _stream = new NetworkStream(socket, ownsSocket: false);
        _reader = new FrameReader(_stream);
    }

    /// Creates a tunnel from an existing stream (used after HELLO handshake).
    public TcpTunnel(Socket socket, NetworkStream stream)
    {
        _socket = socket;
        _stream = stream;
        _reader = new FrameReader(stream);
    }

    /// The underlying stream, for HELLO handshake before frame exchange.
    public NetworkStream Stream => _stream;

    /// The frame reader's internal buffer. Valid payload is at
    /// [payloadOffset .. payloadOffset+payloadLen] after NextFrame.
    public byte[] ReadBuffer => _reader.Buffer;

    /// Reads the next frame. Returns (type, payloadOffset, payloadLen).
    public Task<(byte type, int payloadOffset, int payloadLen)> NextFrame(CancellationToken ct)
    {
        return _reader.ReadFrame(ct);
    }

    public Task SendOpen() => Send(Frames.Open, null, 0);
    public Task SendOpenOk() => Send(Frames.OpenOk, null, 0);
    public Task SendOpenErr(byte code) => Send(Frames.OpenErr, new[] { code }, 1);
    public Task SendFin() => Send(Frames.Fin, null, 0);

    /// Sends `len` bytes from `src` as a DATA frame (single write).
    public Task SendData(byte[] src, int len) => Send(Frames.Data, src, len);

    private async Task Send(byte type, byte[]? payload, int payloadLen)
    {
        await _sendLock.WaitAsync().ConfigureAwait(false);
        try
        {
            Frames.EncodeHeader(_writeBuf.AsSpan(0, Frames.HeaderLen), type, payloadLen);
            if (payload != null && payloadLen > 0 && !ReferenceEquals(payload, _writeBuf))
            {
                System.Buffer.BlockCopy(payload, 0, _writeBuf, Frames.HeaderLen, payloadLen);
            }
            // Single write: header + payload together.
            await _stream.WriteAsync(_writeBuf.AsMemory(0, Frames.HeaderLen + payloadLen)).ConfigureAwait(false);
        }
        finally
        {
            _sendLock.Release();
        }
    }

    public void Dispose()
    {
        _stream.Dispose();
        _socket.Dispose();
        _sendLock.Dispose();
    }
}
