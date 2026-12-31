using System;
using Settings;
using Xunit;

namespace Checks;

// Each mutant turns on one flag. Only a callback left by a previous
// mutant can make the other test fail, in either order.
static class Listener
{
    public static Action Notify;
}

public class FirstTests
{
    [Fact]
    public void First()
    {
        if (!Flags.First()) return;
        Listener.Notify?.Invoke();
        Listener.Notify = () => throw new InvalidOperationException("first");
    }
}

public class SecondTests
{
    [Fact]
    public void Second()
    {
        if (!Flags.Second()) return;
        Listener.Notify?.Invoke();
        Listener.Notify = () => throw new InvalidOperationException("second");
    }
}
