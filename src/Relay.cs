using System.Net.Sockets;

namespace Llampipe;

public sealed record SessionStats(long Sent, long Received, bool LocalError);

public static class Relay
{
    /// Relays one session: local TCP <-> P2P tunnel.
    ///
    /// Runs both directions concurrently and waits for BOTH to finish:
    ///   - local -> tunnel: reads from local, sends DATA frames; on EOF sends FIN
    ///   - tunnel -> local: reads DATA frames, writes to local; on FIN shuts down local write
    ///
    /// The session ends when FIN has been sent AND received (half-close safe).
    public static async Task<SessionStats> RunSession(
        NetworkStream local,
        TcpTunnel tunnel,
        CancellationToken ct)
    {
        long sent = 0;      // local -> tunnel
        long received = 0;  // tunnel -> local
        var localError = false;
        var localBroken = new SemaphoreSlim(0, 1);

        using var linked = CancellationTokenSource.CreateLinkedTokenSource(ct);
        var localCt = linked.Token;

        // local -> tunnel pump
        var pumpUp = Task.Run(async () =>
        {
            var buf = new byte[Frames.MaxPayload];
            try
            {
                while (true)
                {
                    // Race the local read against a local write failure notification.
                    var readTask = local.ReadAsync(buf, 0, buf.Length, localCt);
                    var brokenTask = localBroken.WaitAsync(localCt);
                    var completed = await Task.WhenAny(readTask, brokenTask).ConfigureAwait(false);
                    if (completed == brokenTask)
                    {
                        // Local write side failed; stop reading and send FIN.
                        break;
                    }
                    var read = await readTask.ConfigureAwait(false);
                    if (read == 0)
                    {
                        // Local EOF: send FIN.
                        await tunnel.SendFin().ConfigureAwait(false);
                        return;
                    }
                    sent += read;
                    await tunnel.SendData(buf, read).ConfigureAwait(false);
                }
                // Local error or broken: send FIN.
                try { await tunnel.SendFin().ConfigureAwait(false); } catch { }
            }
            catch (OperationCanceledException) { }
            catch (Exception)
            {
                localError = true;
                try { await tunnel.SendFin().ConfigureAwait(false); } catch { }
            }
        }, CancellationToken.None);

        // tunnel -> local pump
        var pumpDown = Task.Run(async () =>
        {
            try
            {
                while (true)
                {
                    var (type, offset, len) = await tunnel.NextFrame(localCt).ConfigureAwait(false);
                    switch (type)
                    {
                        case Frames.Data:
                            received += len;
                            try
                            {
                                var payload = tunnel.ReadBuffer.AsMemory(offset, len);
                                await local.WriteAsync(payload, localCt).ConfigureAwait(false);
                            }
                            catch (Exception)
                            {
                                // Local write failed: notify pumpUp to stop reading.
                                localError = true;
                                localBroken.Release();
                                // Discard remaining data until FIN.
                            }
                            break;
                        case Frames.Fin:
                            // Peer closed its write side: shutdown our write side.
                            try
                            {
                                if (local.Socket != null)
                                    local.Socket.Shutdown(SocketShutdown.Send);
                            }
                            catch { }
                            return;
                        default:
                            throw new InvalidDataException($"unexpected frame 0x{type:X2} during DATA phase");
                    }
                }
            }
            catch (OperationCanceledException) { }
            catch (Exception)
            {
                localError = true;
            }
        }, CancellationToken.None);

        // Wait for BOTH directions, like tokio::try_join! in the Rust version.
        try
        {
            await Task.WhenAll(pumpUp, pumpDown).ConfigureAwait(false);
        }
        catch
        {
            // One direction failed; cancel the other.
            linked.Cancel();
            try { await Task.WhenAll(pumpUp, pumpDown).ConfigureAwait(false); } catch { }
        }

        return new SessionStats(sent, received, localError);
    }
}
