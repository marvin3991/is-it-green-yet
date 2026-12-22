using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using IsItGreenYet.Core.Auth;
using IsItGreenYet.Mac.Interop;

namespace IsItGreenYet.Mac.Services;

/// <summary>
/// 鑰匙圈的 <see cref="ICredentialStore"/> 實作：登入鑰匙圈裡的一般密碼，服務名稱是 target。
/// </summary>
/// <remarks>
/// 約定同 WindowsCredentialStore：找不到回 null，其他失敗丟 <see cref="Win32Exception"/>（訊息是系統的說明、錯誤碼是 OSStatus）。
/// 直接呼叫 Security.framework，不用 <c>/usr/bin/security</c>：那要把 PAT 寫在指令參數裡，別的程式看得到。
/// 例外訊息絕不帶 secret 的內容。
/// </remarks>
internal sealed unsafe partial class KeychainCredentialStore : ICredentialStore
{
    private const string SecurityLibrary = "/System/Library/Frameworks/Security.framework/Security";

    // OSStatus，出自 SecBase.h。
    private const int Success = 0;               // errSecSuccess
    private const int ItemNotFound = -25300;     // errSecItemNotFound

    /// <summary>帳號欄位：一個服務只存一把 PAT，固定這個值，在「鑰匙圈存取」裡也看得懂。</summary>
    private const string Account = "PAT";

    private static readonly nint Security = NativeLibrary.Load(SecurityLibrary);

    public string? Read(string target)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(target);

        return WithItem(target, item =>
        {
            var query = CoreFoundation.CreateDictionary(
                [.. item,
                (Constant("kSecReturnData"), CoreFoundation.Constant("kCFBooleanTrue")),
                (Constant("kSecMatchLimit"), Constant("kSecMatchLimitOne"))]);
            try
            {
                var status = SecItemCopyMatching(query, out var data);
                if (status == ItemNotFound)
                {
                    return null;
                }

                ThrowIfFailed(status);
                try
                {
                    return Encoding.UTF8.GetString(CoreFoundation.DataSpan(data));
                }
                finally
                {
                    CoreFoundation.Release(data);
                }
            }
            finally
            {
                CoreFoundation.Release(query);
            }
        });
    }

    public void Write(string target, string secret)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(target);
        ArgumentException.ThrowIfNullOrEmpty(secret);

        var bytes = Encoding.UTF8.GetBytes(secret);
        try
        {
            var data = CoreFoundation.CreateData(bytes);
            try
            {
                WithItem(target, item => Save(item, data));
            }
            finally
            {
                CoreFoundation.Release(data);
            }
        }
        finally
        {
            // 自己這份明文副本用完立刻清掉，不等 GC。
            CryptographicOperations.ZeroMemory(bytes);
        }
    }

    /// <summary>本來就沒有時不算失敗（同 WindowsCredentialStore）。</summary>
    public void Delete(string target)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(target);

        WithItem(target, item =>
        {
            var query = CoreFoundation.CreateDictionary(item);
            try
            {
                var status = SecItemDelete(query);
                if (status != ItemNotFound)
                {
                    ThrowIfFailed(status);
                }

                return true;
            }
            finally
            {
                CoreFoundation.Release(query);
            }
        });
    }

    /// <summary>已經有就只換內容（保留使用者在「鑰匙圈存取」調過的存取權限），沒有才新增。</summary>
    private static bool Save((nint Key, nint Value)[] item, nint data)
    {
        var query = CoreFoundation.CreateDictionary(item);
        var changes = CoreFoundation.CreateDictionary((Constant("kSecValueData"), data));
        try
        {
            var status = SecItemUpdate(query, changes);
            if (status == ItemNotFound)
            {
                var added = CoreFoundation.CreateDictionary([.. item, (Constant("kSecValueData"), data)]);
                try
                {
                    status = SecItemAdd(added, 0);
                }
                finally
                {
                    CoreFoundation.Release(added);
                }
            }

            ThrowIfFailed(status);
            return true;
        }
        finally
        {
            CoreFoundation.Release(changes);
            CoreFoundation.Release(query);
        }
    }

    /// <summary>指出是哪一個項目的三個欄位（種類、服務、帳號）；字串在 <paramref name="use"/> 結束後釋放。</summary>
    private static T WithItem<T>(string target, Func<(nint Key, nint Value)[], T> use)
    {
        var service = CoreFoundation.CreateString(target);
        var account = CoreFoundation.CreateString(Account);
        try
        {
            return use(
            [
                (Constant("kSecClass"), Constant("kSecClassGenericPassword")),
                (Constant("kSecAttrService"), service),
                (Constant("kSecAttrAccount"), account),
            ]);
        }
        finally
        {
            CoreFoundation.Release(account);
            CoreFoundation.Release(service);
        }
    }

    private static nint Constant(string name) => CoreFoundation.Constant(Security, name);

    private static void ThrowIfFailed(int status)
    {
        if (status == Success)
        {
            return;
        }

        var message = SecCopyErrorMessageString(status, 0);
        try
        {
            throw new Win32Exception(status, CoreFoundation.ToManagedString(message) ?? "Security.framework");
        }
        finally
        {
            CoreFoundation.Release(message);
        }
    }

    [LibraryImport(SecurityLibrary)]
    private static partial int SecItemCopyMatching(nint query, out nint result);

    [LibraryImport(SecurityLibrary)]
    private static partial int SecItemAdd(nint attributes, nint result);

    [LibraryImport(SecurityLibrary)]
    private static partial int SecItemUpdate(nint query, nint changes);

    [LibraryImport(SecurityLibrary)]
    private static partial int SecItemDelete(nint query);

    [LibraryImport(SecurityLibrary)]
    private static partial nint SecCopyErrorMessageString(int status, nint reserved);
}
