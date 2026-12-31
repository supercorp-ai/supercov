using System;
using Settings;
using Xunit;

namespace Checks;

public class MessageTests
{
    [Fact]
    public void ReadMessages()
    {
        Assert.Equal("Missing host.", new Required("host").Message);
        Assert.Equal("retry", new Retry().Message);
        Assert.Equal("key", new Captured("host").Source);
        Assert.Throws<FormatException>(() => new Aborted());
    }
}
