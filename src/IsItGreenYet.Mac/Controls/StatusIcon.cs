using Avalonia;
using Avalonia.Automation;
using Avalonia.Controls;
using Avalonia.Media;
using Avalonia.Threading;
using Avalonia.VisualTree;
using IsItGreenYet.Core.Models;
using Path = Avalonia.Controls.Shapes.Path;

namespace IsItGreenYet.Mac.Controls;

/// <summary>
/// 清單列的狀態圖示：形狀與顏色依 <see cref="State"/> 決定，名稱與 tooltip 用狀態的文字，不只靠顏色與形狀（同 Windows 版的 StatusIcon）。
/// 只有「進行中」的圓弧會轉；系統開了「減少動態效果」時是靜態圓弧。
/// </summary>
internal sealed class StatusIcon : Panel
{
    public static readonly StyledProperty<RunState?> StateProperty = AvaloniaProperty.Register<StatusIcon, RunState?>(nameof(State));

    private const double IconSize = 16;
    private const double StrokeWidth = 1.8;

    private readonly RotateTransform _spin = new();
    private readonly Path _ring;
    private readonly Path _glyph;

    static StatusIcon() => StateProperty.Changed.AddClassHandler<StatusIcon>((icon, _) => icon.Apply());

    public StatusIcon()
    {
        Width = IconSize;
        Height = IconSize;
        _ring = Line();
        _ring.RenderTransform = _spin;
        _glyph = Line();
        Children.Add(_ring);
        Children.Add(_glyph);
    }

    public RunState? State
    {
        get => GetValue(StateProperty);
        set => SetValue(StateProperty, value);
    }

    protected override void OnAttachedToVisualTree(VisualTreeAttachmentEventArgs e)
    {
        base.OnAttachedToVisualTree(e);
        ActualThemeVariantChanged += OnThemeChanged;
        Apply();
    }

    protected override void OnDetachedFromVisualTree(VisualTreeAttachmentEventArgs e)
    {
        base.OnDetachedFromVisualTree(e);
        ActualThemeVariantChanged -= OnThemeChanged;
        SpinClock.Remove(this);
    }

    internal void SetAngle(double degrees) => _spin.Angle = degrees;

    private static Path Line() => new()
    {
        Width = IconSize,
        Height = IconSize,
        StrokeThickness = StrokeWidth,
        StrokeLineCap = PenLineCap.Round,
        StrokeJoin = PenLineJoin.Round,
    };

    private void OnThemeChanged(object? sender, EventArgs e) => Apply();

    private void Apply()
    {
        if (!this.IsAttachedToVisualTree())
        {
            return;
        }

        var state = State;
        var display = state?.Display ?? DisplayState.Unknown;
        var filled = display is DisplayState.Success or DisplayState.Failure;
        var tone = Brush(ToneOf(state));

        _ring.Data = Shape(display == DisplayState.InProgress ? "Geometry.Status.Arc" : "Geometry.Status.Circle");
        _ring.Stroke = tone;
        _ring.Fill = filled ? tone : null;
        _glyph.Data = display switch
        {
            DisplayState.Success => Shape("Geometry.Status.Check"),
            DisplayState.Failure => Shape("Geometry.Status.Cross"),
            DisplayState.Waiting => Shape("Geometry.Status.ClockHands"),
            DisplayState.Cancelled => Shape("Geometry.Status.Slash"),
            DisplayState.Skipped => Shape("Geometry.Status.Dash"),
            DisplayState.Queued => Shape("Geometry.Status.CenterDot"),
            DisplayState.Unknown => Shape("Geometry.Status.Question"),
            _ => null,
        };
        _glyph.Stroke = filled ? Brush("Brush.OnFill") : tone;

        var label = string.IsNullOrEmpty(state?.Label) ? null : state.Label;
        ToolTip.SetTip(this, label);
        AutomationProperties.SetName(this, label);

        if (display == DisplayState.InProgress)
        {
            SpinClock.Add(this);
        }
        else
        {
            SpinClock.Remove(this);
            SetAngle(0);
        }
    }

    /// <summary>成功 Accent、失敗 Danger；排隊、進行中、等待核准與還沒完成的未知狀態 Warning；其他 Text Muted。</summary>
    private static string ToneOf(RunState? state) => state switch
    {
        { Display: DisplayState.Success } => "Brush.Accent",
        { Display: DisplayState.Failure } => "Brush.Danger",
        { Category: RunCategory.Pending or RunCategory.Waiting } => "Brush.Warning",
        _ => "Brush.Text.Muted",
    };

    private IBrush? Brush(string key) => this.TryFindResource(key, ActualThemeVariant, out var value) ? value as IBrush : null;

    private Geometry? Shape(string key) => this.TryFindResource(key, out var value) ? value as Geometry : null;
}

/// <summary>
/// 所有「進行中」圖示共用的時鐘：一秒 12 格、一格 30 度，同 macOS 的轉圈圖示。
/// 不用 Avalonia 的動畫：那會照螢幕更新率一直重畫，主視窗開著就一直占用 CPU。
/// </summary>
internal static class SpinClock
{
    private const int StepsPerTurn = 12;
    private const double FullTurn = 360;

    private static readonly HashSet<StatusIcon> Icons = [];
    private static readonly DispatcherTimer Timer = new(TimeSpan.FromSeconds(1d / StepsPerTurn), DispatcherPriority.Background, OnTick);

    private static bool s_enabled = true;
    private static int s_step;

    static SpinClock() => Timer.Stop();

    /// <summary>主視窗看不到，或系統開了「減少動態效果」時設成 false：計時器停掉，圖示停在原處。</summary>
    public static bool Enabled
    {
        get => s_enabled;
        set
        {
            s_enabled = value;
            Update();
        }
    }

    internal static bool IsRunning => Timer.IsEnabled;

    public static void Add(StatusIcon icon)
    {
        Icons.Add(icon);
        Update();
    }

    public static void Remove(StatusIcon icon)
    {
        Icons.Remove(icon);
        Update();
    }

    private static void Update() => Timer.IsEnabled = s_enabled && Icons.Count > 0;

    private static void OnTick(object? sender, EventArgs e)
    {
        s_step = (s_step + 1) % StepsPerTurn;
        foreach (var icon in Icons)
        {
            icon.SetAngle(s_step * FullTurn / StepsPerTurn);
        }
    }
}
