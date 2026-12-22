using System.Runtime.InteropServices;

namespace IsItGreenYet.Mac.Interop;

/// <summary>Avalonia 沒有提供、要直接呼叫 AppKit 的幾件事。只能在主執行緒呼叫。</summary>
internal static partial class AppKit
{
    private const string ObjectiveC = "/usr/lib/libobjc.A.dylib";

    // NSApplicationActivationPolicy（NSRunningApplication.h）
    private const nint PolicyRegular = 0;
    private const nint PolicyAccessory = 1;

    private const nint ToolbarStyleUnified = 3; // NSWindowToolbarStyleUnified（NSWindow.h）

    /// <summary>
    /// 有視窗時是一般程式（Dock 有圖示、螢幕上方有自己的選單），沒有視窗時只留選單列圖示。
    /// 換成一般程式之後要再 activate 一次，選單列才會換成這個程式的選單。
    /// </summary>
    internal static void SetShownInDock(bool shown)
    {
        SendPointer(Application(), Selector("setActivationPolicy:"), shown ? PolicyRegular : PolicyAccessory);
        if (shown)
        {
            Activate();
        }
    }

    internal static void Activate() => SendByte(Application(), Selector("activateIgnoringOtherApps:"), 1);

    internal static void Hide() => SendPointer(Application(), Selector("hide:"), 0);

    internal static void HideOthers() => SendPointer(Application(), Selector("hideOtherApplications:"), 0);

    internal static void ShowAll() => SendPointer(Application(), Selector("unhideAllApplications:"), 0);

    /// <summary>
    /// 螢幕上方選單列顯示的是子選單自己的標題，在建立時就記下來；換語言時 Avalonia 只改了項目的標題，這裡把它抄過去。
    /// 第一個是程式選單，標題由系統決定，不動它。
    /// </summary>
    internal static void SyncMenuTitles()
    {
        var menu = Send(Application(), Selector("mainMenu"));
        if (menu == 0)
        {
            return;
        }

        for (nint index = 1, count = Send(menu, Selector("numberOfItems")); index < count; index++)
        {
            var item = SendIndex(menu, Selector("itemAtIndex:"), index);
            if (Send(item, Selector("submenu")) is var submenu and not 0)
            {
                SendPointer(submenu, Selector("setTitle:"), Send(item, Selector("title")));
            }
        }
    }

    /// <summary>
    /// 讓標題列變高（52 點），紅黃綠按鈕跟著上下置中：macOS 只在視窗有工具列時才這樣排，所以掛一個空的工具列。
    /// </summary>
    /// <param name="window">NSWindow。</param>
    internal static void UseUnifiedTitleBar(nint window)
    {
        var toolbar = Send(Send(Class("NSToolbar"), Selector("alloc")), Selector("init"));
        SendPointer(window, Selector("setToolbar:"), toolbar);
        SendPointer(window, Selector("setToolbarStyle:"), ToolbarStyleUnified);

        // 視窗已經保留它，釋放 alloc 拿到的這一份。
        Send(toolbar, Selector("release"));
    }

    /// <summary>系統內建的「關於」面板：名稱、圖示、版本與著作權取自 Info.plist。</summary>
    internal static void ShowAboutPanel() => SendPointer(Application(), Selector("orderFrontStandardAboutPanel:"), 0);

    /// <summary>系統設定「輔助使用 > 顯示器 > 減少動態效果」。</summary>
    internal static bool ReduceMotion =>
        SendReturningBool(Send(Class("NSWorkspace"), Selector("sharedWorkspace")), Selector("accessibilityDisplayShouldReduceMotion")) != 0;

    private static nint Application() => Send(Class("NSApplication"), Selector("sharedApplication"));

    [LibraryImport(ObjectiveC, EntryPoint = "objc_getClass", StringMarshalling = StringMarshalling.Utf8)]
    private static partial nint Class(string name);

    [LibraryImport(ObjectiveC, EntryPoint = "sel_registerName", StringMarshalling = StringMarshalling.Utf8)]
    private static partial nint Selector(string name);

    // objc_msgSend 要用和實際方法相同的參數型別呼叫，所以每一種各宣告一個。
    [LibraryImport(ObjectiveC, EntryPoint = "objc_msgSend")]
    private static partial nint Send(nint receiver, nint selector);

    [LibraryImport(ObjectiveC, EntryPoint = "objc_msgSend")]
    private static partial nint SendIndex(nint receiver, nint selector, nint index);

    [LibraryImport(ObjectiveC, EntryPoint = "objc_msgSend")]
    private static partial void SendPointer(nint receiver, nint selector, nint argument);

    [LibraryImport(ObjectiveC, EntryPoint = "objc_msgSend")]
    private static partial void SendByte(nint receiver, nint selector, byte argument);

    [LibraryImport(ObjectiveC, EntryPoint = "objc_msgSend")]
    private static partial byte SendReturningBool(nint receiver, nint selector);
}
