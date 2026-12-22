using IsItGreenYet.Core.Models;
using IsItGreenYet.Core.Polling;
using static IsItGreenYet.Golden.LogicSamples;

namespace IsItGreenYet.Golden;

/// <summary>時間運算的捨入與溢位：輪詢間隔的每一步都靠它（time.rs）。</summary>
internal sealed class TimeSpanGolden : IGolden
{
    private static readonly long[] Ticks =
    [
        0, 1, -1, 2, 3, 5, 7, 15, 25, -25, 9_999_999, 10_000_000, 10_000_001, 150_000_000, 600_000_000, -600_000_000, 36_000_000_001,
        9_007_199_254_740_993, long.MaxValue, long.MaxValue - 1, long.MinValue, long.MinValue + 1, 4_611_686_018_427_387_904,
    ];

    private static readonly double[] Factors =
        [0, 1, -1, 0.5, 1.5, 2, 2.5, 8, 30, 1.0 / 3, 0.1, 1e-7, 1e-8, 4.99999e-8, 1e18, -0.5, double.NaN, double.PositiveInfinity, double.Epsilon];

    public string Name => "time_span";

    public IEnumerable<object> Lines()
    {
        foreach (var a in Ticks)
        {
            foreach (var factor in Factors)
            {
                var span = TimeSpan.FromTicks(a);
                yield return new
                {
                    a,
                    factor = Bits(factor),
                    times = OrThrows(() => (span * factor).Ticks),
                    dividedBy = OrThrows(() => (span / factor).Ticks),
                    fromSeconds = OrThrows(() => TimeSpan.FromSeconds(a * factor).Ticks),
                };
            }
        }

        foreach (var a in Ticks)
        {
            var span = TimeSpan.FromTicks(a);
            yield return new
            {
                a,
                seconds = Bits(span.TotalSeconds),
                with = Ticks.Select(b => new[]
                {
                    OrThrows(() => (span + TimeSpan.FromTicks(b)).Ticks), OrThrows(() => (span - TimeSpan.FromTicks(b)).Ticks),
                }),
            };
        }
    }
}

internal sealed class PollingIntervalGolden : IGolden
{
    private static readonly double[] Factors =
        [0, 0.5, 1, 1.0000000001, 2, 2.5, 5, 7.999, 8, 100, -3, double.NaN, double.PositiveInfinity, double.NegativeInfinity, 1.0 / 3 * 7];

    private static readonly double?[] Ratios =
        [null, 0, -0.0, -0.1, 1e-300, 0.01, 0.03125, 0.031249999, 0.05, 0.1, 0.12, 0.125, 0.2, 0.2499999999999999, 0.25, 0.3, 1, double.NaN, double.PositiveInfinity, double.NegativeInfinity];

    private static readonly long[] Intervals =
    [
        1, 3, 10_000_000, 150_000_000, 300_000_000, 300_000_001, 3_000_000_000, 6_000_000_000, 6_000_000_001, 36_000_000_000, 0, -1, long.MinValue,
        long.MaxValue, long.MaxValue / 2, long.MaxValue / 8, long.MaxValue / 8 + 1,
    ];

    private static readonly long[] Quiet =
    [
        0, -1, 1, 9_000_000_000, 9_000_000_014, 9_000_000_015, 9_000_000_016, 9_000_000_045, 12_345_678_901, 36_000_000_000, 89_999_999_985, 90_000_000_000,
        90_000_000_001, 864_000_000_000, -36_000_000_000,
    ];

    public string Name => "polling_interval";

    public IEnumerable<object> Lines()
    {
        var random = new Random(4);
        foreach (var ratio in Ratios)
        {
            yield return new { ratio = ratio is { } value ? Bits(value) : null, stretch = Bits(IntervalPolicy.StretchFactor(ratio)) };
        }

        for (var index = 0; index < 600; index++)
        {
            var mode = random.Chance(0.5) ? RefreshMode.Auto : random.Pick(Enum.GetValues<RefreshMode>());
            var k = random.Pick(Factors);
            var locked = random.Chance(0.3);
            var running = random.Chance(0.3);
            var follows = random.Chance(0.5);
            DateTimeOffset? pushedAt = random.Chance(0.3) ? null : Now.AddTicks(-random.Pick(Quiet));
            var runs = random.Many(3, () => Run with { CreatedAt = Now.AddTicks(-random.Pick(Quiet)), UpdatedAt = Now.AddTicks(-random.Pick(Quiet)) });
            var last = IntervalPolicy.LastActivity(runs, pushedAt);
            var (@base, normal, previous) = (random.Pick(Intervals), random.Pick(Intervals), random.Pick(Intervals));
            yield return new
            {
                mode = mode.ToString(),
                k = Bits(k),
                locked,
                running,
                follows,
                pushedAt = pushedAt?.UtcTicks,
                runs = runs.Select(run => new[] { run.CreatedAt.UtcTicks, run.UpdatedAt.UtcTicks }),
                @base,
                normal,
                previous,
                last = last?.UtcTicks,
                interval = IntervalPolicy.RepoRunsInterval(running, last, Now, mode, k, locked)?.Ticks,
                periodic = OrThrows(() => IntervalPolicy.Periodic(TimeSpan.FromTicks(@base), mode, k, locked, follows)?.Ticks),
                backoff = OrThrows(() => IntervalPolicy.ErrorBackoff(TimeSpan.FromTicks(normal), TimeSpan.FromTicks(previous), k).Ticks),
            };
        }
    }
}

/// <summary>節流器、退避與三個偵測器：同一串操作之後，每一步的狀態都相同。</summary>
internal sealed class PollingSequenceGolden : IGolden
{
    /// <summary>剛好在視窗上、差一個 tick。</summary>
    private static readonly long[] Steps =
        [0, 1, 9_999_999, 10_000_000, 100_000_000, 300_000_000, 599_999_999, 600_000_000, 600_000_001, 1_200_000_000, 2_400_000_000, 9_600_000_000];

    private static readonly long[] Pauses = [0, -1, 1, 100_000_000, 600_000_000, 9_600_000_000, 42_000_000_000];

    public string Name => "polling_sequence";

    public IEnumerable<object> Lines()
    {
        foreach (var priority in Enum.GetValues<RequestPriority>())
        {
            long[] waits = [long.MinValue, -1, 0, 599_999_999, 600_000_000, 1_200_000_000, 1_799_999_999, 2_400_000_000, 3_000_000_000, 3_600_000_000, long.MaxValue];
            yield return new { priority = priority.ToString(), aged = waits.Select(wait => new object[] { wait, RequestThrottle.Aged(priority, TimeSpan.FromTicks(wait)).ToString() }) };
        }

        var random = new Random(5);
        for (var index = 0; index < 90; index++)
        {
            var time = new LogicClock(Now);
            var throttle = new RequestThrottle(time);
            var backoff = new SecondaryBackoff(time);
            var burst = new ForbiddenBurstDetector(time);
            var offline = new OfflineDetector();
            var server = new ServerErrorDetector();
            var steps = new List<object?[]>();
            var count = random.Next(10, 41);
            for (var step = 0; step < count; step++)
            {
                var (name, amount) = random.Next(16) switch
                {
                    <= 4 => ("advance", random.Pick(Steps)),
                    5 or 6 => ("send", (long)random.Pick([1, 1, 5, 30, 59, 60])),
                    7 => ("write", 0L),
                    8 => ("pause", random.Pick(Pauses)),
                    9 => ("clear", 0L),
                    10 or 11 => ("limited", 0L),
                    12 => ("forbidden", (long)random.Next(1, 5)),
                    13 => ("networkError", 0L),
                    14 => ("serverError", 0L),
                    _ => ("ok", 0L),
                };
                object? result = null;
                switch (name)
                {
                    case "advance": time.Advance(TimeSpan.FromTicks(amount)); break;
                    case "send":
                        for (var i = 0; i < amount; i++)
                        {
                            throttle.RecordSent();
                        }

                        break;
                    case "write": throttle.RecordMutativeSent(); break;
                    case "pause": throttle.PauseFor(TimeSpan.FromTicks(amount), $"原因 {step}"); break;
                    case "clear": throttle.ClearPause(); break;
                    case "limited": result = backoff.OnLimited().Ticks; break;
                    case "forbidden": result = burst.Record(amount); break;
                    case "networkError": result = offline.OnNetworkError(); break;
                    case "serverError": server.OnServerError(); break;
                    default:
                        offline.OnSuccess();
                        backoff.OnSuccess();
                        server.OnOtherResponse();
                        break;
                }

                steps.Add(
                [
                    name, amount, result, throttle.TimeUntilAllowed()?.Ticks, throttle.TimeUntilMutativeAllowed()?.Ticks, throttle.PauseRemaining?.Ticks,
                    throttle.PauseReason, throttle.IsPaused, backoff.Level, backoff.Persistent, offline.IsOffline, server.IsActive,
                ]);
            }

            yield return new { steps };
        }
    }
}

/// <summary>牆鐘與單調時鐘一起手動推進；單調時鐘以 tick 為單位。</summary>
internal sealed class LogicClock(DateTimeOffset now, TimeZoneInfo? zone = null) : TimeProvider
{
    private DateTimeOffset _now = now;
    private long _timestamp = TimeSpan.TicksPerDay;

    public override long TimestampFrequency => TimeSpan.TicksPerSecond;

    public override TimeZoneInfo LocalTimeZone { get; } = zone ?? TimeZoneInfo.Utc;

    public override DateTimeOffset GetUtcNow() => _now;

    public override long GetTimestamp() => _timestamp;

    public void Advance(TimeSpan delta)
    {
        _now += delta;
        _timestamp += delta.Ticks;
    }
}
