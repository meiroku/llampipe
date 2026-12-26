using System.Net;
using System.Net.Sockets;

namespace Llampipe;

/// TCP simultaneous open: both sides bind a fixed endpoint and connect()
/// at the same time. No listener on the P2P port.
public static class P2P
{
    private static readonly TimeSpan ConnectTimeout = TimeSpan.FromSeconds(5);

    /// Checks that `bind` belongs to this PC (by temporarily binding it).
    public static void CheckBindAddress(IPEndPoint bind)
    {
        if (bind.Address.Equals(IPAddress.Any))
            throw new ArgumentException("0.0.0.0 is not allowed for --bind");
        try
        {
            using var socket = new Socket(AddressFamily.InterNetwork, SocketType.Stream, ProtocolType.Tcp);
            socket.SetSocketOption(SocketOptionLevel.Socket, SocketOptionName.ExclusiveAddressUse, true);
            socket.Bind(new IPEndPoint(bind.Address, 0));
        }
        catch (SocketException e) when (e.SocketErrorCode == SocketError.AddressNotAvailable)
        {
            throw new ArgumentException($"{bind.Address} is not assigned to any active network adapter of this PC (check ipconfig)");
        }
    }

    /// Connects with TCP simultaneous open, retrying until success or cancellation.
    public static async Task<Socket> ConnectLoop(
        IPEndPoint bind, IPEndPoint peer, TimeSpan retry, CancellationToken ct)
    {
        var attempt = 0;
        string? lastError = null;
        var lastErrorTime = DateTime.MinValue;

        Log.Info($"connecting with TCP simultaneous open ({bind} -> {peer})");

        while (true)
        {
            ct.ThrowIfCancellationRequested();
            attempt++;
            try
            {
                Log.Debug($"connect attempt {attempt}");
                var socket = await TryConnect(bind, peer, ct).ConfigureAwait(false);
                Log.Info($"P2P connected ({bind} <-> {peer}) after {attempt} attempt(s)");
                return socket;
            }
            catch (Exception e) when (e is SocketException or TimeoutException && !ct.IsCancellationRequested)
            {
                var msg = $"{e.GetType().Name}: {e.Message}";
                var now = DateTime.Now;
                if (lastError != msg || now - lastErrorTime > TimeSpan.FromSeconds(10))
                {
                    Log.Warn($"connect attempt {attempt} failed: {msg}");
                    lastError = msg;
                    lastErrorTime = now;
                }
            }
            await Task.Delay(retry, ct).ConfigureAwait(false);
        }
    }

    private static async Task<Socket> TryConnect(IPEndPoint bind, IPEndPoint peer, CancellationToken ct)
    {
        var socket = new Socket(AddressFamily.InterNetwork, SocketType.Stream, ProtocolType.Tcp);
        try
        {
            // RST on close so the fixed port can be rebound immediately.
            socket.SetSocketOption(SocketOptionLevel.Socket, SocketOptionName.Linger, new LingerOption(true, 0));
            // Keepalive.
            socket.SetSocketOption(SocketOptionLevel.Socket, SocketOptionName.KeepAlive, true);
            if (OperatingSystem.IsWindows())
            {
                socket.SetSocketOption(SocketOptionLevel.Socket, SocketOptionName.ExclusiveAddressUse, true);
                SetTcpKeepAliveWindows(socket, 10_000, 3_000);
            }
            else
            {
                SetTcpKeepAliveUnix(socket, 10, 3);
            }

            socket.Bind(bind);
            Log.Debug($"bound to {bind}, connecting to {peer}");

            using var timeoutCts = CancellationTokenSource.CreateLinkedTokenSource(ct);
            timeoutCts.CancelAfter(ConnectTimeout);

            try
            {
                await socket.ConnectAsync(peer.Address, peer.Port).WaitAsync(timeoutCts.Token).ConfigureAwait(false);
            }
            catch (OperationCanceledException) when (!ct.IsCancellationRequested)
            {
                throw new TimeoutException($"connect to {peer} timed out after {ConnectTimeout.TotalSeconds}s");
            }

            if (!socket.Connected)
                throw new SocketException((int)SocketError.NotConnected);

            Log.Debug($"connected: {socket.LocalEndPoint} <-> {socket.RemoteEndPoint}");
            return socket;
        }
        catch
        {
            try { socket.Dispose(); } catch { }
            throw;
        }
    }

    private static void SetTcpKeepAliveWindows(Socket socket, int idleMs, int intervalMs)
    {
        // struct tcp_keepalive { u16 onoff; u32 keepalive_time; u32 keepalive_interval; }
        var inOption = new byte[12];
        BitConverter.GetBytes((ushort)1).CopyTo(inOption, 0);
        BitConverter.GetBytes((uint)idleMs).CopyTo(inOption, 2);
        BitConverter.GetBytes((uint)intervalMs).CopyTo(inOption, 6);
#pragma warning disable CA1416 // Windows-only API, guarded by caller
        socket.IOControl(IOControlCode.KeepAliveValues, inOption, null);
#pragma warning restore CA1416
    }

    private static void SetTcpKeepAliveUnix(Socket socket, int idleSec, int intervalSec)
    {
        socket.SetSocketOption(SocketOptionLevel.Tcp, SocketOptionName.TcpKeepAliveTime, idleSec);
        socket.SetSocketOption(SocketOptionLevel.Tcp, SocketOptionName.TcpKeepAliveInterval, intervalSec);
    }
}
