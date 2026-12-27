#nullable disable
using System;
using System.Collections.Generic;
using System.Linq;

namespace Lib
{
    /// <summary>What every version of C# has.</summary>
    public static class Basics
    {
        public static string Size(int a, bool loud)
        {
            if (a > 10 && loud)
            {
                return "BIG";
            }
            return "small";
        }

        public static int Unused(int a)
        {
            var b = a + 1;
            return b;
        }

        // Several lines, with a comment between them.
        public static bool Between(int value, int low, int high, bool open)
        {
            return value >= low // the low end
                && (value < high
                    || !open /* only
                    then */ && value == high);
        }

        public static int Loops(int n)
        {
            var total = 0;
            for (var i = 0; i < n; i++)
            {
                if (i == 1) continue;
                if (i == 7) break;
                total += i;
            }
            while (total > 100) total /= 2;
            do { total--; } while (total > 50);
            for (; ; )
            {
                if (total++ > 3) break;
            }
            return total;
        }

        public static int Each(IEnumerable<int> items)
        {
            var sum = 0;
            foreach (var item in items)
                if (item > 0) sum += item;
                else sum--;
            foreach (var pair in new Dictionary<string, int> { ["a"] = 1 }) { sum += pair.Value; }
            return sum;
        }

        public static string Pick(string name)
        {
            switch (name)
            {
                case "one":
                case "uno":
                    return "1";
                case "two" when name.Length == 3:
                    goto case "one";
                case "three":
                    break;
                default:
                    return "many";
            }
            return "3";
        }

        public static string Open(int kind)
        {
            switch (kind)
            {
                case 1: return "a";
                case 2: return "b";
            }
            return "none";
        }

        public static string Say(object value)
        {
            var text = value is string s && s.Length > 2 ? s : value == null ? "null" : "other";
            if (!(value is int number) || number < 0) return text;
            return "number " + number;
        }

        public static int? Parse(string text)
        {
            int result;
            if (int.TryParse(text, out result) && result > 0 || text == "zero") return result;
            return null;
        }

        public static int Length(string text)
        {
            return text?.Trim()?.Length ?? -1;
        }

        public static string First(Node node)
        {
            var name = node?.Next?.Name?.ToUpperInvariant() ?? "nobody";
            return $"{(node == null ? "no node" : node.Name)}: {name,8}";
        }

        public static IEnumerable<int> Evens(int most)
        {
            if (most < 0) yield break;
            for (var i = 0; i <= most; i += 2) yield return i;
        }

        public static List<int> Query(IEnumerable<int> items)
        {
            var kept = from item in items
                       where item > 1 && item < 9
                       let twice = item * 2
                       orderby twice descending
                       select twice;
            return kept.Concat(items.Where(i => i == 0 || i == 100).Select(i => { return i + 1; })).ToList();
        }

        public static int Guarded(string text)
        {
            try
            {
                return int.Parse(text);
            }
            catch (FormatException error) when (error.Message.Length > 0 && text != "x")
            {
                return -1;
            }
            catch (FormatException)
            {
                return -2;
            }
            finally
            {
                Finished++;
            }
        }

        public static int Finished { get; private set; }

        static readonly Dictionary<string, Func<int, int>> Operations = new Dictionary<string, Func<int, int>>
        {
            ["double"] = n => n * 2,
            ["negate"] = n => -n,
        };

        public static readonly int Answer = Compute();

        static int Compute() => 6 * 7;

        public static int Apply(string name, int value)
        {
            Func<int, int> operation;
            if (!Operations.TryGetValue(name, out operation)) throw new ArgumentException("unknown: " + name);
            return operation(value);
        }

        public static void Nothing() { }

        public static readonly System.Threading.ManualResetEvent Up = new System.Threading.ManualResetEvent(false), Go = new System.Threading.ManualResetEvent(false);
        public static System.Threading.Thread Left;
        public static bool Late;
        static bool Ended() => true;
        // What it starts goes on when the test that called it is over.
        public static void Leave()
        {
            Left = new System.Threading.Thread(() =>
            {
                Up.Set(); Go.WaitOne();
                Late = Ended();
            });
            Left.Start(); Up.WaitOne();
        }

        static string cached;

        public static string Cached(string value)
        {
            if (cached == null) cached = value;
            Action change = () => cached += "!";
            change();
            return cached;
        }
    }

    public class Node
    {
        public Node(string name, Node next = null) { Name = name; Next = next; }
        public string Name { get; }
        public Node Next { get; set; }
        int count;
        public int Count { get { return count; } set { if (value >= 0) count = value; } }
        public Node this[int index] => index == 0 ? this : Next?[index - 1];
        public static Node operator +(Node a, Node b) { a.Next = b; return a; }
        public static implicit operator string(Node n) => n.Name;
        event EventHandler changed;
        public event EventHandler Changed { add { changed += value; } remove { changed -= value; } }
        public void Raise() { changed?.Invoke(this, EventArgs.Empty); }
        ~Node() { count = 0; }
    }
}
