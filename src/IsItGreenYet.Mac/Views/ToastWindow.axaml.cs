using Avalonia;
using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Interactivity;
using Avalonia.Threading;
using IsItGreenYet.Core;
using IsItGreenYet.Core.Notifications;
using IsItGreenYet.Mac.Interop;
using IsItGreenYet.Mac.Services;

namespace IsItGreenYet.Mac.Views;

/// <summary>
/// 通知提示。用自己的視窗而不是系統通知，理由同 Windows 版：系統通知會被專注模式擋下，也要另外取得授權。
/// 同一個視窗重複使用；開著時收到新內容（Engine 已經合併成彙總）就換上並重新計時。滑鼠停在上面時暫停計時。
/// </summary>
public partial class ToastWindow : Window
{
    /// <summary>離工作區右上角的距離；視窗四周另外有 8 的透明邊界放陰影。</summary>
    private const int ScreenMargin = 4;

    private static readonly TimeSpan MinDuration = TimeSpan.FromSeconds(Tuning.SuccessToastMinSeconds);
    private static readonly TimeSpan MaxDuration = TimeSpan.FromSeconds(Tuning.FailureToastMaxSeconds);

    private readonly MacNavigator _navigator;
    private readonly Action _openMainWindow;
    private readonly TimeProvider _time;
    private readonly DispatcherTimer _hideTimer = new();

    private ToastContent? _content;
    private TimeSpan _remaining;
    private long _countdownStartedAt;
    private bool _framePressed;

    /// <summary>滑鼠停在上面。不用 IsPointerOver：視窗隱藏時它不會清掉（見 <see cref="IsMouseInside"/>）。</summary>
    private bool _hovering;

    private bool _shuttingDown;

    internal ToastWindow(MacNavigator navigator, Action openMainWindow, TimeProvider time)
    {
        _navigator = navigator;
        _openMainWindow = openMainWindow;
        _time = time;
        InitializeComponent();

        // 要在第一次顯示之前設好。測試用的無畫面視窗沒有 NSWindow。
        if (TryGetPlatformHandle() is { HandleDescriptor: "NSWindow" } window)
        {
            AppKit.UseNotificationBehavior(window.Handle);
            IsMouseInside = () => AppKit.IsMouseInside(window.Handle, ClientSize);
        }

        _hideTimer.Tick += (_, _) => Dismiss();
        SizeChanged += (_, _) => MoveToCorner();

        // 也看 PointerMoved：Avalonia 以為滑鼠一直在上面時，真的移進來不會再有 PointerEntered。
        PointerEntered += (_, _) => PauseCountdown();
        PointerMoved += (_, _) => PauseCountdown();
        PointerExited += (_, _) =>
        {
            _framePressed = false;
            _hovering = false;
            ResumeCountdown();
        };
    }

    /// <summary>提示關掉了（時間到、按 ✕、點了開啟）。</summary>
    internal event Action? Dismissed;

    /// <summary>
    /// 滑鼠真的在視窗裡。在滑鼠底下關掉之後，下一次顯示時 Avalonia 會用當時的位置補送 PointerEntered，
    /// 只看事件的話倒數會停住，提示一直留在最上層。
    /// </summary>
    internal Func<bool> IsMouseInside { get; set; } = () => true;

    internal void Present(ToastContent content)
    {
        if (_shuttingDown)
        {
            return;
        }

        _content = content;
        TitleText.Text = content.Title;
        LineList.ItemsSource = content.Lines;
        MoreText.Text = content.MoreText;
        MoreText.IsVisible = !string.IsNullOrEmpty(content.MoreText);
        Frame[!Border.BorderBrushProperty] = Frame.GetResourceObservable(BrushKeyOf(content.Tone)).ToBinding();

        _hideTimer.Stop();
        _remaining = TimeSpan.FromTicks(Math.Clamp(content.Duration.Ticks, MinDuration.Ticks, MaxDuration.Ticks));
        var wasVisible = IsVisible;
        if (!wasVisible)
        {
            Show();
        }

        MoveToCorner();

        // 剛顯示時一律開始計時：游標剛好在那裡、還沒移動時不會有 PointerEntered。
        if (!wasVisible || !_hovering)
        {
            StartCountdown();
        }
    }

    /// <summary>程式結束時真的關掉（平常的關閉只是隱藏，好重複使用）。</summary>
    internal void Shutdown()
    {
        _shuttingDown = true;
        _hideTimer.Stop();
        Close();
    }

    protected override void OnClosing(WindowClosingEventArgs e)
    {
        base.OnClosing(e);
        if (!_shuttingDown && e.CloseReason == WindowCloseReason.WindowClosing)
        {
            e.Cancel = true;
            Dismiss();
        }
    }

    private static string BrushKeyOf(ToastTone tone) => tone switch
    {
        ToastTone.Failure => "Brush.Danger",
        ToastTone.Success => "Brush.Accent",
        _ => "Brush.Border",
    };

    /// <summary>主螢幕工作區（不含選單列與 Dock）的右上角。</summary>
    private void MoveToCorner()
    {
        if (IsVisible && Screens.Primary is { } screen)
        {
            Position = new PixelPoint(
                screen.WorkingArea.Right - (int)Math.Ceiling(Bounds.Width) - ScreenMargin,
                screen.WorkingArea.Y + ScreenMargin);
        }
    }

    private void StartCountdown()
    {
        _countdownStartedAt = _time.GetTimestamp();
        _hideTimer.Interval = _remaining;
        _hideTimer.Start();
    }

    private void PauseCountdown()
    {
        if (!IsMouseInside())
        {
            return;
        }

        _hovering = true;
        if (_hideTimer.IsEnabled)
        {
            _hideTimer.Stop();
            var left = _remaining - _time.GetElapsedTime(_countdownStartedAt);
            _remaining = left > TimeSpan.Zero ? left : TimeSpan.Zero;
        }
    }

    private void ResumeCountdown()
    {
        if (IsVisible && !_hideTimer.IsEnabled)
        {
            StartCountdown();
        }
    }

    private void Dismiss()
    {
        _hideTimer.Stop();
        _framePressed = false;
        _hovering = false;
        if (IsVisible)
        {
            Hide();
            _content = null;
            Dismissed?.Invoke();
        }
    }

    private void OnCloseClick(object? sender, RoutedEventArgs e) => Dismiss();

    private void OnLineClick(object? sender, RoutedEventArgs e)
    {
        if ((sender as StyledElement)?.DataContext is ToastLine line)
        {
            OpenAndDismiss(line.Url);
        }
    }

    private void OnFramePointerPressed(object? sender, PointerPressedEventArgs e) =>
        _framePressed = e.GetCurrentPoint(this).Properties.IsLeftButtonPressed;

    private void OnFramePointerReleased(object? sender, PointerReleasedEventArgs e)
    {
        if (!_framePressed || _content is not { } content)
        {
            return;
        }

        _framePressed = false;
        if (content.OpenUrl is { } url)
        {
            OpenAndDismiss(url);
            return;
        }

        _openMainWindow();
        Dismiss();
    }

    /// <summary>開不起來時提示留著（原因已寫進 error.log）。</summary>
    private void OpenAndDismiss(Uri url)
    {
        if (_navigator.OpenLink(url) == LinkResult.Opened)
        {
            Dismiss();
        }
    }
}
