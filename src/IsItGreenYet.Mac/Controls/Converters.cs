using Avalonia.Data.Converters;

namespace IsItGreenYet.Mac.Controls;

internal static class Converters
{
    /// <summary>MainViewModel.BannerTone 的值；其他值用 Warning 的外觀。</summary>
    private const string DangerTone = "Danger";

    public static FuncValueConverter<string?, bool> IsDanger { get; } = new(tone => tone == DangerTone);
}
