using Avalonia;
using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Interactivity;
using Avalonia.Threading;
using IsItGreenYet.App.Localization;
using IsItGreenYet.App.Services;
using IsItGreenYet.App.ViewModels;
using IsItGreenYet.Core.Engine;

namespace IsItGreenYet.Mac.Views;

/// <summary>repo 管理。靜音與強制納入交給 Engine，下一份快照就反映在這裡與主清單。</summary>
public partial class RepoManagerWindow : Window
{
    private readonly EngineFeed _engine;
    private readonly RepoManagerViewModel _viewModel = new();

    private MonitorSnapshot? _incoming;
    private int _applyScheduled;
    private bool _closed;

    internal RepoManagerWindow(EngineFeed engine)
    {
        _engine = engine;
        InitializeComponent();
        DataContext = _viewModel;

        // 先訂閱再讀最新的一份：兩者之間發布的快照會在之後套用，不會漏掉。
        _engine.SnapshotPublished += OnSnapshotPublished;
        if (_engine.LatestSnapshot is { } snapshot)
        {
            Apply(snapshot);
        }

        Loc.Instance.LanguageChanged += _viewModel.RefreshLanguage;
        AddHandler(KeyDownEvent, OnPreviewKeyDown, RoutingStrategies.Tunnel);
    }

    protected override void OnClosed(EventArgs e)
    {
        _closed = true;
        _engine.SnapshotPublished -= OnSnapshotPublished;
        Loc.Instance.LanguageChanged -= _viewModel.RefreshLanguage;
        base.OnClosed(e);
    }

    private static RepoRowViewModel? RowOf(object? sender) => (sender as StyledElement)?.DataContext as RepoRowViewModel;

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
        if (Interlocked.Exchange(ref _incoming, null) is { } snapshot && !_closed)
        {
            Apply(snapshot);
        }
    }

    private void Apply(MonitorSnapshot snapshot)
    {
        try
        {
            _viewModel.Apply(snapshot);
        }
        catch (Exception ex)
        {
            _engine.ReportError("更新 repo 管理頁", ex);
        }
    }

    private void OnMuteClick(object? sender, RoutedEventArgs e)
    {
        if (RowOf(sender) is { } row)
        {
            _engine.Post(new EngineCommand.SetOverride(row.RepoId, row.ToggleMute()));
        }
    }

    private void OnForceClick(object? sender, RoutedEventArgs e)
    {
        if (RowOf(sender) is { CanToggleForce: true } row)
        {
            _engine.Post(new EngineCommand.SetOverride(row.RepoId, row.ToggleForce()));
        }
    }

    /// <summary>⌘F 到搜尋框，⌘W 關閉；Esc 在搜尋框有文字時清空，否則關閉。</summary>
    private void OnPreviewKeyDown(object? sender, KeyEventArgs e)
    {
        switch (e)
        {
            case { Key: Key.F, KeyModifiers: KeyModifiers.Meta }:
                SearchBox.Focus();
                SearchBox.SelectAll();
                e.Handled = true;
                break;
            case { Key: Key.Escape, KeyModifiers: KeyModifiers.None } when SearchBox.IsKeyboardFocusWithin && !_viewModel.IsSearchEmpty:
                _viewModel.SearchText = string.Empty;
                e.Handled = true;
                break;
            case { Key: Key.Escape, KeyModifiers: KeyModifiers.None } or { Key: Key.W, KeyModifiers: KeyModifiers.Meta }:
                e.Handled = true;
                Close();
                break;
        }
    }
}
