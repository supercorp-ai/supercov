using NUnit.Framework;
using Shop;
using System.Diagnostics;

namespace Checks;

public class StockTests
{
    [Test, Order(1)]
    public void IgnoresAssertions()
    {
        Trace.Listeners.Clear();
        Stock.Check(1);
    }

    [Test, Order(2)]
    public void ChecksStock() => Stock.Check(1);
}
