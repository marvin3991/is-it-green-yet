//! 測試共用的假物件：可控制的時鐘、假 HTTP、暫存資料夾。只給測試用，不會進到 exe。

pub mod clock;
pub mod engine_harness;
pub mod fake_data;
pub mod fake_github;
pub mod fake_tokens;
pub mod http;
pub mod workspace;

pub use clock::{ManualClock, TAIPEI};
pub use engine_harness::EngineHarness;
pub use fake_github::{FakeGitHub, Hold, RepoWorld};
pub use fake_tokens::FakeTokenProvider;
pub use http::{FakeHttp, RecordedRequest, Reply};
pub use workspace::{FAKE_TOKEN, TempWorkspace, fixture};

/// 讓同一個執行緒上的其他工作跑到不能再跑為止。測試用的執行環境是單一執行緒，每次讓出都會輪到所有已就緒的工作。
pub async fn settle() {
    const ROUNDS: usize = 100;
    for _ in 0..ROUNDS {
        tokio::task::yield_now().await;
    }
}
