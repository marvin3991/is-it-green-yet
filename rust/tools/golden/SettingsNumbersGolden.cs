using System.Text;

namespace IsItGreenYet.Golden;

/// <summary>
/// 設定頁的數字欄位先做 NFKC 再解析（<c>SettingsViewModel.TryParseInRange</c>）：全形數字、上標、圓圈數字都算數字。
/// 列出 NFKC 之後只剩數字、正負號與空白的每一個字元；其他字元一律不會變成數字。
/// </summary>
internal sealed class DigitNormalizationGolden : IGolden
{
    /// <summary>.NET 的 Normalize 對 U+FFFE 丟例外；輸入框打不出這個字元。</summary>
    private const int NotNormalizable = 0xFFFE;

    public string Name => "settings_digit_normalization";

    public string Crate => "presenter";

    public IEnumerable<object> Lines()
    {
        for (var value = 0; value <= 0x10FFFF; value++)
        {
            if (!Rune.TryCreate(value, out var rune) || value == NotNormalizable)
            {
                continue;
            }

            var normalized = rune.ToString().Normalize(NormalizationForm.FormKC).Trim();
            if (normalized.All(c => char.IsAsciiDigit(c) || c is '+' or '-'))
            {
                yield return new { code = value, text = normalized };
            }
        }
    }
}
