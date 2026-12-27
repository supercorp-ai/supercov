using Lib;
using NUnit.Framework;

[assembly: Parallelizable(ParallelScope.All)]

namespace NUnit.Tests;

[TestFixture, Category("unit")]
public class Plain
{
    [OneTimeSetUp] public void Before() => Basics.Unused(1);
    [SetUp] public void Each() => Basics.Nothing();
    [Test] public void Big() => Assert.That(Basics.Size(20, true), Is.EqualTo("BIG"));
    [TestCase(1, ExpectedResult = "small"), TestCase(2, ExpectedResult = "small")] public string Small(int n) => Basics.Size(n, true);
    [Test] public async Task Later() { await Task.Delay(5); Assert.That(await Modern.Work(3), Is.EqualTo(8)); }
    [Test, Ignore("not now")] public void Ignored() { }
    [Test] public void Unsure() => Assert.Inconclusive("who knows");
    [Test, Category("slow")] public void Tagged() => Assert.That(Basics.Pick("one"), Is.EqualTo("1"));
}

[TestFixture, FixtureLifeCycle(LifeCycle.InstancePerTestCase)]
public class Anew
{
    public Anew() => Basics.Size(20, true);
    [Test] public void Nothing() { }
}

public class Again
{
    static int times;
    [Test, Retry(3)] public void Twice() => Assert.That(++times, Is.EqualTo(2));
}

[TestFixture("two"), TestFixture("three")]
public class Rows(string name)
{
    [Test] public void Picks([Values(1, 2)] int n) => Assert.That(Basics.Pick(name), Is.EqualTo(name == "two" ? "1" : "3").Or.EqualTo(n.ToString()));
}
