using System.Runtime.Versioning;
using Avalonia;
using Avalonia.Media;
using IsItGreenYet.Core.Localization;

[assembly: SupportedOSPlatform("macos")]

namespace IsItGreenYet.Mac;

internal static class Program
{
    [STAThread]
    public static int Main(string[] args) => BuildAvaloniaApp().StartWithClassicDesktopLifetime(args);

    private static AppBuilder BuildAvaloniaApp()
    {
        // 要早於任何文字，包括啟動失敗的錯誤對話框。
        UiText.UseMacOSWording = true;
        return AppBuilder.Configure<MacApp>()
            .UseAvaloniaNative()
            .UseSkia()
            .UseHarfBuzz()
            .With(SystemFonts())
            .With(new MacOSPlatformOptions
            {
                // 啟動時不出現在 Dock；有視窗時才由 DockPresence 打開。
                ShowInDock = false,

                // 「隱藏」「結束」等項目自己放（MacShell.CreateApplicationMenu），文字才會跟著介面語言。
                DisableDefaultApplicationMenuItems = true,
            });
    }

    /// <summary>系統字型：英數是 SF，中文是蘋方繁體。不指定的話 Skia 會選 Helvetica，中文字形跟著系統語言，不一定是繁體。</summary>
    internal static FontManagerOptions SystemFonts() => new()
    {
        DefaultFamilyName = ".AppleSystemUIFont",
        FontFallbacks = [new FontFallback { FontFamily = new FontFamily("PingFang TC") }],
    };
}
