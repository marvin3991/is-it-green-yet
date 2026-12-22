using System.Runtime.CompilerServices;
using System.Runtime.Versioning;
using Avalonia;
using Avalonia.Headless;
using IsItGreenYet.Core.Localization;
using IsItGreenYet.Mac.Tests;

[assembly: AvaloniaTestApplication(typeof(TestAppBuilder))]
[assembly: SupportedOSPlatform("macos")]

// 介面語言（UiText.Current）與 UI 執行緒是整個行程共用的，不能同時跑。
[assembly: CollectionBehavior(DisableTestParallelization = true)]

namespace IsItGreenYet.Mac.Tests;

/// <summary>無畫面的 Avalonia：真的排版與 Skia 繪圖，滑鼠與鍵盤用模擬的。</summary>
public static class TestAppBuilder
{
    public static AppBuilder BuildAvaloniaApp()
    {
        return AppBuilder.Configure<MacApp>()
            .UseSkia()
            .UseHarfBuzz()
            .With(Program.SystemFonts())
            .UseHeadless(new AvaloniaHeadlessPlatformOptions { UseHeadlessDrawing = false });
    }

    /// <summary>同 Program：任何測試開始之前就換成 macOS 的用語。</summary>
    [ModuleInitializer]
    internal static void UseMacOSWording() => UiText.UseMacOSWording = true;
}
