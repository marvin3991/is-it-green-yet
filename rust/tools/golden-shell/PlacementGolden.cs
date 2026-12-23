using System.Globalization;
using IsItGreenYet.App.Interop;
using IsItGreenYet.Core;
using System.Windows;
using System.Windows.Media;
using Drawing = System.Drawing;
using Forms = System.Windows.Forms;

namespace IsItGreenYet.Golden;

/// <summary>儲存的位置還看不看得到，以及在主螢幕置中：剛好碰到邊、小數、縮放比例、超出整數範圍的座標。</summary>
internal sealed class WindowPlacementGolden : IGolden
{
    /// <summary>每一組的第一個是主螢幕（左、上、右、下）。</summary>
    private static readonly int[][][] ScreenSets =
    [
        [[0, 0, 1920, 1032]],
        [[0, 0, 2560, 1392], [-1920, 200, 0, 1232]],
        [[62, 40, 3840, 2160], [3840, -300, 5760, 780], [0, 2160, 1024, 2900]],
        [[0, 0, 700, 380]],
    ];

    private static readonly double[] Scales = [1, 1.25, 1.5, 1.75, 2, 1.1];

    private static readonly double[] Offsets = [-1, -0.5, -0.01, 0, 0.01, 0.5, 1];

    private static readonly double[] Extremes = [1e9, -1e9, 1e300, -1e300, double.MaxValue, double.NaN, double.PositiveInfinity];

    public string Name => "window_placement";

    public string Crate => "presenter";

    public IEnumerable<object> Lines()
    {
        var random = new Random(99);
        foreach (var screens in ScreenSets)
        {
            Forms.Screen.AllScreens = [.. screens.Select(area => new Forms.Screen(Drawing.Rectangle.FromLTRB(area[0], area[1], area[2], area[3])))];
            Forms.Screen.PrimaryScreen = Forms.Screen.AllScreens[0];
            foreach (var scale in Scales)
            {
                var toDevice = Matrix.Identity;
                toDevice.Scale(scale, scale);

                foreach (var bounds in Bounds(random, screens, scale))
                {
                    yield return new
                    {
                        screens,
                        scale = Text(scale),
                        bounds = Texts(bounds.X, bounds.Y, bounds.Width, bounds.Height),
                        visible = WindowPlacement.IntersectsAnyWorkArea(bounds, toDevice),
                    };
                }

                var fromDevice = toDevice;
                fromDevice.Invert();
                foreach (var size in (Size[])[new(1000, 640), new(600, 400), new(5000, 401.5), new(601.25, 3000), new(1919.999, 1031.5)])
                {
                    var minimum = new Size(Tuning.WindowMinWidth, Tuning.WindowMinHeight);
                    var centered = WindowPlacement.CenterOnPrimaryWorkArea(size, minimum, fromDevice);
                    yield return new
                    {
                        screens,
                        scale = Text(scale),
                        size = Texts(size.Width, size.Height),
                        centered = Texts(centered.X, centered.Y, centered.Width, centered.Height),
                    };
                }
            }
        }
    }

    private static IEnumerable<Rect> Bounds(Random random, int[][] screens, double scale)
    {
        const double width = 900;
        const double height = 600;
        var area = random.Pick(screens);
        foreach (var offset in Offsets)
        {
            // 四個邊各自剛好碰到、差一點點、進去一點點。
            var middle = (X: area[0] / scale + 5, Y: area[1] / scale + 5);
            yield return new Rect(area[2] / scale + offset, middle.Y, width, height);
            yield return new Rect(area[0] / scale - width + offset, middle.Y, width, height);
            yield return new Rect(middle.X, area[3] / scale + offset, width, height);
            yield return new Rect(middle.X, area[1] / scale - height + offset, width, height);
        }

        foreach (var extreme in Extremes)
        {
            yield return new Rect(extreme, 10, width, height);
            yield return new Rect(10, extreme, width, height);
        }

        yield return new Rect(-1e9, -1e9, 2e9, 2e9);
        yield return new Rect(10, 10, 1e300, height);
        for (var index = 0; index < 10; index++)
        {
            yield return new Rect(random.Next(-4000, 7000) + random.NextDouble(), random.Next(-3000, 4000), width, height);
        }
    }

    /// <summary>寫成可以原樣讀回來的文字，比對才不會差在 JSON 的浮點數解析。</summary>
    private static string Text(double value) => value.ToString("R", CultureInfo.InvariantCulture);

    private static string[] Texts(params double[] values) => [.. values.Select(Text)];
}
