using System.Text.RegularExpressions;
using IsItGreenYet.Core.Localization;

namespace IsItGreenYet.Core.Tests.Localization;

/// <summary>macOS 的字串表（MacOSTextTables.cs）：沒有殘留 Windows 的用語，格式字串的參數和 Windows 的相同。</summary>
/// <remarks>直接指定平台取字串表，不改共用的 <see cref="UiText.UseMacOSWording"/>：其他測試同時在跑。</remarks>
public class MacOSWordingTests
{
    private static readonly Regex WindowsWords = new(
        @"Windows|系統匣|\btray\b|Ctrl|登錄檔|registry|認證管理員|Credential Manager|檔案總管|Explorer|\.exe|開機",
        RegexOptions.IgnoreCase | RegexOptions.CultureInvariant);

    private static readonly Regex Placeholder = new(@"\{\d+[^}]*\}", RegexOptions.CultureInvariant);

    public static TheoryData<AppLanguage> Languages => [AppLanguage.TraditionalChinese, AppLanguage.English];

    [Theory]
    [MemberData(nameof(Languages))]
    public void macOS的文字沒有Windows的用語(AppLanguage language)
    {
        var table = UiText.Of(language, macOS: true);

        var leftovers = TextTableTests.Properties
            .Where(property => WindowsWords.IsMatch((string)property.GetValue(table)!))
            .Select(property => property.Name);

        Assert.Empty(leftovers);
    }

    [Theory]
    [MemberData(nameof(Languages))]
    public void 覆寫的項目參數和原本的相同而且不是空的(AppLanguage language)
    {
        var windows = UiText.Of(language, macOS: false);
        var macOS = UiText.Of(language, macOS: true);

        foreach (var property in TextTableTests.Properties)
        {
            var original = (string)property.GetValue(windows)!;
            var text = (string)property.GetValue(macOS)!;
            Assert.False(string.IsNullOrWhiteSpace(text), property.Name);
            Assert.True(
                Placeholder.Matches(original).Select(match => match.Value).Order(StringComparer.Ordinal)
                    .SequenceEqual(Placeholder.Matches(text).Select(match => match.Value).Order(StringComparer.Ordinal)),
                property.Name);
        }
    }

    [Fact]
    public void 兩種語言覆寫的項目相同()
    {
        // 「結束」在兩個平台的中文相同，英文是 Exit 與 Quit。
        string[] englishOnly = [nameof(TextTable.MainExit), nameof(TextTable.TrayExit)];

        Assert.Equal(Overridden(AppLanguage.TraditionalChinese), Overridden(AppLanguage.English).Except(englishOnly));
    }

    [Fact]
    public void 預設是Windows的用語()
    {
        Assert.Same(UiText.Of(AppLanguage.English, macOS: false), UiText.Of(AppLanguage.English));
        Assert.Contains("Ctrl", UiText.Of(AppLanguage.TraditionalChinese).CommonSearchPlaceholder, StringComparison.Ordinal);
    }

    private static IEnumerable<string> Overridden(AppLanguage language)
    {
        var windows = UiText.Of(language, macOS: false);
        var macOS = UiText.Of(language, macOS: true);
        return TextTableTests.Properties
            .Where(property => !Equals(property.GetValue(windows), property.GetValue(macOS)))
            .Select(property => property.Name)
            .ToList();
    }
}
