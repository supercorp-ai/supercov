using Lib;

var app = WebApplication.CreateBuilder(args).Build();
app.Use(async (context, next) =>
{
    if (!context.Request.Headers.ContainsKey("closed"))
    {
        await next();
        return;
    }
    context.Response.StatusCode = 503;
});
app.MapGet("/size/{number:int}", (int number) =>
{
    if (number > 10)
        return "big";
    return Basics.Size(number, false);
});
app.Run();

public partial class Program;
