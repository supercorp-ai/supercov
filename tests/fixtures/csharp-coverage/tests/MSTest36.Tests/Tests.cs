using Lib;
using Microsoft.VisualStudio.TestTools.UnitTesting;

namespace MSTests;

public abstract class Shared
{
    [TestMethod] public void Inherited() => Assert.AreEqual("3", Basics.Pick("three"));
}

[TestClass, TestCategory("unit")]
public class Plain : Shared
{
    public Plain() => Basics.Nothing();
    [ClassInitialize] public static void First(TestContext context) => Basics.Unused(1);
    [TestInitialize] public void Before() => Basics.Length("x");
    [TestMethod] public void Big() => Assert.AreEqual("BIG", Basics.Size(20, true));
    [DataTestMethod, DataRow(1), DataRow(2)] public void Small(int n) => Assert.AreEqual("small", Basics.Size(n, true));
    [TestMethod("a name of its own"), TestCategory("slow"), TestProperty("owner", "me")] public async Task Later() { await Task.Delay(5); Assert.AreEqual(8, await Modern.Work(3)); }
    [TestMethod, DynamicData(nameof(Rows))] public void Dynamic(string name, string expected) => Assert.AreEqual(expected, Basics.Pick(name));
    public static IEnumerable<object[]> Rows => new[] { new object[] { "one", "1" }, new object[] { "x", "many" } };
    [TestMethod, Ignore] public void Ignored() { }
    [TestMethod] public void Unsure() => Assert.Inconclusive("who knows");
}
