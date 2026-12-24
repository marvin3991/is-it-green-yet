using IsItGreenYet.Core.Tests.TestSupport;

namespace IsItGreenYet.EngineDiff;

/// <summary>
/// 測試專案的 <see cref="ManualTimeProvider"/> 加上計時器。時間由情境推進，到期的計時器一次只觸發一個（<see cref="FireNext"/>），
/// 等它引起的事都做完才觸發下一個：好幾個同時到期時，先後才固定，也才能和 Rust 版比。
/// 還沒到期的計時器看得到（<see cref="Due"/>）：引擎的迴圈閒下來時，它等的那一個就是「下一次什麼時候醒來」。
/// </summary>
internal sealed class ScenarioClock : TimeProvider
{
    private readonly ManualTimeProvider _time;
    private readonly long _startTimestamp;

    /// <summary>還沒觸發的計時器，依建立的先後。</summary>
    private readonly List<ClockTimer> _timers = [];

    public ScenarioClock(DateTimeOffset utcNow)
    {
        _time = new ManualTimeProvider(utcNow, ManualTimeProvider.Taipei);
        _startTimestamp = _time.GetTimestamp();
        StartUtc = utcNow;
    }

    public DateTimeOffset StartUtc { get; }

    /// <summary>被讀了幾次；兩次之間沒有變，代表沒有人在做事。</summary>
    public long Reads { get; private set; }

    public override TimeZoneInfo LocalTimeZone => _time.LocalTimeZone;

    public override long TimestampFrequency => _time.TimestampFrequency;

    /// <summary>從情境開始經過的單調時間。</summary>
    public TimeSpan Elapsed => TimeSpan.FromTicks(_time.GetTimestamp() - _startTimestamp);

    /// <summary>伺服器的時間：不受這台電腦的牆鐘被調整影響。</summary>
    public DateTimeOffset ServerNow => StartUtc + Elapsed;

    /// <summary>還沒觸發的計時器各在什麼時候到期（從情境開始起算），由早到晚。</summary>
    public IReadOnlyList<TimeSpan> Due => _timers.Select(timer => TimeSpan.FromTicks(timer.DueAt - _startTimestamp)).Order().ToList();

    public override DateTimeOffset GetUtcNow()
    {
        Reads++;
        return _time.GetUtcNow();
    }

    public override long GetTimestamp()
    {
        Reads++;
        return _time.GetTimestamp();
    }

    /// <summary>牆鐘與單調時鐘一起前進；到期的計時器由 <see cref="FireNext"/> 觸發。</summary>
    public void Advance(TimeSpan delta) => _time.Advance(delta);

    /// <summary>只改牆鐘，單調時鐘照舊。</summary>
    public void ShiftWall(TimeSpan delta) => _time.SetUtcNow(_time.GetUtcNow() + delta);

    /// <summary>只推進單調時鐘，牆鐘照舊。</summary>
    public void AdvanceMonotonic(TimeSpan delta) => _time.AdvanceMonotonic(delta);

    public void SetZone(TimeSpan offset) => _time.SetLocalTimeZone(TimeZoneInfo.CreateCustomTimeZone("scenario", offset, "scenario", "scenario"));

    /// <summary>觸發最早到期的那一個；沒有到期的回 false。同時到期時先建立的先。</summary>
    public bool FireNext()
    {
        var now = _time.GetTimestamp();
        if (_timers.Where(timer => timer.DueAt <= now).MinBy(timer => timer.DueAt) is not { } due)
        {
            return false;
        }

        Reads++;
        due.Fire();
        return true;
    }

    public override ITimer CreateTimer(TimerCallback callback, object? state, TimeSpan dueTime, TimeSpan period)
    {
        Reads++;
        var timer = new ClockTimer(this, callback, state);
        timer.Change(dueTime, period);
        return timer;
    }

    private sealed class ClockTimer(ScenarioClock clock, TimerCallback callback, object? state) : ITimer
    {
        private bool _disposed;

        public long DueAt { get; private set; }

        public bool Change(TimeSpan dueTime, TimeSpan period)
        {
            clock._timers.Remove(this);
            if (_disposed)
            {
                return false;
            }

            if (dueTime != Timeout.InfiniteTimeSpan)
            {
                DueAt = clock._time.GetTimestamp() + dueTime.Ticks;
                clock._timers.Add(this);
            }

            return true;
        }

        /// <summary>引擎只用一次性的計時器。</summary>
        public void Fire()
        {
            clock._timers.Remove(this);
            callback(state);
        }

        public void Dispose()
        {
            _disposed = true;
            clock._timers.Remove(this);
        }

        public ValueTask DisposeAsync()
        {
            Dispose();
            return ValueTask.CompletedTask;
        }
    }
}
