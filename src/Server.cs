using System.Net;
using System.Net.Sockets;

namespace Llampipe;

/// MAIN PC side: listens on loopback for llama.cpp, tunnels to worker(s).
public static class Server
{
    public static async Task Run(ServerPlan plan, CancellationToken ct)
    {
        if (plan.Tunnels.Count == 1)
        {
            var t = plan.Tunnels[0];
            Log.Info($"role=server bind={t.Bind} peer={t.Peer} listen={t.Listen}");
        }
        else
        {
            Log.Info($"role=server workers={plan.Tunnels.Count}");
            foreach (var t in plan.Tunnels)
                Log.Info($"worker {t.Peer.Address}: bind={t.Bind} peer={t.Peer} listen={t.Listen}");
        }
        foreach (var note in plan.Notes)
            Log.Info(note);
        if (plan.ModelPath != null)
            Log.Info($"model: {plan.ModelPath}");

        var tasks = plan.Tunnels.Select((t, i) =>
            RunTunnel(t, plan.Retry, plan.Tunnels.Count > 1 ? $"[{t.Peer.Address}] " : "", ct))
            .ToArray();
        await Task.WhenAll(tasks).ConfigureAwait(false);
    }

    private static async Task RunTunnel(ServerTunnel tunnel, TimeSpan retry, string tag, CancellationToken ct)
    {
        var listener = new TcpListener(tunnel.Listen);
        listener.Start();
        Log.Info($"{tag}frontend listening at {tunnel.Listen}");

        try
        {
            while (true)
            {
                ct.ThrowIfCancellationRequested();

                // Establish P2P connection (simultaneous open + HELLO).
                var p2pSocket = await P2P.ConnectLoop(tunnel.Bind, tunnel.Peer, retry, ct).ConfigureAwait(false);
                try
                {
                    using var p2pStream = new NetworkStream(p2pSocket, ownsSocket: false);
                    using var tunnelProto = new TcpTunnel(p2pSocket);

                    var peerRole = await Handshake.ExchangedHello(p2pStream, Handshake.RoleServer, ct).ConfigureAwait(false);
                    if (peerRole != Handshake.RoleWorker)
                        throw new InvalidDataException($"peer role 0x{peerRole:X2} is not worker");
                    Log.Info($"{tag}peer handshake OK: worker / protocol=1");
                    Log.Ready($"{tag}{tunnel.Listen} <-> {tunnel.Peer}");

                    // Serve local clients over this P2P connection.
                    await ServeLocalClients(listener, tunnelProto, tag, ct).ConfigureAwait(false);
                }
                catch (Exception e) when (e is not OperationCanceledException)
                {
                    Log.Warn($"{tag}P2P connection lost: {e.Message}; reconnecting");
                }
                await Task.Delay(retry, ct).ConfigureAwait(false);
            }
        }
        finally
        {
            listener.Stop();
        }
    }

    /// Accepts local llama.cpp connections and relays each over the P2P tunnel.
    /// Returns when the P2P connection fails.
    private static async Task ServeLocalClients(
        TcpListener listener, TcpTunnel tunnel, string tag, CancellationToken ct)
    {
        while (true)
        {
            ct.ThrowIfCancellationRequested();
            using var localClient = await listener.AcceptTcpClientAsync(ct).ConfigureAwait(false);
            Log.Info($"{tag}local client connected ({localClient.Client.RemoteEndPoint})");
            var localStream = localClient.GetStream();

            await tunnel.SendOpen().ConfigureAwait(false);
            var (frameType, framePayload) = await tunnel.NextFrame(ct).ConfigureAwait(false);
            switch (frameType)
            {
                case Frames.OpenOk:
                    break;
                case Frames.OpenErr:
                    var code = framePayload.Length > 0 ? framePayload[0] : Frames.ErrOther;
                    Log.Error($"{tag}worker refused OPEN (code {code})");
                    continue;
                default:
                    throw new InvalidDataException($"expected OPEN_OK/OPEN_ERR, got 0x{frameType:X2}");
            }

            Log.Info($"{tag}worker RPC target connected");
            var stats = await Relay.RunSession(localStream, tunnel, ct).ConfigureAwait(false);
            Log.Info($"{tag}session closed ({stats.Sent} bytes sent, {stats.Received} bytes received); waiting for next local client");
        }
    }
}
