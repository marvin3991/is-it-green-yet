using System.ComponentModel;
using IsItGreenYet.Core.Auth;
using IsItGreenYet.Core.Localization;
using IsItGreenYet.Core.Logging;

namespace IsItGreenYet.Golden;

/// <summary>把 gh 的輸出或認證管理員讀到的文字整理成 token（<c>TokenText.Normalize</c>）。</summary>
internal sealed class TokenTextGolden : IGolden
{
    // 每一種空白，以及看起來像空白但 .NET 不當成空白的字元（零寬空白、BOM、上下文方向標記）。
    private static readonly string[] Edges =
    [
        "", " ", "\t", "\n", "\r\n", "\v", "\f", "\u0085", "\u00A0", "\u1680", "\u2000", "\u200A", "\u2028", "\u2029", "\u202F",
        "\u205F", "\u3000", "\u200B", "\u2060", "\u180E", "\uFEFF", "\u200E", "\0", "\u001B", "\u001C", "\u001F", "\u007F",
    ];

    public string Name => "token_text";

    public IEnumerable<object> Lines()
    {
        var cores = new List<string> { "", "tok", "a b", "a\tb", "a\nb", "a\r\nb", "é", "測試", "😀", "a\u00A0b", "a\u200Bb", "Ａ" };
        for (var code = 0; code <= 0xA1; code++)
        {
            cores.Add($"x{(char)code}y");
        }

        var texts = from core in cores.Take(12) from before in Edges from after in new[] { "", " ", "\r\n", "\u3000", before } select before + core + after;
        return texts
            .Concat(cores)
            .Distinct(StringComparer.Ordinal)
            .Select(raw => new { raw, token = TokenText.Normalize(raw) })
            .Prepend(new { raw = (string)null!, token = TokenText.Normalize(null) });
    }
}

/// <summary><see cref="GhCliTokenProvider"/> 與 <see cref="PatTokenProvider"/> 對每一種結果的判斷。</summary>
internal sealed class TokenProvidersGolden : IGolden
{
    private static readonly AppLanguage[] Languages = [AppLanguage.TraditionalChinese, AppLanguage.English];

    public string Name => "token_providers";

    public IEnumerable<object> Lines() => GhLines().Concat(PatLines());

    private static IEnumerable<object> GhLines()
    {
        string?[] variables = [null, "", " ", "x"];
        foreach (var language in Languages)
        foreach (var output in new[] { "tok\r\n", "", "a b" })
        foreach (var started in new[] { true, false })
        foreach (var exitCode in new[] { 0, 1, -1 })
        foreach (var timedOut in new[] { false, true })
        {
            yield return Gh(language, new ProcessResult(started, exitCode, output, timedOut), false, null, null);
        }

        foreach (var ignore in new[] { false, true })
        foreach (var gh in variables)
        foreach (var github in variables)
        {
            yield return Gh(AppLanguage.English, new ProcessResult(true, 0, "tok\n", false), ignore, gh, github);
        }
    }

    private static object Gh(AppLanguage language, ProcessResult process, bool ignore, string? gh, string? github)
    {
        var runner = new Runner(process);
        var provider = new GhCliTokenProvider(
            runner, ignore, name => name switch { "GH_TOKEN" => gh, "GITHUB_TOKEN" => github, _ => "unexpected" }, () => language);
        var result = provider.GetTokenAsync(CancellationToken.None).GetAwaiter().GetResult();
        return new
        {
            kind = "gh",
            language = language.ToString(),
            started = process.Started,
            exitCode = process.ExitCode,
            output = process.StandardOutput,
            timedOut = process.TimedOut,
            ignore,
            gh,
            github,
            call = runner.Call,
            token = result.Token,
            source = result.Source.ToString(),
            problem = result.Problem,
        };
    }

    private static IEnumerable<object> PatLines()
    {
        foreach (var language in Languages)
        {
            foreach (var stored in new[] { null, "", " ", "tok", " tok\r\n", "a b", "tok\0", "測試" })
            {
                yield return Pat(language, new Store(stored, null), stored, null, null);
            }

            // 訊息裡的大括號不能再被當成格式。
            foreach (var (code, message) in new[] { (1312, "說明"), (5, "{0} {1}"), (-2147024891, ""), (0, "ok") })
            {
                yield return Pat(language, new Store(null, new Win32Exception(code, message)), null, code, message);
            }

            yield return Pat(language, new Store(null, new InvalidOperationException("tok")), null, null, "tok");
        }
    }

    private static object Pat(AppLanguage language, Store store, string? stored, int? code, string? message)
    {
        var result = new PatTokenProvider(store, () => language).GetTokenAsync(CancellationToken.None).GetAwaiter().GetResult();
        return new
        {
            kind = "pat",
            language = language.ToString(),
            stored,
            code,
            message,
            token = result.Token,
            source = result.Source.ToString(),
            problem = result.Problem,
        };
    }

    private sealed class Runner(ProcessResult result) : IProcessRunner
    {
        public string? Call { get; private set; }

        public Task<ProcessResult> RunAsync(string fileName, IReadOnlyList<string> arguments,
            IReadOnlyCollection<string> removeEnvironmentVariables, TimeSpan timeout, CancellationToken ct)
        {
            var removed = string.Join(',', removeEnvironmentVariables.Order(StringComparer.Ordinal));
            Call = $"{fileName} {string.Join(' ', arguments)} -[{removed}] {timeout.Ticks}";
            return Task.FromResult(result);
        }
    }

    private sealed class Store(string? stored, Exception? failure) : ICredentialStore
    {
        public string? Read(string target) => failure is null ? stored : throw failure;

        public void Write(string target, string secret) => throw new NotSupportedException();

        public void Delete(string target) => throw new NotSupportedException();
    }
}

/// <summary>
/// <see cref="AuthManager"/>：一連串固定種子的操作，每一步之後的結果、狀態、token、來源、原因、取 token 的次數，以及 redactor 遮哪一把。
/// 每一行是一個從頭開始的 AuthManager。
/// </summary>
internal sealed class AuthManagerGolden : IGolden
{
    private const int Sequences = 260;
    private const int Steps = 10;
    private const int Seed = 20261223;

    private static readonly string[] Tokens = ["tokA", "tokB", "tokC"];
    private static readonly TokenSource[] Sources = [TokenSource.GhStored, TokenSource.GhEnvironment, TokenSource.Pat];

    public string Name => "auth_manager";

    public IEnumerable<object> Lines()
    {
        var random = new Random(Seed);
        for (var sequence = 0; sequence < Sequences; sequence++)
        {
            yield return Run(random, startInitialized: sequence % 5 != 0);
        }
    }

    private static object Run(Random random, bool startInitialized)
    {
        var provider = new Provider();
        var redactor = new SecretRedactor();
        var auth = new AuthManager(provider, redactor);
        var steps = new List<object>();
        for (var index = 0; index < Steps; index++)
        {
            var operation = index == 0 && startInitialized ? "initialize" : Pick(random,
                "initialize", "unauthorized", "unauthorized", "unauthorized", "unauthorizedCurrent", "refuse", "refuse",
                "recheck", "recheck", "recheck", "verified", "verified", "verifiedCurrent");
            // 傳入的 token：多半是目前的那一把，其他是別的、沒有。
            var argument = random.Next(3) switch { 0 => auth.Token, 1 => Pick(random, Tokens), _ => random.Next(4) == 0 ? null : auth.Token };
            var cancelled = random.Next(12) == 0;
            provider.Next = NextResult(random);

            using var source = new CancellationTokenSource();
            if (cancelled)
            {
                source.Cancel();
            }

            steps.Add(new object?[]
            {
                operation, argument, cancelled ? 1 : 0, provider.Next, Execute(auth, operation, argument, source.Token),
                auth.Status.ToString(), auth.Token, auth.Source.ToString(), auth.Problem, provider.Calls, redactor.Redact("tokA tokB tokC"),
            });
        }

        return new { steps };
    }

    /// <summary>回傳值；丟例外時是型別名稱。</summary>
    private static object? Execute(AuthManager auth, string operation, string? argument, CancellationToken ct)
    {
        try
        {
            switch (operation)
            {
                case "initialize":
                    auth.InitializeAsync(ct).GetAwaiter().GetResult();
                    return null;
                case "unauthorized":
                    return auth.OnUnauthorizedAsync(argument, ct).GetAwaiter().GetResult();
                case "unauthorizedCurrent":
                    return auth.OnUnauthorizedAsync(ct).GetAwaiter().GetResult();
                case "refuse":
                    auth.RefuseAsync(argument, ct).GetAwaiter().GetResult();
                    return null;
                case "recheck":
                    return auth.RecheckAsync(ct).GetAwaiter().GetResult();
                case "verified":
                    return auth.MarkVerified(argument);
                default:
                    auth.MarkVerified();
                    return null;
            }
        }
        catch (Exception ex)
        {
            return ex is OperationCanceledException ? nameof(OperationCanceledException) : ex.GetType().Name;
        }
    }

    /// <summary>[token, 來源, 原因]；null 是丟例外。</summary>
    private static string?[]? NextResult(Random random) => random.Next(10) switch
    {
        0 => null,
        1 or 2 => [null, nameof(TokenSource.None), Pick(random, "p1", "p2")],
        3 => [Pick(random, "bad token", " ", ""), Pick(random, Sources).ToString(), "p3"],
        4 => [$" {Pick(random, Tokens)}\r\n", Pick(random, Sources).ToString(), null],
        _ => [Pick(random, Tokens), Pick(random, Sources).ToString(), random.Next(4) == 0 ? "p4" : null],
    };

    private static T Pick<T>(Random random, params T[] values) => values[random.Next(values.Length)];

    private sealed class Provider : ITokenProvider
    {
        public string?[]? Next { get; set; }

        public int Calls { get; private set; }

        public Task<TokenResult> GetTokenAsync(CancellationToken ct)
        {
            Calls++;
            ct.ThrowIfCancellationRequested();
            return Next is null
                ? throw new InvalidOperationException()
                : Task.FromResult(new TokenResult(Next[0], Enum.Parse<TokenSource>(Next[1]!), Next[2]));
        }
    }
}
