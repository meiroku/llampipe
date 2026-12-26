using System.Diagnostics;
using System.Net;
using System.Net.Sockets;

namespace Llampipe;

/// Manages the ggml-rpc-server child process: start, supervise, restart.
public sealed class RpcServerSpec
{
    public required string Program { get; init; }
    public required IPEndPoint Target { get; init; }
    public List<string> ExtraArgs { get; } = new();

    public IReadOnlyList<string> Args()
    {
        var args = new List<string>
        {
            "-H", Target.Address.ToString(),
            "-p", Target.Port.ToString(),
        };
        args.AddRange(ExtraArgs);
        return args;
    }

    public string Display()
    {
        static string Quote(string s) =>
            string.IsNullOrEmpty(s) || s.Contains(' ') ? $"\"{s}\"" : s;
        return string.Join(" ", new[] { Quote(Program) }.Concat(Args().Select(Quote)));
    }
}

public static class RpcServer
{
    private static readonly string[] ProgramNames = { "ggml-rpc-server", "rpc-server" };

    public static string? ExeDir =>
        AppContext.BaseDirectory;

    /// Finds ggml-rpc-server(.exe) in a folder.
    public static string? FindIn(string dir)
    {
        foreach (var name in ProgramNames)
        {
            var candidate = Path.Combine(dir, name + ExecSuffix());
            if (File.Exists(candidate))
                return Path.GetFullPath(candidate);
        }
        return null;
    }

    private static string ExecSuffix() => OperatingSystem.IsWindows() ? ".exe" : "";

    /// Finds ggml-rpc-server next to llampipe.exe.
    public static string? FindNextToExe() =>
        ExeDir != null ? FindIn(ExeDir) : null;

    /// Resolves the --rpc-server=PATH value.
    public static string ResolveProgram(string? value)
    {
        if (string.IsNullOrEmpty(value))
        {
            var dir = ExeDir ?? throw new ArgumentException("cannot determine the folder of llampipe; give --rpc-server=PATH");
            return FindIn(dir) ?? throw new ArgumentException(
                $"ggml-rpc-server{ExecSuffix()} was not found next to llampipe (in {dir}). " +
                $"Put llampipe there or give --rpc-server=PATH");
        }
        if (Directory.Exists(value))
            return FindIn(value) ?? throw new ArgumentException($"the folder {value} contains no ggml-rpc-server{ExecSuffix()}");
        if (File.Exists(value))
            return Path.GetFullPath(value);
        if (!OperatingSystem.IsWindows() && File.Exists(value + ".exe"))
            return Path.GetFullPath(value + ".exe");
        throw new ArgumentException($"{value} does not exist");
    }

    /// Whether something already accepts TCP connections on `target`.
    public static bool TargetInUse(IPEndPoint target)
    {
        try
        {
            using var socket = new Socket(AddressFamily.InterNetwork, SocketType.Stream, ProtocolType.Tcp);
            socket.ReceiveTimeout = 1000;
            socket.Connect(target);
            return true;
        }
        catch
        {
            return false;
        }
    }

    public static async Task<bool> TargetInUseAsync(IPEndPoint target)
    {
        try
        {
            using var client = new TcpClient();
            using var cts = new CancellationTokenSource(TimeSpan.FromSeconds(1));
            await client.ConnectAsync(target.Address, target.Port, cts.Token);
            return true;
        }
        catch
        {
            return false;
        }
    }

    /// Supervises ggml-rpc-server forever. Returns only on fatal error.
    public static async Task<Exception?> Supervise(RpcServerSpec spec, CancellationToken ct)
    {
        if (await TargetInUseAsync(spec.Target).ConfigureAwait(false))
        {
            Log.Warn($"{spec.Target} already accepts connections: using the RPC server that is already running there");
            await Task.Delay(Timeout.Infinite, ct).ConfigureAwait(false);
            return null;
        }

        var delay = TimeSpan.FromSeconds(1);
        var maxDelay = TimeSpan.FromSeconds(30);
        var stable = TimeSpan.FromSeconds(60);

        while (true)
        {
            ct.ThrowIfCancellationRequested();
            Log.Info($"starting ggml-rpc-server: {spec.Display()}");
            var started = DateTime.UtcNow;
            Process? child = null;
            try
            {
                child = StartProcess(spec);
                var exitCode = await WaitForExitWithOutput(child, ct).ConfigureAwait(false);
                var uptime = DateTime.UtcNow - started;
                var report = DescribeExitCode(exitCode);

                if (report.CtrlC)
                {
                    Log.Info("ggml-rpc-server stopped by Ctrl+C");
                }
                else if (report.Fatal)
                {
                    return new Exception($"ggml-rpc-server exited ({report.What}) after {uptime.TotalSeconds:F1} s: {report.Hint}");
                }
                else
                {
                    var hint = report.Hint != null ? $": {report.Hint}" :
                        uptime < TimeSpan.FromSeconds(5) ? "; see the [RPC] lines above" : "";
                    Log.Error($"ggml-rpc-server exited ({report.What}) after {uptime.TotalSeconds:F1} s{hint}");
                }
            }
            catch (OperationCanceledException) when (ct.IsCancellationRequested)
            {
                return null;
            }
            catch (Exception e)
            {
                Log.Error($"lost track of ggml-rpc-server: {e.Message}");
            }
            finally
            {
                try { child?.Kill(entireProcessTree: true); } catch { }
                child?.Dispose();
            }

            var uptime2 = DateTime.UtcNow - started;
            if (uptime2 >= stable)
                delay = TimeSpan.FromSeconds(1);

            if (await TargetInUseAsync(spec.Target).ConfigureAwait(false))
            {
                Log.Warn($"{spec.Target} is now served by another program; ggml-rpc-server is not restarted");
                await Task.Delay(Timeout.Infinite, ct).ConfigureAwait(false);
                return null;
            }

            Log.Warn($"restarting ggml-rpc-server in {delay.TotalSeconds:F1} s");
            await Task.Delay(delay, ct).ConfigureAwait(false);
            delay = TimeSpan.FromTicks(Math.Min(delay.Ticks * 2, maxDelay.Ticks));
        }
    }

    private static Process StartProcess(RpcServerSpec spec)
    {
        var psi = new ProcessStartInfo
        {
            FileName = spec.Program,
            WorkingDirectory = Path.GetDirectoryName(spec.Program) ?? "",
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            UseShellExecute = false,
            CreateNoWindow = true,
        };
        foreach (var arg in spec.Args())
            psi.ArgumentList.Add(arg);

        var process = new Process { StartInfo = psi, EnableRaisingEvents = true };
        process.OutputDataReceived += (_, e) =>
        {
            if (e.Data != null)
                Log.Child("RPC", e.Data);
        };
        process.ErrorDataReceived += (_, e) =>
        {
            if (e.Data != null)
                Log.Child("RPC", e.Data);
        };
        process.Start();
        process.BeginOutputReadLine();
        process.BeginErrorReadLine();

        // Kill child when llampipe exits (Windows Job Object).
        if (OperatingSystem.IsWindows())
            TryAssignToJobObject(process);

        return process;
    }

    private static async Task<int> WaitForExitWithOutput(Process process, CancellationToken ct)
    {
        using var reg = ct.Register(() =>
        {
            try { process.Kill(entireProcessTree: true); } catch { }
        });
        await process.WaitForExitAsync(ct).ConfigureAwait(false);
        return process.ExitCode;
    }

    private static (string What, string? Hint, bool Fatal, bool CtrlC) DescribeExitCode(int code)
    {
        var u = unchecked((uint)code);
        var what = u >= 0x80000000 ? $"exit code 0x{u:X8}" : $"exit code {code}";
        return u switch
        {
            0xC0000135 => (what,
                "a DLL needed by ggml-rpc-server was not found (STATUS_DLL_NOT_FOUND). " +
                "Keep ggml-rpc-server.exe in its llama.cpp folder together with the DLLs of the same release.",
                true, false),
            0xC0000139 => (what,
                "a DLL does not match ggml-rpc-server: the exe and the DLLs come from different llama.cpp releases.",
                true, false),
            0xC000007B => (what,
                "a DLL is broken or for another architecture. Extract the llama.cpp release again.",
                true, false),
            0xC000001D => (what,
                "this ggml-rpc-server build uses CPU instructions this PC lacks.",
                true, false),
            0xC0000005 => (what, "ggml-rpc-server crashed (access violation)", false, false),
            0xFFFFFFFF when OperatingSystem.IsWindows() =>
                (what, "it was terminated by another program", false, false),
            0xC000013A => (what, null, false, true),
            _ => (what, null, false, false),
        };
    }

    // Windows Job Object: kill child when llampipe exits.
    [System.Runtime.InteropServices.DllImport("kernel32.dll", SetLastError = true)]
    private static extern IntPtr CreateJobObjectW(IntPtr lpJobAttributes, string? lpName);

    [System.Runtime.InteropServices.DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool AssignProcessToJobObject(IntPtr hJob, IntPtr hProcess);

    [System.Runtime.InteropServices.DllImport("kernel32.dll", SetLastError = true)]
    private static extern bool SetInformationJobObject(IntPtr hJob, int infoClass, IntPtr lpInfo, uint cbInfo);

    private static void TryAssignToJobObject(Process process)
    {
        try
        {
            var job = CreateJobObjectW(IntPtr.Zero, null);
            if (job == IntPtr.Zero) return;

            // JOBOBJECT_BASIC_LIMIT_INFORMATION with JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            var limitInfo = new JobObjectBasicLimitInformation
            {
                LimitFlags = 0x2000, // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            };
            var info = new JobObjectExtendedLimitInformation { BasicLimitInformation = limitInfo };
            var size = System.Runtime.InteropServices.Marshal.SizeOf(info);
            var ptr = System.Runtime.InteropServices.Marshal.AllocHGlobal(size);
            try
            {
                System.Runtime.InteropServices.Marshal.StructureToPtr(info, ptr, false);
                if (!SetInformationJobObject(job, 9, ptr, (uint)size)) // JobObjectExtendedLimitInformation
                    return;
                AssignProcessToJobObject(job, process.Handle);
            }
            finally
            {
                System.Runtime.InteropServices.Marshal.FreeHGlobal(ptr);
            }
        }
        catch
        {
            // Best effort: if Job Object fails, the child may survive llampipe.
        }
    }

    [System.Runtime.InteropServices.StructLayout(System.Runtime.InteropServices.LayoutKind.Sequential)]
    private struct JobObjectBasicLimitInformation
    {
        public long PerProcessUserTimeLimit;
        public long PerJobUserTimeLimit;
        public uint LimitFlags;
        public UIntPtr MinimumWorkingSetSize;
        public UIntPtr MaximumWorkingSetSize;
        public uint ActiveProcessLimit;
        public UIntPtr Affinity;
        public uint PriorityClass;
        public uint SchedulingClass;
    }

    [System.Runtime.InteropServices.StructLayout(System.Runtime.InteropServices.LayoutKind.Sequential)]
    private struct JobObjectExtendedLimitInformation
    {
        public JobObjectBasicLimitInformation BasicLimitInformation;
        public long IoCounters1;
        public long IoCounters2;
        public long IoCounters3;
        public long IoCounters4;
        public long IoCounters5;
        public long IoCounters6;
        public UIntPtr ProcessMemoryLimit;
        public UIntPtr JobMemoryLimit;
        public UIntPtr PeakProcessMemoryUsed;
        public UIntPtr PeakJobMemoryUsed;
    }
}
