using System.IO.Pipes;
using System.Security.Cryptography;
using System.Text;

namespace IsItGreenYet.Mac.Services;

/// <summary>
/// 同一個資料夾只跑一份。從 Finder 或 Dock 再開一次時 macOS 自己會喚回原本那一份，不會走到這裡；
/// 直接執行 .app 裡的執行檔、<c>open -n</c> 或登入項目才會真的多一個行程，由它通知原本那一份後結束。
/// </summary>
/// <remarks>
/// 不用具名 Mutex：.NET 在 macOS 上的 <c>Local\</c> 名稱只在同一個 session（終端機分頁）內有效，Finder 與終端機各開一份時擋不住。
/// 用資料夾裡的檔案鎖，行程當掉時系統會自動放開。
/// </remarks>
internal sealed class SingleInstance : IDisposable
{
    private const string LockFileName = "instance.lock";
    private const string PipePrefix = "IsItGreenYet-";

    /// <summary>名稱要短：macOS 的 socket 路徑上限是 104 bytes，暫存資料夾本身就占了約 50。</summary>
    private const int PipeHashLength = 8;

    /// <summary>第二份等第一份回應的時間：第一份可能剛啟動、還沒開始聽。</summary>
    private static readonly TimeSpan ResponseTimeout = TimeSpan.FromSeconds(3);

    /// <summary>連線中斷後隔多久再連一次。</summary>
    private static readonly TimeSpan ReconnectDelay = TimeSpan.FromMilliseconds(50);

    private static readonly byte[] Acknowledgement = [1];

    private readonly FileStream _lock;
    private readonly CancellationTokenSource _stop = new();

    private SingleInstance(FileStream fileLock, string pipeName)
    {
        _lock = fileLock;
        PipeName = pipeName;
    }

    internal string PipeName { get; }

    /// <summary>監聽出錯（例如暫存資料夾被清掉）時隔多久再試，不會一直空轉。</summary>
    internal TimeSpan RetryDelay { get; set; } = TimeSpan.FromSeconds(5);

    /// <summary>另一份要求把視窗叫出來（在背景執行緒上觸發）。</summary>
    public event Action? ActivationRequested;

    /// <summary>取得鎖；已經有一份在跑時回 null。</summary>
    /// <exception cref="UnauthorizedAccessException">資料夾不能寫。</exception>
    public static SingleInstance? TryAcquire(string rootDirectory)
    {
        try
        {
            return Acquire(rootDirectory);
        }
        catch (IOException)
        {
            return null;
        }
    }

    /// <summary>取得鎖，失敗時丟出原因：鎖被占用，或其他寫不進去的情況（例如磁碟滿了），兩者都是 IOException。</summary>
    /// <exception cref="IOException">拿不到鎖。</exception>
    /// <exception cref="UnauthorizedAccessException">資料夾不能寫。</exception>
    public static SingleInstance Acquire(string rootDirectory)
    {
        var stream = new FileStream(Path.Combine(rootDirectory, LockFileName), FileMode.OpenOrCreate, FileAccess.ReadWrite, FileShare.None);
        return new SingleInstance(stream, PipeNameOf(rootDirectory));
    }

    /// <summary>請已經在跑的那一份把視窗叫出來。對方沒有回應時回 false。</summary>
    public static async Task<bool> RequestActivationAsync(string rootDirectory)
    {
        using var timeout = new CancellationTokenSource(ResponseTimeout);
        try
        {
            while (!await TryRequestActivationAsync(rootDirectory, timeout.Token).ConfigureAwait(false))
            {
                await Task.Delay(ReconnectDelay, timeout.Token).ConfigureAwait(false);
            }

            return true;
        }
        catch (Exception ex) when (ex is OperationCanceledException or UnauthorizedAccessException)
        {
            return false;
        }
    }

    /// <summary>
    /// 連一次。沒收到回覆就斷線時回 false：對方剛回覆完上一個通知、正在換下一個連線，這時連上的是快關掉的那一個，要再連一次。
    /// </summary>
    private static async Task<bool> TryRequestActivationAsync(string rootDirectory, CancellationToken ct)
    {
        try
        {
            await using var client = new NamedPipeClientStream(
                ".", PipeNameOf(rootDirectory), PipeDirection.In, PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
            await client.ConnectAsync(ct).ConfigureAwait(false);

            // 等到回覆才斷線：對方接受連線時要查這一端的使用者，太早斷線會查不到。
            return await client.ReadAsync(new byte[Acknowledgement.Length], ct).ConfigureAwait(false) > 0;
        }
        catch (IOException)
        {
            return false;
        }
    }

    /// <param name="reportError">監聽失敗時呼叫，連續失敗只報第一次；只影響「喚回既有視窗」，程式照常執行。</param>
    public void StartListening(Action<string, Exception> reportError) => _ = Task.Run(() => ListenAsync(reportError));

    public void Dispose()
    {
        _stop.Cancel();
        _lock.Dispose();
    }

    private async Task ListenAsync(Action<string, Exception> reportError)
    {
        var failing = false;
        while (!_stop.IsCancellationRequested)
        {
            try
            {
                // CurrentUserOnly：同一台電腦的其他使用者連不進來。連上就是要求喚回，沒有其他內容。
                await using var server = new NamedPipeServerStream(
                    PipeName, PipeDirection.Out, maxNumberOfServerInstances: 1, PipeTransmissionMode.Byte,
                    PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
                await server.WaitForConnectionAsync(_stop.Token).ConfigureAwait(false);
                await server.WriteAsync(Acknowledgement, _stop.Token).ConfigureAwait(false);
                failing = false;
                ActivationRequested?.Invoke();
            }
            catch (OperationCanceledException)
            {
                return;
            }
            catch (Exception ex)
            {
                if (!failing)
                {
                    failing = true;
                    reportError("等待重複啟動的通知失敗", ex);
                }

                await Task.Delay(RetryDelay, _stop.Token).ConfigureAwait(ConfigureAwaitOptions.SuppressThrowing);
            }
        }
    }

    private static string PipeNameOf(string rootDirectory) =>
        PipePrefix + Convert.ToHexString(SHA256.HashData(Encoding.UTF8.GetBytes(Path.GetFullPath(rootDirectory))))[..PipeHashLength];
}
