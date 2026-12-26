using System.IO.Compression;
using System.Net.Http;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace Llampipe;

// Source-generated JSON types for Native AOT compatibility.
[JsonSerializable(typeof(List<GitHubRelease>))]
[JsonSourceGenerationOptions(PropertyNamingPolicy = JsonKnownNamingPolicy.CamelCase)]
public partial class GitHubJsonContext : JsonSerializerContext;

public sealed record GitHubAsset(string name, string browser_download_url);
public sealed record GitHubRelease(string tag_name, List<GitHubAsset> assets);

/// Auto-download of the latest llama.cpp Windows build.
public static class LlamaCpp
{
    private const string ReleasesApi = "https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=20";
    private const string AssetPattern = "-bin-win-cpu-x64.zip";

    public static string? CacheDir()
    {
        string? baseDir = Environment.GetEnvironmentVariable("LOCALAPPDATA");
        if (baseDir == null)
        {
            var home = Environment.GetEnvironmentVariable("HOME");
            if (home != null)
                baseDir = Path.Combine(home, ".cache");
        }
        return baseDir != null ? Path.Combine(baseDir, "llampipe", "llama.cpp") : null;
    }

    private static async Task<(string tag, string url)> FindLatestWindowsZip(HttpClient http)
    {
        using var response = await http.GetAsync(ReleasesApi).ConfigureAwait(false);
        response.EnsureSuccessStatusCode();
        var json = await response.Content.ReadAsStringAsync().ConfigureAwait(false);
        var releases = JsonSerializer.Deserialize(json, GitHubJsonContext.Default.ListGitHubRelease)
            ?? throw new InvalidOperationException("cannot parse GitHub response");

        foreach (var release in releases)
        {
            foreach (var asset in release.assets)
            {
                if (asset.name.EndsWith(AssetPattern, StringComparison.Ordinal))
                    return (release.tag_name, asset.browser_download_url);
            }
        }
        var tags = string.Join(", ", releases.Select(r => r.tag_name));
        throw new InvalidOperationException(
            $"no llama.cpp release with a Windows x64 CPU zip ({AssetPattern}) found. Releases checked: {tags}");
    }

    private static async Task Download(HttpClient http, string url, string dest)
    {
        using var response = await http.GetAsync(url, HttpCompletionOption.ResponseHeadersRead).ConfigureAwait(false);
        response.EnsureSuccessStatusCode();
        await using var fs = File.Create(dest);
        await response.Content.CopyToAsync(fs).ConfigureAwait(false);
    }

    private static void ExtractZip(string zipPath, string destDir)
    {
        ZipFile.ExtractToDirectory(zipPath, destDir, overwriteFiles: true);
    }

    /// Finds ggml-rpc-server.exe somewhere under dir.
    public static string? FindRpcServer(string dir)
    {
        var suffix = OperatingSystem.IsWindows() ? ".exe" : "";
        var fullNames = new[] { "ggml-rpc-server" + suffix, "rpc-server" + suffix };
        var stack = new Stack<string>();
        stack.Push(dir);
        while (stack.Count > 0)
        {
            var d = stack.Pop();
            if (!Directory.Exists(d)) continue;
            foreach (var file in Directory.EnumerateFiles(d))
            {
                var name = Path.GetFileName(file);
                if (fullNames.Contains(name))
                    return file;
            }
            foreach (var subdir in Directory.EnumerateDirectories(d))
                stack.Push(subdir);
        }
        return null;
    }

    /// Ensures a llama.cpp Windows build is available and returns the path
    /// to ggml-rpc-server.exe.
    public static async Task<string> EnsureLlamaCpp(HttpClient http, CancellationToken ct)
    {
        var cache = CacheDir() ?? throw new InvalidOperationException(
            "cannot determine the cache directory (LOCALAPPDATA or HOME not set)");

        // Reuse existing build.
        if (FindRpcServer(cache) is { } existing)
            return existing;

        var (tag, url) = await FindLatestWindowsZip(http).WaitAsync(ct).ConfigureAwait(false);
        Log.Info($"llama.cpp: downloading {tag}");
        Log.Info($"llama.cpp: {url}");

        var tagDir = Path.Combine(cache, tag);
        var zipPath = Path.Combine(cache, $"llama-{tag}-bin-win-cpu-x64.zip");

        Directory.CreateDirectory(cache);
        await Download(http, url, zipPath).WaitAsync(ct).ConfigureAwait(false);

        if (Directory.Exists(tagDir))
            Directory.Delete(tagDir, recursive: true);
        Directory.CreateDirectory(tagDir);
        Log.Info($"llama.cpp: extracting to {tagDir}");
        await Task.Run(() => ExtractZip(zipPath, tagDir), ct).ConfigureAwait(false);

        try { File.Delete(zipPath); } catch { }

        return FindRpcServer(tagDir) ?? throw new InvalidOperationException(
            $"no ggml-rpc-server.exe found in the extracted llama.cpp build at {tagDir}");
    }
}
