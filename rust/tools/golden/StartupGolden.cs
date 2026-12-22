using IsItGreenYet.App.Services;

namespace IsItGreenYet.Golden;

/// <summary>開機自動啟動的登錄檔值（App 的 <c>StartupManager</c>）：解讀、切路徑、判斷 exe 還在不在。</summary>
internal sealed class StartupValuesGolden : IGolden
{
    // 每一台 Windows 都有的檔案與資料夾，以及不會有的。
    private static readonly string[] Paths =
    [
        @"C:\Windows\explorer.exe", @"C:\Windows\System32\cmd.exe", @"c:/windows/explorer.exe", @"C:\Windows\.\System32\..\explorer.exe",
        @"C:\Windows", @"C:\Windows\explorer.exe\", @"C:\Windows\explorer.exe ", @"C:\Windows\explorer.exe.",
        @"C:\no-such-folder-7f3a\app.exe", @"C:\Program Files\no such app\應用程式.exe", @"C:\Windows\no-such-program-7f3a.exe",
        @"C:explorer.exe", @"explorer.exe", @"\Windows\explorer.exe", @"/Windows/explorer.exe", @"..\explorer.exe", "C:", @"C:\", "C", "",
        @"\\?\C:\Windows\explorer.exe", @"\\?\C:\no-such.exe", @"\??\C:\no-such.exe", @"\\.\C:\no-such.exe",
        @"1:\no-such.exe", @"é:\no-such.exe", "C:\\a|b.exe", "C:\\a\0b.exe", "C:\\測試😀.exe", @"C:\%SystemRoot%\explorer.exe",
    ];

    // --tray 前後的空白種類、大小寫、位置，以及看起來像但不是的。
    private static readonly string[] Tails =
    [
        "", " --tray", "--tray", "\t--TRAY\t", " --Tray --other", " --other --tray", " --trayed", " -tray", " \"--tray\"", " --tray\"",
        "\u3000--tray", "\u00A0--tray", "\u200B--tray", "\u2028--tray", "\u0085--tray", " --tr\u0430y", " --\u017Ftray", " x--tray y",
    ];

    private static readonly string?[] Special =
    [
        null, "", " ", "\u3000\u00A0", "\0", "--tray", " --tray ", "\"", "\"\"", "\"\" --tray", "\"--tray", "\" --tray\"", "\" --tray\" --tray",
        "C:\\Program Files\\App\\app.exe --tray", "C:\\app.exe", "app.exe\u3000--tray", "'C:\\app.exe' --tray", "\u201CC:\\app.exe\u201D --tray",
        "  \"C:\\Windows\\explorer.exe\" --tray  ", "\u3000\"C:\\no-such-folder\\a.exe\" --tray", "\uFEFF\"C:\\no-such-folder\\a.exe\" --tray",
    ];

    public string Name => "startup_values";

    public IEnumerable<object> Lines() =>
        Special
            .Concat(from path in Paths from tail in Tails select $"\"{path}\"{tail}")
            .Concat(Paths.Select(path => path + " --tray"))
            .Concat(Paths)
            .Select(stored => new
            {
                stored,
                parse = StartupManager.Parse(stored).ToString(),
                evaluate = StartupManager.Evaluate(stored).ToString(),
                missing = StartupManager.PointsToMissingExecutable(stored),
                command = StartupManager.BuildCommand(stored ?? ""),
            });
}
