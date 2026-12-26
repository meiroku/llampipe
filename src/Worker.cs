using System.Net;
using System.Net.Sockets;

namespace Llampipe;

/// GPU Worker PC side: connects P2P to MAIN, forwards sessions to local
/// ggml-rpc-server.
public static class Worker
{
    private static readonly TimeSpan TargetConnectTimeout = TimeSpan.FromMilliseconds(3000);

    public static async Task Run(WorkerPlan plan, RpcServerSpec? rpc, CancellationToken ct)
    {
        Log.Info($"role=worker bind={plan.Bind} peer={plan.Peer} target={plan.Target}");
        if (rpc != null)
            Log.Info($"ggml-rpc-server is started and supervised by llampipe: {rpc.Program}");
        foreach (var note in plan.Notes)
            Log.Info(note);

        if (rpc == null)
        {
            // No RPC server management: just forward to an existing one.
            await ServeLoop(plan, ct).ConfigureAwait(false);
            return;
        }

        // Start RPC server supervision and tunnel serving concurrently.
        var superviseTask = RpcServer.Supervise(rpc, ct);
        var serveTask = ServeLoop(plan, ct);
        await Task.WhenAny(superviseTask, serveTask).ConfigureAwait(false);
    }

    private static async Task ServeLoop(WorkerPlan plan, CancellationToken ct)
    {
        while (true)
        {
            ct.ThrowIfCancellationRequested();

            var p2pSocket = await P2P.ConnectLoop(plan.Bind, plan.Peer, plan.Retry, ct).ConfigureAwait(false);
            try
            {
                using var p2pStream = new NetworkStream(p2pSocket, ownsSocket: false);
                using var tunnel = new TcpTunnel(p2pSocket);

                var peerRole = await Handshake.ExchangedHello(p2pStream, Handshake.RoleWorker, ct).ConfigureAwait(false);
                if (peerRole != Handshake.RoleServer)
                    throw new InvalidDataException($"peer role 0x{peerRole:X2} is not server");

                Log.Ready($"{plan.Peer} <-> {plan.Target} (waiting for OPEN)");

                // Handle OPEN requests until P2P fails.
                await ServeTunnel(plan.Target, tunnel, supervised: false, ct).ConfigureAwait(false);
            }
            catch (Exception e) when (e is not OperationCanceledException)
            {
                Log.Warn($"P2P connection lost: {e.Message}; reconnecting");
            }
            await Task.Delay(plan.Retry, ct).ConfigureAwait(false);
        }
    }

    private static async Task ServeTunnel(
        IPEndPoint target, TcpTunnel tunnel, bool supervised, CancellationToken ct)
    {
        while (true)
        {
            ct.ThrowIfCancellationRequested();
            var (frameType, _) = await tunnel.NextFrame(ct).ConfigureAwait(false);
            if (frameType != Frames.Open)
                throw new InvalidDataException($"unexpected frame 0x{frameType:X2} while idle");

            Log.Debug($"OPEN received; connecting to RPC target {target}");
            var rpcStream = await ConnectTarget(target, supervised, ct).ConfigureAwait(false);
            if (rpcStream == null)
            {
                Log.Error($"worker RPC target unavailable: {target}. Start ggml-rpc-server first or use --rpc-server");
                await tunnel.SendOpenErr(Frames.ErrRefused).ConfigureAwait(false);
                continue;
            }

            using (rpcStream)
            {
                rpcStream.Client.NoDelay = true;
                await tunnel.SendOpenOk().ConfigureAwait(false);
                Log.Info($"session opened: RPC target {target} connected");
                var localStream = rpcStream.GetStream();
                var stats = await Relay.RunSession(localStream, tunnel, ct).ConfigureAwait(false);
                Log.Info($"session closed ({stats.Sent} bytes to MAIN, {stats.Received} bytes from MAIN); waiting for next OPEN");
            }
        }
    }

    private static async Task<TcpClient?> ConnectTarget(
        IPEndPoint target, bool supervised, CancellationToken ct)
    {
        using var cts = CancellationTokenSource.CreateLinkedTokenSource(ct);
        cts.CancelAfter(TargetConnectTimeout);
        try
        {
            while (true)
            {
                var client = new TcpClient();
                try
                {
                    await client.ConnectAsync(target.Address, target.Port, cts.Token).ConfigureAwait(false);
                    return client;
                }
                catch (SocketException e) when (supervised && e.SocketErrorCode == SocketError.ConnectionRefused)
                {
                    client.Dispose();
                    await Task.Delay(200, cts.Token).ConfigureAwait(false);
                }
                catch
                {
                    client.Dispose();
                    throw;
                }
            }
        }
        catch (OperationCanceledException) when (!ct.IsCancellationRequested)
        {
            return null;
        }
    }
}
