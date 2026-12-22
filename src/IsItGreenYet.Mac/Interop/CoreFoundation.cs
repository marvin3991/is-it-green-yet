using System.Runtime.InteropServices;
using System.Text;

namespace IsItGreenYet.Mac.Interop;

/// <summary>CoreFoundation 的 C 函式：鑰匙圈與系統通知都用它的型別。名稱與常數照 Apple 的標頭檔。</summary>
internal static unsafe partial class CoreFoundation
{
    internal const string Library = "/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation";

    private const uint EncodingUtf8 = 0x08000100; // kCFStringEncodingUTF8（CFStringEncodingExt.h）

    private static readonly nint Handle = NativeLibrary.Load(Library);

    /// <summary>讀出框架匯出的常數（例如 <c>kCFBooleanTrue</c>）：符號本身是指標變數，要再取一次值。</summary>
    internal static nint Constant(nint library, string name) => *(nint*)NativeLibrary.GetExport(library, name);

    internal static nint Constant(string name) => Constant(Handle, name);

    /// <summary>建立 CFString，用完要 <see cref="Release"/>。</summary>
    internal static nint CreateString(string text)
    {
        var bytes = Encoding.UTF8.GetBytes(text);
        fixed (byte* pointer = bytes)
        {
            var result = CFStringCreateWithBytes(0, pointer, bytes.Length, EncodingUtf8, isExternalRepresentation: 0);
            return result != 0 ? result : throw new InvalidOperationException("CFStringCreateWithBytes 失敗。");
        }
    }

    internal static string? ToManagedString(nint cfString)
    {
        if (cfString == 0)
        {
            return null;
        }

        // 結尾的 0 也要位置。
        var capacity = CFStringGetMaximumSizeForEncoding(CFStringGetLength(cfString), EncodingUtf8) + 1;
        var buffer = new byte[capacity];
        fixed (byte* pointer = buffer)
        {
            return CFStringGetCString(cfString, pointer, capacity, EncodingUtf8) != 0
                ? Marshal.PtrToStringUTF8((nint)pointer)
                : null;
        }
    }

    /// <summary>建立 CFData（複製一份內容），用完要 <see cref="Release"/>。</summary>
    internal static nint CreateData(ReadOnlySpan<byte> bytes)
    {
        fixed (byte* pointer = bytes)
        {
            var result = CFDataCreate(0, pointer, bytes.Length);
            return result != 0 ? result : throw new InvalidOperationException("CFDataCreate 失敗。");
        }
    }

    /// <summary>CFData 的內容；只在 <paramref name="data"/> 還沒釋放時有效。</summary>
    internal static ReadOnlySpan<byte> DataSpan(nint data) => new(CFDataGetBytePtr(data), checked((int)CFDataGetLength(data)));

    /// <summary>建立 CFDictionary（會各自保留鍵與值），用完要 <see cref="Release"/>。</summary>
    internal static nint CreateDictionary(params ReadOnlySpan<(nint Key, nint Value)> entries)
    {
        var keys = new nint[entries.Length];
        var values = new nint[entries.Length];
        for (var index = 0; index < entries.Length; index++)
        {
            (keys[index], values[index]) = entries[index];
        }

        fixed (nint* keyPointer = keys, valuePointer = values)
        {
            var result = CFDictionaryCreate(
                0,
                keyPointer,
                valuePointer,
                entries.Length,
                NativeLibrary.GetExport(Handle, "kCFTypeDictionaryKeyCallBacks"),
                NativeLibrary.GetExport(Handle, "kCFTypeDictionaryValueCallBacks"));
            return result != 0 ? result : throw new InvalidOperationException("CFDictionaryCreate 失敗。");
        }
    }

    internal static void Release(nint value)
    {
        if (value != 0)
        {
            CFRelease(value);
        }
    }

    [LibraryImport(Library)]
    private static partial void CFRelease(nint value);

    [LibraryImport(Library)]
    private static partial nint CFStringCreateWithBytes(nint allocator, byte* bytes, nint length, uint encoding, byte isExternalRepresentation);

    [LibraryImport(Library)]
    private static partial nint CFStringGetLength(nint value);

    [LibraryImport(Library)]
    private static partial nint CFStringGetMaximumSizeForEncoding(nint length, uint encoding);

    [LibraryImport(Library)]
    private static partial byte CFStringGetCString(nint value, byte* buffer, nint size, uint encoding);

    [LibraryImport(Library)]
    private static partial nint CFDataCreate(nint allocator, byte* bytes, nint length);

    [LibraryImport(Library)]
    private static partial byte* CFDataGetBytePtr(nint data);

    [LibraryImport(Library)]
    private static partial nint CFDataGetLength(nint data);

    [LibraryImport(Library)]
    private static partial nint CFDictionaryCreate(nint allocator, nint* keys, nint* values, nint count, nint keyCallbacks, nint valueCallbacks);

    [LibraryImport(Library)]
    internal static partial nint CFNotificationCenterGetDistributedCenter();

    [LibraryImport(Library)]
    internal static partial nint CFNotificationCenterGetLocalCenter();

    [LibraryImport(Library)]
    internal static partial void CFNotificationCenterAddObserver(
        nint center, nint observer, delegate* unmanaged<nint, nint, nint, nint, nint, void> callback, nint name, nint target, nint suspensionBehavior);

    [LibraryImport(Library)]
    internal static partial void CFNotificationCenterRemoveEveryObserver(nint center, nint observer);

    [LibraryImport(Library)]
    internal static partial nint CFRunLoopGetMain();

    [LibraryImport(Library)]
    internal static partial void CFRunLoopAddSource(nint runLoop, nint source, nint mode);

    [LibraryImport(Library)]
    internal static partial void CFRunLoopRemoveSource(nint runLoop, nint source, nint mode);
}
