using IsItGreenYet.App.Localization;
using IsItGreenYet.Core.Localization;

namespace IsItGreenYet.Mac.Localization;

/// <summary>macOS 選單列才有的文字；其他文字都在 Core 的字串表。英文照 macOS 的慣用說法。</summary>
internal sealed record MenuText(
    string About,
    string Settings,
    string RepoManager,
    string HideApp,
    string HideOthers,
    string ShowAll,
    string Quit,
    string View,
    string Refresh,
    string Find,
    string Window,
    string CloseWindow,
    string Minimize)
{
    private static readonly MenuText TraditionalChinese = new(
        About: "關於 IsItGreenYet",
        Settings: "設定…",
        RepoManager: "repo 管理…",
        HideApp: "隱藏 IsItGreenYet",
        HideOthers: "隱藏其他",
        ShowAll: "全部顯示",
        Quit: "結束 IsItGreenYet",
        View: "顯示方式",
        Refresh: "立即刷新",
        Find: "搜尋",
        Window: "視窗",
        CloseWindow: "關閉視窗",
        Minimize: "縮到最小");

    private static readonly MenuText English = new(
        About: "About IsItGreenYet",
        Settings: "Settings…",
        RepoManager: "Manage Repos…",
        HideApp: "Hide IsItGreenYet",
        HideOthers: "Hide Others",
        ShowAll: "Show All",
        Quit: "Quit IsItGreenYet",
        View: "View",
        Refresh: "Refresh Now",
        Find: "Find",
        Window: "Window",
        CloseWindow: "Close Window",
        Minimize: "Minimize");

    public static MenuText Current => Loc.Instance.Language == AppLanguage.English ? English : TraditionalChinese;
}
