using System.ComponentModel;
using IsItGreenYet.App.Views;
using IsItGreenYet.Core.Logging;
using IsItGreenYet.Core.Notifications;

namespace IsItGreenYet.Golden;

/// <summary>一連串操作之後提示視窗的狀態：內容、倒數、點擊的結果、error.log。第一行是內容表，之後每一行是一段操作。</summary>
internal sealed class ToastScriptsGolden : IGolden
{
    private const int Scripts = 60;
    private const int StepsPerScript = 30;
    private const string RunUrl = "https://github.com/octo-org/sample-app/actions/runs/";

    private static readonly ToastLine Ok = new("修正登入 · main · by octocat", new Uri(RunUrl + "1"), ToastTone.Failure);

    /// <summary>不可以開的網址：別的主機、http、別的連接埠、別的協定、長得像的主機。</summary>
    private static readonly ToastLine[] Refused =
    [
        new("別的主機", new Uri("https://github.com.evil.example/a"), ToastTone.Success),
        new("沒有加密", new Uri("http://github.com/a"), ToastTone.Success),
        new("連接埠", new Uri("https://github.com:8443/a"), ToastTone.Neutral),
        new("API", new Uri("https://api.github.com/a?token=x"), ToastTone.Neutral),
        new("沒有網址", new Uri("about:blank"), ToastTone.Neutral),
    ];

    /// <summary>停留時間包括上下限、剛好在邊上、負的與很長的；空的「還有 N 筆」；彙總與單筆；含 emoji 的標題。</summary>
    private static readonly ToastContent[] Contents =
    [
        new("失敗：octo-org/sample-app · CI #128", [Ok], null, ToastTone.Failure, TimeSpan.FromSeconds(12), new Uri(RunUrl + "1")),
        new("成功：🚀 部署", [new("測試", new Uri(RunUrl + "2?check=1"), ToastTone.Success)], string.Empty, ToastTone.Success, TimeSpan.FromSeconds(5), new Uri(RunUrl + "2?check=1")),
        new("7 筆執行有變化", [.. Refused, Ok], "還有 1 筆", ToastTone.Failure, TimeSpan.FromSeconds(12), null),
        new("取消", [Ok], null, ToastTone.Neutral, TimeSpan.FromSeconds(1.5), new Uri("http://github.com/b")),
        new("很久", [Ok], " ", ToastTone.Neutral, TimeSpan.FromSeconds(121), null),
        new("負的", [], null, ToastTone.Neutral, TimeSpan.FromSeconds(-3), null),
        new("剛好兩秒", [Ok], null, ToastTone.Success, TimeSpan.FromSeconds(2), null),
        new("剛好兩分鐘", [Ok], null, ToastTone.Failure, TimeSpan.FromSeconds(120), null),
        new("不足一毫秒", [Ok], null, ToastTone.Failure, TimeSpan.FromTicks(20_000_001), new Uri(RunUrl + "3")),
    ];

    /// <summary>行最多的那一則：多出現幾次，每一種網址才都點得到。</summary>
    private const int SummaryContent = 2;

    /// <summary>毫秒：不動、比最短停留短、剛好、超過。</summary>
    private static readonly int[] Advances = [0, 1, 400, 1000, 1999, 2000, 2001, 5000, 11_999, 12_000, 119_999, 200_000];

    public string Name => "toast_scripts";

    public string Crate => "presenter";

    public IEnumerable<object> Lines()
    {
        yield return new
        {
            contents = Contents.Select(content => new
            {
                title = content.Title,
                lines = content.Lines.Select(line => new { text = line.Text, url = UrlOf(line.Url) }),
                more = content.MoreText,
                tone = content.Tone.ToString(),
                ticks = content.Duration.Ticks,
                open = content.OpenUrl is { } url ? UrlOf(url) : null,
            }),
        };

        var random = new Random(20261223);
        for (var script = 0; script < Scripts; script++)
        {
            yield return new { steps = Run(random, shutDownAt: script % 10 == 9 ? StepsPerScript - 5 : -1).ToList() };
        }
    }

    /// <summary>Rust 版沒有 about:blank，用 null 表示。</summary>
    private static string? UrlOf(Uri url) => url.OriginalString == "about:blank" ? null : url.OriginalString;

    private static IEnumerable<object> Run(Random random, int shutDownAt)
    {
        var folder = Directory.CreateTempSubdirectory("iigy-golden-");
        try
        {
            System.Windows.Threading.DispatcherTimer.Started.Clear();
            var time = Fake.Time = new ManualTime(LogicStart, TimeSpan.Zero);
            var log = new LogReader(folder.FullName);
            var events = new List<string>();
            var launchFails = false;
            var toast = new ToastWindow(
                new ErrorLog(folder.FullName, new SecretRedactor(), time),
                () => events.Add("main"),
                url =>
                {
                    events.Add("open:" + url);
                    if (launchFails)
                    {
                        throw new Win32Exception(1155, "沒有關聯");
                    }
                },
                time);
            toast.Dismissed += () => events.Add("dismissed");

            for (var step = 0; step < StepsPerScript; step++)
            {
                launchFails = random.Chance(0.2);
                var (op, value) = step == shutDownAt ? ("shutdown", 0) : NextOperation(random, toast);
                Apply(toast, time, op, value);
                yield return new
                {
                    op,
                    value,
                    fails = launchFails,
                    // 之後才會出現的部分：內容、倒數、事件與記錄。
                    title = toast.IsVisible ? toast.Title : null,
                    more = toast.IsVisible ? toast.More : null,
                    lines = toast.IsVisible ? toast.Lines?.Count : null,
                    tone = toast.IsVisible ? ToneOf(toast) : null,
                    due = toast.DueIn?.Ticks,
                    events = events.ToArray(),
                    log = log.NewEntries(),
                };
                events.Clear();
            }
        }
        finally
        {
            folder.Delete(recursive: true);
        }
    }

    private static readonly DateTimeOffset LogicStart = new(2026, 10, 24, 2, 0, 0, TimeSpan.Zero);

    private static (string Op, int Value) NextOperation(Random random, ToastWindow toast) => random.Next(100) switch
    {
        < 22 => ("present", random.Chance(0.4) ? SummaryContent : random.Next(Contents.Length)),
        < 45 => ("advance", random.Pick(Advances)),
        < 57 => (toast.IsVisible && toast.IsMouseOver ? "leave" : "enter", 0),
        < 60 => ("leave", 0),
        < 74 => ("click", 0),
        < 78 => ("press", 0),
        < 82 => ("release", 0),
        // 偶爾點到不存在的行（內容剛換掉）。
        < 95 => ("line", random.Next((toast.Lines?.Count ?? 0) + 1)),
        < 98 => ("close", 0),
        _ => ("wm_close", 0),
    };

    private static void Apply(ToastWindow toast, ManualTime time, string op, int value)
    {
        switch (op)
        {
            case "present":
                toast.Present(Contents[value]);
                break;
            case "advance":
                time.Advance(TimeSpan.FromMilliseconds(value));
                break;

            // 隱藏的視窗收不到滑鼠事件。
            case "enter" when toast.IsVisible:
                toast.RaiseMouse(over: true);
                break;
            case "leave" when toast.IsVisible:
                toast.RaiseMouse(over: false);
                break;
            case "press" when toast.IsVisible:
                toast.PressFrame();
                break;
            case "release" when toast.IsVisible:
                toast.ReleaseFrame();
                break;
            case "click" when toast.IsVisible:
                toast.PressFrame();
                toast.ReleaseFrame();
                break;
            case "line" when toast.IsVisible:
                toast.ClickLine(value);
                break;
            case "close" when toast.IsVisible:
                toast.ClickClose();
                break;
            case "wm_close":
                toast.Close();
                break;
            case "shutdown":
                toast.Shutdown();
                break;
        }
    }

    private static string? ToneOf(ToastWindow toast) => toast.BorderBrush?.Key switch
    {
        "Brush.Danger" => nameof(ToastTone.Failure),
        "Brush.Accent" => nameof(ToastTone.Success),
        "Brush.Text.Muted" => nameof(ToastTone.Neutral),
        _ => null,
    };
}

/// <summary>提示的位置（100% 縮放），以及標頭圖示挑哪一格。</summary>
internal sealed class ToastPlacementGolden : IGolden
{
    private static readonly int[][] FrameSets = [[16], [16, 20, 24, 32, 40, 48, 64, 256], [48, 32, 16], [24, 16, 24, 32], [12, 14, 14, 8], [256]];

    private static readonly double[] Scales = [1, 1.1, 1.25, 1.5, 1.75, 2, 2.25, 2.5, 3, 3.5, 20];

    public string Name => "toast_placement";

    public string Crate => "presenter";

    public IEnumerable<object> Lines()
    {
        var folder = Directory.CreateTempSubdirectory("iigy-golden-");
        try
        {
            foreach (var frames in FrameSets)
            {
                foreach (var scale in Scales)
                {
                    (Fake.IconFrames, Fake.DpiScale) = (frames, scale);
                    var icon = (System.Windows.Media.Imaging.BitmapFrame?)Create(folder).AppIconSource;
                    yield return new { frames, scale, index = icon?.Index };
                }
            }

            var random = new Random(7);
            for (var index = 0; index < 60; index++)
            {
                var (left, top) = (random.Next(-2000, 200), random.Next(-1500, 200));
                var (right, bottom) = (left + random.Next(100, 4000), top + random.Next(100, 2200));
                Fake.WorkArea = new System.Windows.Rect(left, top, right - left, bottom - top);
                var toast = Create(folder);
                var (width, height) = (random.Next(180, 421), random.Next(60, 400));
                toast.Resize(width, height);
                toast.Present(new ToastContent("t", [], null, ToastTone.Neutral, TimeSpan.FromSeconds(5), null));

                // 顯示中大小變了也要重新對齊。
                height += index % 3;
                toast.Resize(width, height);
                yield return new { work = new[] { left, top, right, bottom }, width, height, x = (int)toast.Left, y = (int)toast.Top };
            }
        }
        finally
        {
            folder.Delete(recursive: true);
        }
    }

    private static ToastWindow Create(DirectoryInfo folder) =>
        new(new ErrorLog(folder.FullName, new SecretRedactor(), TimeProvider.System), () => { }, _ => { }, Fake.Time);
}

/// <summary>讀 error.log 新增的紀錄。</summary>
internal sealed class LogReader(string folder)
{
    private int _seen;

    /// <summary>每一筆是「標題」，訊息（不是例外）另外接上內容；例外有堆疊，Rust 版沒有，不比。</summary>
    public string[] NewEntries()
    {
        var path = Path.Combine(folder, "error.log");
        if (!File.Exists(path))
        {
            return [];
        }

        var entries = File.ReadAllText(path)
            .Split(Environment.NewLine + Environment.NewLine, StringSplitOptions.RemoveEmptyEntries)
            .Where(entry => entry.StartsWith('['))
            .Select(entry =>
            {
                var lines = entry.Split(Environment.NewLine);
                var context = lines[0][(lines[0].IndexOf("] ", StringComparison.Ordinal) + 2)..];
                return context == "開啟連結" ? $"{context}|{lines[1]}" : context;
            })
            .ToArray();
        var added = entries[_seen..];
        _seen = entries.Length;
        return added;
    }
}
