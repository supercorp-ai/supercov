using Lib;

// The top-level statements of a program.
static int Twice(int n) => n * 2;

var total = 0;
foreach (var argument in args)
{
    if (int.TryParse(argument, out var number) && number > 0) total += Twice(number);
    else Console.Error.WriteLine($"not a number: {argument}");
}
if (args.Length == 0) return 3;
Console.WriteLine(total > 10 ? "many" : Basics.Size(total, false));
return 0;
