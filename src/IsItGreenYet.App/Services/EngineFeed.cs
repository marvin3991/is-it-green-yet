using IsItGreenYet.Core.Engine;

namespace IsItGreenYet.App.Services;

/// <summary>
/// repo 管理頁與設定頁看到的 Engine：最新的快照、快照更新的事件，以及送指令。
/// App 由 <see cref="WindowNavigator"/> 接到 MonitorEngine；驗證畫面時可以直接用假資料呼叫 <see cref="Publish"/>。
/// </summary>
internal sealed class EngineFeed(Action<EngineCommand> post, Action<string, Exception> reportError)
{
    private readonly Action<EngineCommand> _post = post ?? throw new ArgumentNullException(nameof(post));
    private readonly Action<string, Exception> _reportError = reportError ?? throw new ArgumentNullException(nameof(reportError));
    private MonitorSnapshot? _latest;

    /// <summary>在發布快照的執行緒上觸發（Engine 的背景執行緒），接收端要自己轉回 UI 執行緒。</summary>
    public event Action<MonitorSnapshot>? SnapshotPublished;

    /// <summary>最新的一份快照；還沒有任何快照時為 null。</summary>
    public MonitorSnapshot? LatestSnapshot => Volatile.Read(ref _latest);

    public void Publish(MonitorSnapshot snapshot)
    {
        ArgumentNullException.ThrowIfNull(snapshot);
        Volatile.Write(ref _latest, snapshot);
        SnapshotPublished?.Invoke(snapshot);
    }

    public void Post(EngineCommand command) => _post(command);

    /// <summary>套用快照等背景性質的失敗：寫 error.log，同一種例外 10 分鐘內只用橫幅提示一次（spec §15）。</summary>
    public void ReportError(string context, Exception exception) => _reportError(context, exception);
}
