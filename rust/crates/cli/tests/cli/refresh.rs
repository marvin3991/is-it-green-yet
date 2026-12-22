//! `--refresh`（§10.5）。

use std::cell::{Cell, RefCell};
use std::time::Instant;

use iigy_core::data::StatusSnapshotRow;
use iigy_core::time::{DateTimeOffset, TimeProvider, TimeSpan};
use iigy_core::tuning;
use iigy_win::AppProbe;

use crate::contract::*;
use crate::harness::*;

/// 上一次執行結束時寫的 stopped_at（也是那一列最後的心跳）。
fn previous_stop() -> DateTimeOffset {
    written_at() - TimeSpan::from_hours(1)
}

/// 心跳一直沒前進時，命令列等滿 `STATUS_HEARTBEAT_STALE` 要讀幾次（每次間隔 `CLI_REFRESH_POLL_INTERVAL`）。
fn polls_until_heartbeat_stale() -> usize {
    (tuning::STATUS_HEARTBEAT_STALE / tuning::CLI_REFRESH_POLL_INTERVAL) as usize
}

/// App 收到訊號、刷新完成：started 與 done 都前進 1。
fn finished_row() -> StatusSnapshotRow {
    StatusSnapshotRow { refresh_started_seq: IDLE_SEQ + 1, refresh_done_seq: IDLE_SEQ + 1, ..row(&payload()) }
}

#[test]
fn App沒在跑回app_not_running() {
    let mut harness = Harness::new();
    harness.probe = Box::new(|| Ok(AppProbe::NotRunning));
    harness.save_status(&payload());

    let result = harness.run(REFRESH_ARGS);

    assert_eq!(result.exit_code, EXIT_ERROR);
    let json = result.json();
    assert_eq!(json["reason"], REASON_APP_NOT_RUNNING);
    assert_eq!(json["refreshed"], false);
    // 讀得到狀態表就附上資料；沒有去開事件，也沒有等
    assert_eq!(json["overall"], STATE_SUCCESS);
    assert_eq!(harness.events(), ["probe"]);
}

#[test]
fn 開不到事件回refresh_unsupported() {
    let mut harness = Harness::new();
    harness.signal = Signal::Missing;
    harness.save_status(&payload());

    let result = harness.run(REFRESH_ARGS);

    // 第一階段的 App 沒有刷新事件（§14）
    assert_eq!(result.exit_code, EXIT_ERROR);
    assert_eq!(result.json()["reason"], REASON_REFRESH_UNSUPPORTED);
    assert_eq!(harness.events(), ["probe", "open"]);
}

#[test]
fn 存取被拒回refresh_unreachable() {
    for mutex_denied in [true, false] {
        let mut harness = Harness::new();
        if mutex_denied {
            harness.probe = Box::new(|| Ok(AppProbe::AccessDenied));
        } else {
            harness.signal = Signal::AccessDenied;
        }
        harness.save_status(&payload());

        let result = harness.run(REFRESH_ARGS);

        assert_eq!(result.exit_code, EXIT_ERROR);
        assert_eq!(result.json()["reason"], REASON_REFRESH_UNREACHABLE);
        let events = harness.events();
        assert!(!events.contains(&"set") && !events.contains(&"delay"), "{events:?}");
    }
}

#[test]
fn 讀不到狀態表時不發訊號() {
    let harness = Harness::new();
    harness.create_database();

    let result = harness.run(REFRESH_ARGS);

    // §10.5 命令列端第 3 步：讀不到 started／done 就照 §10.6 回 no_status，事件照樣關閉
    assert_eq!(result.exit_code, EXIT_NO_DATA);
    assert_eq!(result.json()["reason"], REASON_NO_STATUS);
    assert_eq!(harness.events(), ["probe", "open", "dispose"]);
}

#[test]
fn done追上後回refreshed() {
    let mut harness = Harness::new();
    harness.save_status(&payload());
    harness.after_delay = Box::new(|harness, poll| {
        if poll == 2 {
            // 刷新完成，內容也更新了
            let status_json = row(&payload_with(STATE_FAILURE)).status_json;
            harness.save(&StatusSnapshotRow { status_json, ..finished_row() });
        }
    });

    let result = harness.run(REFRESH_ARGS);

    // 先發訊號、關掉事件，才開始每 500 毫秒讀一次；輸出用刷新後的資料
    assert_eq!(harness.events(), ["probe", "open", "set", "dispose", "delay", "delay"]);
    assert_eq!(result.exit_code, EXIT_FAILURE);
    let json = result.json();
    assert_eq!(json["refreshed"], true);
    assert!(json["reason"].is_null());
    assert_eq!(json["overall"], STATE_FAILURE);
}

#[test]
fn App正在刷新時要多等一次() {
    const STARTED: i64 = IDLE_SEQ + 1;
    let save = |harness: &Harness, overall: &str, refresh_started_seq, refresh_done_seq| {
        harness.save(&StatusSnapshotRow { refresh_started_seq, refresh_done_seq, ..row(&payload_with(overall)) });
    };
    let mut harness = Harness::new();
    save(&harness, STATE_IN_PROGRESS, STARTED, IDLE_SEQ);
    harness.after_delay = Box::new(move |harness, poll| match poll {
        // 進行中的那一次完成，接著做訊號排的下一次：done 追上 s0 還不夠
        1 => save(harness, STATE_IN_PROGRESS, STARTED + 1, STARTED),
        3 => save(harness, STATE_SUCCESS, STARTED + 1, STARTED + 1),
        _ => {}
    });

    let result = harness.run(REFRESH_ARGS);

    assert_eq!(harness.delays(), 3);
    assert_eq!(result.exit_code, EXIT_SUCCESS);
    assert_eq!(result.json()["refreshed"], true);
}

#[test]
fn 超過210秒回refresh_timeout並照樣輸出資料() {
    let mut harness = Harness::new();
    harness.save_status(&payload());
    harness.keep_beating_without_finishing();

    let result = harness.run(REFRESH_ARGS);

    // done 一直沒前進：等滿 CLI_REFRESH_TIMEOUT 就停，不多等一輪
    let polls = (tuning::CLI_REFRESH_TIMEOUT / tuning::CLI_REFRESH_POLL_INTERVAL).ceil() as usize;
    assert_eq!(harness.delays(), polls);
    assert_eq!(result.exit_code, EXIT_ERROR);
    let json = result.json();
    assert_eq!(json["reason"], REASON_REFRESH_TIMEOUT);
    assert_eq!(json["refreshed"], false);
    assert_eq!(json["refreshPartial"], false);
    assert_eq!(json["overall"], STATE_SUCCESS);
    assert_eq!(json["appVersion"], APP_VERSION);
}

#[test]
fn partial照表裡的值() {
    for partial in [true, false] {
        let mut harness = Harness::new();
        harness.save_status(&payload());
        harness.after_delay = Box::new(move |harness, poll| {
            if poll == 1 {
                harness.save(&StatusSnapshotRow { refresh_partial: partial, ..finished_row() });
            }
        });

        let json = harness.run(REFRESH_ARGS).json();

        assert_eq!(json["refreshed"], true);
        assert_eq!(json["refreshPartial"], partial);
    }
}

#[test]
fn 不帶refresh時refreshPartial是false() {
    let harness = Harness::new();
    // 表裡的 partial 是之前某一次刷新的結果，和這次輸出無關
    harness.save(&StatusSnapshotRow { refresh_partial: true, ..row(&payload()) });

    let json = harness.run(STATUS_ARGS).json();

    assert_eq!(json["refreshed"], false);
    assert_eq!(json["refreshPartial"], false);
}

#[test]
fn 等待刷新時App結束立即回app_not_running() {
    for previous_stop_in_baseline in [false, true] {
        let mut harness = Harness::new();
        // 送出訊號前讀到的 stopped_at 可能是上一次執行留下的；App 寫了不一樣的新值才算這次結束了
        let stopped_at = previous_stop_in_baseline.then(previous_stop);
        harness.save(&StatusSnapshotRow { stopped_at, ..row(&payload()) });
        harness.after_delay = Box::new(|harness, poll| {
            if poll == 2 {
                // App 在刷新途中正常結束：只寫 stopped_at，done 不前進
                harness.save(&StatusSnapshotRow { stopped_at: Some(now()), ..row(&payload()) });
            }
        });

        let result = harness.run(REFRESH_ARGS);

        assert_eq!(harness.delays(), 2);
        assert_eq!(result.exit_code, EXIT_ERROR);
        let json = result.json();
        assert_eq!(json["reason"], REASON_APP_NOT_RUNNING);
        assert_eq!(json["refreshed"], false);
    }
}

#[test]
fn App剛啟動時沿用上次的stopped_at不會提早結束等待() {
    let mut harness = Harness::new();
    // App 剛建立事件、還沒寫第一次：那一列是上一次結束時寫的，stopped_at 有值、心跳也早就過期
    harness.save(&StatusSnapshotRow {
        written_at: previous_stop(),
        heartbeat_at: previous_stop(),
        stopped_at: Some(previous_stop()),
        ..row(&payload())
    });
    harness.after_delay = Box::new(|harness, poll| {
        let now = harness.time.utc_now();
        match poll {
            // 啟動後第一次寫入：清掉 stopped_at，收到的訊號開始刷新
            2 => harness.save(&StatusSnapshotRow {
                written_at: now,
                heartbeat_at: now,
                refresh_started_seq: IDLE_SEQ + 1,
                ..row(&payload())
            }),
            4 => harness.save(&StatusSnapshotRow { written_at: now, heartbeat_at: now, ..finished_row() }),
            _ => {}
        }
    });

    let result = harness.run(REFRESH_ARGS);

    assert_eq!(harness.delays(), 4);
    assert_eq!(result.exit_code, EXIT_SUCCESS);
    assert_eq!(result.json()["refreshed"], true);
}

fn assert_stale_after_180_seconds(harness: &Harness) {
    let result = harness.run(REFRESH_ARGS);

    // 等滿 STATUS_HEARTBEAT_STALE 就停，不必等到 CLI_REFRESH_TIMEOUT
    assert_eq!(harness.delays(), polls_until_heartbeat_stale());
    assert_eq!(result.exit_code, EXIT_ERROR);
    let json = result.json();
    assert_eq!(json["reason"], REASON_STALE);
    assert_eq!(json["refreshed"], false);
}

#[test]
fn 等待刷新時心跳一直沒前進180秒後回stale() {
    let harness = Harness::new();
    // App 停住了：送出訊號之後再也沒寫過狀態表
    harness.save_status(&payload());

    assert_stale_after_180_seconds(&harness);
}

#[test]
fn 等待刷新時牆鐘跳過心跳門檻仍等滿180秒才回stale() {
    let mut harness = Harness::new();
    harness.save_status(&payload());
    harness.after_delay = Box::new(|harness, poll| {
        if poll == 2 {
            // 只動牆鐘：狀態表的心跳看起來已經過期，但命令列才等了 1 秒，不算 App 停住
            harness.time.set_utc_now(written_at() + tuning::STATUS_HEARTBEAT_STALE + ONE_SECOND);
        }
    });

    // 等了多久看命令列自己的單調時鐘
    assert_stale_after_180_seconds(&harness);
}

#[test]
fn 等待刷新時牆鐘往回調而App照常寫心跳時180秒不提早結束() {
    // 牆鐘往回調的幅度：之後 App 寫的心跳都比送出訊號前讀到的舊，但每次都和上一次不同
    const STEP_BACK: TimeSpan = TimeSpan::from_hours(1);
    // 等滿 STATUS_HEARTBEAT_STALE 之後的下一次讀取，App 才完成這次刷新
    let finished_at = polls_until_heartbeat_stale() + 1;

    let mut harness = Harness::new();
    harness.save_status(&payload());
    let last_beat = Cell::new(None);
    harness.after_delay = Box::new(move |harness, poll| {
        if poll == 1 {
            harness.time.set_utc_now(harness.time.utc_now() - STEP_BACK);
        }

        let now = harness.time.utc_now();
        if poll == finished_at {
            harness.save(&StatusSnapshotRow { written_at: now, heartbeat_at: now, ..finished_row() });
        } else if last_beat.get().is_none_or(|last| now - last >= tuning::STATUS_HEARTBEAT_INTERVAL) {
            last_beat.set(Some(now));
            harness.save(&StatusSnapshotRow {
                written_at: now,
                heartbeat_at: now,
                refresh_started_seq: IDLE_SEQ + 1,
                ..row(&payload())
            });
        }
    });

    let result = harness.run(REFRESH_ARGS);

    // 心跳和送出訊號前不同就代表 App 有寫，不看大小：牆鐘往回調時不誤判成停住（stale）
    assert_eq!(harness.delays(), finished_at);
    assert_eq!(result.exit_code, EXIT_SUCCESS);
    assert_eq!(result.json()["refreshed"], true);
}

#[test]
fn 等待中讀到鎖定時繼續等() {
    let mut harness = Harness::new();
    harness.save_status(&payload());
    let locker = RefCell::new(None);
    harness.after_delay = Box::new(move |harness, poll| match poll {
        1 => *locker.borrow_mut() = Some(lock_exclusively(&harness.database())),
        2 => {
            drop(locker.borrow_mut().take());
            harness.save(&finished_row());
        }
        _ => {}
    });

    let started = Instant::now();
    let result = harness.run(REFRESH_ARGS);
    let elapsed = started.elapsed();

    // 第一次讀取等鎖等到 CLI_DB_BUSY_TIMEOUT 才放棄（證明真的被鎖住），但只是暫時讀不到，繼續等到 done 追上
    assert!(elapsed >= (tuning::CLI_DB_BUSY_TIMEOUT - ONE_SECOND).to_duration(), "耗時 {elapsed:?}");
    assert_eq!(harness.delays(), 2);
    assert_eq!(result.exit_code, EXIT_SUCCESS);
    assert_eq!(result.json()["refreshed"], true);
}
