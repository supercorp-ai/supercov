using Microsoft.EntityFrameworkCore;
using NUnit.Framework;
using Shop;
using System;
using System.Linq;

namespace Checks;

public class PriceTests
{
    class Entry
    {
        public int Id { get; set; }
        public Guid Owner { get; set; }
    }

    class Database : DbContext
    {
        protected override void OnConfiguring(DbContextOptionsBuilder options) =>
            options.UseInMemoryDatabase("shop");
        protected override void OnModelCreating(ModelBuilder builder) => builder.Entity<Entry>();
    }

    static readonly Guid Owner = Guid.NewGuid();

    [Test]
    public void MonthlyPriceForAYear()
    {
        using (var db = new Database())
        {
            if (!db.Set<Entry>().Any())
            {
                db.Add(new Entry { Owner = Owner });
                db.SaveChanges();
            }
        }
        using var again = new Database();
        Assert.That(again.Set<Entry>().Single().Owner, Is.EqualTo(Owner));
        Assert.That(Price.Annual(3), Is.EqualTo(36));
    }
}
