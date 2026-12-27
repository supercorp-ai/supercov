using System;
using System.Collections.Generic;
using System.IO;
using System.Text;
using System.Threading;

namespace Supercov.Compiler;

/// <summary>
/// Requests come on the standard input and answers go to the standard output, each with the number of its request, so that
/// several projects are compiled at once. A request is a list of strings; an answer is an exit code and what the compiler says.
/// The first answer, number 0, is to no request: whether the library that instrumented code calls is there, as a project must
/// find it before it is compiled. The program ends with its input, which closes when the run is over or gone.
/// </summary>
static class Server
{
    public static int Run(string home, string copy, string run)
    {
        using var input = new BufferedStream(Console.OpenStandardInput(), 1 << 16);
        var output = Console.OpenStandardOutput();
        // What a source generator prints is no answer.
        Console.SetOut(Console.Error);
        Answer(output, 0, Library.Build(home));
        Start(() => Sample.Run(home, run));
        while (Read(input) is (var number, var parts)) Start(() => Answer(output, number, Work(home, copy, parts)));
        return 0;
    }

    /// <summary>
    /// A project to compile, whose request starts with a directory; or `mutants` and where to list those of one that was; or
    /// `switch`, and what one is to be compiled with them by.
    /// </summary>
    static (int, string) Work(string home, string copy, List<string> parts)
    {
        var own = parts[0] switch { "mutants" => 2, "switch" => 5, _ => 0 };
        var project = new Compile(home, copy, parts[own..]);
        return own switch
        {
            2 => project.Try(() => project.List(parts[1])),
            5 => project.Try(() => project.Switch(parts[1], parts[2], parts[3], parts[4])),
            _ => project.Run(),
        };
    }

    /// <summary>With room for code nested as deep as generated code is.</summary>
    static void Start(Action work) => new Thread(() => work(), 64 << 20) { IsBackground = true }.Start();

    static (uint, List<string>)? Read(Stream input)
    {
        var head = new byte[8];
        if (input.ReadAtLeast(head, 8, throwOnEndOfStream: false) < 8) return null;
        var number = BitConverter.ToUInt32(head, 0);
        var parts = new List<string>();
        for (var left = BitConverter.ToUInt32(head, 4); left > 0; left--)
        {
            var size = new byte[4];
            input.ReadExactly(size);
            var text = new byte[BitConverter.ToUInt32(size)];
            input.ReadExactly(text);
            parts.Add(Encoding.UTF8.GetString(text));
        }
        return (number, parts);
    }

    static void Answer(Stream output, uint number, (int Code, string Said) answer)
    {
        var said = Encoding.UTF8.GetBytes(answer.Said);
        lock (output)
        {
            output.Write([.. BitConverter.GetBytes(number), .. BitConverter.GetBytes(answer.Code), .. BitConverter.GetBytes(said.Length)]);
            output.Write(said);
            output.Flush();
        }
    }
}
