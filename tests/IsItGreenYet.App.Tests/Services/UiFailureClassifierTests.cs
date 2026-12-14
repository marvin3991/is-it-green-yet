using System.Reflection;
using System.Runtime.CompilerServices;
using IsItGreenYet.App.Services;
using Wpf = System.Windows.Media;

namespace IsItGreenYet.App.Tests.Services
{
    /// <summary>
    /// 例外的來源依 dotnet/wpf release/10.0 的原始碼：DUCE.Channel.SyncFlush／WaitForNextMessage 用 MS.Internal.HRESULT.Check 把失敗轉成例外
    /// （Common/Graphics/exports.cs、wgx_render.cs）；畫面引擎失效的通知由 MediaContext.NotifyChannelMessage 呼叫 NotifyPartitionIsZombie 丟出，
    /// RenderTargetBitmap 用的同步分區則經 NotifySyncChannelMessage，WPF 會換新的分區，可以恢復（MediaContext.cs）。
    /// </summary>
    public class UiFailureClassifierTests
    {
        [Fact]
        public void 記憶體不足_無法復原()
        {
            // 2026-12-13 的 7 筆都是 DUCE.Channel.SyncFlush 丟的 OutOfMemoryException。
            Assert.True(UiFailureClassifier.IsUnrecoverable(new OutOfMemoryException()));
        }

        [Fact]
        public void 一般的例外_可以繼續()
        {
            var thrown = Record.Exception(ThrowOrdinaryError);

            Assert.False(UiFailureClassifier.IsUnrecoverable(thrown!));
        }

        [Fact]
        public void 沒有丟過的例外沒有堆疊_可以繼續()
        {
            Assert.False(UiFailureClassifier.IsUnrecoverable(new InvalidOperationException("沒有堆疊")));
        }

        [Fact]
        public void 和畫面引擎同步時丟出的例外_無法復原()
        {
            // HRESULT.Check 被內嵌時（預設的 ReadyToRun 程式碼），堆疊最上層就是 SyncFlush。
            var thrown = Record.Exception(Wpf.Composition.DUCE.Channel.SyncFlush);

            Assert.True(UiFailureClassifier.IsUnrecoverable(thrown!));
        }

        [Fact]
        public void 等畫面引擎回覆時由HRESULT檢查丟出的例外_無法復原()
        {
            // HRESULT.Check 沒有被內嵌時，堆疊最上層是它，下一層才是 DUCE.Channel。
            var thrown = Record.Exception(Wpf.Composition.DUCE.Channel.WaitForNextMessage);

            Assert.True(UiFailureClassifier.IsUnrecoverable(thrown!));
        }

        [Fact]
        public void 通道的其他方法丟出的例外_不算()
        {
            var thrown = Record.Exception(Wpf.Composition.DUCE.Channel.SendCommand);

            Assert.False(UiFailureClassifier.IsUnrecoverable(thrown!));
        }

        [Fact]
        public void 通道呼叫的程式碼丟出的例外_不算()
        {
            // 只看丟出例外的那一層：堆疊下方經過 WPF 的繪製流程很平常（例如版面配置時呼叫到 App 的程式碼）。
            var thrown = Record.Exception(() => Wpf.Composition.DUCE.Channel.Call(ThrowOrdinaryError));

            Assert.False(UiFailureClassifier.IsUnrecoverable(thrown!));
        }

        [Fact]
        public void 型別名稱相同但不在WPF的命名空間_不算()
        {
            var thrown = Record.Exception(Lookalike.Composition.DUCE.Channel.SyncFlush);

            Assert.False(UiFailureClassifier.IsUnrecoverable(thrown!));
        }

        [Fact]
        public void 視窗用的畫面引擎失效的通知_無法復原()
        {
            // 記憶體以外的原因：NotifyPartitionIsZombie 丟 InvalidOperationException（MediaContext_RenderThreadError）。
            var thrown = Record.Exception(Wpf.MediaContext.NotifyChannelMessage);

            Assert.True(UiFailureClassifier.IsUnrecoverable(thrown!));
        }

        [Fact]
        public void 同步繪製用的畫面引擎失效的通知_可以繼續()
        {
            var thrown = Record.Exception(Wpf.MediaContext.NotifySyncChannelMessage);

            Assert.False(UiFailureClassifier.IsUnrecoverable(thrown!));
        }

        [Fact]
        public void 包在TargetInvocationException裡的記憶體不足_無法復原()
        {
            // 用 Delegate.DynamicInvoke 執行的 Dispatcher 操作，例外會被包一層（ExceptionWrapper.InternalRealCall），WPF 不會拆開。
            var wrapped = new TargetInvocationException(new OutOfMemoryException());

            Assert.True(UiFailureClassifier.IsUnrecoverable(wrapped));
        }

        [Fact]
        public void 包在TargetInvocationException裡的畫面引擎例外_無法復原()
        {
            var inner = Record.Exception(Wpf.Composition.DUCE.Channel.SyncFlush);

            Assert.True(UiFailureClassifier.IsUnrecoverable(new TargetInvocationException(inner)));
        }

        [Fact]
        public void 包在TargetInvocationException裡的一般例外_可以繼續()
        {
            var inner = Record.Exception(ThrowOrdinaryError);

            Assert.False(UiFailureClassifier.IsUnrecoverable(new TargetInvocationException(inner)));
        }

        [Fact]
        public void 內層是空的TargetInvocationException_可以繼續()
        {
            Assert.False(UiFailureClassifier.IsUnrecoverable(new TargetInvocationException(null)));
        }

        [MethodImpl(MethodImplOptions.NoInlining)]
        private static void ThrowOrdinaryError() => throw new InvalidOperationException("App 的程式碼出錯");
    }
}

// 測試替身：DUCE、MediaContext、MS.Internal.HRESULT 是 WPF 的 internal 型別，測試叫不到，改在測試組件裡宣告同名型別來產生「從那裡丟出」的例外。
// NoInlining：Release 建置時 JIT 不能把這些方法內嵌進呼叫端，否則堆疊上就看不到這一層。

namespace MS.Internal
{
    internal static class HRESULT
    {
        [MethodImpl(MethodImplOptions.NoInlining)]
        public static void Check(string failure) => throw new System.Runtime.InteropServices.COMException(failure);
    }
}

namespace System.Windows.Media.Composition
{
    internal static class DUCE
    {
        internal static class Channel
        {
            [MethodImpl(MethodImplOptions.NoInlining)]
            public static void SyncFlush() => throw new InvalidOperationException("模擬畫面引擎失效（HRESULT.Check 已內嵌）");

            [MethodImpl(MethodImplOptions.NoInlining)]
            public static void WaitForNextMessage() => MS.Internal.HRESULT.Check("模擬畫面引擎失效（HRESULT.Check 沒有內嵌）");

            [MethodImpl(MethodImplOptions.NoInlining)]
            public static void SendCommand() => throw new InvalidOperationException("通道的其他失敗");

            [MethodImpl(MethodImplOptions.NoInlining)]
            public static void Call(Action action) => action();
        }
    }
}

namespace System.Windows.Media
{
    internal static class MediaContext
    {
        [MethodImpl(MethodImplOptions.NoInlining)]
        public static void NotifyChannelMessage() => NotifyPartitionIsZombie();

        [MethodImpl(MethodImplOptions.NoInlining)]
        public static void NotifySyncChannelMessage() => NotifyPartitionIsZombie();

        [MethodImpl(MethodImplOptions.NoInlining)]
        private static void NotifyPartitionIsZombie() => throw new InvalidOperationException("模擬畫面引擎失效的通知");
    }
}

namespace Lookalike.Composition
{
    internal static class DUCE
    {
        internal static class Channel
        {
            [MethodImpl(MethodImplOptions.NoInlining)]
            public static void SyncFlush() => throw new InvalidOperationException("名字一樣的別的型別");
        }
    }
}
