using System.Runtime.InteropServices;

namespace IsItGreenYet.EngineDiff;

/// <summary>
/// 每條新的 SQLite 連線都不等磁碟寫完（<c>PRAGMA synchronous = OFF</c>）：只差在突然斷電時會不會留下資料，跑幾千個情境時快很多。
/// 用 SQLite 自己的「每次開連線都呼叫」的機制，不必改 C# 版的資料層。
/// </summary>
internal static class FastSqlite
{
    private const string Library = "e_sqlite3";

    private const int Ok = 0;

    private static readonly EntryPoint Keep = OnOpen;

    [UnmanagedFunctionPointer(CallingConvention.Cdecl)]
    private delegate int EntryPoint(nint database, nint message, nint routines);

    public static void Enable()
    {
        SQLitePCL.Batteries_V2.Init();
        if (AutoExtension(Marshal.GetFunctionPointerForDelegate(Keep)) != Ok)
        {
            throw new InvalidOperationException("sqlite3_auto_extension 失敗。");
        }
    }

    private static int OnOpen(nint database, nint message, nint routines)
    {
        // 檔案損毀時這裡就會失敗；照常開啟，讓資料層自己遇到。
        _ = Execute(database, "PRAGMA synchronous = OFF;", 0, 0, 0);
        return Ok;
    }

    [DllImport(Library, EntryPoint = "sqlite3_auto_extension", CallingConvention = CallingConvention.Cdecl)]
    private static extern int AutoExtension(nint entryPoint);

    [DllImport(Library, EntryPoint = "sqlite3_exec", CallingConvention = CallingConvention.Cdecl)]
    private static extern int Execute(nint database, [MarshalAs(UnmanagedType.LPUTF8Str)] string sql, nint callback, nint argument, nint message);
}
