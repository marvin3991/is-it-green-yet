using Avalonia;
using Avalonia.Controls;

namespace IsItGreenYet.Mac.Services;

/// <summary>
/// 有任何一個視窗看得到時，程式出現在 Dock 與 ⌘Tab、螢幕上方有自己的選單；全部關掉或收起來之後只留選單列圖示。提示視窗不算。
/// </summary>
internal sealed class DockPresence(Action<bool> setShownInDock)
{
    private readonly HashSet<Window> _visible = [];

    public void Track(Window window)
    {
        window.PropertyChanged += OnPropertyChanged;
        window.Closed += (_, _) =>
        {
            window.PropertyChanged -= OnPropertyChanged;
            Update(window, visible: false);
        };
    }

    private void OnPropertyChanged(object? sender, AvaloniaPropertyChangedEventArgs e)
    {
        if (e.Property == Visual.IsVisibleProperty && sender is Window window)
        {
            Update(window, window.IsVisible);
        }
    }

    private void Update(Window window, bool visible)
    {
        var before = _visible.Count > 0;
        _ = visible ? _visible.Add(window) : _visible.Remove(window);
        var after = _visible.Count > 0;
        if (before != after)
        {
            setShownInDock(after);
        }
    }
}
