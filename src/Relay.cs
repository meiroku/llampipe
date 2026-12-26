using System.Net.Sockets;

namespace Llampipe;

public sealed record SessionStats(long Sent, long Received, bool LocalError);

public static class Relay
{
    /// Relays one session: local TCP <-> P2P tunnel.
    /// Returns when FIN is seen in both directions or an error occurs.
    public static async Task<SessionStats> RunSession(
        NetworkStream local,
        TcpTunnel tunnel,
        CancellationToken ct)
    {
        long sent = 0;      // local -> tunnel (to MAIN / from RPC)
        long received = 0;  // tunnel -> local
        var localError = false;

        using var linked = CancellationTokenSource.CreateLinkedTokenSource(ct);
        var localCt = linked.Token;

        var localToTunnel = Task.Run(async () =>
        {
            var buf = new byte[65536];
            try
            {
                while (true)
                {
                    var read = await local.ReadAsync(buf.AsMemory(0, 65536), localCt).ConfigureAwait(false);
                    if (read == 0)
                    {
                        // Local closed write side: send FIN.
                        await tunnel.SendFin().ConfigureAwait(false);
                        return;
                    }
                    sent += read;
                    // Split into frames of at most 65536 bytes (already the case).
                    await tunnel.SendData(buf[..read]).ConfigureAwait(false);
                }
            }
            catch (OperationCanceledException) { }
            catch (Exception)
            {
                localError = true;
                try { await tunnel.SendFin().ConfigureAwait(false); } catch { }
            }
        }, CancellationToken.None);

        var tunnelToLocal = Task.Run(async () =>
        {
            try
            {
                while (true)
                {
                    var (type, payload) = await tunnel.NextFrame(localCt).ConfigureAwait(false);
                    switch (type)
                    {
                        case Frames.Data:
                            received += payload.Length;
                            await local.WriteAsync(payload, localCt).ConfigureAwait(false);
                            break;
                        case Frames.Fin:
                            // Peer closed its write side: shutdown our write side.
                            if (local is NetworkStream ns && ns.Socket != null)
                                ns.Socket.Shutdown(SocketShutdown.Send);
                            return;
                        default:
                            throw new InvalidDataException($"unexpected frame {type:X2} during DATA phase");
                    }
                }
            }
            catch (OperationCanceledException) { }
            catch (Exception)
            {
                localError = true;
            }
        }, CancellationToken.None);

        await Task.WhenAny(localToTunnel, tunnelToLocal).ConfigureAwait(false);
        linked.Cancel();
        try { await Task.WhenAll(localToTunnel, tunnelToLocal).ConfigureAwait(false); } catch { }

        return new SessionStats(sent, received, localError);
    }
}
