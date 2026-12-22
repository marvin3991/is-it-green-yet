using IsItGreenYet.Core.Auth;

namespace IsItGreenYet.Mac.Services;

/// <summary>
/// 執行 gh 之前先找到它的完整路徑。從 Finder、Dock 或登入項目啟動的程式，PATH 只有 <c>/usr/bin:/bin:/usr/sbin:/sbin</c>，
/// 沒有 Homebrew 的資料夾，只用檔名「gh」會找不到，變成「沒有安裝 gh」。
/// </summary>
/// <remarks>先照 PATH 找（從終端機啟動時尊重使用者的順序），再找常見的安裝位置。每次都重新找：執行中才裝好 gh 時，按「重新檢查」就找得到。</remarks>
internal sealed class GhLocatingProcessRunner(
    IProcessRunner inner,
    Func<string?> searchPath,
    IReadOnlyList<string> commonDirectories,
    Func<string, bool> isExecutable) : IProcessRunner
{
    private const UnixFileMode AnyExecute = UnixFileMode.UserExecute | UnixFileMode.GroupExecute | UnixFileMode.OtherExecute;

    public static GhLocatingProcessRunner CreateDefault() => new(
        new ProcessRunner(),
        () => Environment.GetEnvironmentVariable("PATH"),
        [
            "/opt/homebrew/bin", // Homebrew（Apple Silicon）
            "/usr/local/bin",    // gh 官方的 .pkg、Homebrew（Intel）
            "/opt/local/bin",    // MacPorts
            Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".local", "bin"),
        ],
        IsExecutableFile);

    public Task<ProcessResult> RunAsync(
        string fileName,
        IReadOnlyList<string> arguments,
        IReadOnlyCollection<string> removeEnvironmentVariables,
        TimeSpan timeout,
        CancellationToken ct) =>
        inner.RunAsync(Locate(fileName), arguments, removeEnvironmentVariables, timeout, ct);

    /// <summary>找不到時原樣交給 <paramref name="fileName"/>：啟動會失敗，畫面照常顯示「沒有安裝 gh」。</summary>
    internal string Locate(string fileName)
    {
        if (fileName.Contains(Path.DirectorySeparatorChar))
        {
            return fileName;
        }

        // 只看絕對路徑：PATH 裡的相對路徑跟著目前資料夾變，可能執行到別人放的 gh。
        return (searchPath() ?? string.Empty)
            .Split(Path.PathSeparator, StringSplitOptions.RemoveEmptyEntries)
            .Concat(commonDirectories)
            .Where(Path.IsPathFullyQualified)
            .Select(directory => Path.Combine(directory, fileName))
            .FirstOrDefault(isExecutable) ?? fileName;
    }

    private static bool IsExecutableFile(string path)
    {
        try
        {
            return File.Exists(path) && (File.GetUnixFileMode(path) & AnyExecute) != 0;
        }
        catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
        {
            return false;
        }
    }
}
