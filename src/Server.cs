using System.Diagnostics;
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

        // If --model is specified, auto-launch llama-cli once the first tunnel is ready.
        if (plan.ModelPath != null && plan.Tunnels.Count > 0)
        {
            _ = Task.Run(async () =>
            {
                try
                {
                    await Task.Delay(TimeSpan.FromSeconds(3), ct).ConfigureAwait(false);
                    await LaunchLlamaCli(plan, ct).ConfigureAwait(false);
                }
                catch (OperationCanceledException) { }
                catch (Exception e)
                {
                    Log.Error($"llama-cli auto-launch failed: {e.Message}");
                }
            }, ct);
        }

        await Task.WhenAll(tasks).ConfigureAwait(false);
    }

    /// Finds llama-cli.exe (or llama-completion.exe) and launches it with the model.
    private static async Task LaunchLlamaCli(ServerPlan plan, CancellationToken ct)
    {
        var modelPath = plan.ModelPath!;
        var listen = plan.Tunnels[0].Listen;

        // Find llama-cli next to llampipe.exe or in the llama.cpp cache.
        var cliPath = FindLlamaCli();
        if (cliPath == null)
        {
            Log.Info("llama-cli not found; downloading llama.cpp for MAIN PC");
            using var http = new HttpClient();
            http.DefaultRequestHeaders.UserAgent.ParseAdd("llampipe");
            var rpcPath = await LlamaCpp.EnsureLlamaCpp(http, ct).ConfigureAwait(false);
            cliPath = FindLlamaCliInDirectory(Path.GetDirectoryName(rpcPath)!);
        }

        if (cliPath == null)
        {
            Log.Error("llama-cli.exe not found. Please install llama.cpp or place llama-cli.exe next to llampipe.exe.");
            return;
        }

        Log.Info($"starting llama-cli: {cliPath}");
        var psi = new ProcessStartInfo
        {
            FileName = cliPath,
            WorkingDirectory = Path.GetDirectoryName(cliPath) ?? "",
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            UseShellExecute = false,
            CreateNoWindow = false,
        };
        psi.ArgumentList.Add("-m");
        psi.ArgumentList.Add(modelPath);
        psi.ArgumentList.Add("--rpc");
        psi.ArgumentList.Add($"{listen.Address}:{listen.Port}");
        psi.ArgumentList.Add("-ngl");
        psi.ArgumentList.Add("99");

        using var process = new Process { StartInfo = psi, EnableRaisingEvents = true };
        process.OutputDataReceived += (_, e) => { if (e.Data != null) Log.Child("LLAMA", e.Data); };
        process.ErrorDataReceived += (_, e) => { if (e.Data != null) Log.Child("LLAMA", e.Data); };
        process.Start();
        process.BeginOutputReadLine();
        process.BeginErrorReadLine();

        ct.Register(() => { try { process.Kill(entireProcessTree: true); } catch { } });
        await process.WaitForExitAsync(ct).ConfigureAwait(false);
        Log.Info($"llama-cli exited with code {process.ExitCode}");
    }

    private static string? FindLlamaCli()
    {
        var dir = AppContext.BaseDirectory;
        return FindLlamaCliInDirectory(dir);
    }

    private static string? FindLlamaCliInDirectory(string dir)
    {
        var suffix = OperatingSystem.IsWindows() ? ".exe" : "";
        foreach (var name in new[] { "llama-cli", "llama-completion" })
        {
            var candidate = Path.Combine(dir, name + suffix);
            if (File.Exists(candidate))
                return candidate;
        }
        return null;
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
                    using var tunnelProto = new TcpTunnel(p2pSocket);

                    var peerRole = await Handshake.ExchangedHello(tunnelProto.Stream, Handshake.RoleServer, ct).ConfigureAwait(false);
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

            // Race: wait for a local client OR a P2P frame/close while idle.
            // FrameReader is cancel-safe: partial reads stay in its buffer.
            using var raceCts = CancellationTokenSource.CreateLinkedTokenSource(ct);
            var raceCt = raceCts.Token;
            var acceptTask = listener.AcceptTcpClientAsync(raceCt).AsTask();
            var frameTask = tunnel.NextFrame(raceCt);

            var completed = await Task.WhenAny(acceptTask, frameTask).ConfigureAwait(false);
            raceCts.Cancel();

            if (completed == frameTask)
            {
                // P2P sent a frame or closed while idle — both are errors.
                try
                {
                    var (type, _, _) = await frameTask.ConfigureAwait(false);
                    throw new InvalidDataException($"unexpected frame 0x{type:X2} while idle");
                }
                catch (OperationCanceledException)
                {
                    throw new EndOfStreamException("P2P connection closed while idle");
                }
            }

            using var localClient = await acceptTask.ConfigureAwait(false);
            Log.Info($"{tag}local client connected ({localClient.Client.RemoteEndPoint})");
            var localStream = localClient.GetStream();

            await tunnel.SendOpen().ConfigureAwait(false);
            var (frameType, offset, len) = await tunnel.NextFrame(ct).ConfigureAwait(false);
            switch (frameType)
            {
                case Frames.OpenOk:
                    break;
                case Frames.OpenErr:
                    var code = len > 0 ? tunnel.ReadBuffer[offset] : Frames.ErrOther;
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
