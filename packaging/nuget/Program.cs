using System.Reflection;

namespace Supercov;

/// <summary>Runs the Supercov of the version that is installed.</summary>
internal static class Program
{
    private static Task<int> Main(string[] arguments)
    {
        var version = Assembly.GetExecutingAssembly()
            .GetCustomAttribute<AssemblyInformationalVersionAttribute>()!.InformationalVersion;
        return new Launcher(version).Run(arguments);
    }
}
