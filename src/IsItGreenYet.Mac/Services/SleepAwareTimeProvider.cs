using System.Runtime.InteropServices;

namespace IsItGreenYet.Mac.Services;

/// <summary>
/// 單調時鐘在睡眠時也照走的 <see cref="TimeProvider"/>，和 Windows 相同。.NET 在 macOS 用的 CLOCK_UPTIME_RAW 於睡眠時停住：
/// 監看引擎的限流暫停、退避與定期刷新都用單調時鐘計時，喚醒之後會多等一段睡眠的時間，「tick 隔太久」的喚醒備援也不成立。
/// </summary>
internal sealed partial class SleepAwareTimeProvider : TimeProvider
{
    /// <summary>time.h 的 CLOCK_MONOTONIC_RAW。</summary>
    private const int ClockMonotonicRaw = 4;

    private const long NanosecondsPerSecond = 1_000_000_000;

    public override long TimestampFrequency => NanosecondsPerSecond;

    public override long GetTimestamp() => (long)ReadClock(ClockMonotonicRaw);

    [LibraryImport("/usr/lib/libSystem.dylib", EntryPoint = "clock_gettime_nsec_np")]
    private static partial ulong ReadClock(int clock);
}
