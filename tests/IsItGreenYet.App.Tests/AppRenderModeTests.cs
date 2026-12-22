using System.Runtime.CompilerServices;
using System.Windows.Interop;
using System.Windows.Media;

namespace IsItGreenYet.App.Tests;

public class AppRenderModeTests
{
    /// <summary>只執行 App 的靜態建構式，不建立 Application：設定要早於第一個視窗，包括啟動失敗的錯誤對話框。</summary>
    [Fact]
    public void App型別初始化時就改用軟體繪圖()
    {
        RuntimeHelpers.RunClassConstructor(typeof(App).TypeHandle);

        Assert.Equal(RenderMode.SoftwareOnly, RenderOptions.ProcessRenderMode);
    }
}
