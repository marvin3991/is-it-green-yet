using IsItGreenYet.Core.Localization;

namespace IsItGreenYet.App.Localization;

/// <summary>App 的 <c>Loc</c> 屬於 WPF 專案；連結進來的檔案只用到字串表與格式化，轉給 Core。</summary>
internal static class Loc
{
    public static TextTable Texts => UiText.Of(UiText.Current);

    public static string Format(string format, params object?[] args) => UiText.Format(format, args);
}
