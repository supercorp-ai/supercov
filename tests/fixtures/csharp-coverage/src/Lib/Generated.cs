using System.Text.Json.Serialization;
using System.Text.RegularExpressions;

namespace Lib;

public static partial class Patterns
{
    [GeneratedRegex("^[a-z]+$")]
    private static partial Regex Word();

    public static bool IsWord(string? text) => text != null && Word().IsMatch(text);

    public static string Json(Settings s) => System.Text.Json.JsonSerializer.Serialize(s, SettingsContext.Default.Settings);
}

public class Settings { public int Size { get; set; } = 3; public string? Name { get; set; } }

[JsonSerializable(typeof(Settings))]
partial class SettingsContext : JsonSerializerContext;
