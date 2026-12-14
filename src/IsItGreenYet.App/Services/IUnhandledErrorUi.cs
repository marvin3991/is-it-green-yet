namespace IsItGreenYet.App.Services;

/// <summary><see cref="UnhandledErrorReporter"/> 要做的事（App 實作；測試用假的）。</summary>
internal interface IUnhandledErrorUi
{
    /// <summary>寫進 error.log。</summary>
    void Log(Exception exception);

    /// <summary>未預期錯誤的對話框（模態，關掉才返回）。</summary>
    void ShowUnexpectedError(Exception exception);

    /// <summary>
    /// 判定無法復原：寫進 error.log，記下要在結束時通知使用者（系統訊息框）。
    /// 不在這裡顯示：程式隨即要求結束，通知等視窗與系統匣都收掉之後才出現，不擋住結束；畫面引擎也可能已經失效，不能靠 WPF 繪製。
    /// </summary>
    void ReportUnrecoverable();
}
