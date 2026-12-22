using Avalonia;
using Avalonia.Controls;
using Avalonia.VisualTree;

namespace IsItGreenYet.Mac.Controls;

/// <summary>
/// 清單列第二行：由左到右一段接一段，文字的基線對齊。寬度不夠時，排不下的那一段只拿到剩下的寬度（文字自己截斷加「…」），後面的段落不顯示。
/// </summary>
/// <remarks>
/// 不用 StackPanel：它不限制子元素的寬度，會直接切掉、不加「…」；而且含中文的段落行高比純英文的高，置中排列時文字會一高一低。
/// </remarks>
internal sealed class MetaLinePanel : Panel
{
    protected override Size MeasureOverride(Size availableSize)
    {
        var remaining = availableSize.Width;
        var width = 0d;
        var above = 0d;
        var below = 0d;
        foreach (var child in Children)
        {
            child.Measure(new Size(remaining, availableSize.Height));
            var baseline = BaselineOf(child);
            above = Math.Max(above, baseline);
            below = Math.Max(below, child.DesiredSize.Height - baseline);
            width += child.DesiredSize.Width;
            remaining = Math.Max(0, remaining - child.DesiredSize.Width);
        }

        return new Size(Math.Min(width, availableSize.Width), above + below);
    }

    protected override Size ArrangeOverride(Size finalSize)
    {
        var baseline = Children.Select(BaselineOf).DefaultIfEmpty().Max();
        var left = 0d;
        foreach (var child in Children)
        {
            var width = Math.Min(child.DesiredSize.Width, Math.Max(0, finalSize.Width - left));
            child.Arrange(new Rect(left, baseline - BaselineOf(child), width, child.DesiredSize.Height));
            left += width;
        }

        return finalSize;
    }

    /// <summary>第一行文字的基線離子元素上緣多遠；文字連結是內距為 0 的按鈕，看它裡面的文字。隱藏的段落不佔位。</summary>
    private static double BaselineOf(Control child) =>
        child.IsVisible && (child as TextBlock ?? child.FindDescendantOfType<TextBlock>()) is { } text ? text.TextLayout.Baseline : 0;
}
