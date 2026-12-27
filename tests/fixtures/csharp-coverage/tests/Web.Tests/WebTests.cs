using System.Net;
using Microsoft.AspNetCore.Mvc.Testing;
using Xunit;

namespace Web.Tests;

public class WebTests(WebApplicationFactory<Program> server) : IClassFixture<WebApplicationFactory<Program>>
{
    [Fact] public async Task Big() => Assert.Equal("big", await server.CreateClient().GetStringAsync("/size/20"));
    [Fact] public async Task Small() => Assert.Equal("small", await server.CreateClient().GetStringAsync("/size/2"));

    [Fact]
    public async Task Closed()
    {
        var client = server.CreateClient();
        client.DefaultRequestHeaders.Add("closed", "yes");
        Assert.Equal(HttpStatusCode.ServiceUnavailable, (await client.GetAsync("/size/2")).StatusCode);
    }
}
