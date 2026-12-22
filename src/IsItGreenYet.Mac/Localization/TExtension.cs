using Avalonia.Data;
using IsItGreenYet.App.Localization;

namespace IsItGreenYet.Mac.Localization;

/// <summary>
/// XAML 的畫面文字：<c>{l:T 名稱}</c> 繫結到目前語言的字串表（同 Windows 版的 TExtension）。換語言時（<see cref="Loc.Apply"/>）即時更新。
/// </summary>
/// <remarks>名稱寫錯時畫面是空的、編譯也抓不到，由 Mac.Tests 的 AxamlTextTests 掃描所有 .axaml 擋下來。</remarks>
public sealed class TExtension(string key)
{
    public object ProvideValue() => new ReflectionBinding(nameof(Loc.Table) + "." + key)
    {
        Source = Loc.Instance,
        Mode = BindingMode.OneWay,
    };
}
