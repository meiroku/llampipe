using System.Net.Sockets;
using System.Text;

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
public static class Frames
{
    public const byte Open = 0x01;
    public const byte OpenOk = 0x02;
    public const byte OpenErr = 0x03;
    public const byte Data = 0x10;
    public const byte Fin = 0x11;

    public const int MaxPayload = 65536;

    public const byte ErrRefused = 0x01;
    public const byte ErrTimeout = 0x02;
    public const byte ErrOther = 0x03;

    public static async Task SendFrame(NetworkStream stream, byte type, byte[]? payload, CancellationToken ct)
    {
        var len = payload?.Length ?? 0;
        if (len > MaxPayload)
            throw new ArgumentException($"payload too large: {len}");
        var header = new byte[5];
        header[0] = type;
        header[1] = (byte)(len >> 24);
        header[2] = (byte)(len >> 16);
        header[3] = (byte)(len >> 8);
        header[4] = (byte)len;
        await stream.WriteAsync(header, ct).ConfigureAwait(false);
        if (payload != null && payload.Length > 0)
            await stream.WriteAsync(payload, ct).ConfigureAwait(false);
    }

    public static async Task<(byte type, byte[] payload)> RecvFrame(NetworkStream stream, CancellationToken ct)
    {
        var header = new byte[5];
        await Handshake.ReadExact(stream, header, ct).ConfigureAwait(false);
        var type = header[0];
        var len = (header[1] << 24) | (header[2] << 16) | (header[3] << 8) | header[4];
        if (len < 0 || len > MaxPayload)
            throw new InvalidDataException($"invalid frame length {len}");
        if (type is not (Open or OpenOk or OpenErr or Data or Fin))
            throw new InvalidDataException($"unknown frame type 0x{type:X2}");
        var payload = new byte[len];
        if (len > 0)
            await Handshake.ReadExact(stream, payload, ct).ConfigureAwait(false);
        return (type, payload);
    }
}

/// A tunnel over the P2P connection: relays one local TCP session at a time.
public sealed class TcpTunnel : IDisposable
{
    private readonly Socket _socket;
    private readonly NetworkStream _stream;
    private readonly SemaphoreSlim _sendLock = new(1, 1);

    public TcpTunnel(Socket socket)
    {
        _socket = socket;
        _stream = new NetworkStream(socket, ownsSocket: false);
    }

    /// Creates a tunnel from an existing stream (used after HELLO handshake).
    public TcpTunnel(Socket socket, NetworkStream stream)
    {
        _socket = socket;
        _stream = stream;
    }

    /// The underlying stream, for HELLO handshake before frame exchange.
    public NetworkStream Stream => _stream;

    public async Task<(byte type, byte[] payload)> NextFrame(CancellationToken ct)
    {
        return await Frames.RecvFrame(_stream, ct).ConfigureAwait(false);
    }

    public Task SendOpen() => Send(Frames.Open, null, CancellationToken.None);
    public Task SendOpenOk() => Send(Frames.OpenOk, null, CancellationToken.None);
    public Task SendOpenErr(byte code) => Send(Frames.OpenErr, new[] { code }, CancellationToken.None);
    public Task SendData(byte[] data) => Send(Frames.Data, data, CancellationToken.None);
    public Task SendFin() => Send(Frames.Fin, null, CancellationToken.None);

    private async Task Send(byte type, byte[]? payload, CancellationToken ct)
    {
        await _sendLock.WaitAsync(ct).ConfigureAwait(false);
        try
        {
            await Frames.SendFrame(_stream, type, payload, ct).ConfigureAwait(false);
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
