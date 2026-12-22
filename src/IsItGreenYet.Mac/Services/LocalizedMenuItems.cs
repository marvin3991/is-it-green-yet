using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Threading;
using IsItGreenYet.Mac.Localization;

namespace IsItGreenYet.Mac.Services;

/// <summary>螢幕上方選單的項目：記住每一項的文字從哪裡來，換語言時只改文字，不換掉整個選單：換掉的話 macOS 不會跟著更新。</summary>
internal sealed class LocalizedMenuItems
{
    private readonly List<(NativeMenuItem Item, Func<MenuText, string> Text)> _items = [];

    public NativeMenuItem Item(Func<MenuText, string> text, Action action, KeyGesture? gesture = null)
    {
        var item = new NativeMenuItem { Gesture = gesture };

        // 排到 Dispatcher 執行：在原生的回呼裡丟例外會直接結束程式，不會經過未預期例外的處理。
        item.Click += (_, _) => Dispatcher.UIThread.Post(action);
        return Add(item, text);
    }

    public NativeMenuItem Submenu(Func<MenuText, string> text, NativeMenu menu) => Add(new NativeMenuItem { Menu = menu }, text);

    public void Refresh()
    {
        foreach (var (item, text) in _items)
        {
            item.Header = text(MenuText.Current);
        }
    }

    private NativeMenuItem Add(NativeMenuItem item, Func<MenuText, string> text)
    {
        item.Header = text(MenuText.Current);
        _items.Add((item, text));
        return item;
    }
}
