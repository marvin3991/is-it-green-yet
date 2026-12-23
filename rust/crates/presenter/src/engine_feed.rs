//! repo 管理頁與設定頁看到的引擎（EngineFeed.cs）：最新的快照、快照更新的通知，以及送指令。
//!
//! App 把它接到 `MonitorEngine`；測試直接用假資料呼叫 [`EngineFeed::publish`]。
//! 要在引擎啟動之前就建立並接上，每一份快照才都收得到：視窗一打開就有最新的 repo 清單與登入狀態。
//! 這個模組的型別可以跨執行緒：快照在引擎的執行緒上發布，視窗在 UI 執行緒上取用。

use std::sync::Arc;

use iigy_core::CoreError;
use iigy_core::engine::{EngineCommand, MonitorSnapshot};
use parking_lot::Mutex;

type PostCommand = Box<dyn Fn(EngineCommand) + Send + Sync>;
type ReportError = Box<dyn Fn(&str, &CoreError) + Send + Sync>;

pub struct EngineFeed {
    post: PostCommand,
    report_error: ReportError,
    latest: Mutex<Option<Arc<MonitorSnapshot>>>,
    subscribers: Mutex<Vec<Arc<Inbox>>>,
}

impl EngineFeed {
    /// `post` 是 `MonitorEngine::post`，`report_error` 是 `AppHost::report_background_error`。
    pub fn new(
        post: impl Fn(EngineCommand) + Send + Sync + 'static,
        report_error: impl Fn(&str, &CoreError) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            post: Box::new(post),
            report_error: Box::new(report_error),
            latest: Mutex::default(),
            subscribers: Mutex::default(),
        })
    }

    /// 最新的一份快照；還沒有任何快照時是 `None`。
    pub fn latest_snapshot(&self) -> Option<Arc<MonitorSnapshot>> {
        self.latest.lock().clone()
    }

    /// 由 `MonitorEngine::on_snapshot` 的處理常式呼叫（在引擎的執行緒上）。
    pub fn publish(&self, snapshot: &Arc<MonitorSnapshot>) {
        *self.latest.lock() = Some(snapshot.clone());
        // 複製一份再通知：`wake` 裡可能會訂閱或取消訂閱，不能拿著鎖呼叫。
        let subscribers = self.subscribers.lock().clone();
        for inbox in subscribers {
            inbox.offer(snapshot);
        }
    }

    /// 之後的每一份快照都放進回傳的 [`SnapshotSubscription`]，丟掉它就取消訂閱。
    ///
    /// `wake` 在引擎的執行緒上呼叫，只能把「套用快照」排到 UI 執行緒，不可以直接碰畫面；還沒套用之前又來了新的快照時不會再呼叫。
    /// 先訂閱再讀 [`Self::latest_snapshot`]：兩者之間發布的快照會在之後套用，不會漏掉。
    pub fn subscribe(self: &Arc<Self>, wake: impl Fn() + Send + Sync + 'static) -> SnapshotSubscription {
        let inbox = Arc::new(Inbox { wake: Box::new(wake), state: Mutex::default() });
        self.subscribers.lock().push(inbox.clone());
        SnapshotSubscription { feed: self.clone(), inbox }
    }

    pub fn post(&self, command: EngineCommand) {
        (self.post)(command);
    }

    /// 套用快照等背景性質的失敗：寫 error.log，同一種錯誤 10 分鐘內只用橫幅提示一次（spec §15）。
    pub fn report_error(&self, context: &str, error: &CoreError) {
        (self.report_error)(context, error);
    }
}

/// 一個視窗的快照信箱：只留最新的一份，連續好幾份快照只叫 UI 執行緒一次。
struct Inbox {
    wake: Box<dyn Fn() + Send + Sync>,
    state: Mutex<InboxState>,
}

#[derive(Default)]
struct InboxState {
    /// 送來、還沒套用的最新快照。
    incoming: Option<Arc<MonitorSnapshot>>,
    /// 已經叫過 UI 執行緒，它還沒來拿。
    scheduled: bool,
}

impl Inbox {
    fn offer(&self, snapshot: &Arc<MonitorSnapshot>) {
        let already_scheduled = {
            let mut state = self.state.lock();
            state.incoming = Some(snapshot.clone());
            std::mem::replace(&mut state.scheduled, true)
        };
        if !already_scheduled {
            (self.wake)();
        }
    }
}

/// 視窗開著的期間持有；視窗關閉時丟掉，之後不再收到通知。
pub struct SnapshotSubscription {
    feed: Arc<EngineFeed>,
    inbox: Arc<Inbox>,
}

impl SnapshotSubscription {
    /// UI 執行緒收到通知後呼叫：拿走最新的一份。已經拿過而沒有更新的，回 `None`。
    pub fn take(&self) -> Option<Arc<MonitorSnapshot>> {
        let mut state = self.inbox.state.lock();
        state.scheduled = false;
        state.incoming.take()
    }
}

impl Drop for SnapshotSubscription {
    fn drop(&mut self) {
        self.feed.subscribers.lock().retain(|inbox| !Arc::ptr_eq(inbox, &self.inbox));
    }
}
