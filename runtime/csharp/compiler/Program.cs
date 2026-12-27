// The part of Supercov that compiles C#. It stands in for the compiler a
// project's build calls: the same sources and options, with probes in the
// code. It stays running for one run, as the SDK's own compiler server does,
// so that each project finds the compiler's code ready.
//
// It is compiled on the machine it runs on, against the compiler (Roslyn) of
// the SDK the project uses: C# 12, and what Roslyn 4.8 has (.NET 8's first
// SDK), are all it may use.

using System;
using System.IO;
using System.Runtime.Loader;

namespace Supercov.Compiler;

static class Program
{
    /// <summary>`&lt;Roslyn's directory&gt; &lt;Supercov's directory&gt; &lt;the project's copy&gt; &lt;the run's directory&gt;`: compiles what it is asked to on its standard input.</summary>
    static int Main(string[] arguments)
    {
        // Roslyn is the SDK's, not beside this program. Nothing in this class may name one of its types: they are looked for here.
        var roslyn = arguments[0];
        AssemblyLoadContext.Default.Resolving += (context, name) =>
        {
            var path = Path.Combine(roslyn, name.Name + ".dll");
            return File.Exists(path) ? context.LoadFromAssemblyPath(path) : null;
        };
        return Server.Run(arguments[1], arguments[2], arguments[3]);
    }
}
