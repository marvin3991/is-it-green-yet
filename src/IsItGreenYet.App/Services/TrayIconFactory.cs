using System.Runtime.InteropServices;
using IsItGreenYet.Core;
using Drawing = System.Drawing;
using Drawing2D = System.Drawing.Drawing2D;
using Imaging = System.Drawing.Imaging;
using Media = System.Windows.Media;

namespace IsItGreenYet.App.Services;

/// <summary>
/// 系統匣角標用的顏色，全部取自 Design.xaml 既有的 token（spec §16.1：不新增任何顏色）。
/// </summary>
internal sealed record TrayIconPalette(
    Drawing.Color BadgeBackground,
    Drawing.Color BadgeMark)
{
    private const string WarningKey = "Brush.Warning";
    private const string WindowBackgroundKey = "Brush.Window.Background";

    /// <summary>從 WPF 資源取色：角標是 Window Background 底加 Warning 色的外圈與「!」（spec §7.3）。</summary>
    /// <param name="findResource">例如 <c>Application.TryFindResource</c>；找不到時回 null。</param>
    /// <exception cref="InvalidOperationException">找不到其中一個色彩資源，或它不是單色筆刷。</exception>
    public static TrayIconPalette FromResources(Func<object, object?> findResource)
    {
        ArgumentNullException.ThrowIfNull(findResource);

        return new TrayIconPalette(
            BadgeBackground: ColorOf(WindowBackgroundKey),
            BadgeMark: ColorOf(WarningKey));

        Drawing.Color ColorOf(string key) =>
            findResource(key) is Media.SolidColorBrush { Color: var color }
                ? Drawing.Color.FromArgb(color.A, color.R, color.G, color.B)
                : throw new InvalidOperationException($"找不到系統匣圖示要用的色彩資源 {key}。");
    }
}

/// <summary>
/// 系統匣圖示：固定用 App 圖示 <c>Assets/app.ico</c>（和 exe 同一份，由 tools/generate-icon.ps1 產生），不隨整體狀態改變
/// （2026-12-05 起，和 spec §12、§7.3 不同，見 docs/spec-deviations.md）。有連線問題時右下角疊加角標。
/// 沿用 SAM 的做法：GDI+ 畫點陣圖、GetHicon 後 Clone、立即 DestroyIcon。
/// </summary>
/// <remarks>
/// <para>
/// 圖示畫成系統小圖示的大小（100% 縮放 16、125% 20、150% 24），直接取 app.ico 裡同樣大小的那一格，
/// 系統匣不必再縮放，小尺寸的字形才清楚。app.ico 沒有那個大小時取最接近的一格縮放。
/// </para>
/// <para>
/// 角標的座標在邊長 <see cref="Tuning.TrayIconSize"/>（32）的格線上，畫的時候依實際大小縮放。筆畫與間距是設計選擇。
/// 不做動畫（spec §12、Q21）。
/// </para>
/// </remarks>
internal static class TrayIconFactory
{
    /// <summary>App 圖示（組件名稱是 csproj 的 AssemblyName，同 ToastWindow 標頭用的那一份）。</summary>
    private static readonly Uri AppIconUri = new("pack://application:,,,/IsItGreenYet;component/Assets/app.ico", UriKind.Absolute);

    /// <summary>角標座標的格線邊長。</summary>
    private const float Grid = Tuning.TrayIconSize;

    /// <summary>角標的圓心與半徑：外圈貼齊右下角。</summary>
    private const float BadgeCenter = Grid - BadgeRadius - BadgeRing;

    private const float BadgeRadius = 7f;

    /// <summary>
    /// 角標外圈：在深色工作列上也看得出角標的輪廓，也和底下的圖示隔開。
    /// 用和「!」相同的 Warning 色：App 圖示的外框是 Accent 青色，青色外圈會和外框黏在一起。
    /// </summary>
    private const float BadgeRing = 1.5f;

    /// <summary>
    /// 「!」的直線（上端、下端）與下方的點。含圓頭後直線佔格線 18–24、點佔 26–29，上下都離圓邊 1.5（= BadgeRadius 7 − 圓心離角標中心 4 − 半徑 1.5）。
    /// 中間空 2 格（24–26）：畫成 16×16 時一格是半個像素，這 2 格剛好是一整列像素，
    /// 直線和點才不會糊成一條；畫成 24×24 時也還有一列。
    /// </summary>
    private const float MarkStroke = 3f;

    private const float MarkTop = BadgeCenter - 4f;

    private const float MarkBottom = BadgeCenter - 1f;

    private const float MarkDotY = BadgeCenter + 4f;

    private const float MarkDotRadius = 1.5f;

    [DllImport("user32.dll", SetLastError = true)]
    [DefaultDllImportSearchPaths(DllImportSearchPath.System32)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool DestroyIcon(IntPtr handle);

    /// <summary>建立系統匣圖示。呼叫端負責 Dispose。</summary>
    /// <param name="badge">有連線問題（未登入、全域暫停、離線、持續 5xx、API 版本錯誤，spec §7.3）時疊加角標。</param>
    /// <param name="size">邊長（像素），系統小圖示的大小。</param>
    public static Drawing.Icon Create(bool badge, TrayIconPalette palette, int size)
    {
        using var bitmap = Render(badge, palette, size);

        // GetHicon 產生的是未受管理的控制代碼，Clone 出獨立副本後必須立刻銷毀，否則會漏 GDI 物件（同 SAM）。
        var handle = bitmap.GetHicon();
        try
        {
            using var temporary = Drawing.Icon.FromHandle(handle);
            return (Drawing.Icon)temporary.Clone();
        }
        finally
        {
            DestroyIcon(handle);
        }
    }

    /// <summary>畫出圖示的點陣圖（<see cref="Create"/> 與預覽共用）。呼叫端負責 Dispose。</summary>
    /// <exception cref="ArgumentOutOfRangeException"><paramref name="size"/> 不是正數。</exception>
    /// <exception cref="InvalidOperationException">找不到 App 圖示的資源。</exception>
    internal static Drawing.Bitmap Render(bool badge, TrayIconPalette palette, int size)
    {
        ArgumentNullException.ThrowIfNull(palette);
        ArgumentOutOfRangeException.ThrowIfNegativeOrZero(size);

        var bitmap = new Drawing.Bitmap(size, size, Imaging.PixelFormat.Format32bppArgb);
        try
        {
            using var graphics = Drawing.Graphics.FromImage(bitmap);
            graphics.SmoothingMode = Drawing2D.SmoothingMode.AntiAlias;
            graphics.InterpolationMode = Drawing2D.InterpolationMode.HighQualityBicubic;

            // 像素中心在 (i + 0.5, i + 0.5)：格線座標 16 剛好是兩個像素的交界，角標才會對稱。
            graphics.PixelOffsetMode = Drawing2D.PixelOffsetMode.HighQuality;
            graphics.Clear(Drawing.Color.Transparent);

            using (var frame = LoadAppIconFrame(size))
            using (var attributes = new Imaging.ImageAttributes())
            {
                // app.ico 沒有剛好這個大小時（自訂縮放比例）要縮放：邊緣取樣用鏡像的像素，不然最外一圈會和圖外的透明混成半透明。
                attributes.SetWrapMode(Drawing2D.WrapMode.TileFlipXY);
                graphics.DrawImage(frame, new Drawing.Rectangle(0, 0, size, size), 0, 0, frame.Width, frame.Height, Drawing.GraphicsUnit.Pixel, attributes);
            }

            if (badge)
            {
                var scale = size / Grid;
                graphics.ScaleTransform(scale, scale);
                DrawBadge(graphics, palette);
            }

            return bitmap;
        }
        catch
        {
            bitmap.Dispose();
            throw;
        }
    }

    /// <summary>
    /// app.ico 裡最接近 <paramref name="size"/> 的一格（ICO 裡的 PNG 原樣解碼，保留透明度）。呼叫端負責 Dispose。
    /// </summary>
    private static Drawing.Bitmap LoadAppIconFrame(int size)
    {
        System.Windows.Resources.StreamResourceInfo? resource;
        try
        {
            resource = System.Windows.Application.GetResourceStream(AppIconUri);
        }
        catch (System.IO.IOException ex)
        {
            // 找不到資源時丟的是 IOException；改成呼叫端會處理的 InvalidOperationException（建構時降級成一般視窗，之後只寫 error.log）。
            throw new InvalidOperationException("找不到 App 圖示的資源 Assets/app.ico。", ex);
        }

        if (resource is null)
        {
            throw new InvalidOperationException("找不到 App 圖示的資源 Assets/app.ico。");
        }

        using var stream = resource.Stream;
        using var icon = new Drawing.Icon(stream, size, size);
        return icon.ToBitmap();
    }

    /// <summary>右下角的角標：先用 Warning 色描外圈（隔開底下的圖示），再畫深色圓與 Warning 色的「!」（直線＋點，不用文字）。</summary>
    private static void DrawBadge(Drawing.Graphics graphics, TrayIconPalette palette)
    {
        using (var ringBrush = new Drawing.SolidBrush(palette.BadgeMark))
        {
            FillCircle(graphics, ringBrush, BadgeCenter, BadgeCenter, BadgeRadius + BadgeRing);
        }

        using (var background = new Drawing.SolidBrush(palette.BadgeBackground))
        {
            FillCircle(graphics, background, BadgeCenter, BadgeCenter, BadgeRadius);
        }

        using var markPen = new Drawing.Pen(palette.BadgeMark, MarkStroke)
        {
            StartCap = Drawing2D.LineCap.Round,
            EndCap = Drawing2D.LineCap.Round,
        };
        using var markBrush = new Drawing.SolidBrush(palette.BadgeMark);
        graphics.DrawLine(markPen, BadgeCenter, MarkTop, BadgeCenter, MarkBottom);
        FillCircle(graphics, markBrush, BadgeCenter, MarkDotY, MarkDotRadius);
    }

    private static void FillCircle(Drawing.Graphics graphics, Drawing.Brush brush, float centerX, float centerY, float radius) =>
        graphics.FillEllipse(brush, centerX - radius, centerY - radius, radius * 2, radius * 2);
}
