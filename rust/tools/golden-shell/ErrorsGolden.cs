using System.Windows;
using IsItGreenYet.App.Services;

namespace IsItGreenYet.Golden;

/// <summary>未預期錯誤與結束程式：隨機的回報、對話框開著時又出錯、對話框自己失敗、關閉主視窗、登出，依序發生的事要相同。</summary>
internal sealed class ErrorScriptsGolden : IGolden
{
    private const int Scripts = 300;

    public string Name => "error_scripts";

    public string Crate => "presenter";

    public IEnumerable<object> Lines()
    {
        var random = new Random(1213);
        for (var script = 0; script < Scripts; script++)
        {
            yield return Run(random);
        }
    }

    private static object Run(Random random)
    {
        var dispatcher = new System.Windows.Threading.Dispatcher();
        var events = new List<string>();
        var lifetime = new AppLifetime(() => events.Add("quit"));
        var ui = new Ui(events);
        var reporter = new UnhandledErrorReporter(dispatcher, ui, lifetime);
        var steps = new List<object>();
        for (var step = random.Next(3, 12); step > 0; step--)
        {
            var (op, inner) = Next(random, nested: false);
            ui.WhileOpen = () =>
            {
                foreach (var name in inner)
                {
                    Apply(name, reporter, lifetime, dispatcher, events);
                }
            };
            Apply(op, reporter, lifetime, dispatcher, events);
            steps.Add(new { op, inner, events = events.ToArray(), requested = lifetime.IsShutdownRequested });
            events.Clear();
        }

        return new { steps };
    }

    /// <summary>結束類的操作少一點，不然大半的步驟都只寫記錄。</summary>
    private static (string Op, string[] Inner) Next(Random random, bool nested) => random.Next(100) switch
    {
        < 38 => ("ordinary", []),
        < 42 => ("memory", []),
        < 45 => ("try_ordinary", []),
        < 47 => ("try_memory", []),
        < 92 when !nested => ("run", Inner(random)),
        < 93 => ("closing", []),
        < 96 => ("closing_cancelled", []),
        < 98 => ("closed", []),
        < 99 => ("quit", []),
        _ => ("session_ending", []),
    };

    private static string[] Inner(Random random)
    {
        var inner = Enumerable.Range(0, random.Next(3)).Select(_ => Next(random, nested: true).Op).ToList();
        if (random.Chance(0.25))
        {
            inner.Add(random.Chance(0.3) ? "throw_memory" : "throw_ordinary");
        }

        return [.. inner];
    }

    private static void Apply(
        string op, UnhandledErrorReporter reporter, AppLifetime lifetime, System.Windows.Threading.Dispatcher dispatcher, List<string> events)
    {
        switch (op)
        {
            case "ordinary":
                reporter.Report(new InvalidOperationException("ordinary"));
                break;
            case "memory":
                reporter.Report(new OutOfMemoryException("memory"));
                break;
            case "try_ordinary":
                events.Add("handled:" + reporter.TryReportUnrecoverable(new InvalidOperationException("ordinary")));
                break;
            case "try_memory":
                events.Add("handled:" + reporter.TryReportUnrecoverable(new OutOfMemoryException("memory")));
                break;
            case "throw_ordinary":
                throw new InvalidOperationException("dialog");
            case "throw_memory":
                throw new OutOfMemoryException("dialog");
            case "run":
                dispatcher.RunNext();
                break;
            case "quit":
                lifetime.RequestShutdown();
                break;
            case "session_ending":
                lifetime.MarkSessionEnding();
                break;
            default:
                CloseWindow(op, lifetime);
                break;
        }
    }

    /// <summary>主視窗：開始關閉之後沒有取消就會真的關掉，所以「開始關閉」只看得到還沒關掉的那一刻。</summary>
    private static void CloseWindow(string op, AppLifetime lifetime)
    {
        var window = new Window();
        if (op == "closing_cancelled")
        {
            window.Closing += (_, e) => e.Cancel = true;
        }

        lifetime.ShutdownWhenClosed(window);
        if (op == "closing")
        {
            // 關到一半：Closing 之後、Closed 之前。
            window.Closing += (_, _) => throw new OperationCanceledException();
            try
            {
                window.Close();
            }
            catch (OperationCanceledException)
            {
            }

            return;
        }

        window.Close();
    }

    private sealed class Ui(List<string> events) : IUnhandledErrorUi
    {
        public Action? WhileOpen { get; set; }

        public void Log(Exception exception) => events.Add("log:" + exception.Message);

        public void ShowUnexpectedError(Exception exception)
        {
            events.Add("dialog:" + exception.Message);
            WhileOpen?.Invoke();
        }

        public void ReportUnrecoverable() => events.Add("unrecoverable");
    }
}
