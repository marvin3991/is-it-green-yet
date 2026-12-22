using System.Text.RegularExpressions;
using System.Xml.Linq;
using Avalonia;
using Avalonia.Headless.XUnit;
using Avalonia.Media;
using Avalonia.Styling;
using IsItGreenYet.Core.Localization;

namespace IsItGreenYet.Mac.Tests;

public class PaletteTests
{
    /// <summary>WCAG 2.x 的 AA：一般大小的文字。</summary>
    private const double TextContrast = 4.5;

    /// <summary>WCAG 2.x 1.4.11：控制項的框線等非文字內容。</summary>
    private const double GraphicContrast = 3;

    public static TheoryData<string> Variants => ["Dark", "Light"];

    [AvaloniaTheory]
    [MemberData(nameof(Variants))]
    public void 文字與底色的對比足夠(string variant)
    {
        string[] backgrounds = ["Brush.Window.Background", "Brush.Surface", "Brush.Surface.Hover"];
        string[] texts = ["Brush.Text.Primary", "Brush.Text.Secondary", "Brush.Text.Muted", "Brush.Accent", "Brush.Danger", "Brush.Warning"];
        string[] fills = ["Brush.Accent", "Brush.Accent.Hover", "Brush.Accent.Pressed", "Brush.Danger", "Brush.Danger.Hover"];

        var tooLow = (from background in backgrounds from text in texts select (text, background))
            .Concat(from fill in fills select ("Brush.OnFill", fill))
            .Select(pair => (pair, Ratio: Contrast(pair.Item1, pair.Item2, variant)))
            .Where(item => item.Ratio < TextContrast)
            .Select(item => $"{item.pair} {item.Ratio:0.00}");

        Assert.Empty(tooLow);
        Assert.True(Contrast("Brush.Border", "Brush.Window.Background", variant) >= GraphicContrast);
        Assert.True(Contrast("Brush.Border", "Brush.Surface", variant) >= GraphicContrast);
    }

    private static double Contrast(string first, string second, string variant)
    {
        var (a, b) = (Luminance(ColorOf(first, variant)), Luminance(ColorOf(second, variant)));
        return (Math.Max(a, b) + 0.05) / (Math.Min(a, b) + 0.05);
    }

    private static Color ColorOf(string key, string variant)
    {
        Assert.True(Application.Current!.TryGetResource(key, variant == "Dark" ? ThemeVariant.Dark : ThemeVariant.Light, out var value), key);
        return Assert.IsAssignableFrom<ISolidColorBrush>(value).Color;
    }

    /// <summary>WCAG 的相對亮度（sRGB）。</summary>
    private static double Luminance(Color color)
    {
        static double Linear(byte channel)
        {
            var value = channel / 255d;
            return value <= 0.04045 ? value / 12.92 : Math.Pow((value + 0.055) / 1.055, 2.4);
        }

        return (0.2126 * Linear(color.R)) + (0.7152 * Linear(color.G)) + (0.0722 * Linear(color.B));
    }
}

/// <summary>讀 repo 裡的原始檔檢查：.axaml 的畫面文字一律從字串表來（同 Core.Tests 的 AppXamlTextTests），版本號和 Windows 版一致。</summary>
public class SourceTests
{
    private const int MinimumUsages = 60;

    [Fact]
    public void 用到的名稱都在字串表裡_也沒有寫死的中文()
    {
        var names = typeof(TextTable).GetProperties().Select(property => property.Name).ToHashSet(StringComparer.Ordinal);
        var used = 0;
        foreach (var file in Directory.GetFiles(SourceFolder(), "*.axaml", SearchOption.AllDirectories))
        {
            var text = Regex.Replace(File.ReadAllText(file), "<!--.*?-->", string.Empty, RegexOptions.Singleline);
            foreach (Match match in Regex.Matches(text, @"\{l:T\s+([^}\s]+)\s*\}"))
            {
                used++;
                Assert.True(names.Contains(match.Groups[1].Value), $"{Path.GetFileName(file)} 用到字串表沒有的「{match.Groups[1].Value}」");
            }

            Assert.DoesNotMatch(@"[\u4e00-\u9fff]", text);
        }

        Assert.True(used >= MinimumUsages, $"只找到 {used} 個，掃描的路徑可能不對");
    }

    [Fact]
    public void 版本和Windows版相同()
    {
        static string VersionOf(string path) => XDocument.Load(path).Descendants("Version").Single().Value;

        var source = SourceFolder();
        Assert.Equal(
            VersionOf(Path.Combine(source, "..", "IsItGreenYet.App", "IsItGreenYet.App.csproj")),
            VersionOf(Path.Combine(source, "IsItGreenYet.Mac.csproj")));
    }

    private static string SourceFolder()
    {
        for (var directory = new DirectoryInfo(AppContext.BaseDirectory); directory is not null; directory = directory.Parent)
        {
            var source = Path.Combine(directory.FullName, "src", "IsItGreenYet.Mac");
            if (Directory.Exists(source))
            {
                return source;
            }
        }

        throw new DirectoryNotFoundException("找不到 src/IsItGreenYet.Mac。");
    }
}
