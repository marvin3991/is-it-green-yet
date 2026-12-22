using IsItGreenYet.Core;

namespace IsItGreenYet.Mac.Services;

/// <summary>授權與第三方聲明的全文：Core 內嵌的 LICENSE 與聲明，加上 macOS 版多帶的元件。</summary>
internal static class MacNotices
{
    private const string Resource = "IsItGreenYet.Mac.Legal.THIRD-PARTY-NOTICES.macos.md";

    /// <exception cref="IOException">讀不到內嵌的內容。</exception>
    public static string ReadAll()
    {
        using var stream = typeof(MacNotices).Assembly.GetManifestResourceStream(Resource)
            ?? throw new IOException($"找不到內嵌資源 {Resource}。");
        using var reader = new StreamReader(stream);
        return reader.ReadToEnd() + "\n" + EmbeddedNotices.ReadAll();
    }
}
