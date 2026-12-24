using System.Globalization;
using System.Net;
using System.Text;
using System.Text.Json.Nodes;

namespace IsItGreenYet.EngineDiff;

/// <summary>
/// 由情境描述的假 GitHub：帳號、repo、run、PR、job 與 log 是一棵可以隨時改的 JSON，加上依序套用的規則（錯誤、延遲、斷線、轉址）。
/// 欄位的意義見 rust/ARCHITECTURE.md「引擎的情境比對」。Rust 版在 tests/differential/server.rs，兩邊要一起改。
/// </summary>
internal sealed class ScenarioServer(JsonObject scenario, ScenarioClock clock, Action<string> trace, Action<JsonArray> perform) : HttpMessageHandler
{
    public const string ApiHost = "api.github.com";
    public const string ApiBase = "https://" + ApiHost;
    public const string LogHost = "logs.example.test";

    /// <summary>簽名網址的查詢字串，記錄檔裡絕對不能出現。</summary>
    private const string LogSignature = "SIGNED0000SECRET";

    private const int DefaultPageSize = 100;
    private const int RunsPageSize = 30;
    private const int RateWindowSeconds = 3600;

    private readonly JsonObject _world = scenario["world"]!.AsObject();
    private readonly List<JsonObject> _rules = scenario.List("rules").Select(rule => rule!.AsObject()).ToList();

    /// <summary>到了時間就套用的改變；時間相同時照排進來的順序。</summary>
    private readonly List<(long At, JsonArray Ops)> _events =
        scenario.List("events").Select(item => (item.Long("t"), item.List("do"))).ToList();

    /// <summary>時鐘跳過去（睡眠）幾次。</summary>
    private int _jumps;

    public bool NetworkDown { get; set; }

    /// <summary>送出過幾個請求。</summary>
    public int Requests { get; private set; }

    /// <summary>情境裡的 token 名稱對應的假 token。</summary>
    public static string TokenText(string name) => "ghp_TESTTOKEN" + name + new string('0', 26);

    /// <summary>
    /// 時鐘直接跳到後面：還在等回應的連線就斷了，之後只等得到用戶端自己的逾時。
    /// 回應與逾時同時到期時誰先，在 C# 版要看計時器的先後，沒有固定的規則可以比。
    /// </summary>
    public void Jumped() => _jumps++;

    public void AddRule(JsonObject rule) => _rules.Add(rule);

    /// <param name="tag">null 時全部移除。</param>
    public void RemoveRules(string? tag) => _rules.RemoveAll(rule => tag is null || rule.Text("tag") == tag);

    // ── 世界的改變 ────────────────────────────────────────────────

    public void ApplyDueEvents()
    {
        while (true)
        {
            var now = (long)clock.Elapsed.TotalMilliseconds;
            var due = _events.Where(item => item.At <= now).OrderBy(item => item.At).Select(item => (JsonArray?)item.Ops).FirstOrDefault();
            if (due is null)
            {
                return;
            }

            _events.Remove(_events.First(item => ReferenceEquals(item.Ops, due)));
            foreach (var op in due)
            {
                Apply(op!.AsArray());
            }
        }
    }

    public void Apply(JsonArray op)
    {
        var name = op[0]!.GetValue<string>();
        switch (name)
        {
            case "user":
                _world["users"]!.AsObject()[op[1]!.GetValue<string>()] = op[2]?.DeepClone();
                return;
            case "bad":
                Toggle("bad", op[1]!.GetValue<string>(), op[2]!.GetValue<bool>());
                return;
            case "scopes":
                Child(_world, "scopes")[op[1]!.GetValue<string>()] = op[2]?.DeepClone();
                return;
            case "rate":
                Merge(Child(_world, "rate"), op[1]!.AsObject());
                return;
            case "release":
                _world["release"] = op[1]?.DeepClone();
                return;
            case "effects":
                // 之後的重跑（rerun）、取消（cancel、force-cancel）受理了會怎麼樣。
                _world[op[1]!.GetValue<string>()] = op[2]!.DeepClone();
                return;
            case "repo":
                _world.List("repos").Add(op[1]!.DeepClone());
                return;
        }

        var repo = _world.List("repos").FirstOrDefault(item => item.Long("id") == op[1]!.Whole());
        if (repo is null)
        {
            return;
        }

        var runs = Items(repo, "runs");
        switch (name)
        {
            case "repoSet":
                Merge(repo.AsObject(), op[2]!.AsObject());
                break;
            case "repoDel":
                _world.List("repos").Remove(repo);
                break;
            case "rename":
                Child(_world, "moved")[repo.Text("name")!] = op[2]!.DeepClone();
                repo["name"] = op[2]!.DeepClone();
                break;
            case "run":
                runs.Insert(0, op[2]!.DeepClone());
                break;
            case "runEnd":
                runs.Add(op[2]!.DeepClone());
                break;
            case "set":
                foreach (var run in runs.Where(run => run.Long("id") == op[2]!.Whole()))
                {
                    MergeRun(run!.AsObject(), op[3]!.AsObject());
                }

                break;
            case "del":
                foreach (var run in runs.Where(run => run.Long("id") == op[2]!.Whole()).ToList())
                {
                    runs.Remove(run);
                }

                break;
            case "order":
                var wanted = op[2]!.AsArray().Select(id => id!.Whole()).ToList();
                var ordered = runs.OrderBy(run => wanted.IndexOf(run.Long("id")) is var at && at < 0 ? int.MaxValue : at).ToList();
                runs.Clear();
                foreach (var run in ordered)
                {
                    runs.Add(run);
                }

                break;
            case "wf":
                repo["wf"] = op[2]!.DeepClone();
                break;
            case "pr":
                repo["prs"] = op[2]!.DeepClone();
                break;
            case "jobs":
                Child(repo, "jobs")[op[2]!.Whole().ToString(CultureInfo.InvariantCulture)] = op[3]?.DeepClone();
                break;
            case "logs":
                Child(repo, "logs")[op[2]!.Whole().ToString(CultureInfo.InvariantCulture)] = op[3]?.DeepClone();
                break;
            default:
                throw new InvalidOperationException("不認得的改變：" + name);
        }
    }

    /// <summary><c>a</c> 是 <c>"+1"</c> 時加 1；沒有給 <c>up</c> 時更新時間是伺服器的現在。</summary>
    private void MergeRun(JsonObject run, JsonObject patch)
    {
        var attempt = run.Long("a", 1);
        if (!patch.ContainsKey("up"))
        {
            run["up"] = Seconds(clock.Elapsed);
        }

        Merge(run, patch);
        if (run["a"] is JsonValue value && value.TryGetValue<string>(out _))
        {
            run["a"] = attempt + 1;
        }
    }

    private static void Merge(JsonObject target, JsonObject patch)
    {
        foreach (var (name, value) in patch)
        {
            target[name] = value?.DeepClone();
        }
    }

    private static JsonObject Child(JsonNode node, string name)
    {
        if (node[name] is not JsonObject child)
        {
            child = [];
            node[name] = child;
        }

        return child;
    }

    private static JsonArray Items(JsonNode node, string name)
    {
        if (node[name] is not JsonArray items)
        {
            items = [];
            node[name] = items;
        }

        return items;
    }

    private void Toggle(string list, string value, bool present)
    {
        var items = Items(_world, list);
        foreach (var item in items.Where(item => item!.GetValue<string>() == value).ToList())
        {
            items.Remove(item);
        }

        if (present)
        {
            items.Add(value);
        }
    }

    // ── 請求 ──────────────────────────────────────────────────────

    protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
    {
        Requests++;
        var uri = request.RequestUri!;
        var post = request.Method == HttpMethod.Post;
        var token = Header(request, "Authorization") is { } authorization && authorization.StartsWith("Bearer ", StringComparison.Ordinal)
            ? authorization["Bearer ".Length..]
            : null;
        trace(Canonical.Request(request, TokenName(token)));

        ApplyDueEvents();
        if (NetworkDown)
        {
            throw new HttpRequestException("模擬的連線失敗");
        }

        var extra = new List<(string Name, string? Value)>();
        JsonObject? terminal = null;
        foreach (var rule in _rules.ToList())
        {
            if (!Matches(rule, post, uri))
            {
                continue;
            }

            foreach (var op in rule.List("do"))
            {
                perform(op!.AsArray());
            }

            if (rule.Long("delay") is var delay && delay > 0)
            {
                var jumps = _jumps;
                await Task.Delay(TimeSpan.FromMilliseconds(delay), clock, cancellationToken).ConfigureAwait(false);
                if (jumps != _jumps)
                {
                    await Task.Delay(Timeout.InfiniteTimeSpan, cancellationToken).ConfigureAwait(false);
                }

                ApplyDueEvents();
            }

            extra.AddRange(Headers(rule));
            if (rule.Text("then") is not null)
            {
                terminal = rule;
                break;
            }
        }

        var reply = terminal is not null
            ? await Forced(terminal, request, extra, cancellationToken).ConfigureAwait(false)
            : uri.Host == LogHost ? LogReply(uri) : Route(request, uri, post, token);
        foreach (var (name, value) in extra)
        {
            reply.Headers.RemoveAll(header => string.Equals(header.Name, name, StringComparison.OrdinalIgnoreCase));
            if (value is not null)
            {
                reply.Headers.Add((name, value));
            }
        }

        return reply.ToResponse();
    }

    /// <summary>符合條件時把 <c>skip</c>、<c>n</c> 各減 1。</summary>
    private bool Matches(JsonObject rule, bool post, Uri uri)
    {
        var now = (long)clock.Elapsed.TotalMilliseconds;
        if ((rule.Text("m") is { } method && method != (post ? "POST" : "GET"))
            || (rule.Text("u") is { } part && !uri.AbsoluteUri.Contains(part, StringComparison.Ordinal))
            || now < rule.Long("from")
            || now >= rule.Long("to", long.MaxValue))
        {
            return false;
        }

        if (rule.Long("skip") is var skip && skip > 0)
        {
            rule["skip"] = skip - 1;
            return false;
        }

        var left = rule.Long("n", long.MaxValue);
        if (left <= 0)
        {
            return false;
        }

        if (left != long.MaxValue)
        {
            rule["n"] = left - 1;
        }

        return true;
    }

    /// <summary>值是 <c>@+秒數</c> 時換成伺服器的現在加上這麼久的 epoch；null 代表拿掉這個標頭。</summary>
    private IEnumerable<(string Name, string? Value)> Headers(JsonObject rule)
    {
        if (rule["h"] is not JsonObject headers)
        {
            yield break;
        }

        foreach (var (name, value) in headers.OrderBy(pair => pair.Key, StringComparer.Ordinal))
        {
            var text = value?.GetValue<string>();
            yield return (name, text is ['@', ..]
                ? (clock.ServerNow.ToUnixTimeSeconds() + long.Parse(text.AsSpan(1), NumberStyles.Integer, CultureInfo.InvariantCulture)).ToString(CultureInfo.InvariantCulture)
                : text);
        }
    }

    private async Task<Reply> Forced(JsonObject rule, HttpRequestMessage request, List<(string Name, string? Value)> extra, CancellationToken ct)
    {
        switch (rule.Text("then"))
        {
            case "net":
                throw new HttpRequestException("模擬的連線失敗");
            case "hang":
                await Task.Delay(Timeout.InfiniteTimeSpan, ct).ConfigureAwait(false);
                throw new InvalidOperationException("不會到這裡");
            case "error":
                var message = rule.Text("msg");
                var body = rule.Text("body") ?? (message is null ? string.Empty : ScenarioJson.Canonical(new JsonObject { ["message"] = message }));
                return StandardHeaders(new Reply((int)rule.Long("code"), body));
            case "raw":
                return StandardHeaders(new Reply((int)rule.Long("code", 200), rule.Text("body") ?? string.Empty));
            case "cut":
                // 內容送到一半斷線。
                var whole = Route(request, request.RequestUri!, request.Method == HttpMethod.Post, null, asAnyone: true);
                whole.Cut = true;
                return whole;
            default:
                throw new InvalidOperationException("不認得的規則：" + rule.Text("then"));
        }
    }

    private Reply Route(HttpRequestMessage request, Uri uri, bool post, string? token, bool asAnyone = false)
    {
        var rate = Child(_world, "rate");
        var now = Seconds(clock.Elapsed);
        while (rate.Long("reset", RateWindowSeconds) <= now)
        {
            rate["reset"] = rate.Long("reset", RateWindowSeconds) + RateWindowSeconds;
            rate["left"] = rate.Long("limit", 5000);
        }

        var name = TokenName(token);
        var user = name is null ? null : _world["users"]?[name];
        if (!asAnyone && (user is null || _world.List("bad").Any(bad => bad!.GetValue<string>() == name)))
        {
            return Error(401, "Bad credentials");
        }

        var segments = uri.AbsolutePath.Split('/', StringSplitOptions.RemoveEmptyEntries);
        if (segments is ["rate_limit"])
        {
            var core = new JsonObject
            {
                ["limit"] = rate.Long("limit", 5000),
                ["remaining"] = rate.Long("left", 4999),
                ["used"] = rate.Long("limit", 5000) - rate.Long("left", 4999),
                ["reset"] = clock.StartUtc.ToUnixTimeSeconds() + rate.Long("reset", RateWindowSeconds),
            };
            return Scoped(StandardHeaders(new Reply(200, ScenarioJson.Canonical(new JsonObject { ["resources"] = new JsonObject { ["core"] = core } }))), name);
        }

        if (rate.Long("left", 4999) <= 0)
        {
            return Error(403, "API rate limit exceeded for user ID 1001.");
        }

        var query = ParseQuery(uri.Query);
        var reply = segments switch
        {
            ["user"] => Conditional(request, new JsonObject
            {
                ["login"] = (user ?? new JsonArray(1001, "alice"))[1]!.DeepClone(),
                ["id"] = (user ?? new JsonArray(1001, "alice"))[0]!.DeepClone(),
                ["type"] = "User",
            }),
            ["user", "repos"] => RepoPage(request, uri, query),
            ["repos", "marvin3991", "is-it-green-yet", "releases", "latest"] => ReleaseReply(request),
            ["repos", var owner, var repo, .. var rest] => RepoRoute(request, uri, post, owner + "/" + repo, rest, query),
            _ => Error(404, "Not Found"),
        };
        if (reply.Status != 304)
        {
            // 304 不扣額度。
            rate["left"] = rate.Long("left", 4999) - 1;
            StandardHeaders(reply);
        }

        return Scoped(reply, name);
    }

    private Reply Scoped(Reply reply, string? name)
    {
        if (name is not null && _world["scopes"]?[name]?.GetValue<string>() is { } scopes)
        {
            reply.Headers.Add(("X-OAuth-Scopes", scopes));
        }

        return reply;
    }

    private Reply ReleaseReply(HttpRequestMessage request) =>
        _world["release"] is JsonObject release
            ? Conditional(request, release)
            : Error(404, "Not Found");

    private Reply RepoPage(HttpRequestMessage request, Uri uri, Dictionary<string, string> query)
    {
        var list = query.GetValueOrDefault("affiliation") == "collaborator" ? 'B' : 'A';
        var repos = _world.List("repos").Where(repo => (repo.Text("list") ?? "A").Contains(list, StringComparison.Ordinal)).ToList();
        if (query.GetValueOrDefault("sort") == "pushed")
        {
            repos = repos.OrderByDescending(repo => repo.Long("push", long.MinValue)).ToList();
        }

        // 伺服器可以給得比 per_page 少，照樣用 Link 接下一頁。
        var size = (int)Math.Min(_world.Long("pageSize", DefaultPageSize), int.Parse(query["per_page"], CultureInfo.InvariantCulture));
        var page = int.Parse(query.GetValueOrDefault("page") ?? "1", CultureInfo.InvariantCulture);
        var reply = Conditional(request, new JsonArray([.. repos.Skip((page - 1) * size).Take(size).Select(repo => (JsonNode)RepoJson(repo!))]));
        if (page * size < repos.Count)
        {
            var current = uri.PathAndQuery;
            var first = current.LastIndexOf("&page=", StringComparison.Ordinal) is var at && at >= 0 ? current[..at] : current;
            reply.Headers.Add(("Link", string.Create(CultureInfo.InvariantCulture, $"<{ApiBase}{first}&page={page + 1}>; rel=\"next\"")));
        }

        return reply;
    }

    private Reply RepoRoute(HttpRequestMessage request, Uri uri, bool post, string fullName, string[] rest, Dictionary<string, string> query)
    {
        if (_world["moved"]?[fullName]?.GetValue<string>() is { } movedTo)
        {
            // 改名後舊網址回 301 到新名稱（spec §4.1 轉址）。
            var moved = StandardHeaders(new Reply(301, string.Empty));
            moved.Headers.Add(("Location", ApiBase + "/repos/" + movedTo + uri.PathAndQuery[("/repos/" + fullName).Length..]));
            return moved;
        }

        var repo = _world.List("repos").FirstOrDefault(item => item.Text("name") == fullName);
        if (repo is null)
        {
            return Error(404, "Not Found");
        }

        var runs = repo.List("runs");
        if (post)
        {
            return rest is ["actions", "runs", var target, var action] ? Write(repo, runs, target, action) : Error(404, "Not Found");
        }

        switch (rest)
        {
            case ["actions", "workflows"]:
                var workflows = new JsonArray([.. repo.List("wf").Select(workflow => (JsonNode)WorkflowJson(repo, workflow!))]);
                return Conditional(request, new JsonObject { ["total_count"] = workflows.Count, ["workflows"] = workflows });

            case ["actions", "runs"]:
                var listed = query.TryGetValue("head_sha", out var sha)
                    ? runs.Where(run => run.Text("sha") == sha)
                    : runs.Where(run => !run.Flag("old")).Take(RunsPageSize);
                return RunsReply(request, repo, listed);

            case ["actions", "workflows", var workflowId, "runs"]:
                var seeds = runs
                    .Where(run => run.Long("wf").ToString(CultureInfo.InvariantCulture) == workflowId && run.Text("br") == query.GetValueOrDefault("branch"))
                    .OrderByDescending(run => run.Long("n"))
                    .Take(int.Parse(query["per_page"], CultureInfo.InvariantCulture));
                return RunsReply(request, repo, seeds);

            case ["actions", "runs", var runId]:
                var single = runs.FirstOrDefault(run => run.Long("id").ToString(CultureInfo.InvariantCulture) == runId);
                return single is null ? Error(404, "Not Found") : Conditional(request, RunJson(repo, single));

            case ["actions", "runs", var jobsRunId, "jobs"]:
                var jobs = new JsonArray([.. (repo["jobs"]?[jobsRunId] as JsonArray ?? []).Select(job => (JsonNode)JobJson(job!))]);
                return StandardHeaders(new Reply(200, ScenarioJson.Canonical(new JsonObject { ["total_count"] = jobs.Count, ["jobs"] = jobs })));

            case ["actions", "jobs", var jobId, "logs"]:
                if (repo["logs"]?[jobId] is null)
                {
                    return Error(404, "Not Found");
                }

                var redirect = StandardHeaders(new Reply(302, string.Empty));
                redirect.Headers.Add(("Location", $"https://{LogHost}/jobs/{jobId}?sig={LogSignature}&se=2026-10-24T02%3A01%3A00Z"));
                return redirect;

            case ["pulls"]:
                return Conditional(request, new JsonArray([.. repo.List("prs").Select(pull => (JsonNode)PullJson(repo, pull!))]));

            default:
                return Error(404, "Not Found");
        }
    }

    /// <summary>四個寫入端點：run 存在時受理，再照情境的 <c>rerun</c>、<c>cancel</c> 排好之後的改變。</summary>
    private Reply Write(JsonNode repo, JsonArray runs, string target, string action)
    {
        var run = runs.FirstOrDefault(item => item.Long("id").ToString(CultureInfo.InvariantCulture) == target);
        var effects = action switch
        {
            "rerun-failed-jobs" or "rerun" => "rerun",
            "cancel" or "force-cancel" => action,
            _ => null,
        };
        if (run is null || effects is null)
        {
            return Error(404, "Not Found");
        }

        var now = (long)clock.Elapsed.TotalMilliseconds;
        foreach (var effect in _world.List(effects))
        {
            var change = new JsonArray("set", repo.Long("id"), run.Long("id"), effect!["set"]!.DeepClone());
            _events.Add((now + effect.Long("after"), new JsonArray(change)));
        }

        return StandardHeaders(new Reply(effects == "rerun" ? 201 : 202, "{}"));
    }

    private Reply LogReply(Uri uri)
    {
        var id = uri.AbsolutePath.Split('/', StringSplitOptions.RemoveEmptyEntries)[^1];
        var lines = _world.List("repos").Select(repo => repo!["logs"]?[id]).FirstOrDefault(found => found is not null);
        return lines switch
        {
            null => new Reply(404, string.Empty),

            // 數字：有這麼多行。
            JsonValue count => new Reply(200, string.Concat(Enumerable.Range(1, (int)count.Whole()).Select(line => $"{id} line {line}\n"))),
            _ => new Reply(200, string.Join("\n", lines.AsArray().Select(line => line!.GetValue<string>())) + "\n"),
        };
    }

    private Reply RunsReply(HttpRequestMessage request, JsonNode repo, IEnumerable<JsonNode?> runs)
    {
        var items = new JsonArray([.. runs.Select(run => (JsonNode)RunJson(repo, run!))]);
        return Conditional(request, new JsonObject { ["total_count"] = items.Count, ["workflow_runs"] = items });
    }

    /// <summary>200 帶 ETag；請求帶的 If-None-Match 和目前內容的相同時回 304。</summary>
    private Reply Conditional(HttpRequestMessage request, JsonNode body)
    {
        var text = ScenarioJson.Canonical(body);
        var etag = ScenarioJson.Etag(text);
        var reply = Header(request, "If-None-Match") == etag ? new Reply(304, string.Empty) : new Reply(200, text);
        StandardHeaders(reply);
        reply.Headers.Add(("ETag", etag));
        return reply;
    }

    private Reply Error(int status, string message) =>
        StandardHeaders(new Reply(status, ScenarioJson.Canonical(new JsonObject { ["message"] = message })));

    /// <summary>額度與 Date；重複呼叫時換成目前的值。</summary>
    private Reply StandardHeaders(Reply reply)
    {
        var rate = Child(_world, "rate");
        var limit = rate.Long("limit", 5000);
        var left = Math.Max(0, rate.Long("left", 4999));
        (string Name, string Value)[] standard =
        [
            ("x-ratelimit-limit", limit.ToString(CultureInfo.InvariantCulture)),
            ("x-ratelimit-remaining", left.ToString(CultureInfo.InvariantCulture)),
            ("x-ratelimit-used", (limit - left).ToString(CultureInfo.InvariantCulture)),
            ("x-ratelimit-reset", (clock.StartUtc.ToUnixTimeSeconds() + rate.Long("reset", RateWindowSeconds)).ToString(CultureInfo.InvariantCulture)),
            ("x-ratelimit-resource", "core"),
            ("Date", clock.ServerNow.ToString("r", CultureInfo.InvariantCulture)),
        ];
        reply.Headers.RemoveAll(header => standard.Any(item => item.Name == header.Name));
        reply.Headers.AddRange(standard);
        return reply;
    }

    // ── GitHub 的 JSON ────────────────────────────────────────────

    /// <summary>時間在情境裡是「從開始起算的秒數」。</summary>
    private JsonNode? Time(JsonNode? seconds) =>
        seconds is null ? null : (clock.StartUtc + TimeSpan.FromSeconds(seconds.Whole())).UtcDateTime.ToString("yyyy-MM-dd'T'HH:mm:ss'Z'", CultureInfo.InvariantCulture);

    /// <summary><c>x</c> 裡的欄位照原樣蓋過去，用來做出缺欄位、型別不對、沒看過的值。</summary>
    private static JsonObject WithExtra(JsonObject json, JsonNode source)
    {
        if (source["x"] is JsonObject extra)
        {
            Merge(json, extra);
        }

        return json;
    }

    private JsonObject RepoJson(JsonNode repo)
    {
        var fullName = repo.Text("name")!;
        var slash = fullName.IndexOf('/', StringComparison.Ordinal);
        var json = new JsonObject
        {
            ["id"] = repo.Long("id"),
            ["name"] = fullName[(slash + 1)..],
            ["full_name"] = fullName,
            ["owner"] = new JsonObject
            {
                ["login"] = fullName[..slash],
                ["id"] = repo.Long("owner", 3001),
                ["type"] = repo.Text("type") ?? "Organization",
            },
            ["private"] = repo.Flag("priv"),
            ["fork"] = repo.Flag("fork"),
            ["archived"] = repo.Flag("archived"),
            ["disabled"] = repo.Flag("disabled"),
            ["pushed_at"] = Time(repo["push"]),
            ["default_branch"] = repo.Text("branch") ?? "main",
            ["html_url"] = "https://github.com/" + fullName,
        };
        if (repo["perm"] is { } push)
        {
            json["permissions"] = new JsonObject { ["admin"] = false, ["push"] = push.DeepClone(), ["pull"] = true };
        }

        return WithExtra(json, repo);
    }

    private static JsonObject WorkflowJson(JsonNode repo, JsonNode workflow) => new()
    {
        ["id"] = workflow[0]!.DeepClone(),
        ["name"] = workflow[1]?.DeepClone(),
        ["path"] = workflow[2]!.DeepClone(),
        ["state"] = workflow[3]!.DeepClone(),
        ["html_url"] = $"https://github.com/{repo.Text("name")}/blob/main/{workflow[2]!.GetValue<string>()}",
    };

    private JsonObject RunJson(JsonNode repo, JsonNode run)
    {
        var fullName = repo.Text("name")!;
        var head = run.Long("head", repo.Long("id"));
        var headName = head == repo.Long("id") ? fullName : "someone/fork";
        var created = run["cr"]!;
        var actor = run["actor"] ?? new JsonArray(1001, "alice");
        var pulls = new JsonArray([.. run.List("prs").Select(number => (JsonNode)new JsonObject { ["number"] = number!.DeepClone() })]);
        return WithExtra(
            new JsonObject
            {
                ["id"] = run.Long("id"),
                ["name"] = run["nm"]?.DeepClone(),
                ["display_title"] = run.Text("ti") ?? "Fix login button",
                ["run_number"] = run.Long("n", 1),
                ["run_attempt"] = run.Long("a", 1),
                ["event"] = run.Text("ev") ?? "push",
                ["status"] = run["st"]?.DeepClone(),
                ["conclusion"] = run["con"]?.DeepClone(),
                ["workflow_id"] = run.Long("wf"),
                ["head_branch"] = run["br"]?.DeepClone(),
                ["head_sha"] = run.Text("sha"),
                ["path"] = run.Text("path") ?? ".github/workflows/ci.yml",
                ["actor"] = new JsonObject { ["login"] = actor[1]!.DeepClone(), ["id"] = actor[0]!.DeepClone(), ["type"] = "User" },
                ["triggering_actor"] = new JsonObject { ["login"] = actor[1]!.DeepClone(), ["id"] = actor[0]!.DeepClone(), ["type"] = "User" },
                ["run_started_at"] = Time(run.AsObject().ContainsKey("sa") ? run["sa"] : created),
                ["created_at"] = Time(created),
                ["updated_at"] = Time(run["up"] ?? created),
                ["html_url"] = string.Create(CultureInfo.InvariantCulture, $"https://github.com/{fullName}/actions/runs/{run.Long("id")}"),
                ["pull_requests"] = pulls,
                ["head_repository"] = new JsonObject { ["id"] = head, ["full_name"] = headName, ["html_url"] = "https://github.com/" + headName },
            },
            run);
    }

    private static JsonObject PullJson(JsonNode repo, JsonNode pull)
    {
        var number = pull.Long("n");
        var head = pull.AsObject().ContainsKey("head") ? pull["head"] : repo["id"];
        var headName = head is not null && head.Whole() == repo.Long("id") ? repo.Text("name") : "someone/fork";
        return WithExtra(
            new JsonObject
            {
                ["number"] = number,
                ["html_url"] = string.Create(CultureInfo.InvariantCulture, $"https://github.com/{repo.Text("name")}/pull/{number}"),
                ["head"] = new JsonObject
                {
                    ["ref"] = pull.Text("ref"),
                    ["sha"] = pull.Text("sha"),
                    ["repo"] = head is null
                        ? null
                        : new JsonObject { ["id"] = head.DeepClone(), ["full_name"] = headName, ["html_url"] = "https://github.com/" + headName },
                },
            },
            pull);
    }

    private JsonObject JobJson(JsonNode job) => new()
    {
        ["id"] = job.Long("id"),
        ["name"] = job["nm"]?.DeepClone(),
        ["status"] = job.Text("st") ?? "completed",
        ["conclusion"] = job["con"]?.DeepClone(),
        ["started_at"] = Time(0),
        ["completed_at"] = Time(60),
        ["html_url"] = string.Create(CultureInfo.InvariantCulture, $"https://github.com/jobs/{job.Long("id")}"),
    };

    // ── 小工具 ────────────────────────────────────────────────────

    private string? TokenName(string? token) => token is null
        ? null
        : _world["users"]!.AsObject().Select(pair => pair.Key).FirstOrDefault(name => TokenText(name) == token);

    private static long Seconds(TimeSpan elapsed) => (long)elapsed.TotalSeconds;

    private static string? Header(HttpRequestMessage request, string name) =>
        request.Headers.TryGetValues(name, out var values) ? values.First() : null;

    private static Dictionary<string, string> ParseQuery(string query)
    {
        var result = new Dictionary<string, string>(StringComparer.Ordinal);
        foreach (var part in query.TrimStart('?').Split('&', StringSplitOptions.RemoveEmptyEntries))
        {
            var pieces = part.Split('=', 2);
            result[pieces[0]] = Uri.UnescapeDataString(pieces[^1]);
        }

        return result;
    }

    private sealed class Reply(int status, string body)
    {
        public int Status { get; } = status;

        public List<(string Name, string Value)> Headers { get; } = [];

        public bool Cut { get; set; }

        public HttpResponseMessage ToResponse()
        {
            var bytes = Encoding.UTF8.GetBytes(body);
            var response = new HttpResponseMessage((HttpStatusCode)Status)
            {
                Content = Cut ? new StreamContent(new BrokenStream(bytes[..(bytes.Length / 2)])) : new ByteArrayContent(bytes),
            };
            foreach (var (name, value) in Headers)
            {
                if (!response.Headers.TryAddWithoutValidation(name, value))
                {
                    response.Content.Headers.TryAddWithoutValidation(name, value);
                }
            }

            return response;
        }
    }

    /// <summary>讀完內容之後斷線。</summary>
    private sealed class BrokenStream(byte[] bytes) : Stream
    {
        private int _position;

        public override bool CanRead => true;

        public override bool CanSeek => false;

        public override bool CanWrite => false;

        public override long Length => throw new NotSupportedException();

        public override long Position
        {
            get => _position;
            set => throw new NotSupportedException();
        }

        public override int Read(byte[] buffer, int offset, int count)
        {
            var read = Math.Min(count, bytes.Length - _position);
            if (read == 0)
            {
                throw new IOException("模擬的連線中斷");
            }

            Array.Copy(bytes, _position, buffer, offset, read);
            _position += read;
            return read;
        }

        public override Task<int> ReadAsync(byte[] buffer, int offset, int count, CancellationToken cancellationToken)
        {
            try
            {
                return Task.FromResult(Read(buffer, offset, count));
            }
            catch (IOException exception)
            {
                return Task.FromException<int>(exception);
            }
        }

        public override void Flush()
        {
        }

        public override long Seek(long offset, SeekOrigin origin) => throw new NotSupportedException();

        public override void SetLength(long value) => throw new NotSupportedException();

        public override void Write(byte[] buffer, int offset, int count) => throw new NotSupportedException();
    }
}
