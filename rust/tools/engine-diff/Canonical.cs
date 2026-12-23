using System.Globalization;
using System.Text.Json;
using System.Text.RegularExpressions;
using IsItGreenYet.Core.Engine;
using IsItGreenYet.Core.Models;
using IsItGreenYet.Core.Notifications;
using Tuning = IsItGreenYet.Core.Tuning;

namespace IsItGreenYet.EngineDiff;

/// <summary>
/// 看得到的東西怎麼寫成文字。兩個版本刻意不同的地方**只在這裡**（Rust 版是 tests/differential/canonical.rs）換成同樣的寫法，
/// 每一條都列在 rust/ARCHITECTURE.md：
/// <list type="number">
/// <item>error.log 裡的例外只留種類與 SQLite 的錯誤碼（<see cref="ErrorEntries"/>）：Rust 的錯誤沒有堆疊，系統與 SQLite 的說明文字也不同；
/// 索引超出範圍之類的程式錯誤在 Rust 是 panic。JSON 格式錯誤後面接的說明也是函式庫的，只比到「JSON 格式錯誤：」。程式自己寫的訊息照原樣比。</item>
/// <item>一次性提示的識別碼換成「這個情境的第幾則」（<see cref="Notice"/>）：兩邊都是整個行程共用的計數器。</item>
/// <item>沒有連結的提示行是 <c>-</c>（<see cref="Link"/>）：C# 是 <c>about:blank</c>，Rust 是 <c>None</c>。</item>
/// <item>儲存設定時交給引擎的是一份複本（<see cref="Copy"/>），同 Rust 版。C# 的 App 給同一個物件：引擎還沒處理就又存了一次時，兩個指令看到的都是最後的值。</item>
/// <item>刪除損毀資料庫的紀錄不寫檔案大小（<see cref="FileSize"/>）：不是兩個版本的差異。連線池是整個行程共用的，Rust 的測試同時跑好幾個情境，
/// 別的情境清空連線池時，這個資料庫的 WAL 會提早寫回主檔。</item>
/// </list>
/// 只為了好讀、不會藏住差異的換法：token 寫成名稱，時間寫成從情境開始起算的秒數。
/// </summary>
internal sealed class Canonical(DateTimeOffset start)
{
    public const string UserAgent = "IsItGreenYet/0.0.0-test";

    private const string NoValue = "~";

    private readonly List<long> _notices = [];

    public static AppSettings Copy(AppSettings settings) => JsonSerializer.Deserialize<AppSettings>(JsonSerializer.Serialize(settings))!;

    // ── 請求 ──────────────────────────────────────────────────────

    /// <summary>方法、網址、哪一把 token、If-None-Match；每個請求都一樣的標頭只有在不一樣時才寫。</summary>
    public static string Request(HttpRequestMessage request, string? token)
    {
        var url = request.RequestUri!.AbsoluteUri;
        var parts = new List<string>
        {
            "> " + request.Method.Method,
            url.StartsWith(ScenarioServer.ApiBase + "/", StringComparison.Ordinal) ? url[ScenarioServer.ApiBase.Length..] : url,
        };
        var usual = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase)
        {
            ["Accept"] = "application/vnd.github+json",
            ["User-Agent"] = UserAgent,
            ["X-GitHub-Api-Version"] = Tuning.ApiVersion,
        };
        foreach (var (name, values) in request.Headers.OrderBy(header => header.Key, StringComparer.OrdinalIgnoreCase))
        {
            var value = string.Join(", ", values);
            if (usual.Remove(name, out var expected) && expected == value)
            {
                continue;
            }

            parts.Add(name.ToLowerInvariant() + "=" + (string.Equals(name, "Authorization", StringComparison.OrdinalIgnoreCase) ? token ?? "?" : value));
        }

        parts.AddRange(usual.Keys.Order(StringComparer.Ordinal).Select(name => "missing " + name.ToLowerInvariant()));
        return string.Join(" ", parts);
    }

    // ── 快照 ──────────────────────────────────────────────────────

    /// <summary>快照的每一項；發布時只寫出和上一份不同的項目。</summary>
    public List<(string Key, string Value)> Snapshot(MonitorSnapshot snapshot)
    {
        var summary = snapshot.Summary;
        var items = new List<(string Key, string Value)>
        {
            ("summary", $"{summary.State} pending={summary.PendingCount} failing={summary.FailingCount} stale={summary.StaleRepoCount} issues={(int)summary.Issues}"),
            ("updated", Time(snapshot.LastUpdatedUtc)),
            ("rate", snapshot.RateLimit is { } rate
                ? $"{Text(rate.Limit)}/{Text(rate.Remaining)}/{Text(rate.Used)} reset={Epoch(rate.ResetEpoch)} {rate.Resource ?? NoValue} date={Time(rate.ServerDate)}"
                : NoValue),
            ("banner", snapshot.Banner is { } banner
                ? $"{banner.Kind} until={Time(banner.Until)} notice={Notice(banner.NoticeId)} {Line(banner.Text)}"
                : NoValue),
            ("loading", $"{snapshot.Loading.Completed}/{snapshot.Loading.Total}"),
            ("auth", $"{snapshot.Auth} {snapshot.TokenSource}"),
            ("tray", Line(snapshot.TrayIssueLine)),
            ("flags", $"offline={Flag(snapshot.Offline)} fetched={Flag(snapshot.RepoListFetched)} writes={Flag(snapshot.WritesEnabled)} mode={snapshot.RefreshMode}"),
            ("watched", string.Join(",", snapshot.WatchedRunIds.Order())),
            ("rows", string.Join(",", snapshot.Rows.Select(row => row.Run.Id))),
            ("repos", string.Join(",", snapshot.Repos.Select(row => row.Repo.Id))),
        };
        items.AddRange(snapshot.Rows.Select(row => ("run " + Text(row.Run.Id), Row(row.Run, row.Repo, row.State, row.WorkflowName, row.IsTrackedFailure))));
        items.AddRange(snapshot.Repos.Select(row => ("repo " + Text(row.Repo.Id), Repo(row))));
        items.AddRange(ById(snapshot.Eta, "eta", eta => $"since={Time(SnapshotNow - eta.Elapsed)} median={Span(eta.Median)}"));
        items.AddRange(ById(snapshot.CompletedDurations, "took", duration => Span(duration)));
        items.AddRange(ById(snapshot.PullRequestNumbers, "pulls", numbers => string.Join(",", numbers)));
        items.AddRange(ById(snapshot.Actions, "actions", actions =>
            $"{actions.RepoId} attempt={actions.RunAttempt} {actions.RerunFailedJobs} {actions.RerunAll} {actions.Cancel} {Flag(actions.ShowForceCancel)} {actions.ForceCancel}"));
        items.AddRange(ById(snapshot.Cancelling, "cancelling", info => $"{Time(info.AcceptedAtUtc)} forced={Flag(info.ForceSent)}"));
        return items;
    }

    /// <summary>組這份快照時的牆鐘；用它把「已執行多久」換成開始的時間，每一秒的快照才不會都不同。完整的預估由 <see cref="Eta"/> 寫。</summary>
    public DateTimeOffset SnapshotNow { get; set; }

    /// <summary>執行中的預估，每個步驟結束時寫一次。</summary>
    public static IEnumerable<string> Eta(MonitorSnapshot snapshot) => ById(snapshot.Eta, "eta", eta =>
            $"{Span(eta.Elapsed)} left={Span(eta.Remaining)} over={Span(eta.Overrun)} at={(eta.Progress is { } progress ? Bits(progress) : NoValue)}")
        .Select(item => item.Key + " " + item.Value);

    private string Row(RunInfo run, RepoInfo repo, RunState state, string workflow, bool tracked) => string.Join(
        " | ",
        $"{state.Category} {state.Display} {Line(state.Label)} {Line(state.RawValue)} tracked={Flag(tracked)}",
        $"{repo.FullName} {Line(workflow)} #{run.RunNumber}.{run.RunAttempt} {run.WorkflowId} {run.Path}",
        $"{Line(run.DisplayTitle)} {run.Event} {Line(run.HeadBranch)} {run.HeadSha} {run.HeadRepoId} {run.HeadRepoFullName ?? NoValue}",
        $"{Text(run.ActorId)} {run.ActorLogin ?? NoValue} {run.TriggeringActorLogin ?? NoValue} [{string.Join(",", run.PullRequestNumbers)}]",
        $"{Time(run.RunStartedAt)} {Time(run.CreatedAt)} {Time(run.UpdatedAt)}");

    private string Repo(RepoStatusRow row)
    {
        var repo = row.Repo;
        return string.Join(
            " | ",
            $"{repo.FullName} {repo.OwnerId} {repo.OwnerType} {repo.Category} push={Time(repo.PushedAt)} {repo.DefaultBranch}",
            $"private={Flag(repo.IsPrivate)} fork={Flag(repo.IsFork)} archived={Flag(repo.IsArchived)} disabled={Flag(repo.IsDisabled)}",
            $"monitored={Flag(row.Monitored)} {row.Reason} can={Flag(row.CanForceInclude)} muted={Flag(row.Override.Muted)} forced={Flag(row.Override.ForceIncluded)}",
            Line(row.ProblemNote));
    }

    private static IEnumerable<(string Key, string Value)> ById<T>(IReadOnlyDictionary<long, T> map, string name, Func<T, string> show) =>
        map.OrderBy(pair => pair.Key).Select(pair => (name + " " + Text(pair.Key), show(pair.Value)));

    // ── 提示與結果 ────────────────────────────────────────────────

    public static IEnumerable<string> Toast(ToastContent toast)
    {
        yield return $"toast {toast.Tone} {Span(toast.Duration)} {Line(toast.Title)} {Link(toast.OpenUrl)} more={Line(toast.MoreText)}";
        foreach (var line in toast.Lines)
        {
            yield return $"toast - {line.Tone} {Line(line.Text)} {Link(line.Url)}";
        }
    }

    public string Record(UpdateCheckRecord record) => $"record {Time(record.LastCheckUtc)} {record.LastNotifiedVersion ?? NoValue}";

    public static string Result(CopyLogResult result) => $"copy ok={Flag(result.Success)} {Line(result.Message)} text={Line(result.Text)}";

    public static string Result(ConnectionCheckResult result) =>
        $"check ok={Flag(result.Ok)} {result.Login ?? NoValue} {result.VisibleRepos}/{result.PrivateRepos} {Line(result.Message)} note={Line(result.ScopesNote)}";

    public static string Result(WriteResult result) =>
        $"write {result.Action} {result.Outcome} {result.StatusCode} {Name(result.Rejected)} {Name(result.NotSent)} {Name(result.Block)} "
        + $"{Line(result.ServerMessage)} {Line(result.AcceptedPermissions)} seq={result.SnapshotSequence}";

    // ── error.log ─────────────────────────────────────────────────

    private static readonly Regex Entry = new(@"\[(?<time>\d{4}-\d\d-\d\d \d\d:\d\d:\d\d)\] (?<context>[^\r\n]*)\r?\n(?<body>.*?)\r?\n\r?\n(?=\[\d{4}-|\z)", RegexOptions.Singleline);

    /// <summary>.NET 的例外寫成「完整型別名稱: 訊息」，後面是堆疊。</summary>
    private static readonly Regex ExceptionBody = new(@"\A(?:[A-Z]\w*\.)+(?<type>\w+Exception)\b.*", RegexOptions.Singleline);

    private static readonly Regex SqliteCode = new(@"SQLite Error (?<code>\d+):");

    private const string JsonError = "JSON 格式錯誤：";

    private static readonly Regex FileSize = new(@"大小 \d+ bytes");

    public static IEnumerable<string> ErrorEntries(string text)
    {
        foreach (var entry in Entry.Matches(text).Cast<Match>())
        {
            var body = entry.Groups["body"].Value;
            if (ExceptionBody.Match(body) is { Success: true } exception)
            {
                var code = SqliteCode.Match(body);
                body = "!" + ErrorKind(exception.Groups["type"].Value) + (code.Success ? " " + code.Groups["code"].Value : string.Empty);
            }

            if (body.IndexOf(JsonError, StringComparison.Ordinal) is var at && at >= 0)
            {
                body = body[..(at + JsonError.Length)];
            }

            yield return $"error {entry.Groups["time"].Value} {entry.Groups["context"].Value}: {Line(FileSize.Replace(body, "大小 ? bytes"))}";
        }
    }

    private static string ErrorKind(string type) => type switch
    {
        "IndexOutOfRangeException" or "ArgumentOutOfRangeException" or "OverflowException" or "NullReferenceException" or "KeyNotFoundException" => "Panic",
        "FileNotFoundException" or "DirectoryNotFoundException" or "UnauthorizedAccessException" => "IOException",
        _ => type,
    };

    // ── 小工具 ────────────────────────────────────────────────────

    public string Time(DateTimeOffset? at) => at is { } value ? Seconds(value.UtcTicks - start.UtcTicks) : NoValue;

    private string Epoch(long? epoch) => epoch is { } value ? Text(value - start.ToUnixTimeSeconds()) : NoValue;

    private static string Span(TimeSpan? span) => span is { } value ? Seconds(value.Ticks) : NoValue;

    /// <summary>秒數，最多 7 位小數，不留結尾的 0。</summary>
    public static string Seconds(long ticks)
    {
        var size = Math.Abs(ticks);
        var fraction = (size % TimeSpan.TicksPerSecond).ToString("0000000", CultureInfo.InvariantCulture).TrimEnd('0');
        return (ticks < 0 ? "-" : string.Empty) + Text(size / TimeSpan.TicksPerSecond) + (fraction.Length > 0 ? "." + fraction : string.Empty);
    }

    /// <summary>一則提示只寫一行：換行寫成 <c>\n</c>。</summary>
    public static string Line(string? text) => text is null
        ? NoValue
        : "'" + text.Replace("\\", "\\\\", StringComparison.Ordinal).Replace("\r", "\\r", StringComparison.Ordinal).Replace("\n", "\\n", StringComparison.Ordinal) + "'";

    private static string Link(Uri? url) => url is null || url.AbsoluteUri == "about:blank" ? "-" : url.AbsoluteUri;

    /// <summary>0 是每次重新組的橫幅，不是一次性提示。</summary>
    private string Notice(long id)
    {
        if (id == 0)
        {
            return "0";
        }

        if (!_notices.Contains(id))
        {
            _notices.Add(id);
        }

        return "n" + Text(_notices.IndexOf(id) + 1);
    }

    /// <summary>浮點數寫成 IEEE 754 的位元：兩邊轉成十進位時捨入的方法不同，位元才比得準。</summary>
    private static string Bits(double value) => BitConverter.DoubleToInt64Bits(value).ToString("x16", CultureInfo.InvariantCulture);

    private static string Name<T>(T? value)
        where T : struct, Enum => value?.ToString() ?? NoValue;

    private static string Flag(bool value) => value ? "1" : "0";

    private static string Text(long? value) => value?.ToString(CultureInfo.InvariantCulture) ?? NoValue;
}
