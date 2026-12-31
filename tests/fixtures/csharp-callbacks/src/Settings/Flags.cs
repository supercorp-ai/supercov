using System;
namespace Settings;
public static class Values
{
    public static string Keep(string value) => value ?? "not selected";
    public static string Take(string value) => value ?? "selected";
    public static string Both(string value) => value ?? "sometimes";
    public static string Nested(string value, string name) =>
        value ?? throw new ArgumentException(name ?? "unused");
    public static string ThrowWithName(string value, string name) =>
        value ?? throw new ArgumentException(name ?? "unneeded");
    public static string ThrowWithDefault(string value, string name) =>
        value ?? throw new ArgumentException(name ?? "needed");
}
