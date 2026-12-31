// ASP.NET Core on Kestrel, with source-generated JSON.
using System.Net.WebSockets;
using System.Text.Json.Serialization;

var builder = WebApplication.CreateSlimBuilder(args);
builder.Logging.ClearProviders();
builder.WebHost.UseUrls("http://127.0.0.1:" + (Environment.GetEnvironmentVariable("PORT") ?? "8080"));
builder.Services.ConfigureHttpJsonOptions(o => o.SerializerOptions.TypeInfoResolverChain.Insert(0, Json.Default));
var app = builder.Build();
app.UseWebSockets();

app.MapGet("/plaintext", () => "Hello, World!");
app.MapGet("/users/{id}", (long id) => new User(id, "Ada Lovelace", 99.5, id % 2 == 0));
app.MapPost("/sum", (Numbers numbers) =>
{
    long total = 0;
    foreach (var n in numbers.Values) total = checked(total + n);
    return new Total(numbers.Name, total);
});
app.MapGet("/echo", async context =>
{
    using var socket = await context.WebSockets.AcceptWebSocketAsync();
    var buffer = new byte[4096];
    while (true)
    {
        var got = await socket.ReceiveAsync(buffer.AsMemory(), CancellationToken.None);
        if (got.MessageType == WebSocketMessageType.Close) break;
        await socket.SendAsync(buffer.AsMemory(0, got.Count), got.MessageType, got.EndOfMessage, CancellationToken.None);
    }
});
app.Run();

record User(long Id, string Name, double Score, bool Active);
record Numbers(string Name, long[] Values);
record Total(string Name, [property: JsonPropertyName("total")] long Sum);

[JsonSourceGenerationOptions(PropertyNamingPolicy = JsonKnownNamingPolicy.CamelCase)]
[JsonSerializable(typeof(User))]
[JsonSerializable(typeof(Numbers))]
[JsonSerializable(typeof(Total))]
partial class Json : JsonSerializerContext { }
