// The types of .NET Standard 2.0 that Supercov.cs uses, as that library is
// compiled against them: an assembly of the same name and version, holding
// nothing else. No SDK brings the real one, and what is compiled against a
// framework's own libraries can be used with that framework only.
//
// Nothing here runs. The runtime finds each type in the `netstandard` it has.

[assembly: System.Reflection.AssemblyVersion("2.0.0.0")]

namespace System
{
    public class Object
    {
        public Object() { }
        ~Object() { }
        public virtual bool Equals(object other) { return false; }
        public virtual int GetHashCode() { return 0; }
        public virtual string ToString() { return null; }
    }
    public abstract class ValueType { }
    public abstract class Enum : ValueType { }
    public struct Void { }
    public struct Boolean { }
    public struct Byte { }
    public struct Char { }
    public struct Double { }
    public struct Int32 { public static bool TryParse(string text, out int number) { number = 0; return false; } }
    public struct Int64 { public const long MaxValue = 9223372036854775807; }
    public struct IntPtr { }
    public struct UIntPtr { }
    public struct UInt32 { }
    public struct UInt64 { }
    public struct Nullable<T> where T : struct { }
    public struct RuntimeTypeHandle { }
    public struct RuntimeFieldHandle { }
    public abstract class Type { public static Type GetTypeFromHandle(RuntimeTypeHandle handle) { return null; } }
    public sealed class String { public static string Concat(string a, string b) { return null; } }
    public abstract class Delegate { }
    public abstract class MulticastDelegate : Delegate { }
    public delegate void Action<in T>(T value);
    public delegate void Action<in A, in B, in C, in D, in E>(A a, B b, C c, D d, E e);
    public class EventArgs { }
    public delegate void EventHandler(object sender, EventArgs args);
    public abstract class Attribute { }
    public sealed class ParamArrayAttribute : Attribute { }
    public sealed class ThreadStaticAttribute : Attribute { }
    public sealed class AttributeUsageAttribute : Attribute
    {
        public AttributeUsageAttribute(AttributeTargets on) { }
        public bool AllowMultiple { get { return false; } set { } }
        public bool Inherited { get { return false; } set { } }
    }
    public enum AttributeTargets { All = 32767 }
    public class Exception { public Exception() { } public Exception(string message) { } public virtual string Message { get { return null; } } }
    public class SystemException : Exception { }
    public interface IDisposable { void Dispose(); }
    public class WeakReference { public WeakReference(object target, bool evenOnceFinalized) { } public virtual object Target { get { return null; } set { } } }
    public struct Guid { public static Guid NewGuid() { return default(Guid); } public string ToString(string format) { return null; } }
    public abstract class Array : Collections.IEnumerable
    {
        Collections.IEnumerator Collections.IEnumerable.GetEnumerator() { return null; }
        public int Length { get { return 0; } }
        public static void Copy(Array from, int at, Array to, int where, int length) { }
        public static int IndexOf<T>(T[] array, T value) { return 0; }
        public static int IndexOf<T>(T[] array, T value, int from) { return 0; }
    }
    public static class Environment { public static string GetEnvironmentVariable(string name) { return null; } }
    public static class Console { public static IO.TextWriter Error { get { return null; } } }
    public sealed class AppDomain
    {
        public static AppDomain CurrentDomain { get { return null; } }
        public event EventHandler ProcessExit { add { } remove { } }
    }
}

namespace System.Collections
{
    public interface IEnumerable { IEnumerator GetEnumerator(); }
    public interface IEnumerator { bool MoveNext(); object Current { get; } }
}

namespace System.Collections.Generic
{
    public class List<T>
    {
        public int Count { get { return 0; } }
        public T this[int index] { get { return default(T); } }
        public void Add(T item) { }
        public T[] ToArray() { return null; }
    }
}

namespace System.IO
{
    public abstract class TextWriter { public virtual void WriteLine(string text) { } }
    public class IOException : SystemException { }
    public static class File { public static string ReadAllText(string path) { return null; } }
    public static class Path
    {
        public static string Combine(string a, string b) { return null; }
        public static string Combine(string a, string b, string c) { return null; }
        public static string Combine(string a, string b, string c, string d) { return null; }
    }
    public enum FileMode { CreateNew = 1 }
    public enum FileAccess { Write = 2 }
    public enum FileShare { Read = 1 }
    public abstract class Stream
    {
        public abstract void Flush();
        public abstract void Write(byte[] bytes, int from, int length);
    }
    public class FileStream : Stream
    {
        public FileStream(string path, FileMode mode, FileAccess access, FileShare share, int buffer) { }
        public override void Flush() { }
        public override void Write(byte[] bytes, int from, int length) { }
    }
}

namespace System.Text
{
    public abstract class Encoding
    {
        public static Encoding UTF8 { get { return null; } }
        public virtual byte[] GetBytes(string text) { return null; }
    }
}

namespace System.Threading
{
    public sealed class AsyncLocal<T>
    {
        public AsyncLocal(Action<AsyncLocalValueChangedArgs<T>> changed) { }
        public T Value { get { return default(T); } set { } }
    }
    public struct AsyncLocalValueChangedArgs<T> { public T CurrentValue { get { return default(T); } } }
    public static class Monitor
    {
        public static void Enter(object gate, ref bool taken) { }
        public static void Exit(object gate) { }
    }
}

namespace System.Reflection
{
    public sealed class AssemblyVersionAttribute : Attribute { public AssemblyVersionAttribute(string version) { } }
    public sealed class DefaultMemberAttribute : Attribute { public DefaultMemberAttribute(string name) { } }
}

namespace System.Runtime.CompilerServices
{
    public enum MethodImplOptions { NoInlining = 8, AggressiveInlining = 256 }
    public sealed class MethodImplAttribute : Attribute { public MethodImplAttribute(MethodImplOptions options) { } }
    public sealed class ExtensionAttribute : Attribute { }
    public class CompilationRelaxationsAttribute : Attribute { public CompilationRelaxationsAttribute(int relaxations) { } }
    public sealed class RuntimeCompatibilityAttribute : Attribute { public bool WrapNonExceptionThrows { get { return false; } set { } } }
    public static class RuntimeHelpers { public static void InitializeArray(Array array, RuntimeFieldHandle field) { } public static void EnsureSufficientExecutionStack() { } }
    public sealed class ConditionalWeakTable<TKey, TValue> where TKey : class where TValue : class
    {
        public delegate TValue CreateValueCallback(TKey key);
        public TValue GetValue(TKey key, CreateValueCallback make) { return null; }
    }
}
