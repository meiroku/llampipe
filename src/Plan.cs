using System.Net;
using System.Net.Sockets;

namespace Llampipe;

public sealed record ServerTunnel(IPEndPoint Bind, IPEndPoint Peer, IPEndPoint Listen);

public sealed class ServerPlan
{
    public List<ServerTunnel> Tunnels { get; } = new();
    public TimeSpan Retry { get; set; }
    public List<string> Notes { get; } = new();
    public string? ModelPath { get; set; }
}

public sealed class RpcServerRequest
{
    public string? Path { get; set; }
    public List<string> Args { get; } = new();
}

public sealed class WorkerPlan
{
    public IPEndPoint Bind { get; set; } = null!;
    public IPEndPoint Peer { get; set; } = null!;
    public IPEndPoint Target { get; set; } = null!;
    public TimeSpan Retry { get; set; }
    public RpcServerRequest? RpcServer { get; set; }
    public List<string> Notes { get; } = new();
}

public abstract record Plan
{
    public sealed record Server(ServerPlan Inner) : Plan;
    public sealed record Worker(WorkerPlan Inner) : Plan;

    public IEnumerable<IPEndPoint> Binds() => this switch
    {
        Server s => s.Inner.Tunnels.Select(t => t.Bind),
        Worker w => new[] { w.Inner.Bind },
        _ => throw new InvalidOperationException(),
    };
}

/// Builds the execution plan from parsed CLI args, deriving defaults
/// exactly like the Rust `plan.rs`.
public static class PlanBuilder
{
    public const ushort WorkerP2pPort = 51001;
    public const ushort MainP2pPortBase = 52000;

    public static ushort MainP2pPort(IPAddress workerIp)
    {
        var bytes = workerIp.GetAddressBytes();
        return (ushort)(MainP2pPortBase + bytes[3]);
    }

    /// Finds the local IPv4 address the OS uses to reach `peer`. Sends nothing.
    public static IPAddress DetectLocalIp(IPAddress peer)
    {
        using var socket = new Socket(AddressFamily.InterNetwork, SocketType.Dgram, ProtocolType.Udp);
        socket.Connect(new IPEndPoint(peer, 9));
        var local = (IPEndPoint)socket.LocalEndPoint!;
        if (local.Address.Equals(IPAddress.Any))
            throw new InvalidOperationException("no usable local IPv4 address");
        return local.Address;
    }

    public static Plan Build(Cli cli)
    {
        return cli.Command == Cli.Role.Server
            ? new Plan.Server(BuildServer(cli))
            : new Plan.Worker(BuildWorker(cli));
    }

    private static IPAddress LocalIp(HostSpec? bind, IPAddress peer, List<string> notes)
    {
        if (bind != null) return bind.Value.Ip;
        var ip = DetectLocalIp(peer);
        notes.Add($"local IP {ip} auto-detected from the route to {peer} (override with --bind)");
        return ip;
    }

    private static void CheckDistinct(IPEndPoint bind, IPEndPoint peer)
    {
        if (bind.Equals(peer))
            throw new ArgumentException($"--bind and --peer must be different endpoints (both are {bind})");
    }

    private static ServerPlan BuildServer(Cli cli)
    {
        var workers = cli.ServerPeer != null
            ? new List<HostSpec> { new(cli.ServerPeer.Address, (ushort)cli.ServerPeer.Port) }
            : cli.Workers;

        if (workers.Count == 0)
            throw new ArgumentException("missing worker address: give WORKER_IP (e.g. `llampipe server 10.34.47.55`) or the 0.1.0 options --bind <IP:PORT> --peer <IP:PORT>");

        if (workers.Count > 1 && cli.ServerBind?.Port != null)
            throw new ArgumentException($"--bind {cli.ServerBind} sets one P2P port, but {workers.Count} workers need one port each");

        var plan = new ServerPlan
        {
            Retry = TimeSpan.FromMilliseconds(cli.RetryMs),
            ModelPath = cli.ModelPath != null
                ? Environment.ExpandEnvironmentVariables(cli.ModelPath)
                : null,
        };
        var seenPeers = new HashSet<IPEndPoint>();
        var seenBinds = new HashSet<IPEndPoint>();

        for (var i = 0; i < workers.Count; i++)
        {
            var w = workers[i];
            var peer = new IPEndPoint(w.Ip, w.Port ?? WorkerP2pPort);
            if (!seenPeers.Add(peer))
                throw new ArgumentException($"worker {peer} is given more than once");

            var ip = LocalIp(cli.ServerBind, w.Ip, plan.Notes);
            ushort port;
            if (cli.ServerBind?.Port is { } explicitPort)
            {
                port = explicitPort;
            }
            else
            {
                port = MainP2pPort(w.Ip);
                plan.Notes.Add($"P2P port {port} = {MainP2pPortBase} + last octet of worker {w.Ip} (the worker derives the same)");
            }
            var bind = new IPEndPoint(ip, port);
            CheckDistinct(bind, peer);
            if (!seenBinds.Add(bind))
                throw new ArgumentException($"workers would both use the local P2P endpoint {bind}");

            var listenPort = checked((ushort)(cli.Listen.Port + i));
            plan.Tunnels.Add(new ServerTunnel(bind, peer, new IPEndPoint(cli.Listen.Address, listenPort)));
        }
        return plan;
    }

    private static WorkerPlan BuildWorker(Cli cli)
    {
        HostSpec main;
        if (cli.WorkerPeer != null)
            main = new HostSpec(cli.WorkerPeer.Address, (ushort)cli.WorkerPeer.Port);
        else if (cli.Main != null)
            main = cli.Main.Value;
        else
            throw new ArgumentException("missing MAIN PC address: give MAIN_IP (e.g. `llampipe worker 10.34.47.48`) or the 0.1.0 options --bind <IP:PORT> --peer <IP:PORT>");

        var plan = new WorkerPlan
        {
            Retry = TimeSpan.FromMilliseconds(cli.RetryMs),
            Target = cli.Target,
        };
        var ip = LocalIp(cli.WorkerBind, main.Ip, plan.Notes);
        var bindPort = cli.WorkerBind?.Port ?? WorkerP2pPort;
        plan.Bind = new IPEndPoint(ip, bindPort);

        ushort peerPort;
        if (main.Port is { } explicitPeerPort)
        {
            peerPort = explicitPeerPort;
        }
        else
        {
            peerPort = MainP2pPort(ip);
            plan.Notes.Add($"MAIN P2P port {peerPort} = {MainP2pPortBase} + last octet of this PC's IP {ip} (the server derives the same)");
        }
        plan.Peer = new IPEndPoint(main.Ip, peerPort);
        CheckDistinct(plan.Bind, plan.Peer);

        if (cli.RpcServerFlag)
        {
            foreach (var arg in cli.RpcArgs)
            {
                var name = arg.Split('=')[0];
                if (name is "-H" or "--host" or "-p" or "--port")
                    throw new ArgumentException($"'{arg}' must not be passed to ggml-rpc-server: llampipe sets -H {cli.Target.Address} -p {cli.Target.Port} from --target");
            }
            var req = new RpcServerRequest { Path = cli.RpcServerPath };
            req.Args.AddRange(cli.RpcArgs);
            plan.RpcServer = req;
        }
        return plan;
    }
}
