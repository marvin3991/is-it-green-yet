using System.Diagnostics.CodeAnalysis;
using System.Xml;
using System.Xml.Linq;
using IsItGreenYet.App.Localization;

namespace IsItGreenYet.Mac.Services;

/// <summary>
/// 登入時自動啟動：在 <c>~/Library/LaunchAgents</c> 放一個 plist，下次登入時由 launchd 以 <see cref="BackgroundArgument"/> 啟動，只出現在選單列。
/// 對應 Windows 版的 StartupManager；約定相同：以檔案的實際狀態為準，指向的執行檔已經不在時算沒啟用。
/// </summary>
/// <remarks>
/// 只寫檔、不呼叫 launchctl：載入當下就會再啟動一份。
/// 使用者在「系統設定 > 一般 > 登入項目」關掉時檔案還在，這裡看不出來，設定頁仍顯示已勾選。
/// </remarks>
internal sealed class LoginItemManager(string launchAgentsDirectory, Func<string?> executablePath)
{
    /// <summary>看到這個參數就不顯示主視窗（和 Windows 版的 <c>--tray</c> 同名，兩個平台的說明才一致）。</summary>
    public const string BackgroundArgument = "--tray";

    internal const string Label = "com.marvin3991.isitgreenyet";

    /// <summary>
    /// 帶隔離標記的程式直接從下載位置執行時，macOS 會把它搬到這個隨機的唯讀位置（App Translocation），下次登入時路徑就不在了。
    /// </summary>
    private const string TranslocationFolder = "/AppTranslocation/";

    private const string BundleExecutableFolder = ".app/Contents/MacOS/";

    public static LoginItemManager CreateDefault() => new(
        Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), "Library", "LaunchAgents"),
        () => Environment.ProcessPath);

    internal string PlistPath => Path.Combine(launchAgentsDirectory, Label + ".plist");

    public bool IsEnabled() => RegisteredExecutable() is { } path && File.Exists(path);

    /// <summary>
    /// 已啟用，但指向另一份程式（例如移到「應用程式」之前的位置）：儲存設定時改成目前這一份。
    /// 目前這一份不能登記（被系統搬到隨機位置），或不是打包好的 .app（開發時的 bin/Debug）時維持原本登記的。
    /// </summary>
    public bool NeedsRewrite() =>
        IsEnabled()
        && CanRegister(executablePath(), out var executable)
        && executable.Contains(BundleExecutableFolder, StringComparison.Ordinal)
        && RegisteredExecutable() != executable;

    /// <exception cref="InvalidOperationException">寫入失敗；訊息（目前的語言）可以直接顯示給使用者。</exception>
    public void SetEnabled(bool enabled)
    {
        try
        {
            if (!enabled)
            {
                File.Delete(PlistPath);
                return;
            }

            if (!CanRegister(executablePath(), out var executable))
            {
                throw new InvalidOperationException(Loc.Texts.StartupAutoStartNoPath);
            }

            Directory.CreateDirectory(launchAgentsDirectory);

            // 先寫暫存檔再換上去：寫到一半失敗時，不會留下 launchd 讀不懂的檔案。
            var temporary = PlistPath + ".tmp";
            File.WriteAllText(temporary, BuildPlist(executable));
            File.Move(temporary, PlistPath, overwrite: true);
        }
        catch (DirectoryNotFoundException) when (!enabled)
        {
            // 資料夾不存在，本來就沒有啟用。
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            throw new InvalidOperationException(Loc.Format(Loc.Texts.StartupAutoStartFailed, ex.Message), ex);
        }
    }

    internal static string BuildPlist(string executable)
    {
        var document = new XDocument(
            new XDocumentType("plist", "-//Apple//DTD PLIST 1.0//EN", "http://www.apple.com/DTDs/PropertyList-1.0.dtd", null),
            new XElement("plist",
                new XAttribute("version", "1.0"),
                new XElement("dict",
                    new XElement("key", "Label"), new XElement("string", Label),
                    new XElement("key", "ProgramArguments"),
                    new XElement("array", new XElement("string", executable), new XElement("string", BackgroundArgument)),
                    new XElement("key", "RunAtLoad"), new XElement("true"),
                    // 沒寫的話 launchd 當成背景工作，會壓低 CPU 與磁碟的優先順序。
                    new XElement("key", "ProcessType"), new XElement("string", "Interactive"))));
        return "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n" + document + "\n";
    }

    private static bool CanRegister([NotNullWhen(true)] string? path, [NotNullWhen(true)] out string? executable)
    {
        executable = path;
        return !string.IsNullOrEmpty(path) && !path.Contains(TranslocationFolder, StringComparison.Ordinal);
    }

    /// <summary>plist 裡登記的執行檔；沒有檔案、讀不到或看不懂時回 null（設定頁顯示沒有勾選，不讓它開不起來）。</summary>
    private string? RegisteredExecutable()
    {
        try
        {
            // 不連網抓 DTD。
            using var reader = XmlReader.Create(PlistPath, new XmlReaderSettings { DtdProcessing = DtdProcessing.Ignore, XmlResolver = null });
            var arguments = XDocument.Load(reader).Descendants("key").FirstOrDefault(key => key.Value == "ProgramArguments");
            return arguments?.ElementsAfterSelf().FirstOrDefault()?.Elements("string").FirstOrDefault()?.Value;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException or XmlException)
        {
            return null;
        }
    }
}
