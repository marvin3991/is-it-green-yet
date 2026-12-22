using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Interactivity;
using Avalonia.Threading;
using IsItGreenYet.App.Localization;
using IsItGreenYet.App.Services;
using IsItGreenYet.App.ViewModels;
using IsItGreenYet.Core.Display;
using IsItGreenYet.Core.Engine;
using IsItGreenYet.Mac.Services;

namespace IsItGreenYet.Mac.Views;

/// <summary>
/// 設定。PAT 只在按「儲存」的那一刻從輸入框讀出來，讀完立即清空；驗證失敗也要重新貼上（同 Windows 版）。
/// </summary>
public partial class SettingsWindow : Window
{
    private readonly SettingsViewModel _viewModel;
    private readonly EngineFeed _engine;
    private readonly MacNavigator _navigator;

    /// <summary>視窗關閉時取消進行中的檢查連線與 PAT 驗證。</summary>
    private readonly CancellationTokenSource _lifetime = new();

    private MonitorSnapshot? _incoming;
    private int _applyScheduled;
    private bool _closed;

    internal SettingsWindow(SettingsViewModel viewModel, EngineFeed engine, MacNavigator navigator, string dataFolder)
    {
        _viewModel = viewModel;
        _engine = engine;
        _navigator = navigator;

        InitializeComponent();
        DataContext = _viewModel;
        DataPathText.Text = dataFolder;

        _engine.SnapshotPublished += OnSnapshotPublished;
        Loc.Instance.LanguageChanged += _viewModel.RefreshLanguage;
        AddHandler(KeyDownEvent, OnPreviewKeyDown, RoutingStrategies.Tunnel);

        // 改回 gh CLI 時輸入框停用，裡面還沒存的 PAT 也一併清掉。
        GhCliRadio.IsCheckedChanged += (_, _) =>
        {
            if (GhCliRadio.IsChecked == true)
            {
                PatBox.Clear();
            }
        };
    }

    /// <summary>按了「儲存」而且全部成功。</summary>
    internal bool Saved { get; private set; }

    protected override void OnClosed(EventArgs e)
    {
        _closed = true;
        _engine.SnapshotPublished -= OnSnapshotPublished;
        Loc.Instance.LanguageChanged -= _viewModel.RefreshLanguage;
        _lifetime.Cancel();
        PatBox.Clear();
        base.OnClosed(e);
    }

    private void OnSnapshotPublished(MonitorSnapshot snapshot)
    {
        Interlocked.Exchange(ref _incoming, snapshot);
        if (Interlocked.Exchange(ref _applyScheduled, 1) == 0)
        {
            Dispatcher.UIThread.Post(ApplyIncoming, DispatcherPriority.Background);
        }
    }

    private void ApplyIncoming()
    {
        Interlocked.Exchange(ref _applyScheduled, 0);
        if (Interlocked.Exchange(ref _incoming, null) is not { } snapshot || _closed)
        {
            return;
        }

        try
        {
            _viewModel.ApplySnapshot(snapshot);
        }
        catch (Exception ex)
        {
            _engine.ReportError("更新設定頁", ex);
        }
    }

    private async void OnSaveClick(object? sender, RoutedEventArgs e)
    {
        if (!_viewModel.CanSave)
        {
            return;
        }

        // 驗證 PAT 期間內容整區停用，焦點會跑掉；沒存成功時要還給原本的欄位，才能直接貼上下一把。
        var focusedBefore = FocusManager?.GetFocusedElement() as Control;
        var pat = PatBox.Text;
        PatBox.Clear();
        try
        {
            if (await _viewModel.SaveAsync(pat, _lifetime.Token) && !_closed)
            {
                Saved = true;
                Close();
                return;
            }
        }
        catch (Exception ex)
        {
            _engine.ReportError("儲存設定", ex);
            _viewModel.ShowError(Loc.Texts.CommonUnexpectedError);
        }

        // 使用者在驗證期間自己移到「取消」等可用的元素時不搶回來，免得按 Return 觸發的是「儲存」。
        var movedByUser = FocusManager?.GetFocusedElement() is Control { IsEffectivelyEnabled: true } current and not Window
            && current != focusedBefore;
        if (!_closed && IsActive && !movedByUser && focusedBefore is { IsEffectivelyEnabled: true, IsEffectivelyVisible: true })
        {
            focusedBefore.Focus();
        }
    }

    private void OnCancelClick(object? sender, RoutedEventArgs e) => Close();

    private async void OnCheckConnectionClick(object? sender, RoutedEventArgs e)
    {
        try
        {
            await _viewModel.CheckConnectionAsync(_lifetime.Token);
        }
        catch (Exception ex)
        {
            _engine.ReportError("檢查連線", ex);
        }
    }

    /// <summary>清空輸入框，儲存時再從鑰匙圈刪除（「取消」保持原樣）。</summary>
    private void OnClearPatClick(object? sender, RoutedEventArgs e)
    {
        PatBox.Clear();
        _viewModel.RequestClearPat();
    }

    /// <summary>「清除」之後又貼上新的 PAT：以新的為準，不再刪除。</summary>
    private void OnPatChanged(object? sender, TextChangedEventArgs e)
    {
        if (!string.IsNullOrEmpty(PatBox.Text))
        {
            _viewModel.CancelClearPat();
        }
    }

    private void OnOpenFolderClick(object? sender, RoutedEventArgs e)
    {
        if (!_navigator.OpenDataFolder())
        {
            _viewModel.ShowError(Loc.Texts.CommonFolderFailed);
        }
    }

    private void OnProjectLinkClick(object? sender, RoutedEventArgs e)
    {
        if (_navigator.OpenLink(WebLinks.ProjectRepo) != LinkResult.Opened)
        {
            _viewModel.ShowError(Loc.Texts.MessageBrowserFailed);
        }
    }

    private async void OnNoticesClick(object? sender, RoutedEventArgs e)
    {
        try
        {
            await Dialogs.ShowAsync(MessageDialog.Notices(MacNotices.ReadAll()), this);
        }
        catch (Exception ex)
        {
            _engine.ReportError("顯示授權與第三方聲明", ex);
            _viewModel.ShowError(Loc.Texts.SettingsNoticesFailed);
        }
    }

    /// <summary>Esc 與 ⌘W 都等於「取消」，不論焦點在哪個欄位。</summary>
    private void OnPreviewKeyDown(object? sender, KeyEventArgs e)
    {
        if (e is { Key: Key.Escape, KeyModifiers: KeyModifiers.None } or { Key: Key.W, KeyModifiers: KeyModifiers.Meta })
        {
            e.Handled = true;
            Close();
        }
    }
}
