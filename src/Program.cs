using System.Net;

namespace Llampipe;

public static class Program
{
    public static async Task<int> Main(string[] args)
    {
        Cli cli;
        try
        {
            cli = Cli.Parse(args);
        }
        catch (ArgumentException e)
        {
            Console.Error.WriteLine($"error: {e.Message}");
            Console.Error.WriteLine("Run 'llampipe --help' for usage.");
            return 2;
        }

        Log.SetVerbose(cli.Verbose);

        Plan plan;
        try
        {
            plan = PlanBuilder.Build(cli);
        }
        catch (ArgumentException e)
        {
            Console.Error.WriteLine($"error: {e.Message}");
            return 2;
        }

        // Resolve RPC server spec (if any), including auto-download.
        RpcServerSpec? rpc = null;
        if (plan is Plan.Worker w)
        {
            var wp = w.Inner;
            var isShortForm = cli.Main != null && cli.WorkerPeer == null;

            if (wp.RpcServer != null)
            {
                // Explicit --rpc-server: resolve the given path.
                try
                {
                    var program = RpcServer.ResolveProgram(wp.RpcServer.Path);
                    rpc = new RpcServerSpec { Program = program, Target = wp.Target };
                    rpc.ExtraArgs.AddRange(wp.RpcServer.Args);
                }
                catch (ArgumentException e)
                {
                    Console.Error.WriteLine($"error: invalid value for '--rpc-server[=<PATH>]': {e.Message}");
                    return 2;
                }
            }
            else if (isShortForm)
            {
                // Short form without --rpc-server: auto-setup.
                if (RpcServer.TargetInUse(wp.Target))
                {
                    // Something is already listening: use it.
                    rpc = null;
                }
                else if (RpcServer.FindNextToExe() is { } nextToExe)
                {
                    Log.Info($"ggml-rpc-server found next to llampipe: {nextToExe}");
                    rpc = new RpcServerSpec { Program = nextToExe, Target = wp.Target };
                }
                else
                {
                    Log.Info("no ggml-rpc-server found; downloading llama.cpp Windows build");
                    try
                    {
                        using var http = new HttpClient();
                        http.DefaultRequestHeaders.UserAgent.ParseAdd("llampipe");
                        var program = await LlamaCpp.EnsureLlamaCpp(http, CancellationToken.None).ConfigureAwait(false);
                        rpc = new RpcServerSpec { Program = program, Target = wp.Target };
                    }
                    catch (Exception e)
                    {
                        Log.Error($"llama.cpp auto-setup failed: {e.Message}");
                        Log.Error("You can also download llama.cpp manually and use --rpc-server=PATH, or start ggml-rpc-server yourself.");
                        return 1;
                    }
                }
            }
            // 0.1.0 form: expect an already-running RPC server (rpc stays null).
        }

        // Check bind addresses belong to this PC.
        foreach (var bind in plan.Binds())
        {
            try
            {
                P2P.CheckBindAddress(bind);
            }
            catch (ArgumentException e)
            {
                Console.Error.WriteLine($"error: invalid value '{bind}' for '--bind <IP[:PORT]>': {e.Message}");
                return 2;
            }
        }

        using var cts = new CancellationTokenSource();
        Console.CancelKeyPress += (_, e) =>
        {
            e.Cancel = true;
            Log.Info("Ctrl+C received; shutting down");
            cts.Cancel();
        };

        try
        {
            var runTask = plan switch
            {
                Plan.Server sp => Server.Run(sp.Inner, cts.Token),
                Plan.Worker wp2 => Worker.Run(wp2.Inner, rpc, cts.Token),
                _ => throw new InvalidOperationException(),
            };
            await runTask.ConfigureAwait(false);
            return 0;
        }
        catch (OperationCanceledException)
        {
            return 0;
        }
        catch (Exception e)
        {
            Log.Error(e.Message);
            return 1;
        }
    }
}
