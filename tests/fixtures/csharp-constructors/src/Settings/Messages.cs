using System;
using System.Runtime.CompilerServices;

namespace Settings;

public class Unused(string key) : InvalidOperationException(
    $"Unknown key '{key}'. " +
    "Check the settings.") { }

public class Required(string key) : InvalidOperationException($"Missing {key}.") { }

public class Retry : Exception
{
    public Retry() : this("retry") { }
    public Retry(string text) : base(message: text) { }
}

public class Capture
{
    public string Source { get; }
    public Capture(string input, [CallerArgumentExpression("input")] string source = null)
    {
        Source = source;
    }
}

public class Captured(string key) : Capture(key) { }

public class Pair
{
    public Pair(string first, string second) { }
}

public class Aborted : Pair
{
    public Aborted() : base(Stop(), "never called") { }
    static string Stop() => throw new FormatException();
}
