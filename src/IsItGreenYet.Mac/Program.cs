using System.Runtime.Versioning;
using Avalonia;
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
            .With(new MacOSPlatformOptions
            {
                // 啟動時不出現在 Dock；有視窗時才由 DockPresence 打開。
                ShowInDock = false,

                // 「隱藏」「結束」等項目自己放（MacShell.CreateApplicationMenu），文字才會跟著介面語言。
                DisableDefaultApplicationMenuItems = true,
            });
    }
}
