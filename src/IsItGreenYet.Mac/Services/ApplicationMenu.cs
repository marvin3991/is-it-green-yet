using Avalonia.Controls;
using Avalonia.Input;
using IsItGreenYet.Mac.Interop;

namespace IsItGreenYet.Mac.Services;

/// <summary>
/// 螢幕最上方的程式選單（第一個，標題固定是程式名稱）。
/// </summary>
/// <remarks>
/// 要在 <see cref="MacApp.Initialize"/> 就設好：Avalonia 只在框架初始化時讀一次，沒有的話會放自己的「About Avalonia」，之後再設也不會換掉。
/// 所以這時還沒有 <see cref="MacShell"/>，動作按下去才找；換語言時只改文字，不換掉整個選單。
/// </remarks>
internal sealed class ApplicationMenu
{
    private readonly LocalizedMenuItems _items = new();

    /// <param name="shell">啟動完成之前是 null，這時按了沒有作用。</param>
    public ApplicationMenu(Func<MacShell?> shell)
    {
        Menu =
        [
            _items.Item(text => text.About, AppKit.ShowAboutPanel),
            new NativeMenuItemSeparator(),
            _items.Item(text => text.Settings, () => shell()?.OpenSettings(), new KeyGesture(Key.OemComma, KeyModifiers.Meta)),
            _items.Item(text => text.RepoManager, () => shell()?.OpenRepoManager()),
            new NativeMenuItemSeparator(),
            _items.Item(text => text.HideApp, AppKit.Hide, new KeyGesture(Key.H, KeyModifiers.Meta)),
            _items.Item(text => text.HideOthers, AppKit.HideOthers, new KeyGesture(Key.H, KeyModifiers.Meta | KeyModifiers.Alt)),
            _items.Item(text => text.ShowAll, AppKit.ShowAll),
            new NativeMenuItemSeparator(),
            _items.Item(text => text.Quit, () => shell()?.RequestExit(), new KeyGesture(Key.Q, KeyModifiers.Meta)),
        ];
    }

    public NativeMenu Menu { get; }

    public void RefreshLanguage() => _items.Refresh();
}
