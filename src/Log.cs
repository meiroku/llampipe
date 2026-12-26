namespace Llampipe;

/// Simple logger matching the Rust version's output format.
public static class Log
{
    private static bool _verbose;

    public static void SetVerbose(bool verbose) => _verbose = verbose;

    public static void Info(string message) =>
        Console.Out.WriteLine($"[INFO] {message}");

    public static void Ready(string message) =>
        Console.Out.WriteLine($"[READY] {message}");

    public static void Debug(string message)
    {
        if (_verbose)
            Console.Out.WriteLine($"[DEBUG] {message}");
    }

    public static void Warn(string message) =>
        Console.Error.WriteLine($"[WARN] {message}");

    public static void Error(string message) =>
        Console.Error.WriteLine($"[ERROR] {message}");

    public static void Child(string tag, string message) =>
        Console.Out.WriteLine($"[{tag}] {message}");
}
