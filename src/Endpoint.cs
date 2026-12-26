using System.Net;

namespace Llampipe;

/// A host specification: IPv4 address with optional port.
public readonly record struct HostSpec(IPAddress Ip, ushort? Port)
{
    public override string ToString() => Port.HasValue ? $"{Ip}:{Port.Value}" : Ip.ToString();
}

/// Parses endpoint strings like the Rust `endpoint.rs`.
public static class Endpoint
{
    /// Parses `IP` or `IP:PORT` for P2P endpoints. Loopback and any IPv4 allowed.
    public static HostSpec ParseP2PHost(string s)
    {
        var (ip, port) = ParseIpPort(s);
        if (port == 0)
            throw new ArgumentException("port 0 is not allowed");
        return new HostSpec(ip, port);
    }

    /// Parses `IP:PORT` (port required) for P2P endpoints.
    public static IPEndPoint ParseP2PEndPoint(string s)
    {
        var (ip, port) = ParseIpPort(s, requirePort: true);
        if (port == 0)
            throw new ArgumentException("port 0 is not allowed");
        return new IPEndPoint(ip, port!.Value);
    }

    /// Parses `IP:PORT` for loopback endpoints (127.0.0.0/8 only).
    public static IPEndPoint ParseLoopbackEndPoint(string s)
    {
        var (ip, port) = ParseIpPort(s, requirePort: true);
        if (port == 0)
            throw new ArgumentException("port 0 is not allowed");
        if (!IsLoopback(ip))
            throw new ArgumentException($"{ip} is not a loopback address (127.0.0.0/8)");
        return new IPEndPoint(ip, port!.Value);
    }

    private static bool IsLoopback(IPAddress ip)
    {
        if (ip.AddressFamily != System.Net.Sockets.AddressFamily.InterNetwork)
            return false;
        var bytes = ip.GetAddressBytes();
        return bytes[0] == 127;
    }

    private static (IPAddress ip, ushort? port) ParseIpPort(string s, bool requirePort = false)
    {
        if (string.IsNullOrWhiteSpace(s))
            throw new ArgumentException("empty address");

        var colonIndex = s.LastIndexOf(':');
        if (colonIndex < 0)
        {
            if (requirePort)
                throw new ArgumentException($"'{s}' needs a port (IP:PORT)");
            if (!IPAddress.TryParse(s, out var ip) || ip.AddressFamily != System.Net.Sockets.AddressFamily.InterNetwork)
                throw new ArgumentException($"'{s}' is not a valid IPv4 address");
            return (ip, null);
        }

        var ipPart = s[..colonIndex];
        var portPart = s[(colonIndex + 1)..];
        if (!IPAddress.TryParse(ipPart, out var ip2) || ip2.AddressFamily != System.Net.Sockets.AddressFamily.InterNetwork)
            throw new ArgumentException($"'{ipPart}' is not a valid IPv4 address");
        if (!ushort.TryParse(portPart, out var port))
            throw new ArgumentException($"'{portPart}' is not a valid port");
        return (ip2, port);
    }
}
