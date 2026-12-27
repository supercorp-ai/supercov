using Lib;
using Xunit;
using Xunit.Sdk;
using Xunit.v3;

[assembly: Parallelization(Mode = ParallelMode.All, MaxThreads = 4)]

namespace Xunit4.Tests;

// The tests of one class run at the same time, and each waits for the other before and after what it calls.
public class TogetherTests
{
    static readonly Barrier both = new(2);

    static async Task<string> Meet(int number)
    {
        await Task.Yield();
        both.SignalAndWait(TimeSpan.FromMinutes(1));
        var size = Basics.Size(number, true);
        both.SignalAndWait(TimeSpan.FromMinutes(1));
        return size;
    }

    [Fact] public async Task Big() => Assert.Equal("BIG", await Meet(20));
    [Fact] public async Task Small() => Assert.Equal("small", await Meet(1));
}
