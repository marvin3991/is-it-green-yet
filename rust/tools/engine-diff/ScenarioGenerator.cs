using System.Globalization;
using System.Text.Json.Nodes;

namespace IsItGreenYet.EngineDiff;

/// <summary>
/// 由種子產生情境：同一個種子永遠是同一個情境（<see cref="Random"/> 指定種子時的數列是 .NET 保證不變的）。
/// 每個種子有一個主題，決定哪些壞事比較常發生；其他的事照樣會混進來。
/// </summary>
internal sealed class ScenarioGenerator
{
    private const int Second = 1000;
    private const int Minute = 60 * Second;
    private const int Hour = 60 * Minute;
    private const int Day = 24 * Hour;

    /// <summary>記錄檔換檔的大小（Tuning.ApiLogMaxBytes、ErrorLogMaxBytes）。</summary>
    private const int ApiLogLimit = 2 * 1024 * 1024;
    private const int ErrorLogLimit = 512 * 1024;

    private const long MyId = 1001;
    private const long OtherId = 1002;
    private const long OrgId = 3001;

    private enum Theme
    {
        Mixed,
        Quota,
        Network,
        Tokens,
        Writes,
        Database,
        Updates,
        Notifications,
        Lists,
        PullRequests,
        Clock,
        Failures,
        UserActions,
        Pages,
    }

    private static readonly string[] Shas = ["aaaa111", "bbbb222", "cccc333", "dddd444"];
    private static readonly string[] Branches = ["main", "main", "main", "feature/x", "feature/x", "fix/中文", "Main"];
    private static readonly string[] Events = ["push", "push", "push", "pull_request", "pull_request", "schedule", "workflow_dispatch", "pull_request_target"];
    private static readonly string[] Bad = ["failure", "failure", "failure", "timed_out", "startup_failure"];
    private static readonly string[] Good = ["success", "success", "success", "success", "skipped", "neutral", "cancelled", "action_required", "stale"];

    /// <summary>建立時間（秒）：刻意重複，同一刻的先後才比得到；也有界線上的 30 天、90 天。</summary>
    private static readonly int[] Ages = [0, 60, 60, 60, 600, 600, 3600, 7200, 7200, 86400, 30 * 86400, 30 * 86400 + 1, 90 * 86400 - 3600, 90 * 86400];

    private readonly Random _random;
    private readonly Theme _theme;
    private readonly JsonArray _events = [];
    private readonly JsonArray _rules = [];
    private readonly JsonArray _steps = [];
    private readonly List<RepoPlan> _repos = [];

    /// <summary>產生步驟時走到第幾毫秒。</summary>
    private long _now;

    private long _nextRun = 9000;
    private int _nextJob = 500;
    private int _nextTag;
    private bool _held;
    private JsonObject? _release;

    private ScenarioGenerator(int seed)
    {
        _random = new Random(seed);
        _theme = (Theme)(seed % Enum.GetValues<Theme>().Length);
    }

    public static JsonObject Create(int seed) => new ScenarioGenerator(seed).Build(seed);

    private JsonObject Build(int seed)
    {
        var settings = Settings();
        var world = World();
        PlanWorld();
        PlanRules();
        var tokens = Tokens();
        PlanSteps();

        // 之後才完成的 run 也有 job 與 log，所以計畫都排好了才寫。後來才加的 repo 由事件帶進來。
        world["repos"] = new JsonArray([.. _repos.Where(repo => !repo.Later).Select(repo => (JsonNode)repo.Json.DeepClone())]);
        var scenario = new JsonObject
        {
            ["name"] = string.Create(CultureInfo.InvariantCulture, $"{seed} {_theme}"),
            ["app"] = Pick("0.4.0", "0.4.0", "0.4.1+abc1234", "1.0.0-rc.1", Chance(20) ? "dev" : "0.4.0"),
            ["settings"] = settings,
            ["tokens"] = tokens,
            ["world"] = world,
            ["events"] = _events,
            ["rules"] = _rules,
            ["steps"] = _steps,
        };
        if (Database() is { Count: > 0 } sql)
        {
            scenario["db"] = sql;
        }

        if (Chance(8))
        {
            // api.log 寫幾行就滿；error.log 第一筆或第二筆就換檔（C# 版的每一筆比較長，差更多的話換檔的時機會不同）。
            scenario["logs"] = new JsonObject { ["api"] = ApiLogLimit - Pick(0, 150, 2000, 12_000), ["error"] = ErrorLogLimit + _random.Next(2) };
        }

        if (Chance(12))
        {
            scenario["throws"] = new JsonObject
            {
                ["snapshot"] = new JsonArray([.. Enumerable.Range(0, _random.Next(0, 4)).Select(_ => (JsonNode)_random.Next(1, 60))]),
                ["toast"] = new JsonArray(_random.Next(1, 4)),
                ["record"] = new JsonArray(_random.Next(1, 3)),
            };
        }

        return scenario;
    }

    // ── 開始時的樣子 ──────────────────────────────────────────────

    private JsonObject Settings()
    {
        var settings = new JsonObject
        {
            ["lang"] = Pick("TraditionalChinese", "English"),
            ["mode"] = Pick("Auto", "Auto", "Auto", "Auto", "Seconds30", "Minute1", "Minutes5", _theme == Theme.Writes ? "Auto" : "Paused"),
            ["writes"] = _theme == Theme.Writes || Chance(50),
            ["updates"] = _theme == Theme.Updates || Chance(15),
        };
        if (Chance(30) || _theme == Theme.Lists)
        {
            settings["forks"] = Chance(50);
            settings["collab"] = Chance(60);
        }

        if (Chance(20))
        {
            settings[Pick("notifyFailure", "notifyMine", "notifyWatched")] = false;
            settings["failureSeconds"] = _random.Next(3, 20);
        }

        if (Chance(30))
        {
            settings["tail"] = Pick(20, 50, 200);
        }

        if (settings["updates"]!.GetValue<bool>() && Chance(60))
        {
            settings["lastCheck"] = -Pick(60, 3600, 86400, 3 * 86400 - 600, 3 * 86400, 10 * 86400, -7200);
            settings["lastVersion"] = Pick("0.4.0", "0.5.0", null);
        }

        return settings;
    }

    private JsonObject World()
    {
        var count = _theme == Theme.Pages ? _random.Next(3, 9) : _random.Next(1, 5);
        for (var index = 0; index < count; index++)
        {
            // 大多至少有一個一般的 repo，寫入與追蹤才有東西可以做。
            _repos.Add(NewRepo(2001 + index, plain: index == 0 && Chance(80)));
        }

        var world = new JsonObject
        {
            ["users"] = new JsonObject { ["A"] = new JsonArray(MyId, "alice"), ["B"] = new JsonArray(Pick(MyId, OtherId), "bob"), ["C"] = new JsonArray(MyId, "alice") },
            ["rate"] = new JsonObject { ["limit"] = 5000, ["left"] = _theme == Theme.Quota ? Pick(1300, 1100, 700, 200, 40, 12) : 4999, ["reset"] = Pick(3600, 900, 137, 1800) },
            ["rerun"] = Effects(rerun: true),
            ["cancel"] = Effects(rerun: false),
            ["force-cancel"] = new JsonArray(new JsonObject { ["after"] = 3 * Second, ["set"] = new JsonObject { ["st"] = "completed", ["con"] = "cancelled" } }),
        };
        if (_theme == Theme.Pages || Chance(15))
        {
            world["pageSize"] = _random.Next(1, 4);
        }

        if (Chance(35) || _theme == Theme.Writes)
        {
            world["scopes"] = new JsonObject { ["A"] = Chance(80) ? Pick("repo, workflow", "repo") : Pick("public_repo", "gist, read:org") };
        }

        if (_theme == Theme.Updates || Chance(50))
        {
            _release = Release();
            world["release"] = _release.DeepClone();
        }

        return world;
    }

    /// <summary>寫入受理之後 run 怎麼變。有時什麼都不變：重跑一直沒出現、取消沒有反應。</summary>
    private JsonArray Effects(bool rerun)
    {
        if (Chance(25))
        {
            return [];
        }

        if (!rerun)
        {
            return [new JsonObject { ["after"] = Pick(2, 20, 90, 400) * Second, ["set"] = new JsonObject { ["st"] = "completed", ["con"] = Pick("cancelled", "cancelled", "success") } }];
        }

        var start = Pick(1, 5, 40) * Second;
        var steps = new JsonArray(new JsonObject
        {
            ["after"] = start,
            ["set"] = new JsonObject { ["a"] = "+1", ["st"] = "queued", ["con"] = null },
        });
        if (Chance(80))
        {
            steps.Add(new JsonObject { ["after"] = start + 8 * Second, ["set"] = new JsonObject { ["st"] = "in_progress" } });
        }

        if (Chance(70))
        {
            steps.Add(new JsonObject { ["after"] = start + Pick(9, 60, 300) * Second, ["set"] = new JsonObject { ["st"] = "completed", ["con"] = Pick("success", "failure") } });
        }

        return steps;
    }

    private JsonObject Release()
    {
        var tag = Pick("v0.5.0", "v0.5.0", "v0.4.0", "v0.3.9", "v0.4.1", "0.6.0", "nightly", null, "v1.0.0-beta.2", "v10.0.0");
        var url = Pick("https://github.com/marvin3991/is-it-green-yet/releases/tag/", "https://github.com/marvin3991/is-it-green-yet/releases/tag/", "https://evil.example.test/", "http://github.com/x/");
        return new JsonObject { ["tag_name"] = tag, ["html_url"] = Chance(8) ? null : url + tag, ["draft"] = false };
    }

    private RepoPlan NewRepo(long id, bool plain = false)
    {
        var mine = Chance(25);
        var name = (mine ? "alice/" : "octo-org/") + Pick("app", "web", "api", "docs", "Zeta", "alpha", "_tools", "lib.net") + Suffix(id);
        var json = new JsonObject
        {
            ["id"] = id,
            ["name"] = name,
            ["owner"] = mine ? MyId : OrgId,
            ["type"] = mine ? "User" : "Organization",
            ["list"] = !plain && Chance(_theme == Theme.Lists ? 40 : 12) ? Pick("B", "B", "AB") : "A",
            ["push"] = plain ? -Pick(30, 600, 7200, 172800) : Chance(4) ? null : -Pick(30, 600, 7200, 7200, 172800, 172800, 40 * 86400, 89 * 86400, 90 * 86400 - 30, 90 * 86400, 120 * 86400),
        };
        if (_theme == Theme.Writes || Chance(60))
        {
            json["perm"] = plain || Chance(_theme == Theme.Writes ? 92 : 80);
        }

        foreach (var flag in (string[])["priv", "fork", "archived", "disabled"])
        {
            if (Chance(flag == "priv" ? 30 : 7) && !(plain && flag != "priv"))
            {
                json[flag] = true;
            }
        }

        if (Chance(10))
        {
            json["branch"] = Pick("master", "develop");
        }

        var plan = new RepoPlan(id, json);
        var workflows = new JsonArray();
        foreach (var number in Enumerable.Range(1, !plain && Chance(8) ? 0 : _random.Next(1, 4)))
        {
            plan.Workflows.Add(700 + number);
            workflows.Add(new JsonArray(700 + number, Pick("CI", "Deploy", "部署", ""), $".github/workflows/w{number}.yml", plain || Chance(88) ? "active" : "disabled_manually"));
        }

        json["wf"] = workflows;
        var runs = new JsonArray();
        foreach (var run in Enumerable.Range(0, !plain && Chance(8) ? 0 : _random.Next(1, 8)).Select(_ => NewRun(plan, 0, fresh: false)))
        {
            if (Chance(_theme == Theme.Failures ? 45 : 15))
            {
                run["old"] = true;
                plan.Runs[^1].Old = true;
            }

            runs.Add(run);
        }

        if (runs.Count > 0 && Chance(6))
        {
            // 分頁之間有新的 run 進來時，同一筆會出現兩次。
            var twice = runs[_random.Next(runs.Count)]!.DeepClone().AsObject();
            twice[Pick("a", "up", "n")] = twice.Long("up") + 7;
            runs.Add(twice);
        }

        // 平常新的在前面；偶爾順序亂掉。
        json["runs"] = Chance(80) ? new JsonArray([.. runs.OrderByDescending(run => run.Long("cr")).Select(run => run!.DeepClone())]) : runs;
        if (Chance(_theme == Theme.PullRequests ? 90 : 40))
        {
            json["prs"] = Pulls(plan);
        }

        return plan;
    }

    /// <summary>每個 repo 的名稱都不同：GitHub 不會有兩個同名的 repo，假的 GitHub 遇到同名會把同一筆 run 給兩個 repo。</summary>
    private static string Suffix(long id) => (id % 1000).ToString(CultureInfo.InvariantCulture);

    private JsonArray Pulls(RepoPlan repo) => new([.. Enumerable.Range(0, _random.Next(0, 4)).Select(index =>
    {
        var pull = new JsonObject { ["n"] = 17 + index, ["ref"] = Pick("feature/x", "feature/x", "fix/中文", "main"), ["sha"] = Pick(Shas) };
        if (Chance(20))
        {
            pull["head"] = Chance(50) ? null : 5555;
        }

        return (JsonNode)pull;
    })]);

    private JsonObject NewRun(RepoPlan repo, long atSeconds, bool fresh)
    {
        var id = ++_nextRun;
        var created = fresh ? atSeconds : atSeconds - Pick(Ages);
        var name = Pick(Events);
        var run = new JsonObject
        {
            ["id"] = id,
            ["n"] = Chance(15) ? 40 : _random.Next(40, 60),
            ["wf"] = repo.Workflows.Count == 0 || Chance(4) ? 799 : Pick(repo.Workflows.ToArray()),
            ["nm"] = Pick("CI", "CI", "Deploy", null, ""),
            ["ev"] = name,
            ["br"] = Chance(4) ? null : name == "schedule" ? "main" : Pick(Branches),
            ["sha"] = Pick(Shas),
            ["cr"] = created,
        };
        var status = fresh ? Pick("queued", "queued", "in_progress") : Pick("completed", "completed", "completed", "completed", "completed", "in_progress", "in_progress", "queued", "waiting");
        run["st"] = status;
        run["con"] = status == "completed" ? Chance(45) ? Pick(Bad) : Pick(Good) : null;
        run["up"] = status == "completed" ? created + Pick(0, 30, 95, 95, 600) : created;
        if (Chance(25))
        {
            run["a"] = Pick(2, 2, 3, 50, 51);
        }

        if (Chance(10))
        {
            run["sa"] = Chance(40) ? null : created + 20;
        }

        if (name.StartsWith("pull_request", StringComparison.Ordinal) && Chance(50))
        {
            run["prs"] = new JsonArray(17);
        }

        if (Chance(12))
        {
            run["head"] = 5555;
        }

        if (Chance(20))
        {
            run["actor"] = new JsonArray(OtherId, "bob");
        }

        if (Chance(3))
        {
            run["x"] = Pick(
                new JsonObject { ["status"] = "brand_new" },
                new JsonObject { ["conclusion"] = "exploded" },
                new JsonObject { ["head_repository"] = null },
                new JsonObject { ["pull_requests"] = null, ["display_title"] = "多行\n標題 \U0001F600" },
                new JsonObject { ["created_at"] = "not a time" }).DeepClone();
        }

        var plan = new RunPlan(id);
        plan.Change(0, status, run.Text("con"), (int)run.Long("a", 1));
        repo.Runs.Add(plan);
        if (status == "completed")
        {
            AddJobs(repo, id);
        }

        return run;
    }

    private void AddJobs(RepoPlan repo, long runId)
    {
        if (!Chance(40))
        {
            return;
        }

        var jobs = new JsonArray();
        foreach (var _ in Enumerable.Range(0, _random.Next(0, 4)))
        {
            var id = ++_nextJob;
            jobs.Add(new JsonObject { ["id"] = id, ["nm"] = Pick("build", "test", "部署", null), ["con"] = Pick("failure", "failure", "success", "timed_out", "cancelled") });
            if (Chance(85))
            {
                Child(repo.Json, "logs")[id.ToString(CultureInfo.InvariantCulture)] = Pick(1, 5, 30, 250);
            }
        }

        Child(repo.Json, "jobs")[runId.ToString(CultureInfo.InvariantCulture)] = jobs;
    }

    private JsonArray Tokens()
    {
        var tokens = new JsonArray();
        if (_theme == Theme.Tokens || Chance(10))
        {
            foreach (var _ in Enumerable.Range(0, _random.Next(1, 5)))
            {
                tokens.Add(Token());
            }
        }

        tokens.Add(new JsonObject { ["t"] = "A" });
        return tokens;
    }

    private JsonObject Token()
    {
        var token = Chance(12) ? new JsonObject { ["fail"] = true } : new JsonObject { ["t"] = Pick("A", "A", "B", "C", null) };
        if (Chance(25))
        {
            token["delay"] = Pick(700, 3000, 9500);
        }

        if (Chance(15))
        {
            token["src"] = "GhEnvironment";
        }

        return token;
    }

    /// <summary>啟動前資料庫裡已經有的東西：上一次留下的選擇、待確認的重跑、狀態表。</summary>
    private JsonArray Database()
    {
        const string At = "2026-10-24T01:00:00.0000000+00:00";
        var sql = new JsonArray();
        if (_theme == Theme.Updates && _release is not null && Chance(40))
        {
            // 設定檔不見了（沒有上次檢查的時間），資料庫裡卻還有上次的 ETag。
            sql.Add($"INSERT INTO http_cache VALUES ('https://api.github.com/repos/marvin3991/is-it-green-yet/releases/latest', '{ScenarioJson.Etag(ScenarioJson.Canonical(_release))}', NULL, NULL, '{At}');");
        }

        if (!Chance(35))
        {
            return sql;
        }

        // 之前累積的耗時：有 3 筆以上才預估。
        foreach (var known in _repos.Where(_ => Chance(60)))
        {
            foreach (var sample in Enumerable.Range(1, _random.Next(2, 13)))
            {
                sql.Add($"INSERT INTO duration_samples VALUES ({known.Id * 100 + sample}, 1, {known.Id}, {Pick(701, 701, 701, 702)}, {Pick("0.0", "30.0", "95.5", "240.0", "240.0", "1800.25")}, '{At}');");
            }
        }

        var repo = Pick(_repos.ToArray());
        if (Chance(50))
        {
            sql.Add($"INSERT INTO repo_overrides VALUES ({repo.Id}, {Bit(40)}, {Bit(50)}, '{At}');");
        }

        if (repo.Runs.Count > 0 && Chance(50))
        {
            sql.Add($"INSERT INTO watched_runs VALUES ({Pick(repo.Runs.ToArray()).Id}, '{At}');");
        }

        if (repo.Runs.Count > 0 && Chance(50))
        {
            var run = Pick(repo.Runs.ToArray());
            sql.Add($"INSERT INTO pending_reruns VALUES ({run.Id}, {(Chance(80) ? repo.Id : 2999)}, {Math.Max(1, run.At(0).Attempt - _random.Next(2))}, '{Pick(At, At, "bad time")}', {Bit(80)});");
        }

        if (Chance(40))
        {
            sql.Add($"INSERT INTO status_snapshot VALUES (1, '{At}', '{At}', NULL, '0.3.0', '{{}}', {_random.Next(5)}, {_random.Next(5)}, {Bit(50)});");
        }

        return sql;
    }

    private int Bit(int percent) => Chance(percent) ? 1 : 0;

    // ── 之後會發生的事 ────────────────────────────────────────────

    /// <summary>伺服器上自己發生的改變，和引擎什麼時候來問無關。</summary>
    private void PlanWorld()
    {
        var horizon = Pick(5 * Minute, 20 * Minute, 2 * Hour);
        foreach (var repo in _repos)
        {
            foreach (var run in repo.Runs.ToList())
            {
                if (run.At(0).Pending && Chance(75))
                {
                    Finish(repo, run.Id, When(horizon));
                }
                else if (!run.At(0).Pending && Chance(12))
                {
                    // 別人在網頁上按了重跑。
                    var at = When(horizon);
                    Event(at, "set", repo.Id, run.Id, new JsonObject { ["a"] = "+1", ["st"] = "queued", ["con"] = null });
                    run.Change(at, "queued", null, run.At(at).Attempt + 1);
                    Finish(repo, run.Id, at + Pick(4, 50, 200) * Second);
                }
            }

            foreach (var _ in Enumerable.Range(0, _random.Next(0, _theme == Theme.Notifications ? 7 : 4)))
            {
                Push(repo, When(horizon));
            }

            if (Chance(_theme == Theme.PullRequests ? 80 : 20))
            {
                Event(When(horizon), "pr", repo.Id, Pulls(repo));
            }

            if (Chance(12))
            {
                Event(When(horizon), "wf", repo.Id, new JsonArray([.. repo.Workflows.Select(id => (JsonNode)new JsonArray(id, "CI", ".github/workflows/w.yml", Pick("active", "active", "disabled_manually")))]));
            }

            if (Chance(_theme is Theme.Lists or Theme.Pages ? 45 : 10))
            {
                ChangeRepo(repo, When(horizon));
            }

            if (repo.Runs.Count > 0 && Chance(_theme == Theme.Failures ? 60 : 12))
            {
                var run = Pick(repo.Runs.ToArray());
                Event(When(horizon), Pick("del", "del", "set"), repo.Id, run.Id, new JsonObject { ["old"] = true });
            }
        }

        if (Chance(_theme is Theme.Lists or Theme.Pages ? 50 : 8))
        {
            var added = NewRepo(2101);
            added.Later = true;
            _repos.Add(added);
            Event(When(horizon), "repo", added.Json.DeepClone());
        }
    }

    private void Push(RepoPlan repo, long at)
    {
        Event(at, "repoSet", repo.Id, new JsonObject { ["push"] = at / Second });
        foreach (var _ in Enumerable.Range(0, _random.Next(1, 3)))
        {
            var run = NewRun(repo, at / Second, fresh: true);
            Event(at + Pick(0, 0, 2) * Second, "run", repo.Id, run);
            if (Chance(60))
            {
                Event(at + 5 * Second, "set", repo.Id, run.Long("id"), new JsonObject { ["st"] = "in_progress" });
            }

            if (Chance(85))
            {
                Finish(repo, run.Long("id"), at + Pick(6, 6, 45, 45, 130, 700) * Second);
            }
        }
    }

    private void Finish(RepoPlan repo, long runId, long at)
    {
        var conclusion = Chance(50) ? Pick(Bad) : Pick(Good);
        Event(at, "set", repo.Id, runId, new JsonObject { ["st"] = "completed", ["con"] = conclusion });
        var run = repo.Runs.First(item => item.Id == runId);
        run.Change(at, "completed", conclusion, run.At(at).Attempt);
        AddJobs(repo, runId);
    }

    private void ChangeRepo(RepoPlan repo, long at)
    {
        switch (_random.Next(8))
        {
            case 0:
                Event(at, "repoDel", repo.Id);
                break;
            case 1:
                Event(at, "repoSet", repo.Id, new JsonObject { ["list"] = "-" });
                if (Chance(50))
                {
                    Event(at + Pick(1, 70) * Minute, "repoSet", repo.Id, new JsonObject { ["list"] = "A" });
                }

                break;
            case 2:
                Event(at, "rename", repo.Id, "octo-org/renamed" + Suffix(repo.Id));
                break;
            case 3:
                Event(at, "repoSet", repo.Id, new JsonObject { ["archived"] = true });
                break;
            case 4:
                Event(at, "repoSet", repo.Id, new JsonObject { ["perm"] = Chance(50) });
                break;
            case 5:
                Event(at, "repoSet", repo.Id, new JsonObject { ["list"] = Pick("A", "B", "AB") });
                break;
            case 6:
                Event(at, "repoSet", repo.Id, new JsonObject { ["branch"] = "develop" });
                break;
            default:
                Event(at, "repoSet", repo.Id, new JsonObject { ["disabled"] = true });
                break;
        }
    }

    private void PlanRules()
    {
        var count = _theme is Theme.Quota or Theme.Network or Theme.Tokens or Theme.Pages or Theme.Lists ? _random.Next(1, 5) : _random.Next(0, 3);
        foreach (var _ in Enumerable.Range(0, count))
        {
            _rules.Add(Rule(When(30 * Minute)));
        }
    }

    /// <param name="from">最早從第幾毫秒開始。</param>
    private JsonObject Rule(long from)
    {
        var rule = new JsonObject { ["tag"] = "r" + (++_nextTag).ToString(CultureInfo.InvariantCulture) };
        var target = Pick("/actions/runs?per_page=30", "/actions/runs/", "/actions/workflows?", "/actions/workflows/", "/pulls?", "head_sha=", "/user", "/user/repos", "sort=pushed", "affiliation=collaborator",
            "/rate_limit", "/jobs", "/logs", "page=2", "releases/latest", null);
        if (_theme == Theme.Writes && Chance(60))
        {
            rule["m"] = "POST";
            target = Pick("/rerun", "/cancel", null);
        }

        if (target is not null)
        {
            rule["u"] = target;
        }

        if (Chance(60))
        {
            rule["from"] = Chance(30) ? 0 : from;
        }

        if (Chance(40))
        {
            rule["to"] = from + Pick(20 * Second, 2 * Minute, 15 * Minute, 3 * Hour);
        }

        if (Chance(60))
        {
            rule["n"] = Pick(1, 1, 2, 3, 4, 7);
        }

        if (Chance(25))
        {
            rule["skip"] = _random.Next(1, 4);
        }

        Misbehave(rule);
        return rule;
    }

    private void Misbehave(JsonObject rule)
    {
        var kind = _theme switch
        {
            Theme.Quota when Chance(65) => Pick(0, 1, 2, 3),
            Theme.Network when Chance(75) => Pick(4, 4, 5, 6, 7),
            Theme.Tokens when Chance(60) => 8,
            _ => _random.Next(20),
        };
        switch (kind)
        {
            case 0:
                Fail(rule, Pick(403, 429), "You have exceeded a secondary rate limit.", ("retry-after", Pick("1", "30", "75", "600", "0", "999999")));
                break;
            case 1:
                Fail(rule, Pick(403, 429), Pick("You have exceeded a SECONDARY rate limit", "slow down"));
                break;
            case 2:
                Fail(rule, 403, "API rate limit exceeded", ("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", Pick("@20", "@300", "@-10", "@90000", "@3600", "garbage")));
                break;
            case 3:
                Fail(rule, 403, "Forbidden.");
                break;
            case 4:
                rule["then"] = "net";
                break;
            case 5:
                rule["then"] = Pick("hang", "cut");
                break;
            case 6:
            case 7:
                rule["delay"] = Pick(137, 2300, 11_100, 29_900, 31_000, 64_000);
                break;
            case 8:
                Fail(rule, 401, "Bad credentials");
                break;
            case 9:
                Fail(rule, 404, "Not Found");
                break;
            case 10:
                Fail(rule, 403, "Resource not accessible by personal access token", ("X-Accepted-GitHub-Permissions", "actions=write"));
                break;
            case 11:
            case 12:
                Fail(rule, Pick(500, 502, 503), Chance(50) ? "Server Error" : null);
                break;
            case 13:
                rule["then"] = "raw";
                rule["body"] = Pick("", "{", "null", "[]", "{}", "[null]", "{\"workflow_runs\":[{\"id\":1}]}", "{\"total_count\":0}", "<html>");
                break;
            case 14:
                Fail(rule, Chance(30) ? Pick(400, 410) : Pick(409, 422, 418, 451), "Nope");
                break;
            case 15:
                Fail(rule, Pick(301, 302, 307, 308), null, ("Location", Pick("https://api.github.com/user", "http://api.github.com/user", "/user", "https://other.example.test/x", null)));
                break;
            case 16:
                rule["h"] = new JsonObject { ["x-poll-interval"] = Pick("45", "120", "7", "0", "x") };
                break;
            case 17:
                rule["h"] = new JsonObject { [Pick("Deprecation", "Sunset", "X-GitHub-SSO")] = "partial-results; organizations=1" };
                break;
            case 18:
                rule["h"] = new JsonObject { ["ETag"] = Chance(50) ? null : "W/\"always\"" };
                break;
            default:
                // 請求還沒有回應時，使用者又做了別的事。
                rule["do"] = new JsonArray(Chance(50) ? Command() : new JsonArray("cmd", "RefreshAll"));
                rule["n"] = 1;
                break;
        }
    }

    private static void Fail(JsonObject rule, int code, string? message, params (string Name, string? Value)[] headers)
    {
        rule["then"] = "error";
        rule["code"] = code;
        if (message is not null)
        {
            rule["msg"] = message;
        }

        if (headers.Length > 0)
        {
            var all = new JsonObject();
            foreach (var (name, value) in headers)
            {
                all[name] = value;
            }

            rule["h"] = all;
        }
    }

    // ── 步驟 ──────────────────────────────────────────────────────

    private void PlanSteps()
    {
        var count = _random.Next(8, 22);
        var script = _random.Next(2, 6);
        for (var index = 0; index < count; index++)
        {
            if (index == script)
            {
                Script();
            }

            // 大約一半的步驟讓時間過去。
            if (Chance(50))
            {
                Run();
            }
            else
            {
                Act();
            }
        }

        if (_held)
        {
            _steps.Add(new JsonArray("release"));
        }

        Run();
    }

    private void Run()
    {
        var length = Pick(700, 2 * Second, 2 * Second, 5 * Second, 15 * Second, 16 * Second, 31 * Second, 31 * Second, Minute, 2 * Minute, 5 * Minute, 6 * Minute, 11 * Minute, Chance(40) ? Hour + 7 * Second : 45 * Second);
        Advance(length, length <= 6 * Minute && Chance(40) ? Second : 0);
    }

    private void Advance(int length, int tick)
    {
        _steps.Add(new JsonArray("run", length, tick));
        _now += length;
    }

    private void Act()
    {
        var roll = _random.Next(100);
        var special = _theme switch
        {
            Theme.Writes or Theme.UserActions => roll < 60,
            Theme.Database => roll < 55,
            Theme.Clock => roll < 55,
            Theme.Tokens => roll < 50,
            Theme.Network => roll < 35,
            Theme.Notifications => roll < 40,
            Theme.Lists => roll < 30,
            Theme.Updates => roll < 35,
            _ => false,
        };
        if (special)
        {
            Special();
            return;
        }

        switch (_random.Next(17))
        {
            case <= 6:
                _steps.Add(Command());
                break;
            case 16:
                SaveTwice();
                break;
            case 7:
                _steps.Add(new JsonArray("batch", Command(), Command()));
                break;
            case 8:
                Restart();
                break;
            case 9:
                UserAction();
                break;
            case 10:
                Write();
                break;
            case 11:
                _steps.Add(new JsonArray("rule", Rule(_now)));
                break;
            case 12:
                _steps.Add(new JsonArray("unrule", Chance(50) ? null : "r" + _random.Next(1, _nextTag + 2).ToString(CultureInfo.InvariantCulture)));
                break;
            case 13:
                Clock();
                break;
            case 14:
                ServerNow();
                break;
            default:
                _steps.Add(new JsonArray("net", Chance(60)));
                break;
        }
    }

    /// <summary>引擎還沒處理就又存了一次設定：在同一刻，或請求還在路上時。兩個指令看到的都是最後的值。</summary>
    private void SaveTwice()
    {
        var name = Pick("collab", "collab", "forks", "auth", "ignoreEnv", "writes", "updates", "lang", "mode");
        JsonNode Value() => name switch
        {
            "auth" => Pick("GhCli", "Pat"),
            "lang" => Pick("TraditionalChinese", "English"),
            "mode" => Pick("Auto", "Seconds30", "Paused"),
            _ => Chance(50),
        };
        var saves = new JsonArray(new JsonArray("settings", new JsonObject { [name] = Value() }));
        if (Chance(50))
        {
            saves.Add(Command());
        }

        saves.Add(new JsonArray("settings", new JsonObject { [name] = Value() }));
        if (Chance(50))
        {
            _steps.Add(new JsonArray([(JsonNode)"batch", .. saves.Select(save => save!.DeepClone())]));
            return;
        }

        _steps.Add(new JsonArray("rule", new JsonObject { ["n"] = 1, ["delay"] = Pick(400, 6200), ["do"] = saves }));
        _steps.Add(new JsonArray("cmd", "RefreshAll"));
        Advance(Pick(2 * Second, 16 * Second), 0);
    }

    /// <summary>要好幾步接在一起才碰得到的情況。</summary>
    private void Script()
    {
        switch (_theme)
        {
            case Theme.Writes when Chance(45):
                WriteTrouble();
                break;
            case Theme.Writes when Chance(35):
                CancelStuck();
                break;
            case Theme.Writes or Theme.UserActions when Chance(35):
                FillWindow();
                break;
            case Theme.Quota when Chance(30):
                FillWindow();
                break;
            case Theme.Writes when Chance(25):
                QueueTooLong();
                break;
            case Theme.Writes or Theme.UserActions:
                Interrupt();
                break;
            case Theme.Notifications when Chance(50):
                ManyResults();
                break;
            case Theme.Tokens when Chance(60):
                Pick<Action>(VerifyOnce, RejectedAtTheLimit, SwitchAccount)();
                break;
            case Theme.Lists or Theme.Pages when Chance(60):
                Pick<Action>(PauseInTheMiddleOfTheList, MissingWhileTheListFails, MissingWhilePaused, SwitchAccount, TwoBaselines, RebuildWithCollaborators)();
                break;
            case Theme.PullRequests when Chance(60):
                Pick<Action>(LatePullRequest, SeedPutBack)();
                break;
            case Theme.Database when Chance(50):
                Pick<Action>(RebuildWithCollaborators, TwoNotices)();
                break;
            case Theme.Failures when Chance(50):
                FailuresVanish();
                break;
            case Theme.Mixed or Theme.Network when Chance(30):
                SlowRefresh();
                break;
            case Theme.Failures or Theme.Mixed or Theme.Network when Chance(50):
                HeldTarget();
                break;
        }
    }

    /// <summary>寫入得到各種回應，或回應還在路上時使用者又按了別的；之後檢查連線再試一次。</summary>
    private void WriteTrouble()
    {
        var tag = "write" + (++_nextTag).ToString(CultureInfo.InvariantCulture);
        var rule = new JsonObject { ["tag"] = tag, ["m"] = "POST", ["n"] = _random.Next(1, 3) };
        switch (_random.Next(11))
        {
            case 0:
                rule["then"] = "net";
                break;
            case 1:
                rule["then"] = Pick("hang", "cut");
                break;
            case 2:
                Fail(rule, Pick(500, 502), "Server Error");
                break;
            case 3:
            case 4:
                Fail(rule, 403, "Resource not accessible by personal access token", ("X-Accepted-GitHub-Permissions", "actions=write"));
                break;
            case 5:
                Fail(rule, Pick(404, 409, 422, 400, 410, 418), "This workflow run cannot be retried");
                break;
            case 6:
                Fail(rule, Pick(301, 307), null, ("Location", "https://api.github.com/repositories/1/actions/runs/1/rerun"));
                break;
            case 7:
                Fail(rule, 403, "You have exceeded a secondary rate limit", ("retry-after", "20"));
                break;
            case 8:
                Fail(rule, 401, "Bad credentials");
                break;
            default:
                // 大多和寫入的是同一個 repo：操作的結果與指令要在同一步裡依序套用。
                var repo = PlainRepo().Id;
                rule["do"] = new JsonArray(Pick(
                    new JsonArray("cmd", "SetOverride", repo, true, false),
                    new JsonArray("cmd", "SetLocked", true),
                    new JsonArray("cmd", "SetRefreshMode", "Paused"),
                    new JsonArray("cmd", "RefreshAll"),
                    new JsonArray("cmd", "CliRefresh")));
                break;
        }

        _steps.Add(new JsonArray("rule", rule));
        Write(wait: false);
        Advance(Pick(700, 3 * Second, 31 * Second), 0);
        Write(wait: false);
        Advance(Pick(3 * Second, Minute), 0);
        if (Chance(60))
        {
            _steps.Add(new JsonArray("check"));
        }

        Write(wait: false);
        Advance(Pick(20 * Second, 6 * Minute), 0);
        _steps.Add(new JsonArray("unrule", tag));
        Write(wait: false);
        Advance(Pick(20 * Second, 12 * Minute), 0);
    }

    /// <summary>同一步裡先收到版本即將停止支援、再發現資料庫損毀：兩則提示同一刻，要固定顯示哪一則。</summary>
    private void TwoNotices()
    {
        _steps.Add(new JsonArray("rule", new JsonObject { ["n"] = 1, ["h"] = new JsonObject { ["Deprecation"] = "true" }, ["u"] = Pick("/actions/runs?per_page=30", "sort=pushed", "/pulls?") }));
        _steps.Add(new JsonArray("corrupt", Pick("http_cache", "runs", "repos", "status_snapshot")));
        _steps.Add(new JsonArray("cmd", "RefreshAll"));
        Advance(Pick(3 * Second, Minute), Chance(50) ? Second : 0);
        if (Chance(50))
        {
            _steps.Add(new JsonArray("settings", new JsonObject { ["lang"] = Pick("English", "TraditionalChinese") }));
        }
    }

    /// <summary>不在第 1 頁的舊失敗一筆一筆消失：前一筆 404 之後要馬上確認下一筆。</summary>
    private void FailuresVanish()
    {
        var repo = PlainRepo();
        var gone = new List<long>();
        foreach (var age in Enumerable.Range(1, _random.Next(2, 5)))
        {
            var run = NewRun(repo, _now / Second - 1000 * age, fresh: true);
            run["st"] = "completed";
            run["con"] = Pick("failure", "timed_out");
            run["ev"] = "push";
            run["br"] = repo.Json.Text("branch") ?? "main";
            run["n"] = 90 - age;
            run["wf"] = repo.Workflows.Count > 0 ? repo.Workflows[0] : 701;
            run["old"] = true;
            run.Remove("head");
            gone.Add(run.Long("id"));
            _steps.Add(new JsonArray("world", "runEnd", repo.Id, run));
        }

        _steps.Add(new JsonArray("restart", 0));
        Advance(Pick(3 * Second, Minute), 0);
        foreach (var id in gone)
        {
            _steps.Add(new JsonArray("world", "del", repo.Id, id));
            Advance(Pick(3 * Second, 10 * Minute, Hour + Second), 0);
        }
    }

    /// <summary>命令列的刷新等不到所有請求做完。</summary>
    private void SlowRefresh()
    {
        var tag = "crawl" + (++_nextTag).ToString(CultureInfo.InvariantCulture);
        var rule = new JsonObject { ["tag"] = tag, ["u"] = "/repos", ["n"] = _random.Next(3, 9) };
        if (Chance(50))
        {
            rule["delay"] = Pick(21_300, 28_700);
        }
        else
        {
            rule["delay"] = 29_100;
            rule["then"] = Pick("net", "cut");
        }

        _steps.Add(new JsonArray("rule", rule));
        _steps.Add(new JsonArray("cmd", "CliRefresh"));
        Advance(Pick(20 * Second, 80 * Second), 0);
        if (Chance(50))
        {
            _steps.Add(new JsonArray("cmd", "CliRefresh"));
        }

        Advance(3 * Minute, Chance(50) ? Second : 0);
        _steps.Add(new JsonArray("unrule", tag));
    }

    /// <summary>一般的 repo：會被監看、有寫入權。沒有時隨便挑一個。</summary>
    private RepoPlan PlainRepo()
    {
        var plain = _repos.Where(repo => repo.Plain).ToArray();
        return Pick(plain.Length > 0 ? plain : _repos.ToArray());
    }

    /// <summary>某個端點一直被拒，中間暫停又恢復、靜音又解除：重試的時間不能提前也不能重新起算。</summary>
    private void HeldTarget()
    {
        var tag = "held" + (++_nextTag).ToString(CultureInfo.InvariantCulture);
        var rule = new JsonObject
        {
            ["tag"] = tag,
            ["u"] = Pick("/actions/runs?per_page=30", "/actions/workflows?", "/pulls?", "/actions/workflows/", "head_sha=", "sort=pushed", "/user/repos?affiliation=owner,organization_member&per_page", "/actions/runs/"),
        };
        switch (_random.Next(4))
        {
            case 0:
                Fail(rule, 403, "Resource not accessible by personal access token", ("X-Accepted-GitHub-Permissions", "actions=read"));
                break;
            case 1:
                Fail(rule, 404, "Not Found");
                break;
            default:
                Fail(rule, Pick(500, 502, 422), "Server Error");
                break;
        }

        _steps.Add(new JsonArray("rule", rule));
        _steps.Add(new JsonArray("cmd", "RefreshAll"));
        Advance(Pick(20 * Second, 3 * Minute, 25 * Minute), 0);
        var repo = Pick(_repos.ToArray()).Id;
        var (stop, resume) = Chance(60)
            ? (new JsonArray("cmd", "SetRefreshMode", "Paused"), new JsonArray("cmd", "SetRefreshMode", Pick("Auto", "Seconds30", "Minutes5")))
            : (new JsonArray("cmd", "SetOverride", repo, true, false), new JsonArray("cmd", "SetOverride", repo, false, Chance(50)));
        _steps.Add(stop);
        Advance(Pick(5 * Second, 7 * Minute), 0);
        if (Chance(40))
        {
            _steps.Add(new JsonArray("cmd", Pick("RefreshAll", "CliRefresh")));
        }

        _steps.Add(resume);
        Advance(Pick(40 * Second, 12 * Minute), 0);
        if (Chance(60))
        {
            _steps.Add(new JsonArray("unrule", tag));
        }

        Advance(Hour + Pick(-1, 0, 90) * Second, 0);
    }

    /// <summary>清單抓到一半時暫停；恢復之後要從頭抓一輪。</summary>
    private void PauseInTheMiddleOfTheList()
    {
        _steps.Add(new JsonArray("rule", new JsonObject
        {
            ["u"] = Chance(60) ? "/user/repos?affiliation=owner,organization_member&per_page" : "affiliation=collaborator&per_page",
            ["n"] = 1,
            ["skip"] = _random.Next(3),
            ["do"] = new JsonArray(new JsonArray("cmd", "SetRefreshMode", "Paused")),
        }));
        _steps.Add(new JsonArray("cmd", "RepoManagerOpened"));
        Advance(Pick(2 * Second, 3 * Minute), 0);
        _steps.Add(new JsonArray("cmd", Chance(50) ? "RepoManagerOpened" : "RefreshAll"));
        Advance(Pick(2 * Second, 40 * Second), 0);
        _steps.Add(new JsonArray("cmd", "SetRefreshMode", Pick("Auto", "Minute1")));
        Advance(Pick(3 * Minute, Hour + Minute), 0);
    }

    /// <summary>repo 的端點 404，而確認用的完整清單又抓不到。</summary>
    private void MissingWhileTheListFails()
    {
        var tag = "gone" + (++_nextTag).ToString(CultureInfo.InvariantCulture);
        var runs = new JsonObject { ["tag"] = tag, ["u"] = Pick("/actions/runs?per_page=30", "/actions/workflows?") };
        Fail(runs, 404, "Not Found");
        var list = new JsonObject { ["tag"] = tag + "list", ["u"] = "/user/repos?affiliation=owner,organization_member&per_page", ["skip"] = _random.Next(3), ["n"] = _random.Next(1, 4) };
        if (Chance(50))
        {
            Fail(list, Pick(500, 403), "Server Error");
        }
        else
        {
            list["delay"] = Pick(4700, 23_000);
        }

        _steps.Add(new JsonArray("rule", runs));
        _steps.Add(new JsonArray("rule", list));
        foreach (var length in (int[])[2 * Second, 6 * Minute, Hour, 3 * Second, 6 * Minute])
        {
            _steps.Add(new JsonArray("cmd", "RefreshAll"));
            Advance(length, 0);
        }

        _steps.Add(new JsonArray("unrule", tag));
        Advance(Hour + 5 * Second, 0);
    }

    /// <summary>第二次 404 的當下暫停：確認用的完整清單移出排程，過了重試的時間按 F5 也不重送那個端點。</summary>
    private void MissingWhilePaused()
    {
        var tag = "lost" + (++_nextTag).ToString(CultureInfo.InvariantCulture);
        var target = PlainRepo().Json.Text("name") + Pick("/actions/runs?per_page=30", "/actions/workflows?");
        var pause = new JsonObject { ["tag"] = tag, ["u"] = target, ["n"] = 1, ["skip"] = 1, ["do"] = new JsonArray(new JsonArray("cmd", "SetRefreshMode", "Paused")) };
        var missing = new JsonObject { ["tag"] = tag, ["u"] = target };
        Fail(missing, 404, "Not Found");
        _steps.Add(new JsonArray("cmd", "SetRefreshMode", "Minutes5"));
        _steps.Add(new JsonArray("rule", pause));
        _steps.Add(new JsonArray("rule", missing));
        _steps.Add(new JsonArray("cmd", "RefreshAll"));
        Advance(Hour + Pick(30, 700) * Second, 0);
        if (Chance(50))
        {
            _steps.Add(new JsonArray("cmd", "RefreshAll"));
        }

        Advance(Hour + Pick(-40, 1, 1) * Second, 0);
        _steps.Add(new JsonArray("cmd", "RefreshAll"));
        Advance(Pick(3 * Second, Minute), 0);
        _steps.Add(new JsonArray("unrule", tag));
        _steps.Add(new JsonArray("cmd", "SetRefreshMode", Pick("Auto", "Minute1")));
        Advance(5 * Minute, 0);
    }

    /// <summary>打開協作 repo、清單還沒抓到就換了帳號：之後才看到的 repo 以較晚的那個操作為界線。</summary>
    private void TwoBaselines()
    {
        var tag = "listb" + (++_nextTag).ToString(CultureInfo.InvariantCulture);
        var rule = new JsonObject { ["tag"] = tag, ["u"] = "affiliation=collaborator" };
        Fail(rule, 500, "Server Error");
        _steps.Add(new JsonArray("rule", rule));
        _steps.Add(new JsonArray("world", "user", "B", new JsonArray(OtherId, "bob")));
        var operations = new List<Action>
        {
            () => _steps.Add(new JsonArray("batch", new JsonArray("settings", new JsonObject { ["collab"] = false }), new JsonArray("cmd", "TimeZoneChanged"))),
            () => _steps.Add(new JsonArray("settings", new JsonObject { ["collab"] = true })),
            () => _steps.Add(new JsonArray("batch", new JsonArray("tokens", new JsonArray(new JsonObject { ["t"] = "B" })), new JsonArray("cmd", "RecheckAuth"))),
        };
        if (Chance(50))
        {
            // 先換帳號再打開。
            operations = [operations[0], operations[2], operations[1]];
        }

        foreach (var operation in operations)
        {
            operation();
            Advance(Pick(3 * Second, 20 * Second, 50 * Second), 0);
        }

        AppearWithFailure();
        _steps.Add(new JsonArray("unrule", tag));
        _steps.Add(new JsonArray("cmd", Pick("RefreshAll", "RepoManagerOpened")));
        Advance(Pick(40 * Second, 12 * Minute), 0);
    }

    /// <summary>未登入時按重新檢查，拿到同一把 token：只驗證一次，不會一直試。</summary>
    private void VerifyOnce()
    {
        _steps.Add(new JsonArray("tokens", new JsonArray(new JsonObject { ["t"] = "A" })));
        _steps.Add(new JsonArray("world", "bad", "A", true));
        _steps.Add(new JsonArray("cmd", "RefreshAll"));
        Advance(Pick(2 * Second, Minute), 0);
        var rule = new JsonObject { ["tag"] = "verify", ["u"] = "/user", ["n"] = _random.Next(1, 4) };
        if (Chance(50))
        {
            Fail(rule, 500, "Server Error");
        }
        else
        {
            rule["then"] = "net";
        }

        _steps.Add(new JsonArray("rule", rule));
        _steps.Add(new JsonArray("world", "bad", "A", Chance(50)));
        _steps.Add(new JsonArray("cmd", "RecheckAuth"));
        Advance(Pick(50 * Second, 4 * Minute), 0);
        if (Chance(50))
        {
            _steps.Add(new JsonArray("cmd", "RecheckAuth"));
        }

        Advance(11 * Minute, 0);
    }

    /// <summary>一分鐘的最後一個名額收到 401：換到新 token 也不能馬上重送。</summary>
    private void RejectedAtTheLimit()
    {
        const int Window = 60;
        var rule = new JsonObject { ["tag"] = "limit", ["skip"] = Window - 1 - _random.Next(2), ["n"] = _random.Next(1, 4) };
        Fail(rule, 401, "Bad credentials");
        Advance(Minute + 13, 0);
        _steps.Add(new JsonArray("tokens", new JsonArray(new JsonObject { ["t"] = Pick("B", "C") })));
        _steps.Add(new JsonArray("rule", rule));
        foreach (var _ in Enumerable.Range(0, 35))
        {
            _steps.Add(new JsonArray("cmd", "RefreshAll"));
        }

        Advance(Pick(58 * Second, 65 * Second), 0);
        Advance(3 * Minute, 0);
    }

    /// <summary>換成別的帳號，之後清單上又多了 repo。</summary>
    private void SwitchAccount()
    {
        _steps.Add(new JsonArray("world", "user", "B", new JsonArray(OtherId, "bob")));
        _steps.Add(new JsonArray("tokens", new JsonArray(new JsonObject { ["t"] = "B" })));
        _steps.Add(new JsonArray("cmd", "RecheckAuth"));
        Advance(Pick(2 * Second, 90 * Second), 0);
        AppearWithFailure();
        Advance(Pick(40 * Second, Hour + Minute), 0);
        AppearWithFailure();
        _steps.Add(new JsonArray("cmd", "RepoManagerOpened"));
        Advance(2 * Minute, 0);
    }

    /// <summary>新的 repo，上面有剛失敗的 run：要不要通知看它的時間界線。</summary>
    private void AppearWithFailure()
    {
        var repo = NewRepo(2200 + _repos.Count);
        repo.Later = true;
        repo.Json["list"] = Pick("A", "B", "AB");
        repo.Json["push"] = _now / Second - 5;
        repo.Json.Remove("archived");
        repo.Json.Remove("disabled");
        var run = NewRun(repo, _now / Second - Pick(1, 30, 200), fresh: true);
        run["st"] = "completed";
        run["con"] = "failure";
        run["ev"] = "push";
        run["br"] = "main";
        run["up"] = _now / Second - Pick(0, 1, 20);
        repo.Json.List("runs").Insert(0, run);
        _repos.Add(repo);
        _steps.Add(new JsonArray("world", "repo", repo.Json.DeepClone()));
    }

    /// <summary>打開協作 repo 之後資料庫重建，清單才抓到它們。</summary>
    private void RebuildWithCollaborators()
    {
        _steps.Add(new JsonArray("settings", new JsonObject { ["collab"] = false }));
        Advance(Pick(3 * Second, 50 * Second), 0);
        AppearWithFailure();
        var order = new List<JsonArray>
        {
            new("settings", new JsonObject { ["collab"] = true }),
            new("corrupt", Pick("runs", "repos", "http_cache", "workflows")),
            new("cmd", "RefreshAll"),
        };
        foreach (var step in order.OrderBy(_ => _random.Next()).ToList())
        {
            _steps.Add(step);
            if (Chance(50))
            {
                Advance(Pick(100, 3 * Second, 40 * Second), 0);
            }
        }

        AppearWithFailure();
        Advance(Pick(40 * Second, 6 * Minute), 0);
        Advance(Hour + 10 * Second, 0);
    }

    /// <summary>功能分支早就失敗了（不在第 1 頁），之後才開 PR：補抓看到的舊結果不通知。</summary>
    private void LatePullRequest()
    {
        var repo = Pick(_repos.ToArray());
        foreach (var name in (string[])["push", Pick("push", "pull_request", "workflow_dispatch")])
        {
            var run = NewRun(repo, _now / Second, fresh: true);
            run["st"] = "completed";
            run["con"] = "failure";
            run["ev"] = name;
            run["br"] = "feature/late";
            run["sha"] = "eeee555";
            run["up"] = _now / Second + 1;
            run["old"] = true;
            run.Remove("head");
            _steps.Add(new JsonArray("world", "runEnd", repo.Id, run));
        }

        Advance(Pick(3 * Second, 70 * Second), 0);
        var rule = new JsonObject { ["tag"] = "seed", ["u"] = "head_sha=", ["n"] = _random.Next(0, 3) };
        Misbehave(rule);
        _steps.Add(new JsonArray("rule", rule));
        _steps.Add(new JsonArray("world", "pr", repo.Id, new JsonArray(new JsonObject { ["n"] = 31, ["ref"] = "feature/late", ["sha"] = "eeee555" })));
        _steps.Add(new JsonArray("cmd", "RefreshAll"));
        Advance(Pick(3 * Second, 2 * Minute), 0);
        if (Chance(50))
        {
            _steps.Add(new JsonArray("cmd", "SetOverride", repo.Id, true, false));
            _steps.Add(new JsonArray("cmd", "SetOverride", repo.Id, false, true));
        }

        Advance(Pick(3 * Second, 12 * Minute), 0);
        _steps.Add(new JsonArray("unrule", "seed"));
        Advance(6 * Minute, 0);
    }

    /// <summary>PR 的補抓剛排入就被移出排程，之後才排回去：在第一次排入之後完成的失敗照樣通知。</summary>
    private void SeedPutBack()
    {
        var repo = PlainRepo();
        var run = NewRun(repo, _now / Second, fresh: true);
        run["st"] = "in_progress";
        run["ev"] = Pick("push", "push", "workflow_dispatch");
        run["br"] = "feature/late";
        run["sha"] = "eeee555";
        run["old"] = true;
        run.Remove("head");
        _steps.Add(new JsonArray("world", "runEnd", repo.Id, run));
        _steps.Add(new JsonArray("world", "pr", repo.Id, new JsonArray(new JsonObject { ["n"] = 31, ["ref"] = "feature/late", ["sha"] = "eeee555" })));
        var (stop, resume) = Chance(50)
            ? (new JsonArray("cmd", "SetRefreshMode", "Paused"), new JsonArray("cmd", "SetRefreshMode", "Auto"))
            : (new JsonArray("cmd", "SetOverride", repo.Id, true, false), new JsonArray("cmd", "SetOverride", repo.Id, false, false));
        _steps.Add(new JsonArray("rule", new JsonObject { ["u"] = repo.Json.Text("name") + "/pulls?", ["n"] = 1, ["do"] = new JsonArray(stop) }));
        _steps.Add(new JsonArray("cmd", "RefreshAll"));
        Advance(Pick(3 * Second, 40 * Second), 0);
        _steps.Add(new JsonArray("world", "set", repo.Id, run.Long("id"), new JsonObject { ["st"] = "completed", ["con"] = "failure" }));
        Advance(Pick(3 * Second, 6 * Minute), 0);
        _steps.Add(resume);
        Advance(Pick(10 * Second, 6 * Minute), 0);
    }

    /// <summary>同一刻刷新很多次，直到一分鐘的額度用完；之後的使用者操作要排隊。</summary>
    private void FillWindow()
    {
        foreach (var _ in Enumerable.Range(0, Pick(6, 15, 30)))
        {
            _steps.Add(new JsonArray("cmd", "RefreshAll"));
        }

        foreach (var _ in Enumerable.Range(0, _random.Next(1, 4)))
        {
            if (Chance(50))
            {
                Write(wait: false);
            }
            else
            {
                UserAction();
            }
        }

        Advance(Pick(700, 14 * Second, 16 * Second, 40 * Second), 0);
        if (Chance(40))
        {
            _steps.Add(Pick(new JsonArray("cancelUsers"), new JsonArray("settings", new JsonObject { ["lang"] = "English" }), new JsonArray("restart", 0)));
        }

        Advance(Pick(30 * Second, 70 * Second), Chance(50) ? Second : 0);
    }

    /// <summary>取消受理了但是 run 沒有停：5 分鐘後才可以強制取消。</summary>
    private void CancelStuck()
    {
        var (repo, run) = AnyRun(state => state.Pending);
        if (run is null)
        {
            return;
        }

        var attempt = run.At(_now).Attempt;
        if (Chance(80))
        {
            _steps.Add(new JsonArray("world", "effects", "cancel", new JsonArray()));
        }

        _steps.Add(new JsonArray("write", "Cancel", repo.Id, run.Id, attempt));
        Advance(Pick(2 * Second, 100 * Second), 0);
        if (Chance(50))
        {
            _steps.Add(new JsonArray("cmd", "SetLocked", Chance(70)));
        }

        _steps.Add(new JsonArray("write", "ForceCancel", repo.Id, run.Id, attempt));
        Advance(Pick(3 * Minute, 5 * Minute, 5 * Minute + 1, 9 * Minute), 0);
        _steps.Add(new JsonArray("write", "ForceCancel", repo.Id, run.Id, attempt));
        Advance(Pick(700, 20 * Second, 6 * Minute), 0);
        _steps.Add(new JsonArray("write", Pick("Cancel", "ForceCancel"), repo.Id, run.Id, attempt));
    }

    /// <summary>前一個操作卡住超過排隊的上限，後面的寫入等不到名額。</summary>
    private void QueueTooLong()
    {
        var tag = "stuck" + (++_nextTag).ToString(CultureInfo.InvariantCulture);
        _steps.Add(new JsonArray("rule", new JsonObject { ["tag"] = tag, ["u"] = "/user", ["n"] = 1, ["delay"] = Pick(17_300, 26_100) }));
        _steps.Add(new JsonArray("check"));
        var (repo, run) = AnyRun(state => state.Pending || state.Conclusion is "failure");
        if (run is not null)
        {
            _steps.Add(new JsonArray("write", run.At(_now).Pending ? "Cancel" : "RerunAll", repo.Id, run.Id, run.At(_now).Attempt, "together"));
        }

        Advance(Pick(14_999, 15 * Second, 16 * Second), 0);
        Advance(Minute, Chance(30) ? Second : 0);
        _steps.Add(new JsonArray("unrule", tag));
    }

    /// <summary>請求還在路上時，操作被取消、程式結束、token 換掉或 repo 不見。</summary>
    private void Interrupt()
    {
        var tag = "slow" + (++_nextTag).ToString(CultureInfo.InvariantCulture);
        _steps.Add(new JsonArray("rule", new JsonObject
        {
            ["tag"] = tag,
            ["u"] = Pick("/jobs", "/logs", "/rerun", "/cancel", "/user", "/actions/"),
            ["n"] = _random.Next(1, 4),
            ["delay"] = Pick(1500, 6200, 17_300, 45_000),
        }));
        foreach (var _ in Enumerable.Range(0, _random.Next(1, 4)))
        {
            if (Chance(_theme == Theme.Writes ? 80 : 20))
            {
                Write(wait: false);
            }
            else
            {
                UserAction();
            }
        }

        Advance(Pick(1, 700, 2100, 8 * Second), 0);
        switch (_random.Next(8))
        {
            case 0:
                _steps.Add(new JsonArray("cancelUsers"));
                break;
            case 1:
                Restart();
                break;
            case 2:
                ChangeTokens();
                break;
            case 3:
                ServerNow();
                break;
            case 4:
                Damage();
                break;
            case 5:
                _steps.Add(new JsonArray("jump", 40 * Minute));
                _now += 40 * Minute;
                break;
            default:
                _steps.Add(Command());
                break;
        }

        Advance(Pick(5 * Second, 31 * Second, 2 * Minute), Chance(30) ? Second : 0);
        _steps.Add(new JsonArray("unrule", tag));
    }

    /// <summary>短時間內很多結果：合併成一則、超過的只寫還有幾筆。</summary>
    private void ManyResults()
    {
        var lockFirst = Chance(50);
        if (lockFirst)
        {
            _steps.Add(new JsonArray("cmd", "SetLocked", true));
        }

        foreach (var repo in _repos)
        {
            foreach (var _ in Enumerable.Range(0, _random.Next(1, 5)))
            {
                var run = NewRun(repo, _now / Second, fresh: true);
                run["st"] = "completed";
                run["con"] = Chance(60) ? "failure" : "success";
                run["br"] = Pick("main", "main", "feature/x");
                run["ev"] = "push";
                _steps.Add(new JsonArray("world", "run", repo.Id, run));
            }

            _steps.Add(new JsonArray("world", "repoSet", repo.Id, new JsonObject { ["push"] = _now / Second }));
        }

        _steps.Add(new JsonArray("cmd", "RefreshAll"));
        Advance(Pick(1999, 2 * Second, 2001, 40 * Second), 0);
        if (lockFirst)
        {
            _steps.Add(new JsonArray("cmd", "SetLocked", false));
        }

        Advance(Pick(3 * Second, 10 * Minute), Chance(50) ? Second : 0);
        if (Chance(40))
        {
            _steps.Add(new JsonArray("cmd", "ToastDismissed"));
        }
    }

    private void Special()
    {
        switch (_theme)
        {
            case Theme.Writes:
                Write();
                break;
            case Theme.UserActions:
                UserAction();
                break;
            case Theme.Database:
                Damage();
                break;
            case Theme.Clock:
                Clock();
                break;
            case Theme.Tokens:
                ChangeTokens();
                break;
            case Theme.Network:
                _steps.Add(Chance(70) ? new JsonArray("net", Chance(50)) : new JsonArray("cmd", "NetworkAvailable"));
                break;
            case Theme.Notifications:
                _steps.Add(Pick(new JsonArray("cmd", "SetLocked", Chance(60)), new JsonArray("cmd", "ToastDismissed"), Watch()));
                break;
            case Theme.Updates:
                _steps.Add(Chance(50) ? new JsonArray("world", "release", Release()) : new JsonArray("settings", new JsonObject { ["updates"] = Chance(60) }));
                break;
            default:
                _steps.Add(new JsonArray("settings", new JsonObject { [Pick("forks", "collab")] = Chance(50) }));
                break;
        }
    }

    private JsonArray Command()
    {
        switch (_random.Next(17))
        {
            case <= 2:
                return new JsonArray("cmd", "RefreshAll");
            case 3:
            case 4:
                return new JsonArray("cmd", "SetLocked", Chance(55));
            case 5:
                return new JsonArray("cmd", Pick("Suspend", "Resume", "Resume"));
            case 6:
                return new JsonArray("cmd", "NetworkAvailable");
            case 7:
            case 8:
                return new JsonArray("cmd", "SetRefreshMode", Pick("Auto", "Auto", "Seconds30", "Minute1", "Minutes5", "Paused", "Paused"));
            case 9:
            case 10:
                return new JsonArray("cmd", "SetOverride", Pick(_repos.ToArray()).Id, Chance(35), Chance(45));
            case 11:
                return Watch();
            case 12:
                return new JsonArray("cmd", "RecheckAuth");
            case 13:
                return new JsonArray("cmd", Pick("TimeZoneChanged", "ToastDismissed"));
            case 14:
                return new JsonArray("cmd", "RepoManagerOpened");
            case 15:
                return new JsonArray("cmd", "CliRefresh");
            default:
                return new JsonArray("settings", Pick(
                    new JsonObject { ["lang"] = Pick("TraditionalChinese", "English") },
                    new JsonObject { ["mode"] = Pick("Auto", "Seconds30", "Minutes5", "Paused") },
                    new JsonObject { ["forks"] = Chance(50) },
                    new JsonObject { ["collab"] = Chance(50) },
                    new JsonObject { ["writes"] = Chance(70) },
                    new JsonObject { ["auth"] = Pick("GhCli", "Pat") },
                    new JsonObject { ["ignoreEnv"] = Chance(50) },
                    new JsonObject { ["updates"] = Chance(70) },
                    new JsonObject { ["notifyFailure"] = Chance(50), ["notifyMine"] = Chance(50), ["successSeconds"] = 9 }));
        }
    }

    private JsonArray Watch() => new("cmd", "SetWatched", AnyRun().Run?.Id ?? 1, Chance(80));

    /// <param name="fits">先找符合的；一筆都沒有時隨便挑。</param>
    private (RepoPlan Repo, RunPlan? Run) AnyRun(Func<RunMoment, bool>? fits = null)
    {
        var all = _repos.SelectMany(repo => repo.Runs.Select(run => (Repo: repo, Run: run))).ToArray();
        var fitting = fits is null ? all : all.Where(item => item.Repo.Plain && !item.Run.Old && fits(item.Run.At(_now))).ToArray();
        var from = fitting.Length > 0 ? fitting : all;
        return from.Length > 0 ? Pick(from) : (_repos[0], null);
    }

    private void Write(bool wait = true)
    {
        // 大多挑做得到的動作，偶爾故意不合。
        var action = Pick("RerunFailedJobs", "RerunAll", "RerunAll", "Cancel", "Cancel", "ForceCancel");
        var (repo, run) = Chance(20)
            ? AnyRun()
            : AnyRun(state => action switch
            {
                "RerunFailedJobs" => state.Conclusion is "failure" or "timed_out",
                "RerunAll" => !state.Pending,
                _ => state.Pending,
            });
        if (run is null)
        {
            return;
        }

        var attempt = run.At(_now).Attempt;
        _steps.Add(new JsonArray("write", action, repo.Id, run.Id, Chance(93) ? attempt : attempt + 1));
        if (Chance(15))
        {
            // 同一筆馬上再按一次，或馬上取消。
            _steps.Add(Chance(50) ? new JsonArray("write", "Cancel", repo.Id, run.Id, attempt, "together") : new JsonArray("cancelUsers"));
        }

        if (wait && Chance(60))
        {
            Run();
        }
    }

    private void UserAction()
    {
        var (repo, run) = Chance(20) ? AnyRun() : AnyRun(state => state.Conclusion is "failure" or "timed_out");
        _steps.Add(Chance(60) && run is not null ? new JsonArray("copy", repo.Id, run.Id) : new JsonArray("check"));
        if (Chance(15))
        {
            _steps.Add(new JsonArray("cancelUsers"));
        }
    }

    private void Restart()
    {
        // 結束之前剛做的選擇還在佇列裡。
        if (Chance(30))
        {
            _steps.Add(new JsonArray("batch", Watch(), new JsonArray("cmd", "SetOverride", Pick(_repos.ToArray()).Id, Chance(30), Chance(50))));
        }

        var gap = Pick(0, 0, 5 * Second, 20 * Minute, 5 * Hour);
        _steps.Add(new JsonArray("restart", gap));
        _now += gap;
    }

    private void Clock()
    {
        switch (_random.Next(8))
        {
            case 0:
            case 1:
                var jump = Pick(40 * Second, 3 * Minute, 2 * Hour, 26 * Hour, 4 * Day);
                _steps.Add(new JsonArray("jump", jump));
                _now += jump;
                if (Chance(70))
                {
                    _steps.Add(new JsonArray("tick"));
                }

                break;
            case 2:
            case 3:
                _steps.Add(new JsonArray("wall", Pick<long>(-2 * Hour, -30 * Second, 45 * Second, 3 * Hour, -3 * Day, 35L * Day)));
                break;
            case 4:
                var asleep = Pick(50 * Second, 10 * Minute, 8 * Hour);
                _steps.Add(new JsonArray("mono", asleep));
                _now += asleep;
                break;
            case 5:
                _steps.Add(new JsonArray("batch", new JsonArray("zone", Pick(0, 540, -300, 345)), new JsonArray("cmd", "TimeZoneChanged")));
                break;
            case 6:
                // 真的睡眠：先收到通知，單調時鐘照走，醒來再收到通知。
                var night = Pick(10 * Minute, 9 * Hour);
                _steps.Add(new JsonArray("cmd", "Suspend"));
                _steps.Add(new JsonArray("jump", night));
                _steps.Add(new JsonArray("cmd", "Resume"));
                _now += night;
                break;
            default:
                _steps.Add(new JsonArray("tick"));
                break;
        }
    }

    private void Damage()
    {
        switch (_random.Next(10))
        {
            case <= 4:
                _steps.Add(new JsonArray("corrupt", Pick("repos", "runs", "http_cache", "status_snapshot", "workflows", "run_attempts", "pull_requests", "repo_overrides", "notified", "account", "watched_runs", "pending_reruns")));
                break;
            case 5:
                _steps.Add(new JsonArray("garbage"));
                break;
            case 6:
                _steps.Add(_held ? new JsonArray("release") : new JsonArray("hold"));
                _held = !_held;
                break;
            case 7:
                _steps.Add(new JsonArray("sql", Pick("DELETE FROM runs;", "DELETE FROM http_cache;", "DELETE FROM workflows;", "UPDATE runs SET created_at = 'bad' WHERE run_id = 9001;", "DELETE FROM repos;")));
                break;
            default:
                Restart();
                break;
        }
    }

    private void ChangeTokens()
    {
        switch (_random.Next(5))
        {
            case 0:
            case 1:
                _steps.Add(new JsonArray("world", "bad", Pick("A", "A", "B", "C"), Chance(65)));
                break;
            case 2:
                _steps.Add(new JsonArray("tokens", new JsonArray([.. Enumerable.Range(0, _random.Next(1, 4)).Select(_ => (JsonNode)Token())])));
                break;
            case 3:
                _steps.Add(new JsonArray("cmd", "RecheckAuth"));
                break;
            default:
                _steps.Add(new JsonArray("world", "scopes", "A", Pick("repo", "read:org", null)));
                break;
        }
    }

    /// <summary>伺服器上的事剛好在這一步發生。</summary>
    private void ServerNow()
    {
        var before = _events.Count;
        var (repo, run) = AnyRun();
        if (run is not null && Chance(40))
        {
            Finish(repo, run.Id, _now);
        }
        else if (Chance(50))
        {
            Push(repo, _now);
        }
        else
        {
            ChangeRepo(repo, _now);
        }

        // 只有「現在」的改變寫成步驟，之後的留在時間表上。
        for (var index = _events.Count - 1; index >= before; index--)
        {
            if (_events[index].Long("t") == _now)
            {
                var ops = _events[index].List("do");
                _events.RemoveAt(index);
                foreach (var op in ops)
                {
                    _steps.Add(new JsonArray([(JsonNode)"world", .. op!.AsArray().Select(item => item?.DeepClone())]));
                }
            }
        }
    }

    // ── 小工具 ────────────────────────────────────────────────────

    /// <summary>零頭是奇怪的毫秒數，伺服器的事才不會剛好和引擎的計時器同一刻。</summary>
    private long When(long horizon) => _random.NextInt64(1, horizon);

    private void Event(long at, params JsonNode?[] op) => _events.Add(new JsonObject { ["t"] = at, ["do"] = new JsonArray(new JsonArray(op)) });

    private static JsonObject Child(JsonObject node, string name)
    {
        if (node[name] is not JsonObject child)
        {
            child = [];
            node[name] = child;
        }

        return child;
    }

    private bool Chance(int percent) => _random.Next(100) < percent;

    private T Pick<T>(params T[] values) => values[_random.Next(values.Length)];

    /// <summary>計畫中某一刻的樣子；寫入造成的改變不算在內。</summary>
    private sealed record RunMoment(long Since, string? Status, string? Conclusion, int Attempt)
    {
        public bool Pending => Status != "completed";
    }

    private sealed class RunPlan(long id)
    {
        private readonly List<RunMoment> _moments = [];

        public long Id { get; } = id;

        /// <summary>不在第 1 頁。</summary>
        public bool Old { get; set; }

        public void Change(long at, string? status, string? conclusion, int attempt) => _moments.Add(new RunMoment(at, status, conclusion, attempt));

        public RunMoment At(long now) => _moments.Where(moment => moment.Since <= now).OrderBy(moment => moment.Since).LastOrDefault() ?? _moments[0];
    }

    private sealed class RepoPlan(long id, JsonObject json)
    {
        public long Id { get; } = id;

        public JsonObject Json { get; } = json;

        /// <summary>會被監看、有寫入權。</summary>
        public bool Plain =>
            !Later && Workflows.Count > 0 && (Json.Text("list") ?? "A").Contains('A', StringComparison.Ordinal) && Json.Flag("perm", fallback: true)
            && !Json.Flag("fork") && !Json.Flag("archived") && !Json.Flag("disabled") && Json.Long("push", long.MinValue) > -89 * 86400;

        /// <summary>不在一開始的世界裡，由事件加進來。</summary>
        public bool Later { get; set; }

        public List<long> Workflows { get; } = [];

        public List<RunPlan> Runs { get; } = [];
    }
}
