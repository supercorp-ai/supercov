using System.Collections;
using System.Diagnostics;
using System.Formats.Tar;
using System.IO.Compression;
using System.Runtime.InteropServices;

namespace Supercov;

/// <summary>
/// Finds the release of Supercov that was built for this machine, keeps its
/// program in the user's cache, and runs that. The cache is the one that
/// <c>go run github.com/supercorp-ai/supercov/cmd/supercov</c> has.
/// </summary>
internal sealed class Launcher(
    string version,
    string downloads = "https://github.com/supercorp-ai/supercov/releases/download",
    double[]? waits = null)
{
    /// <summary>The seconds between one attempt and the next.</summary>
    private readonly double[] waits = waits ?? [1, 2, 4];

    private sealed class Problem(string message) : Exception(message);

    public async Task<int> Run(string[] arguments)
    {
        try
        {
            var program = await Program();
            // The commands Supercov prints can be pasted back into this shell.
            // A tool of a repository runs as `dotnet supercov`, a global one by
            // its own name.
            if (Path.GetFileNameWithoutExtension(Environment.ProcessPath) == "dotnet")
            {
                Environment.SetEnvironmentVariable("SUPERCOV_LAUNCHER", "dotnet");
            }
            return OperatingSystem.IsWindows() ? Beside(program, arguments) : InPlace(program, arguments);
        }
        catch (Problem problem)
        {
            Console.Error.WriteLine($"supercov: {problem.Message}");
            return 1;
        }
    }

    /// <summary>Hands this process, its terminal and its signals over.</summary>
    private static int InPlace(string program, string[] arguments)
    {
        var environment = Environment.GetEnvironmentVariables().Cast<DictionaryEntry>()
            .Select(variable => $"{variable.Key}={variable.Value}");
        execve(program, [program, .. arguments, null], [.. environment, null]);
        throw new Problem($"{program} does not start: {Marshal.GetLastPInvokeErrorMessage()}");
    }

    [DllImport("libc", SetLastError = true)]
    private static extern int execve(string path, string?[] arguments, string?[] environment);

    private static int Beside(string program, string[] arguments)
    {
        // Ctrl-C is Supercov's to answer.
        Console.CancelKeyPress += (_, pressed) => pressed.Cancel = true;
        using var process = Process.Start(new ProcessStartInfo(program, arguments))!;
        process.WaitForExit();
        return process.ExitCode;
    }

    /// <summary>Where the program of this version is, fetched where it is not there yet.</summary>
    private async Task<string> Program()
    {
        var name = OperatingSystem.IsWindows() ? "supercov.exe" : "supercov";
        var directory = Path.Combine(Cache(), "supercov", "bin", version);
        var program = Path.Combine(directory, name);
        if (File.Exists(program))
        {
            return program;
        }
        var platform = Platform();
        var archive = $"supercov-cli-{platform}-{version}.tgz";
        Console.Error.WriteLine($"supercov: fetching {archive}");
        var (status, answer) = await Ask($"{downloads}/v{version}/{archive}");
        if (status == 404)
        {
            throw new Problem($"{version} has no archive for {platform}");
        }
        if (status != 200)
        {
            throw new Problem($"{archive} was asked for and GitHub answered {status}");
        }
        // Another process sees all of the program or none of it.
        var partial = Path.Combine(directory, $".supercov-{Path.GetRandomFileName()}");
        try
        {
            Directory.CreateDirectory(directory);
            Unpack(answer, name, partial);
            // On Windows no file takes the place of one that runs.
            if (!OperatingSystem.IsWindows() || !File.Exists(program))
            {
                File.Move(partial, program, overwrite: true);
            }
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException && !File.Exists(program))
        {
            throw new Problem($"{program} cannot be written: {error.Message}");
        }
        finally
        {
            File.Delete(partial);
        }
        return program;
    }

    /// <summary>Writes the file <c>bin/name</c> of a <c>.tgz</c> to <c>to</c>.</summary>
    private static void Unpack(byte[] archive, string name, string to)
    {
        try
        {
            using var unzipped = new GZipStream(new MemoryStream(archive), CompressionMode.Decompress);
            using var files = new TarReader(unzipped);
            while (files.GetNextEntry() is { } file)
            {
                if (!file.Name.EndsWith($"/bin/{name}", StringComparison.Ordinal))
                {
                    continue;
                }
                file.ExtractToFile(to, overwrite: false);
                if (!OperatingSystem.IsWindows())
                {
                    File.SetUnixFileMode(to, (UnixFileMode)0b111_101_101);
                }
                return;
            }
        }
        catch (Exception error) when (error is InvalidDataException or EndOfStreamException)
        {
            // Said below.
        }
        throw new Problem($"the archive has no {name}");
    }

    /// <summary>The status, 0 where nothing answered, and the answer.</summary>
    private async Task<(int Status, byte[] Answer)> Ask(string url)
    {
        using var client = new HttpClient(new SocketsHttpHandler { ConnectTimeout = TimeSpan.FromSeconds(30) })
        {
            Timeout = TimeSpan.FromMinutes(10),
        };
        client.DefaultRequestHeaders.UserAgent.ParseAdd("supercov-nuget");
        for (var attempt = 0; ; attempt++)
        {
            var status = 0;
            byte[] answer = [];
            try
            {
                using var response = await client.GetAsync(url);
                answer = await response.Content.ReadAsByteArrayAsync();
                status = (int)response.StatusCode;
            }
            catch (Exception error) when (error is HttpRequestException or TaskCanceledException)
            {
                // Nothing answered.
            }
            // Answers that say nothing about the release itself.
            var passing = status is 0 or 408 or 429 or 500 or 502 or 503 or 504;
            if (!passing || attempt == waits.Length)
            {
                return (status, answer);
            }
            var said = status == 0 ? "did not answer" : $"answered {status}";
            var wait = waits[attempt];
            Console.Error.WriteLine($"supercov: {new Uri(url).Host} {said}; asking again in {wait} s");
            await Task.Delay(TimeSpan.FromSeconds(wait));
        }
    }

    /// <summary>This machine, as the releases call it.</summary>
    private static string Platform()
    {
        var machine = RuntimeInformation.OSArchitecture;
        var processor = machine switch
        {
            Architecture.X64 => "x64",
            Architecture.Arm64 => "arm64",
            _ => null,
        };
        var system = OperatingSystem.IsMacOS() ? "darwin"
            : OperatingSystem.IsWindows() ? "win32"
            : OperatingSystem.IsLinux() ? "linux" : null;
        if (processor is null || system is null)
        {
            throw new Problem($"there is no Supercov for {RuntimeInformation.OSDescription} on {machine}");
        }
        if (system != "linux")
        {
            return $"{system}-{processor}";
        }
        var musl = File.Exists("/etc/alpine-release") || Holds("/lib", "ld-musl-*") || Holds("/lib", "libc.musl-*");
        return $"linux-{processor}-{(musl ? "musl" : "gnu")}";
    }

    private static bool Holds(string directory, string pattern) =>
        Directory.Exists(directory) && Directory.EnumerateFileSystemEntries(directory, pattern).Any();

    /// <summary>The user's directory for what can be fetched again.</summary>
    private static string Cache()
    {
        static string? Named(string variable) =>
            Environment.GetEnvironmentVariable(variable) is { Length: > 0 } value ? value : null;
        var home = Named("HOME");
        var cache = OperatingSystem.IsWindows() ? Named("LocalAppData")
            : OperatingSystem.IsMacOS() ? home is null ? null : $"{home}/Library/Caches"
            : Named("XDG_CACHE_HOME") ?? (home is null ? null : $"{home}/.cache");
        return cache ?? Path.GetTempPath();
    }
}
