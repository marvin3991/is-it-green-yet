using Avalonia.Controls;
using Avalonia.Input;
using Avalonia.Interactivity;
using IsItGreenYet.App.Localization;
using IsItGreenYet.Core.Localization;

namespace IsItGreenYet.Mac.Views;

/// <summary>
/// 錯誤、寫入確認與授權聲明。文字可以選取複製。
/// 寫入確認的執行按鈕不是預設按鈕：開啟時焦點在「不要」，按 Return 不會誤觸執行。
/// </summary>
public partial class MessageDialog : Window
{
    private const string AppTitle = "IsItGreenYet";
    private const double NoticesWidth = 720;
    private const double NoticesHeight = 560;

    private MessageDialog(string title, string message, string closeLabel)
    {
        InitializeComponent();
        Title = title;
        TitleText.Text = title;
        MessageText.Text = message;
        CloseButton.Content = closeLabel;
        Opened += (_, _) => CloseButton.Focus();
        AddHandler(KeyDownEvent, OnPreviewKeyDown, RoutingStrategies.Tunnel);
    }

    /// <summary>按了執行按鈕；關閉、Esc 都是 false。</summary>
    internal bool Confirmed { get; private set; }

    internal static MessageDialog Error(string message)
    {
        var dialog = new MessageDialog(AppTitle, message, Loc.Texts.CommonOk);
        dialog.CloseButton.Classes.Add("accent");
        return dialog;
    }

    /// <param name="text">在按下選單項目的當下組好；開著時切換語言不更新。</param>
    internal static MessageDialog Confirm(ConfirmText text)
    {
        var dialog = new MessageDialog(text.Title, text.Target + "\n\n" + text.Body, text.CancelLabel);
        dialog.ConfirmButton.Content = text.ConfirmLabel;
        dialog.ConfirmButton.Classes.Add(text.Danger ? "danger" : "accent");
        dialog.ConfirmButton.IsVisible = true;
        return dialog;
    }

    /// <summary>授權與第三方聲明全文：可以縮放、捲動，內容沒有翻譯。</summary>
    internal static MessageDialog Notices(string text)
    {
        var dialog = new MessageDialog(Loc.Texts.SettingsNotices, text, Loc.Texts.CommonClose)
        {
            SizeToContent = SizeToContent.Manual,
            CanResize = true,
            Width = NoticesWidth,
            Height = NoticesHeight,
        };
        dialog.Scroller.MaxHeight = double.PositiveInfinity;
        return dialog;
    }

    private void OnCloseClick(object? sender, RoutedEventArgs e) => Close();

    private void OnConfirmClick(object? sender, RoutedEventArgs e)
    {
        Confirmed = true;
        Close();
    }

    /// <summary>↑↓、Page Up／Page Down、Home／End 不論焦點在哪裡都捲動訊息；Esc 與 ⌘W 關閉。</summary>
    private void OnPreviewKeyDown(object? sender, KeyEventArgs e)
    {
        if (e is { Key: Key.Escape, KeyModifiers: KeyModifiers.None } or { Key: Key.W, KeyModifiers: KeyModifiers.Meta })
        {
            e.Handled = true;
            Close();
            return;
        }

        if (e.KeyModifiers != KeyModifiers.None || Scroller.Extent.Height <= Scroller.Viewport.Height)
        {
            return;
        }

        Action? scroll = e.Key switch
        {
            Key.Up => Scroller.LineUp,
            Key.Down => Scroller.LineDown,
            Key.PageUp => Scroller.PageUp,
            Key.PageDown => Scroller.PageDown,
            Key.Home => Scroller.ScrollToHome,
            Key.End => Scroller.ScrollToEnd,
            _ => null,
        };
        if (scroll is not null)
        {
            scroll();
            e.Handled = true;
        }
    }
}
