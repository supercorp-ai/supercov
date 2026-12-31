using System.Diagnostics;

namespace Shop;

public static class Stock
{
    public static void Check(int count) => Debug.Assert(count == 1);
}
