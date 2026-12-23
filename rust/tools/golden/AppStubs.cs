using IsItGreenYet.Core.Localization;

namespace IsItGreenYet.App.Localization
{
    /// <summary>App 的 <c>Loc</c> 屬於 WPF 專案；連結進來的檔案只用到字串表與格式化，轉給 Core。</summary>
    internal static class Loc
    {
        public static TextTable Texts => UiText.Of(UiText.Current);

        public static string Format(string format, params object?[] args) => UiText.Format(format, args);
    }
}

namespace IsItGreenYet.App
{
    /// <summary>App 的 <c>AppHost</c> 會建立引擎與 HTTP；ViewModel 只用到它的版本文字。</summary>
    internal static class AppHost
    {
        public static string DisplayVersion => "9.8.7";
    }
}
