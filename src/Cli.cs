using System.Net;

namespace Llampipe;

/// Parsed command line. Mirrors the Rust `cli.rs` + `plan.rs` split:
/// raw args are parsed here, then `PlanBuilder` derives defaults.
public sealed class Cli
{
    public enum Role { Server, Worker }

    public Role Command { get; private set; }
    public bool Verbose { get; private set; }
    public ushort RetryMs { get; private set; } = 500;

    // Server args
    public List<HostSpec> Workers { get; } = new();
    public HostSpec? ServerBind { get; private set; }
    public IPEndPoint? ServerPeer { get; private set; }
    public IPEndPoint Listen { get; private set; } = new(IPAddress.Loopback, 50050);
    public string? ModelPath { get; private set; }

    // Worker args
    public HostSpec? Main { get; private set; }
    public HostSpec? WorkerBind { get; private set; }
    public IPEndPoint? WorkerPeer { get; private set; }
    public IPEndPoint Target { get; private set; } = new(IPAddress.Loopback, 50052);
    public string? RpcServerPath { get; private set; }
    public bool RpcServerFlag { get; private set; }
    public List<string> RpcArgs { get; } = new();

    public static string Version => "0.4.0";

    public static void PrintHelp()
    {
        Console.WriteLine($@"llampipe {Version}
TCP tunnel for llama.cpp ggml-rpc-server using TCP simultaneous open

Usage:
  llampipe server <WORKER_IP[:PORT]>... [--bind IP[:PORT]] [--listen IP:PORT] [--model PATH] [--retry-ms N] [-v]
  llampipe server --bind IP:PORT --peer IP:PORT [--listen IP:PORT] [--model PATH]   (0.1.0 form)
  llampipe worker <MAIN_IP[:PORT]> [--bind IP[:PORT]] [--target IP:PORT] [--rpc-server[=PATH]] [-- RPC_ARGS...]
  llampipe worker --bind IP:PORT --peer IP:PORT [--target IP:PORT]   (0.1.0 form)

Quick start:
  GPU Worker PC:  llampipe worker <MAIN_IP>
  MAIN PC:        llampipe server <WORKER_IP>

On the worker, llampipe automatically downloads the latest llama.cpp Windows
build if ggml-rpc-server is not already available.
");
    }

    public static Cli Parse(string[] args)
    {
        if (args.Length == 0)
        {
            PrintHelp();
            Environment.Exit(2);
        }

        if (args[0] is "--version" or "-V")
        {
            Console.WriteLine($"llampipe {Version}");
            Environment.Exit(0);
        }
        if (args[0] is "--help" or "-h")
        {
            PrintHelp();
            Environment.Exit(0);
        }

        var cli = new Cli();
        var i = 0;
        cli.Command = args[i++] switch
        {
            "server" => Role.Server,
            "worker" => Role.Worker,
            var other => throw new ArgumentException($"unknown command '{other}' (expected 'server' or 'worker')"),
        };

        bool afterDashDash = false;
        while (i < args.Length)
        {
            var arg = args[i++];
            if (afterDashDash)
            {
                cli.RpcArgs.Add(arg);
                continue;
            }
            if (arg == "--")
            {
                afterDashDash = true;
                continue;
            }

            switch (arg)
            {
                case "-v":
                case "--verbose":
                    cli.Verbose = true;
                    break;
                case "--retry-ms":
                    cli.RetryMs = ushort.Parse(RequireValue(args, ref i, arg));
                    break;
                case "--bind":
                    var bind = Endpoint.ParseP2PHost(RequireValue(args, ref i, arg));
                    if (cli.Command == Role.Server) cli.ServerBind = bind;
                    else cli.WorkerBind = bind;
                    break;
                case "--peer":
                    var peer = Endpoint.ParseP2PEndPoint(RequireValue(args, ref i, arg));
                    if (cli.Command == Role.Server) cli.ServerPeer = peer;
                    else cli.WorkerPeer = peer;
                    break;
                case "--listen":
                    if (cli.Command != Role.Server) throw new ArgumentException("--listen is only valid for server");
                    cli.Listen = Endpoint.ParseLoopbackEndPoint(RequireValue(args, ref i, arg));
                    break;
                case "--model":
                    if (cli.Command != Role.Server) throw new ArgumentException("--model is only valid for server");
                    cli.ModelPath = RequireValue(args, ref i, arg);
                    break;
                case "--target":
                    if (cli.Command != Role.Worker) throw new ArgumentException("--target is only valid for worker");
                    cli.Target = Endpoint.ParseLoopbackEndPoint(RequireValue(args, ref i, arg));
                    break;
                case "--rpc-server":
                    if (cli.Command != Role.Worker) throw new ArgumentException("--rpc-server is only valid for worker");
                    cli.RpcServerFlag = true;
                    // Optional =PATH form
                    if (i < args.Length && args[i].StartsWith("="))
                    {
                        cli.RpcServerPath = args[i++][1..];
                    }
                    break;
                default:
                    if (arg.StartsWith("--rpc-server="))
                    {
                        if (cli.Command != Role.Worker) throw new ArgumentException("--rpc-server is only valid for worker");
                        cli.RpcServerFlag = true;
                        cli.RpcServerPath = arg["--rpc-server=".Length..];
                    }
                    else if (arg.StartsWith("-"))
                    {
                        throw new ArgumentException($"unknown option '{arg}'");
                    }
                    else
                    {
                        // Positional argument
                        var host = Endpoint.ParseP2PHost(arg);
                        if (cli.Command == Role.Server) cli.Workers.Add(host);
                        else
                        {
                            if (cli.Main != null) throw new ArgumentException("worker accepts only one MAIN_IP");
                            cli.Main = host;
                        }
                    }
                    break;
            }
        }

        if (cli.RpcArgs.Count > 0 && !cli.RpcServerFlag)
            throw new ArgumentException("RPC args after -- require --rpc-server");

        return cli;
    }

    private static string RequireValue(string[] args, ref int i, string option)
    {
        if (i >= args.Length)
            throw new ArgumentException($"missing value for '{option}'");
        return args[i++];
    }
}
