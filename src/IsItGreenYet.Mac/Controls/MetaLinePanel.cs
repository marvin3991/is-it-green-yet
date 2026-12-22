using Avalonia;
using Avalonia.Controls;

namespace IsItGreenYet.Mac.Controls;

/// <summary>
/// 清單列第二行：由左到右一段接一段。寬度不夠時，排不下的那一段只拿到剩下的寬度（文字自己截斷加「…」），後面的段落不顯示。
/// </summary>
/// <remarks>不用 StackPanel：它不限制子元素的寬度，會直接切掉、不加「…」。</remarks>
internal sealed class MetaLinePanel : Panel
{
    protected override Size MeasureOverride(Size availableSize)
    {
        var remaining = availableSize.Width;
        var width = 0d;
        var height = 0d;
        foreach (var child in Children)
        {
            child.Measure(new Size(remaining, availableSize.Height));
            width += child.DesiredSize.Width;
            height = Math.Max(height, child.DesiredSize.Height);
            remaining = Math.Max(0, remaining - child.DesiredSize.Width);
        }

        return new Size(Math.Min(width, availableSize.Width), height);
    }

    protected override Size ArrangeOverride(Size finalSize)
    {
        var left = 0d;
        foreach (var child in Children)
        {
            var width = Math.Min(child.DesiredSize.Width, Math.Max(0, finalSize.Width - left));
            child.Arrange(new Rect(left, 0, width, finalSize.Height));
            left += width;
        }

        return finalSize;
    }
}
