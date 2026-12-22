using System.ComponentModel;

namespace IsItGreenYet.Golden;

/// <summary>
/// Windows 時區在某一刻的時差（Rust 版的 <c>SystemClock::local_offset</c> 用 SystemTimeToTzSpecificLocalTimeEx）。
/// 只用已經過去的年份：未來的規則會隨 Windows Update 改變。
/// </summary>
internal sealed class TimeZoneOffsetsGolden : IGolden
{
    private const int FirstYear = 2005;
    private const int LastYear = 2025;

    // 沒有日光節約、北美（2007 年改過規則）、歐洲、南半球、只差 30 分鐘的日光節約、不是整點的時差、改過基本時差與取消日光節約的。
    private static readonly string[] Zones =
    [
        "Taipei Standard Time", "UTC", "Pacific Standard Time", "Eastern Standard Time", "Newfoundland Standard Time",
        "W. Europe Standard Time", "GMT Standard Time", "AUS Eastern Standard Time", "Lord Howe Standard Time",
        "Nepal Standard Time", "India Standard Time", "Russian Standard Time", "E. South America Standard Time",
        "Turkey Standard Time",
    ];

    public string Name => "time_zone_offsets";

    public IEnumerable<object> Lines()
    {
        foreach (var id in Zones)
        {
            var zone = TimeZoneInfo.FindSystemTimeZoneById(id);

            // 每年的正中間與年底各取一點，再找出每一次轉換，取前後各一秒。
            foreach (var at in Instants(zone))
            {
                yield return new { zone = id, at = at.UtcTicks, minutes = (int)zone.GetUtcOffset(at).TotalMinutes };
            }
        }
    }

    private static IEnumerable<DateTimeOffset> Instants(TimeZoneInfo zone)
    {
        var day = TimeSpan.FromDays(1);
        var previous = new DateTimeOffset(FirstYear, 1, 1, 0, 0, 0, TimeSpan.Zero);
        for (var at = previous + day; at.Year <= LastYear; at += day)
        {
            if (at is { Month: 7, Day: 1 })
            {
                yield return at;
            }

            if (zone.GetUtcOffset(at) != zone.GetUtcOffset(previous))
            {
                var (before, after) = (previous, at);
                while (after - before > TimeSpan.FromSeconds(1))
                {
                    var middle = new DateTimeOffset(before.Ticks + ((after - before) / 2).Ticks, TimeSpan.Zero);
                    middle = middle.AddTicks(-(middle.Ticks % TimeSpan.TicksPerSecond));
                    if (zone.GetUtcOffset(middle) == zone.GetUtcOffset(before))
                    {
                        before = middle;
                    }
                    else
                    {
                        after = middle;
                    }
                }

                yield return before;
                yield return after;
            }

            previous = at;
        }
    }
}

/// <summary>系統沒有說明的錯誤碼（<see cref="Win32Exception"/> 的訊息）。有說明的跟著 Windows 的顯示語言，不能寫成固定的資料。</summary>
internal sealed class UnknownOsErrorsGolden : IGolden
{
    // 0x2FFFFFFF 是 bit 29 的自訂錯誤碼，不會是系統的。
    private static readonly int[] Codes = [0x2FFFFFFF, 0x20000000, 0x20000001, -1, int.MinValue, 987654321, 31415926];

    public string Name => "unknown_os_errors";

    public IEnumerable<object> Lines() =>
        Codes.Select(code => new { code, message = new Win32Exception(code).Message });
}
