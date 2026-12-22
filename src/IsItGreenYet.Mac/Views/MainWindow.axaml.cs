using System.ComponentModel;
using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Controls.Primitives;
using Avalonia.Data;
using Avalonia.Input;
using Avalonia.Input.Platform;
using Avalonia.Interactivity;
using Avalonia.Threading;
using Avalonia.VisualTree;
using IsItGreenYet.App;
using IsItGreenYet.App.Localization;
using IsItGreenYet.App.ViewModels;
using IsItGreenYet.Core;
using IsItGreenYet.Core.Engine;
using IsItGreenYet.Core.GitHub;
using IsItGreenYet.Core.Localization;
using IsItGreenYet.Core.Models;
using IsItGreenYet.Mac.Controls;
using IsItGreenYet.Mac.Interop;
using IsItGreenYet.Mac.Services;

namespace IsItGreenYet.Mac.Views;

/// <summary>
/// 主畫面。流程同 Windows 版的 MainWindow：快照在 Engine 的背景執行緒發布，這裡只保留最新一份、轉回 UI 執行緒再交給 <see cref="MainViewModel"/>。
/// </summary>
public partial class MainWindow : Window
{
    /// <summary>設計選擇：訊息條停留的時間（同 Windows 版）。</summary>
    private static readonly TimeSpan SnackbarDuration = TimeSpan.FromSeconds(4);

    /// <summary>清單列的左右內距（Styles.axaml 的 ListBoxItem Padding 10,8），算可用寬度時扣掉。</summary>
    private const double RowHorizontalPadding = 20;

    /// <summary>標題列左邊的空間：一般時讓開紅黃綠按鈕，全螢幕時沒有按鈕。</summary>
    private static readonly Thickness TitleBarMargin = new(84, 0, 10, 0);
    private static readonly Thickness FullScreenTitleBarMargin = new(16, 0, 10, 0);

    private readonly AppHost _host;
    private readonly MacNavigator _navigator;
    private readonly Func<bool> _reduceMotion;
    private readonly FilterViewModel _filter;
    private readonly MainViewModel _viewModel;
    private readonly DispatcherTimer _elapsedTimer;
    private readonly DispatcherTimer _relativeTimer;
    private readonly DispatcherTimer _snackbarTimer;

    /// <summary>程式結束時取消進行中的使用者操作（複製失敗 log、寫入）。</summary>
    private readonly CancellationTokenSource _lifetime = new();

    private MonitorSnapshot? _incoming;
    private int _applyScheduled;

    /// <summary>視窗收起來期間收到的最新快照：顯示時才套用，收在選單列時不做任何畫面更新。</summary>
    private MonitorSnapshot? _hiddenSnapshot;

    /// <summary>最近一次「一般」狀態的位置與大小：最大化或全螢幕時結束，存的是這個。</summary>
    /// <summary>位置與大小維持這麼久沒變才算數：縮放動畫會送出一連串中間的大小（約每 16 毫秒一次），最後才變成最大化。</summary>
    private static readonly TimeSpan BoundsSettleTime = TimeSpan.FromMilliseconds(250);

    private PixelPoint _normalPosition;
    private Size _normalSize;

    /// <summary>最近一次的位置與大小，還不確定是不是動畫的中間值。</summary>
    private (PixelPoint Position, Size Size, long At)? _latestBounds;

    /// <summary>最大化，或縮到 Dock 之前是最大化：叫回來與結束時都要照這個。</summary>
    private bool _zoomed;

    /// <summary>已經要求關閉，等離開全螢幕之後隱藏。</summary>
    private bool _hideAfterFullScreen;

    private bool _exiting;
    private bool _shown;

    internal MainWindow(AppHost host, MacNavigator navigator, Func<bool> reduceMotion)
    {
        _host = host;
        _navigator = navigator;
        _reduceMotion = reduceMotion;
        _filter = new FilterViewModel(host.Settings.Filters);
        _viewModel = new MainViewModel(TimeProvider.System, _filter, host.StartupWarning, host.Settings.RefreshMode);

        InitializeComponent();
        DataContext = _viewModel;
        MinWidth = Tuning.WindowMinWidth;
        MinHeight = Tuning.WindowMinHeight;
        RestorePlacement();
        ApplyAlwaysOnTop(host.Settings.AlwaysOnTop);

        // 兩個計時器都只在需要時跑（UpdateTimers）：收在選單列時不喚醒 UI 執行緒。
        _elapsedTimer = new DispatcherTimer { Interval = Tuning.ElapsedRefresh };
        _elapsedTimer.Tick += (_, _) => _viewModel.OnElapsedTick();
        _relativeTimer = new DispatcherTimer { Interval = Tuning.RelativeTextRefresh };
        _relativeTimer.Tick += (_, _) => _viewModel.OnRelativeTick();
        _snackbarTimer = new DispatcherTimer { Interval = SnackbarDuration };
        _snackbarTimer.Tick += (_, _) =>
        {
            _snackbarTimer.Stop();
            Snackbar.IsVisible = false;
        };

        AddHandler(KeyDownEvent, OnPreviewKeyDown, RoutingStrategies.Tunnel);

        // 要在清單自己處理之前收到：ListBox 會把 Return 當成選取並標成已處理。
        RunList.AddHandler(KeyDownEvent, OnRunListKeyDown, RoutingStrategies.Tunnel);
        RefreshModeButton.Flyout = CreateRefreshModeMenu();
        _viewModel.PropertyChanged += OnViewModelPropertyChanged;
        _filter.Changed += OnFilterChanged;
        _navigator.SettingsSaved += OnSettingsSaved;
        _host.BackgroundErrorRaised += _viewModel.SetBackgroundError;
        _host.Engine.SnapshotPublished += OnSnapshotPublished;
        Loc.Instance.LanguageChanged += OnLanguageChanged;
        PositionChanged += (_, _) => TrackBounds();
        Resized += (_, _) => TrackBounds();
    }

    /// <summary>使用者關掉視窗、而且設定是「關閉就結束」：由 MacShell 結束程式。</summary>
    internal event Action? ExitRequested;

    /// <summary>「自動更新」的模式改變（選單列的暫停／恢復要跟著換）。</summary>
    internal event Action? RefreshModeChanged;

    /// <summary>要用錯誤對話框顯示的訊息（寫入被拒、結果不確定）。</summary>
    internal event Action<string>? ErrorRaised;

    internal MainViewModel ViewModel => _viewModel;

    /// <summary>NSWindow；測試用的無畫面視窗沒有，回 null。</summary>
    private nint? NativeWindow => TryGetPlatformHandle() is { HandleDescriptor: "NSWindow" } window ? window.Handle : null;

    /// <summary>把視窗叫到前景：選單列的「開啟」、點 Dock 圖示、重複啟動。</summary>
    internal void BringToFront()
    {
        _hideAfterFullScreen = false;
        Show();
        if (WindowState == WindowState.Minimized)
        {
            WindowState = _zoomed ? WindowState.Maximized : WindowState.Normal;
        }

        Activate();

        // 有對話框開著時主視窗不能操作：把最上層的那一個叫回前面，不讓主視窗蓋住它。
        Window front = this;
        while (front.OwnedWindows.FirstOrDefault(window => window.IsVisible) is { } dialog)
        {
            front = dialog;
        }

        if (front != this)
        {
            front.Activate();
        }
    }

    internal void RefreshNow() => _host.Engine.Post(new EngineCommand.RefreshAll());

    internal void FocusSearch()
    {
        SearchBox.Focus();
        SearchBox.SelectAll();
    }

    /// <summary>交給 Engine、存進 settings.json；選「暫停」時記住前一個模式，恢復時回到它。</summary>
    internal void SetRefreshMode(RefreshMode mode)
    {
        var settings = _host.Settings;
        if (mode == RefreshMode.Paused && settings.RefreshMode != RefreshMode.Paused)
        {
            settings.PreviousRefreshMode = settings.RefreshMode;
        }

        var changed = settings.RefreshMode != mode;
        settings.RefreshMode = mode;
        _viewModel.ShowRefreshMode(mode);
        if (!changed)
        {
            return;
        }

        _host.Engine.Post(new EngineCommand.SetRefreshMode(mode));
        TrySaveSettings();
        RefreshModeChanged?.Invoke();
    }

    internal void ToggleAutoRefreshPaused() =>
        SetRefreshMode(_host.Settings.RefreshMode == RefreshMode.Paused ? _host.Settings.PreviousRefreshMode : RefreshMode.Paused);

    /// <summary>程式要結束了：存好位置、取消進行中的操作、取消訂閱，之後關閉視窗不再收到選單列。</summary>
    internal void PrepareToExit()
    {
        if (_exiting)
        {
            return;
        }

        _exiting = true;
        SavePlacement();
        _elapsedTimer.Stop();
        _relativeTimer.Stop();
        _snackbarTimer.Stop();
        _host.Engine.SnapshotPublished -= OnSnapshotPublished;
        _host.BackgroundErrorRaised -= _viewModel.SetBackgroundError;
        _navigator.SettingsSaved -= OnSettingsSaved;
        Loc.Instance.LanguageChanged -= OnLanguageChanged;
        _lifetime.Cancel();
    }

    internal void ShowMessage(string text)
    {
        SnackbarText.Text = text;
        Snackbar.IsVisible = true;
        _snackbarTimer.Stop();
        _snackbarTimer.Start();
    }

    protected override void OnOpened(EventArgs e)
    {
        base.OnOpened(e);

        if (NativeWindow is { } window)
        {
            AppKit.UseUnifiedTitleBar(window);
        }
    }

    protected override void OnClosing(WindowClosingEventArgs e)
    {
        base.OnClosing(e);

        // 登出、關機或程式自己要結束時不能攔下來，否則會擋住整個登出流程。
        if (_exiting || e.CloseReason != WindowCloseReason.WindowClosing)
        {
            return;
        }

        e.Cancel = true;
        SavePlacement();
        if (_host.Settings.MinimizeToTray)
        {
            HideToMenuBar();
        }
        else
        {
            // 等這次關閉處理完才結束程式：結束時會再關一次這個視窗，不能在它自己的 Closing 裡做。
            Dispatcher.UIThread.Post(() => ExitRequested?.Invoke());
        }
    }

    /// <summary>全螢幕的視窗直接隱藏的話，叫回來時會變成蓋住整個桌面的假全螢幕，所以先離開全螢幕，動畫結束才隱藏。</summary>
    private void HideToMenuBar()
    {
        if (_hideAfterFullScreen)
        {
            return;
        }

        if (WindowState != WindowState.FullScreen || NativeWindow is not { } window)
        {
            Hide();
            return;
        }

        _hideAfterFullScreen = true;
        AppKit.OnceFullScreenExited(window, () =>
        {
            // 這段時間又被叫回來時就不隱藏。
            if (_hideAfterFullScreen)
            {
                _hideAfterFullScreen = false;
                Hide();
            }
        });
        WindowState = WindowState.Normal;
    }

    protected override void OnPropertyChanged(AvaloniaPropertyChangedEventArgs change)
    {
        base.OnPropertyChanged(change);
        if (change.Property == IsVisibleProperty && _viewModel is not null)
        {
            OnVisibilityChanged();
        }
        else if (change.Property == WindowStateProperty && TitleBarContent is not null)
        {
            TitleBarContent.Margin = WindowState == WindowState.FullScreen ? FullScreenTitleBarMargin : TitleBarMargin;
            if (WindowState != WindowState.Minimized)
            {
                _zoomed = WindowState == WindowState.Maximized;
            }

            // 還沒穩定的是動畫的中間值，不要了。
            SettleBounds();
            _latestBounds = null;
        }
    }

    // ── 快照 ────────────────────────────────────────────────────────────

    /// <summary>在 Engine 的背景執行緒上觸發：只記下最新的快照，排一次到 UI 執行緒套用。</summary>
    private void OnSnapshotPublished(MonitorSnapshot snapshot)
    {
        Interlocked.Exchange(ref _incoming, snapshot);
        if (Interlocked.Exchange(ref _applyScheduled, 1) == 0)
        {
            Dispatcher.UIThread.Post(ApplyIncomingSnapshot, DispatcherPriority.Background);
        }
    }

    private void ApplyIncomingSnapshot()
    {
        Interlocked.Exchange(ref _applyScheduled, 0);
        if (Interlocked.Exchange(ref _incoming, null) is not { } snapshot || _exiting)
        {
            return;
        }

        if (IsVisible)
        {
            _hiddenSnapshot = null;
            ApplySnapshot(snapshot);
        }
        else
        {
            _hiddenSnapshot = snapshot;
        }
    }

    /// <summary>快照一直來，失敗時不能每次都跳對話框：寫 error.log，同一種例外 10 分鐘內只用橫幅提示一次。</summary>
    private void ApplySnapshot(MonitorSnapshot snapshot)
    {
        try
        {
            _viewModel.Apply(snapshot);
        }
        catch (Exception ex)
        {
            _host.ReportBackgroundError("更新主畫面", ex);
        }
    }

    private void OnVisibilityChanged()
    {
        if (IsVisible)
        {
            _shown = true;
            if (_hiddenSnapshot is { } snapshot)
            {
                _hiddenSnapshot = null;
                ApplySnapshot(snapshot);
            }

            // 收起來期間計時器停著，回來時先補成現在的時間文字。
            _viewModel.OnRelativeTick();
            _viewModel.OnElapsedTick();
        }
        else
        {
            // 用鍵盤關掉時滑鼠可能還停在連結上，不會有離開的事件；不清掉的話，叫回來時清單會先停著不更新。
            _viewModel.SetPointerOverButton(false);
        }

        SpinClock.Enabled = IsVisible && !_reduceMotion();
        UpdateTimers();
    }

    private void OnViewModelPropertyChanged(object? sender, PropertyChangedEventArgs e)
    {
        if (e.PropertyName == nameof(MainViewModel.NeedsElapsedTick))
        {
            UpdateTimers();
        }
    }

    private void UpdateTimers()
    {
        if (!_exiting)
        {
            _relativeTimer.IsEnabled = IsVisible;
            _elapsedTimer.IsEnabled = IsVisible && _viewModel.NeedsElapsedTick;
        }
    }

    // ── 設定與語言 ──────────────────────────────────────────────────────

    private void OnSettingsSaved()
    {
        ApplyAlwaysOnTop(_host.Settings.AlwaysOnTop);
        Loc.Instance.Apply(_host.Settings.Language);
    }

    private void OnLanguageChanged()
    {
        ApplyAlwaysOnTop(_host.Settings.AlwaysOnTop);
        _viewModel.RefreshLanguage();
    }

    private void OnFilterChanged(bool persist)
    {
        if (persist)
        {
            _host.Settings.Filters = _filter.ToPreferences();
            TrySaveSettings();
        }
    }

    private void TrySaveSettings()
    {
        try
        {
            _host.SaveSettings();
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            _host.ErrorLog.Write("儲存設定失敗", ex);
            ShowMessage(Loc.Texts.MessageSettingsSaveFailed);
        }
    }

    private void ApplyAlwaysOnTop(bool enabled)
    {
        Topmost = enabled;
        _host.Settings.AlwaysOnTop = enabled;
        PinButton.Classes.Set("on", enabled);
        var text = enabled ? Loc.Texts.MainUnpin : Loc.Texts.MainPin;
        ToolTip.SetTip(PinButton, text);
        AutomationProperties.SetName(PinButton, text);
    }

    // ── 鍵盤 ────────────────────────────────────────────────────────────

    /// <summary>⌘R、⌘F、⌘W 等平常由螢幕上方的選單處理（MacShell）；這裡處理選單沒有的 Esc。</summary>
    private void OnPreviewKeyDown(object? sender, KeyEventArgs e)
    {
        if (e is { Key: Key.Escape, KeyModifiers: KeyModifiers.None } && SearchBox.IsKeyboardFocusWithin)
        {
            _filter.SearchText = string.Empty;
            e.Handled = true;
        }
    }

    private void OnRunListKeyDown(object? sender, KeyEventArgs e)
    {
        if (e is { Key: Key.Enter, KeyModifiers: KeyModifiers.None, Source: ListBoxItem { DataContext: RunRowViewModel row } })
        {
            OpenLink(row.RunUri);
            e.Handled = true;
        }
        else if (e is { Key: Key.F10, KeyModifiers: KeyModifiers.Shift, Source: ListBoxItem { DataContext: RunRowViewModel selected } item })
        {
            // Avalonia 在 macOS 上只認選單鍵（Mac 鍵盤沒有），這裡補上和 Windows 版相同的按鍵。
            OpenRunMenu(selected, item, PlacementMode.Bottom);
            e.Handled = true;
        }
    }

    // ── 標題列 ──────────────────────────────────────────────────────────

    private void OnTitleBarPointerPressed(object? sender, PointerPressedEventArgs e)
    {
        if (!e.GetCurrentPoint(this).Properties.IsLeftButtonPressed)
        {
            return;
        }

        if (e.ClickCount == 2)
        {
            WindowState = WindowState == WindowState.Normal ? WindowState.Maximized : WindowState.Normal;
        }
        else
        {
            BeginMoveDrag(e);
        }
    }

    private void OnTogglePinClick(object? sender, RoutedEventArgs e)
    {
        ApplyAlwaysOnTop(!_host.Settings.AlwaysOnTop);
        TrySaveSettings();
    }

    private async void OnRepoManagerClick(object? sender, RoutedEventArgs e) => await _navigator.OpenRepoManagerAsync(this);

    private async void OnSettingsClick(object? sender, RoutedEventArgs e) => await _navigator.OpenSettingsAsync(this);

    // ── 清單的寬度斷點與延後重排 ────────────────────────────────────────

    /// <summary>斷點的數值在 Tuning，是用 Windows 版較寬的等寬字型量的；macOS 的系統字型比較窄，同樣的寬度放得下。</summary>
    private void OnRunListSizeChanged(object? sender, SizeChangedEventArgs e)
    {
        if (e.WidthChanged)
        {
            _viewModel.SetListWidth(e.NewSize.Width - RowHorizontalPadding);
        }
    }

    /// <summary>滑鼠停在某一列的按鈕或連結上時，新增、移除與重排延後，免得按下去的瞬間換成別筆。</summary>
    private void OnRunListPointerMoved(object? sender, PointerEventArgs e) =>
        _viewModel.SetPointerOverButton(e.Source is Visual visual
            && visual.FindAncestorOfType<Button>(includeSelf: true)?.FindAncestorOfType<ListBoxItem>() is not null);

    private void OnRunListPointerExited(object? sender, PointerEventArgs e) => _viewModel.SetPointerOverButton(false);

    // ── 列上的連結與選單 ────────────────────────────────────────────────

    private void OnRunListContextRequested(object? sender, ContextRequestedEventArgs e)
    {
        if ((e.Source as Visual)?.FindAncestorOfType<ListBoxItem>(includeSelf: true) is { DataContext: RunRowViewModel row } item)
        {
            OpenRunMenu(row, item, e.TryGetPosition(item, out _) ? PlacementMode.Pointer : PlacementMode.Bottom);
            e.Handled = true;
        }
    }

    private void OnMoreClick(object? sender, RoutedEventArgs e)
    {
        if (sender is Button button && RowOf(sender) is { } row)
        {
            OpenRunMenu(row, button, PlacementMode.BottomEdgeAlignedRight);
        }
    }

    private void OpenRunMenu(RunRowViewModel row, Control target, PlacementMode placement)
    {
        var menu = (ContextMenu)Resources["RunMenu"]!;
        RunList.SelectedItem = row;
        menu.DataContext = row;
        menu.Placement = placement;
        _viewModel.SetMenuOpen(true);
        menu.Open(target);
    }

    private void OnRunMenuClosed(object? sender, RoutedEventArgs e) => _viewModel.SetMenuOpen(false);

    private void OnRepoLinkClick(object? sender, RoutedEventArgs e) => OpenLink(RowOf(sender)?.RepoActionsUri);

    private void OnTriggerLinkClick(object? sender, RoutedEventArgs e) => OpenLink(RowOf(sender)?.TriggerUri);

    private void OnBranchClick(object? sender, RoutedEventArgs e) => OpenLink(RowOf(sender)?.BranchUri);

    private void OnOpenRunClick(object? sender, RoutedEventArgs e) => OpenLink(RowOf(sender)?.RunUri);

    private void OnOpenPullRequestClick(object? sender, RoutedEventArgs e) => OpenLink(RowOf(sender)?.PullRequestUri);

    private void OnOpenCommitClick(object? sender, RoutedEventArgs e) => OpenLink(RowOf(sender)?.CommitUri);

    private async void OnCopyRunUrlClick(object? sender, RoutedEventArgs e)
    {
        if (RowOf(sender) is { } row)
        {
            ShowMessage(await TrySetClipboardAsync(row.RunUrlText) ? Loc.Texts.MessageRunUrlCopied : Loc.Texts.MessageClipboardBusy);
        }
    }

    /// <summary>Engine 取 job log 尾端，這裡只負責放進剪貼簿與顯示結果；內容不寫入任何檔案。</summary>
    private async void OnCopyFailedLogClick(object? sender, RoutedEventArgs e)
    {
        if (RowOf(sender) is not { } row)
        {
            return;
        }

        try
        {
            ShowMessage(Loc.Texts.MessageFetchingLogs);
            var result = await _host.Engine.CopyFailedLogAsync(row.RepoId, row.RunId, _lifetime.Token);
            var copied = !result.Success || result.Text is null || await TrySetClipboardAsync(result.Text);
            ShowMessage(copied ? result.Message : Loc.Texts.MessageClipboardBusy);
        }
        catch (Exception ex) when (ex is OperationCanceledException or ObjectDisposedException)
        {
            // 程式正在結束，Engine 已經停止。
        }
        catch (Exception ex)
        {
            ReportUnexpected("複製失敗 log", ex);
        }
    }

    private void OnToggleWatchClick(object? sender, RoutedEventArgs e)
    {
        if (RowOf(sender) is { } row)
        {
            _host.Engine.Post(new EngineCommand.SetWatched(row.RunId, !row.IsWatched));
        }
    }

    /// <summary>保留原本的強制納入值；Engine 下一步就從清單與計數移除。</summary>
    private void OnMuteRepoClick(object? sender, RoutedEventArgs e)
    {
        if (RowOf(sender) is { } row)
        {
            _host.Engine.Post(new EngineCommand.SetOverride(row.RepoId, _viewModel.OverrideOf(row.RepoId) with { Muted = true }));
            ShowMessage(Loc.Format(Loc.Texts.MessageRepoMuted, row.RepoFullName));
        }
    }

    // ── 寫入：重跑與取消 ────────────────────────────────────────────────

    private void OnRerunFailedJobsClick(object? sender, RoutedEventArgs e) => SendWrite(sender, WriteAction.RerunFailedJobs);

    private void OnRerunAllClick(object? sender, RoutedEventArgs e) => SendWrite(sender, WriteAction.RerunAll);

    private void OnCancelRunClick(object? sender, RoutedEventArgs e) => SendWrite(sender, WriteAction.Cancel);

    private void OnForceCancelClick(object? sender, RoutedEventArgs e) => SendWrite(sender, WriteAction.ForceCancel);

    /// <summary>確認 → 標成送出中 → 交給 Engine → 顯示結果。已受理與未送出用訊息條，被拒與結果不確定用錯誤對話框。</summary>
    private async void SendWrite(object? sender, WriteAction action)
    {
        if (RowOf(sender) is not { } row)
        {
            return;
        }

        // 按下的當下就記下要送的值：對話框開著時這筆 run 可能被別人重跑，Engine 用記下的 run_attempt 比對。
        var (repoId, runId, attempt) = (row.RepoId, row.RunId, row.RunAttempt);
        var sending = false;
        try
        {
            var dialog = MessageDialog.Confirm(WriteText.Confirm(action, row.ToConfirmTarget(), Loc.Instance.Language));
            await Dialogs.ShowAsync(dialog, this);
            if (!dialog.Confirmed || _lifetime.IsCancellationRequested)
            {
                return;
            }

            _viewModel.BeginSending(runId);
            sending = true;
            ShowMessage(WriteText.Sending(Loc.Instance.Language));
            var result = await _host.Engine.SendWriteAsync(action, repoId, runId, attempt, _lifetime.Token);
            sending = false;
            _viewModel.EndSending(runId, result.SnapshotSequence);
            if (_lifetime.IsCancellationRequested || WriteText.Result(result, Loc.Instance.Language) is not { } shown)
            {
                return;
            }

            if (shown.AsDialog)
            {
                Snackbar.IsVisible = false;
                ErrorRaised?.Invoke(shown.Text);
            }
            else
            {
                ShowMessage(shown.Text);
            }
        }
        catch (Exception ex) when (ex is OperationCanceledException or ObjectDisposedException)
        {
            // 程式正在結束，Engine 已經停止：不顯示。
        }
        catch (Exception ex)
        {
            ReportUnexpected("送出寫入", ex);
        }
        finally
        {
            if (sending)
            {
                _viewModel.CancelSending(runId);
            }
        }
    }

    private static RunRowViewModel? RowOf(object? sender) => (sender as StyledElement)?.DataContext as RunRowViewModel;

    // ── 篩選列、摘要列、橫幅 ────────────────────────────────────────────

    /// <summary>「自動更新」的單選選單；選項的文字與勾選跟著 ViewModel。</summary>
    private MenuFlyout CreateRefreshModeMenu()
    {
        var menu = new MenuFlyout { Placement = PlacementMode.BottomEdgeAlignedRight };
        foreach (var option in _viewModel.RefreshModes)
        {
            var item = new MenuItem { DataContext = option, ToggleType = MenuItemToggleType.Radio };
            item.Bind(HeaderedSelectingItemsControl.HeaderProperty, new ReflectionBinding(nameof(RefreshModeOption.Text)));
            item.Bind(MenuItem.IsCheckedProperty, new ReflectionBinding(nameof(RefreshModeOption.IsSelected)) { Mode = BindingMode.OneWay });
            item.Click += (_, _) => SetRefreshMode(option.Mode);
            menu.Items.Add(item);
        }

        return menu;
    }

    private void OnClearFiltersClick(object? sender, RoutedEventArgs e) => _filter.ClearAll();

    private void OnRecheckAuthClick(object? sender, RoutedEventArgs e) => _host.Engine.Post(new EngineCommand.RecheckAuth());

    private void OnRetryClick(object? sender, RoutedEventArgs e) => RefreshNow();

    private void OnOpenFolderClick(object? sender, RoutedEventArgs e)
    {
        if (!_navigator.OpenDataFolder())
        {
            ShowMessage(Loc.Texts.CommonFolderFailed);
        }
    }

    private void OnDismissBannerClick(object? sender, RoutedEventArgs e) => _viewModel.DismissBanner();

    // ── 連結與剪貼簿 ────────────────────────────────────────────────────

    private void OpenLink(Uri? uri)
    {
        if (uri is null)
        {
            return;
        }

        switch (_navigator.OpenLink(uri))
        {
            case LinkResult.Blocked:
                ShowMessage(Loc.Texts.MessageLinkBlocked);
                break;
            case LinkResult.Failed:
                ShowMessage(Loc.Texts.MessageBrowserFailed);
                break;
        }
    }

    private async Task<bool> TrySetClipboardAsync(string text)
    {
        try
        {
            if (Clipboard is not { } clipboard)
            {
                return false;
            }

            await clipboard.SetTextAsync(text);
            return true;
        }
        catch (Exception ex)
        {
            _host.ErrorLog.Write("複製到剪貼簿失敗", ex);
            return false;
        }
    }

    private void ReportUnexpected(string context, Exception exception)
    {
        _host.ErrorLog.Write(context, exception);
        ShowMessage(Loc.Texts.CommonUnexpectedError);
    }

    // ── 視窗位置 ────────────────────────────────────────────────────────

    /// <summary>還原位置、大小與最大化；存的位置和任何一個螢幕都不相交時（例如外接螢幕拔掉了），改在主螢幕置中。</summary>
    private void RestorePlacement()
    {
        var saved = _host.Settings.Window;
        Width = Math.Max(saved.Width, MinWidth);
        Height = Math.Max(saved.Height, MinHeight);
        _normalSize = new Size(Width, Height);

        // macOS 的視窗位置與螢幕範圍都以點為單位，和 Width／Height 相同，不必換算縮放。
        if (saved is { Left: { } left, Top: { } top }
            && new PixelRect((int)left, (int)top, (int)Width, (int)Height) is var bounds
            && Screens.All.Any(screen => screen.WorkingArea.Intersects(bounds)))
        {
            Position = bounds.Position;
            _normalPosition = bounds.Position;
        }
        else
        {
            WindowStartupLocation = WindowStartupLocation.CenterScreen;
        }

        if (saved.Maximized)
        {
            WindowState = WindowState.Maximized;
        }
    }

    private bool HasNormalBounds =>
        _shown && IsVisible && WindowState == WindowState.Normal && !(NativeWindow is { } window && AppKit.IsFullScreen(window));

    private void TrackBounds()
    {
        SettleBounds();
        if (HasNormalBounds)
        {
            _latestBounds = (Position, ClientSize, TimeProvider.System.GetTimestamp());
        }
    }

    /// <summary>上一次的位置與大小已經維持夠久：記成一般大小。</summary>
    private void SettleBounds()
    {
        if (_latestBounds is { } latest && TimeProvider.System.GetElapsedTime(latest.At) >= BoundsSettleTime)
        {
            (_normalPosition, _normalSize) = (latest.Position, latest.Size);
            _latestBounds = null;
        }
    }

    /// <summary>從沒顯示過（登入時只在選單列）時不覆蓋舊值。</summary>
    private void SavePlacement()
    {
        if (!_shown)
        {
            return;
        }

        SettleBounds();
        if (HasNormalBounds)
        {
            (_normalPosition, _normalSize) = (Position, ClientSize);
        }

        var placement = _host.Settings.Window;
        placement.Left = _normalPosition.X;
        placement.Top = _normalPosition.Y;
        placement.Width = Math.Max(_normalSize.Width, Tuning.WindowMinWidth);
        placement.Height = Math.Max(_normalSize.Height, Tuning.WindowMinHeight);
        placement.Maximized = _zoomed;
        TrySaveSettings();
    }
}
