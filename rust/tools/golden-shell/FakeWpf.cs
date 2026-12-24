// 重新產生比對資料：dotnet run --project rust/tools/golden-shell -c Release -- rust/crates/presenter/tests/golden
using System.ComponentModel;

// 連結進來的 App 原始碼用到的 WPF 與 WinForms 型別，只做到比對需要的程度：不畫東西，事件與時間由產生比對資料的程式控制。

namespace IsItGreenYet.Golden
{
    /// <summary>由程式推進的時間，牆鐘與單調時鐘一起走。假的計時器也看它。</summary>
    internal sealed class ManualTime(DateTimeOffset start, TimeSpan offset) : TimeProvider
    {
        public TimeSpan Elapsed { get; private set; }

        public override TimeZoneInfo LocalTimeZone { get; } = TimeZoneInfo.CreateCustomTimeZone("golden", offset, "golden", "golden");

        public override long TimestampFrequency => TimeSpan.TicksPerSecond;

        public override DateTimeOffset GetUtcNow() => start + Elapsed;

        public override long GetTimestamp() => Elapsed.Ticks;

        /// <summary>前進之後，到期的計時器各觸發一次（同 DispatcherTimer：一次處理一個 Tick）。</summary>
        public void Advance(TimeSpan delta)
        {
            Elapsed += delta;
            foreach (var timer in global::System.Windows.Threading.DispatcherTimer.Started.ToList())
            {
                timer.FireIfDue();
            }
        }
    }

    /// <summary>目前這組資料的環境；產生器一次只跑一個，用靜態的就好。</summary>
    internal static class Fake
    {
        public static ManualTime Time { get; set; } = new(default, TimeSpan.Zero);

        public static System.Windows.Rect WorkArea { get; set; }

        public static double DpiScale { get; set; } = 1;

        public static int[] IconFrames { get; set; } = [16];

        /// <summary>pack:// 網址由 WPF 登記；沒登記的話，App 圖示的網址會解析失敗。</summary>
        [System.Runtime.CompilerServices.ModuleInitializer]
        internal static void RegisterPackScheme() =>
            UriParser.Register(new GenericUriParser(GenericUriParserOptions.GenericAuthority), "pack", -1);
    }
}

namespace System.Windows
{
    /// <summary>同 WindowsBase 的 Rect：寬高不可以是負的，Empty 是特別的值。</summary>
    public readonly struct Rect
    {
        public Rect(double x, double y, double width, double height)
        {
            if (width < 0 || height < 0)
            {
                throw new ArgumentException("寬高不可以是負的。");
            }

            (X, Y, Width, Height) = (x, y, width, height);
        }

        private Rect(bool empty)
        {
            _ = empty;
            (X, Y, Width, Height) = (double.PositiveInfinity, double.PositiveInfinity, double.NegativeInfinity, double.NegativeInfinity);
        }

        public static Rect Empty { get; } = new(empty: true);

        public bool IsEmpty => Width < 0;

        public double X { get; }

        public double Y { get; }

        public double Width { get; }

        public double Height { get; }

        public double Left => X;

        public double Top => Y;

        public double Right => IsEmpty ? double.NegativeInfinity : X + Width;

        public double Bottom => IsEmpty ? double.NegativeInfinity : Y + Height;

        /// <summary>只支援正的縮放，同 MatrixUtil.TransformRect 的那一支：左上角與寬高各自相乘。</summary>
        public static Rect Transform(Rect rect, Media.Matrix matrix) =>
            rect.IsEmpty ? rect : new Rect(rect.X * matrix.M11, rect.Y * matrix.M22, rect.Width * matrix.M11, rect.Height * matrix.M22);
    }

    public readonly record struct Size(double Width, double Height);

    public static class SystemParameters
    {
        public static Rect WorkArea => IsItGreenYet.Golden.Fake.WorkArea;
    }

    public enum Visibility
    {
        Visible,
        Hidden,
        Collapsed,
    }

    public class RoutedEventArgs : EventArgs;

    public class FrameworkElement
    {
        public object? DataContext { get; set; }

        public Visibility Visibility { get; set; }

        public double Width { get; set; }
    }

    public class Window : FrameworkElement
    {
        public event CancelEventHandler? Closing;

        public event EventHandler? Closed;

        public event EventHandler? SourceInitialized;

        public event EventHandler? SizeChanged;

        public event EventHandler? MouseEnter;

        public event EventHandler? MouseLeave;

        public bool IsVisible { get; private set; }

        public bool IsMouseOver { get; private set; }

        public double Left { get; set; }

        public double Top { get; set; }

        public double ActualWidth { get; set; }

        public double ActualHeight { get; set; }

        public Media.Brush? BorderBrush { get; set; }

        public void Show() => IsVisible = true;

        /// <summary>隱藏後滑鼠不在它上面；WPF 不保證立刻更新，App 因此在剛顯示時一律計時。</summary>
        public void Hide()
        {
            IsVisible = false;
            IsMouseOver = false;
        }

        public void Close()
        {
            var e = new CancelEventArgs();
            OnClosing(e);
            if (e.Cancel)
            {
                return;
            }

            Hide();
            Closed?.Invoke(this, EventArgs.Empty);
        }

        public object? TryFindResource(object key) => new Media.Brush(key);

        public void UpdateLayout()
        {
        }

        public void RaiseMouse(bool over)
        {
            IsMouseOver = over;
            (over ? MouseEnter : MouseLeave)?.Invoke(this, EventArgs.Empty);
        }

        public void Resize(double width, double height)
        {
            (ActualWidth, ActualHeight) = (width, height);
            SizeChanged?.Invoke(this, EventArgs.Empty);
        }

        internal void RaiseSourceInitialized() => SourceInitialized?.Invoke(this, EventArgs.Empty);

        protected virtual void OnClosing(CancelEventArgs e) => Closing?.Invoke(this, e);
    }
}

namespace System.Windows.Input
{
    public class MouseButtonEventArgs : EventArgs;
}

namespace System.Windows.Interop
{
    public class WindowInteropHelper(Window window)
    {
        public nint Handle => 0;

        public nint EnsureHandle()
        {
            _ = window;
            return 0;
        }
    }
}

namespace System.Windows.Media
{
    public sealed record Brush(object Key);

    public sealed record FontFamily;

    public class ImageSource;

    public readonly record struct DpiScale(double DpiScaleX);

    public static class VisualTreeHelper
    {
        public static DpiScale GetDpi(Window window) => new(IsItGreenYet.Golden.Fake.DpiScale);
    }

    /// <summary>只有縮放的矩陣。</summary>
    public struct Matrix
    {
        public static Matrix Identity => new() { M11 = 1, M22 = 1 };

        public double M11 { get; private set; }

        public double M22 { get; private set; }

        public void Scale(double scaleX, double scaleY) => (M11, M22) = (M11 * scaleX, M22 * scaleY);

        public void Invert() => (M11, M22) = (1.0 / M11, 1.0 / M22);
    }
}

namespace System.Windows.Media.Imaging
{
    public enum BitmapCreateOptions
    {
        None,
    }

    public enum BitmapCacheOption
    {
        OnLoad,
    }

    public sealed class BitmapFrame(int index, int width) : ImageSource
    {
        public int Index => index;

        public int PixelWidth => width;
    }

    public sealed class BitmapDecoder
    {
        public IReadOnlyList<BitmapFrame> Frames { get; } =
            [.. IsItGreenYet.Golden.Fake.IconFrames.Select((width, index) => new BitmapFrame(index, width))];

        public static BitmapDecoder Create(Uri uri, BitmapCreateOptions options, BitmapCacheOption cache) => new();
    }
}

namespace System.Windows.Threading
{
    public enum DispatcherPriority
    {
        Background,
        Normal,
    }

    /// <summary>排進去的工作由產生器一個一個執行。</summary>
    public sealed class Dispatcher
    {
        private readonly Queue<Action> _queue = new();

        public void InvokeAsync(Action action, DispatcherPriority priority = DispatcherPriority.Normal) => _queue.Enqueue(action);

        public void BeginInvoke(Action action) => _queue.Enqueue(action);

        public bool RunNext()
        {
            if (!_queue.TryDequeue(out var action))
            {
                return false;
            }

            action();
            return true;
        }
    }

    public sealed class DispatcherTimer
    {
        private TimeSpan _startedAt;

        public static HashSet<DispatcherTimer> Started { get; } = [];

        public event EventHandler? Tick;

        public TimeSpan Interval { get; set; }

        public bool IsEnabled => Started.Contains(this);

        /// <summary>多久之後會觸發。</summary>
        public TimeSpan Remaining => Interval - (IsItGreenYet.Golden.Fake.Time.Elapsed - _startedAt);

        public void Start()
        {
            _startedAt = IsItGreenYet.Golden.Fake.Time.Elapsed;
            Started.Add(this);
        }

        public void Stop() => Started.Remove(this);

        public void FireIfDue()
        {
            if (IsEnabled && Remaining <= TimeSpan.Zero)
            {
                Tick?.Invoke(this, EventArgs.Empty);
            }
        }
    }
}

namespace System.Drawing
{
    /// <summary>記得自己有沒有角標。</summary>
    public sealed class Icon(bool badge) : IDisposable
    {
        public bool Badge => badge;

        public void Dispose()
        {
        }
    }
}

namespace System.Windows.Forms
{
    public enum MouseButtons
    {
        Left,
        Right,
    }

    public class MouseEventArgs(MouseButtons button) : EventArgs
    {
        public MouseButtons Button => button;
    }

    public static class SystemInformation
    {
        public static System.Drawing.Size SmallIconSize { get; } = new(16, 16);
    }

    public sealed record Font
    {
        public float SizeInPoints => 9;
    }

    public class ToolStripItem(string text)
    {
        public string Text { get; set; } = text;
    }

    public sealed class ToolStripSeparator() : ToolStripItem("-");

    public sealed class ToolStripMenuItem(string text, object? image, EventHandler onClick) : ToolStripItem(text)
    {
        public object? Image => image;

        public void PerformClick() => onClick(this, EventArgs.Empty);
    }

    public sealed class ContextMenuStrip : IDisposable
    {
        public event CancelEventHandler? Opening;

        public List<ToolStripItem> Items { get; } = [];

        public Font Font { get; set; } = new();

        public void Open() => Opening?.Invoke(this, new CancelEventArgs());

        public void Dispose()
        {
        }
    }

    /// <summary>記下說明文字與圖示各設了幾次。</summary>
    public sealed class NotifyIcon : IDisposable
    {
        private string _text = string.Empty;
        private System.Drawing.Icon? _icon;

        public NotifyIcon() => Last = this;

        public event EventHandler<MouseEventArgs>? MouseClick;

        /// <summary>最近建立的那一個（App 的欄位是 private）。</summary>
        public static NotifyIcon? Last { get; private set; }

        public int TextChanges { get; private set; }

        public int IconChanges { get; private set; }

        public ContextMenuStrip? ContextMenuStrip { get; set; }

        public bool Visible { get; set; }

        public string Text
        {
            get => _text;
            set
            {
                ArgumentOutOfRangeException.ThrowIfGreaterThan(value.Length, 127);
                _text = value;
                TextChanges++;
            }
        }

        public System.Drawing.Icon? Icon
        {
            get => _icon;
            set
            {
                _icon = value;
                IconChanges++;
            }
        }

        public void Click(MouseButtons button) => MouseClick?.Invoke(this, new MouseEventArgs(button));

        public void Dispose()
        {
        }
    }

    public sealed record Screen(System.Drawing.Rectangle WorkingArea)
    {
        public static Screen[] AllScreens { get; set; } = [];

        public static Screen? PrimaryScreen { get; set; }
    }
}

namespace IsItGreenYet.App.Localization
{
    using IsItGreenYet.Core.Localization;

    internal static class Loc
    {
        public static TextTable Texts => UiText.Of(UiText.Current);
    }
}

namespace IsItGreenYet.App.Interop
{
    internal static class DwmFrame
    {
        public static void Refresh(System.Windows.Window window)
        {
        }
    }
}

namespace IsItGreenYet.App.Services
{
    using Drawing = System.Drawing;
    using Forms = System.Windows.Forms;

    internal sealed record TrayIconPalette
    {
        public static TrayIconPalette FromResources(Func<object, object?> findResource) => new();
    }

    internal sealed record TrayMenuTheme
    {
        public static TrayMenuTheme FromResources(Func<object, object?> findResource) => new();
    }

    internal static class TrayIconFactory
    {
        public static Drawing.Icon Create(bool badge, TrayIconPalette palette, int size) => new(badge);
    }

    internal class TrayMenuRenderer(TrayMenuTheme theme)
    {
        public TrayMenuTheme Theme => theme;

        public void Apply(Forms.ContextMenuStrip menu)
        {
        }
    }

    internal sealed class MixedFontMenuRenderer(TrayMenuTheme theme) : TrayMenuRenderer(theme), IDisposable
    {
        public Forms.Font PrimaryFont { get; } = new();

        public static MixedFontMenuRenderer? TryCreate(System.Windows.Media.FontFamily family, float size, TrayMenuTheme theme) => null;

        public void Dispose()
        {
        }
    }
}

namespace IsItGreenYet.App.Views
{
    using System.Windows;
    using System.Windows.Input;
    using System.Windows.Media;
    using IsItGreenYet.Core.Notifications;

    /// <summary>ToastWindow.xaml 的部分，以及 XAML 接到的事件。</summary>
    public partial class ToastWindow
    {
        private readonly FakeImage AppIcon = new() { Width = 16 };
        private readonly FakeText TitleText = new();
        private readonly FakeText MoreText = new();
        private readonly FakeList LineList = new();

        internal string Title => TitleText.Text;

        internal string? More => MoreText.Visibility == Visibility.Visible ? MoreText.Text : null;

        internal IReadOnlyList<ToastLine>? Lines => LineList.ItemsSource;

        internal object? AppIconSource => AppIcon.Source;

        internal TimeSpan? DueIn => _hideTimer.IsEnabled ? _hideTimer.Remaining : null;

        internal void ClickClose() => OnCloseClick(this, new RoutedEventArgs());

        internal void ClickLine(int index) =>
            OnLineClick(new FrameworkElement { DataContext = Lines?.ElementAtOrDefault(index) }, new RoutedEventArgs());

        internal void PressFrame() => OnFrameMouseLeftButtonDown(this, new MouseButtonEventArgs());

        internal void ReleaseFrame() => OnFrameMouseLeftButtonUp(this, new MouseButtonEventArgs());

        private void InitializeComponent()
        {
        }

        private sealed class FakeImage : FrameworkElement
        {
            public ImageSource? Source { get; set; }
        }

        private sealed class FakeText : FrameworkElement
        {
            public string Text { get; set; } = string.Empty;
        }

        private sealed class FakeList : FrameworkElement
        {
            public IReadOnlyList<ToastLine>? ItemsSource { get; set; }
        }
    }
}
