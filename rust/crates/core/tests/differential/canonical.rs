//! 看得到的東西怎麼寫成文字。兩個版本刻意不同的地方**只在這裡**（C# 版是 rust/tools/engine-diff/Canonical.cs）換成同樣的寫法，
//! 每一條都列在 rust/ARCHITECTURE.md：
//!
//! 1. error.log 裡的錯誤只留種類與 SQLite 的錯誤碼（[`error_entries`]）：Rust 的錯誤沒有堆疊，系統與 SQLite 的說明文字也不同；
//!    索引超出範圍之類的程式錯誤在 Rust 是 panic。JSON 格式錯誤後面接的說明也是函式庫的，只比到「JSON 格式錯誤：」。
//!    程式自己寫的訊息照原樣比。
//! 2. 一次性提示的識別碼換成「這個情境的第幾則」（[`Canonical::notice`]）：兩邊都是整個行程共用的計數器。
//! 3. 沒有連結的提示行是 `-`（[`link`]）：C# 是 `about:blank`，Rust 是 `None`。
//! 4. 儲存設定時交給引擎的是一份複本：Rust 本來就是；C# 的 App 給同一個物件，比對時改成給複本。
//! 5. 刪除損毀資料庫的紀錄不寫檔案大小（[`without_file_size`]）：不是兩個版本的差異。連線池是整個行程共用的，這裡同時跑好幾個情境，
//!    別的情境清空連線池時，這個資料庫的 WAL 會提早寫回主檔。
//!
//! 只為了好讀、不會藏住差異的換法：token 寫成名稱，時間寫成從情境開始起算的秒數。

use std::collections::HashMap;
use std::fmt::Debug;

use iigy_core::engine::{
    ConnectionCheckResult, CopyLogResult, MonitorSnapshot, RepoStatusRow, UpdateCheckRecord, WriteResult,
};
use iigy_core::filtering::RunRow;
use iigy_core::http::HttpRequest;
use iigy_core::notifications::ToastContent;
use iigy_core::time::{DateTimeOffset, TimeSpan};
use iigy_core::uri::Uri;
use iigy_core::{NEW_LINE, tuning};

use super::server::API_BASE;

pub const USER_AGENT: &str = "IsItGreenYet/0.0.0-test";

const NO_VALUE: &str = "~";

pub struct Canonical {
    start: DateTimeOffset,
    notices: Vec<i64>,
}

// ── 請求 ──────────────────────────────────────────────────────────

/// 方法、網址、哪一把 token、If-None-Match；每個請求都一樣的標頭只有在不一樣時才寫。
pub fn request(request: &HttpRequest, token: Option<&str>) -> String {
    let url = request.url.to_string();
    let path = url.strip_prefix(API_BASE).filter(|path| path.starts_with('/'));
    let mut parts = vec![format!("> {}", request.method.as_str()), path.unwrap_or(&url).to_owned()];
    let mut usual = vec![
        ("accept", "application/vnd.github+json"),
        ("user-agent", USER_AGENT),
        ("x-github-api-version", tuning::API_VERSION),
    ];
    let mut headers: Vec<(String, &str)> =
        request.headers.iter().map(|(name, value)| (name.to_lowercase(), value)).collect();
    headers.sort();
    for (name, value) in headers {
        if let Some(index) = usual.iter().position(|(usual, _)| *usual == name)
            && usual.remove(index).1 == value
        {
            continue;
        }
        parts.push(format!("{name}={}", if name == "authorization" { token.unwrap_or("?") } else { value }));
    }
    parts.extend(usual.iter().map(|(name, _)| format!("missing {name}")));
    parts.join(" ")
}

// ── 快照 ──────────────────────────────────────────────────────────

impl Canonical {
    pub fn new(start: DateTimeOffset) -> Self {
        Self { start, notices: Vec::new() }
    }

    /// 快照的每一項；發布時只寫出和上一份不同的項目。
    /// `now`：組這份快照時的牆鐘，用它把「已執行多久」換成開始的時間，每一秒的快照才不會都不同。完整的預估由 [`eta`] 寫。
    pub fn snapshot(&mut self, snapshot: &MonitorSnapshot, now: DateTimeOffset) -> Vec<(String, String)> {
        let summary = &snapshot.summary;
        let rate = snapshot.rate_limit.as_ref().map(|rate| {
            format!(
                "{}/{}/{} reset={} {} date={}",
                value(rate.limit),
                value(rate.remaining),
                value(rate.used),
                value(rate.reset_epoch.map(|epoch| epoch - self.start.to_unix_seconds())),
                or_none(rate.resource.as_deref()),
                self.time(rate.server_date),
            )
        });
        let banner = snapshot.banner.as_ref().map(|banner| {
            let notice = self.notice(banner.notice_id);
            format!("{:?} until={} notice={notice} {}", banner.kind, self.time(banner.until), line(Some(&banner.text)))
        });
        let mut watched: Vec<i64> = snapshot.watched_run_ids.iter().copied().collect();
        watched.sort();
        let mut items: Vec<(String, String)> = [
            (
                "summary",
                format!(
                    "{:?} pending={} failing={} stale={} issues={}",
                    summary.state,
                    summary.pending_count,
                    summary.failing_count,
                    summary.stale_repo_count,
                    summary.issues.0,
                ),
            ),
            ("updated", self.time(snapshot.last_updated_utc)),
            ("rate", value(rate)),
            ("banner", value(banner)),
            ("loading", format!("{}/{}", snapshot.loading.completed, snapshot.loading.total)),
            ("auth", format!("{:?} {:?}", snapshot.auth, snapshot.token_source)),
            ("tray", line(snapshot.tray_issue_line.as_deref())),
            (
                "flags",
                format!(
                    "offline={} fetched={} writes={} mode={:?}",
                    flag(snapshot.offline),
                    flag(snapshot.repo_list_fetched),
                    flag(snapshot.writes_enabled),
                    snapshot.refresh_mode,
                ),
            ),
            ("watched", join(&watched)),
            ("rows", join(&snapshot.rows.iter().map(|row| row.run.id).collect::<Vec<_>>())),
            ("repos", join(&snapshot.repos.iter().map(|row| row.repo.id).collect::<Vec<_>>())),
        ]
        .map(|(key, value)| (key.to_owned(), value))
        .into();
        items.extend(snapshot.rows.iter().map(|row| (format!("run {}", row.run.id), self.row(row))));
        items.extend(snapshot.repos.iter().map(|row| (format!("repo {}", row.repo.id), self.repo(row))));
        items.extend(by_id(&snapshot.eta, "eta", |eta| {
            format!("since={} median={}", self.time(Some(now - eta.elapsed)), span(eta.median))
        }));
        items.extend(by_id(&snapshot.completed_durations, "took", |duration| span(Some(*duration))));
        items.extend(by_id(&snapshot.pull_request_numbers, "pulls", |numbers| join(numbers)));
        items.extend(by_id(&snapshot.actions, "actions", |actions| {
            format!(
                "{} attempt={} {:?} {:?} {:?} {} {:?}",
                actions.repo_id,
                actions.run_attempt,
                actions.rerun_failed_jobs,
                actions.rerun_all,
                actions.cancel,
                flag(actions.show_force_cancel),
                actions.force_cancel,
            )
        }));
        items.extend(by_id(&snapshot.cancelling, "cancelling", |info| {
            format!("{} forced={}", self.time(Some(info.accepted_at_utc)), flag(info.force_sent))
        }));
        items
    }

    fn row(&self, row: &RunRow) -> String {
        let (run, state) = (&row.run, &row.state);
        [
            format!(
                "{:?} {:?} {} {} tracked={}",
                state.category,
                state.display,
                line(Some(&state.label)),
                line(state.raw_value.as_deref()),
                flag(row.is_tracked_failure),
            ),
            format!(
                "{} {} #{}.{} {} {}",
                row.repo.full_name,
                line(Some(&row.workflow_name)),
                run.run_number,
                run.run_attempt,
                run.workflow_id,
                run.path,
            ),
            format!(
                "{} {} {} {} {} {}",
                line(Some(&run.display_title)),
                run.event,
                line(run.head_branch.as_deref()),
                run.head_sha,
                run.head_repo_id,
                or_none(run.head_repo_full_name.as_deref()),
            ),
            format!(
                "{} {} {} [{}]",
                value(run.actor_id),
                or_none(run.actor_login.as_deref()),
                or_none(run.triggering_actor_login.as_deref()),
                join(&run.pull_request_numbers),
            ),
            format!(
                "{} {} {}",
                self.time(run.run_started_at),
                self.time(Some(run.created_at)),
                self.time(Some(run.updated_at)),
            ),
        ]
        .join(" | ")
    }

    fn repo(&self, row: &RepoStatusRow) -> String {
        let repo = &row.repo;
        [
            format!(
                "{} {} {} {:?} push={} {}",
                repo.full_name,
                repo.owner_id,
                repo.owner_type,
                repo.category,
                self.time(repo.pushed_at),
                repo.default_branch,
            ),
            format!(
                "private={} fork={} archived={} disabled={}",
                flag(repo.is_private),
                flag(repo.is_fork),
                flag(repo.is_archived),
                flag(repo.is_disabled),
            ),
            format!(
                "monitored={} {:?} can={} muted={} forced={}",
                flag(row.monitored),
                row.reason,
                flag(row.can_force_include),
                flag(row.override_.muted),
                flag(row.override_.force_included),
            ),
            line(row.problem_note.as_deref()),
        ]
        .join(" | ")
    }

    pub fn record(&self, record: &UpdateCheckRecord) -> String {
        format!("record {} {}", self.time(record.last_check_utc), or_none(record.last_notified_version.as_deref()))
    }

    pub fn time(&self, at: Option<DateTimeOffset>) -> String {
        span(at.map(|at| at - self.start))
    }

    /// 0 是每次重新組的橫幅，不是一次性提示。
    fn notice(&mut self, id: i64) -> String {
        if id == 0 {
            return "0".to_owned();
        }
        let index = self.notices.iter().position(|known| *known == id).unwrap_or_else(|| {
            self.notices.push(id);
            self.notices.len() - 1
        });
        format!("n{}", index + 1)
    }
}

/// 執行中的預估，每個步驟結束時寫一次。
pub fn eta(snapshot: &MonitorSnapshot) -> Vec<String> {
    let items = by_id(&snapshot.eta, "eta", |eta| {
        let progress = eta.progress.map(|progress| {
            // C# 的 "0.############"：最多 12 位小數，不留結尾的 0。
            let text = format!("{progress:.12}");
            text.trim_end_matches('0').trim_end_matches('.').to_owned()
        });
        format!(
            "{} left={} over={} at={}",
            span(Some(eta.elapsed)),
            span(eta.remaining),
            span(eta.overrun),
            value(progress),
        )
    });
    items.into_iter().map(|(key, value)| format!("{key} {value}")).collect()
}

fn by_id<T>(map: &HashMap<i64, T>, name: &str, show: impl Fn(&T) -> String) -> Vec<(String, String)> {
    let mut ids: Vec<i64> = map.keys().copied().collect();
    ids.sort();
    ids.into_iter().map(|id| (format!("{name} {id}"), show(&map[&id]))).collect()
}

// ── 提示與結果 ────────────────────────────────────────────────────

pub fn toast(toast: &ToastContent) -> Vec<String> {
    let mut lines = vec![format!(
        "toast {:?} {} {} {} more={}",
        toast.tone,
        span(Some(toast.duration)),
        line(Some(&toast.title)),
        link(toast.open_url.as_ref()),
        line(toast.more_text.as_deref()),
    )];
    lines.extend(
        toast
            .lines
            .iter()
            .map(|item| format!("toast - {:?} {} {}", item.tone, line(Some(&item.text)), link(item.url.as_ref()))),
    );
    lines
}

pub fn copied(result: &CopyLogResult) -> String {
    format!("copy ok={} {} text={}", flag(result.success), line(Some(&result.message)), line(result.text.as_deref()),)
}

pub fn checked(result: &ConnectionCheckResult) -> String {
    format!(
        "check ok={} {} {}/{} {} note={}",
        flag(result.ok),
        or_none(result.login.as_deref()),
        result.visible_repos,
        result.private_repos,
        line(Some(&result.message)),
        line(result.scopes_note.as_deref()),
    )
}

pub fn written(result: &WriteResult) -> String {
    format!(
        "write {:?} {:?} {} {} {} {} {} {} seq={}",
        result.action,
        result.outcome,
        result.status_code,
        name(result.rejected),
        name(result.not_sent),
        name(result.block),
        line(result.server_message.as_deref()),
        line(result.accepted_permissions.as_deref()),
        result.snapshot_sequence,
    )
}

// ── error.log ─────────────────────────────────────────────────────

/// 錯誤寫成「種類: 訊息」或「種類 (錯誤碼): 訊息」。
pub fn error_entries(text: &str) -> Vec<String> {
    let mut entries = Vec::new();
    let mut rest = text;
    while let Some((time, after)) = rest.strip_prefix('[').and_then(|rest| rest.split_once("] ")) {
        let (context, after) = after.split_once(NEW_LINE).expect("a context");
        // 訊息裡也可能有空行：下一筆一定以 [年- 開頭。
        let gap = NEW_LINE.repeat(2);
        let end = after
            .match_indices(&gap)
            .map(|(at, _)| at)
            .find(|at| {
                let next = &after[at + gap.len()..];
                next.is_empty() || next.starts_with('[') && next.as_bytes().get(5) == Some(&b'-')
            })
            .expect("an entry ends with an empty line");
        entries.push(format!("error {time} {context}: {}", line(Some(&without_file_size(&error_kind(&after[..end]))))));
        rest = &after[end + gap.len()..];
    }
    entries
}

fn error_kind(body: &str) -> String {
    const JSON_ERROR: &str = "JSON 格式錯誤：";
    if let Some(at) = body.find(JSON_ERROR) {
        return body[..at + JSON_ERROR.len()].to_owned();
    }

    let Some((kind, _)) = body.split_once(": ") else { return body.to_owned() };
    let (kind, code) = match kind.split_once(" (") {
        Some((kind, code)) => (kind, code.strip_suffix(')')),
        None => (kind, None),
    };
    let is_error = kind == "Panic" || (kind.ends_with("Exception") && kind.chars().all(char::is_alphanumeric));
    match (is_error, code) {
        (false, _) => body.to_owned(),
        (true, None) => format!("!{kind}"),
        (true, Some(code)) => format!("!{kind} {code}"),
    }
}

fn without_file_size(body: &str) -> String {
    let Some((before, after)) = body.split_once("大小 ") else { return body.to_owned() };
    let rest = after.trim_start_matches(|digit: char| digit.is_ascii_digit());
    format!("{before}大小 ?{rest}")
}

// ── 小工具 ────────────────────────────────────────────────────────

fn span(span: Option<TimeSpan>) -> String {
    span.map_or_else(|| NO_VALUE.to_owned(), |span| seconds(span.ticks()))
}

/// 秒數，最多 7 位小數，不留結尾的 0。
pub fn seconds(ticks: i64) -> String {
    let size = ticks.unsigned_abs();
    let per_second = TimeSpan::TICKS_PER_SECOND.unsigned_abs();
    let fraction = format!("{:07}", size % per_second);
    let fraction = fraction.trim_end_matches('0');
    let sign = if ticks < 0 { "-" } else { "" };
    let dot = if fraction.is_empty() { "" } else { "." };
    format!("{sign}{}{dot}{fraction}", size / per_second)
}

/// 一則提示只寫一行：換行寫成 `\n`。
pub fn line(text: Option<&str>) -> String {
    match text {
        None => NO_VALUE.to_owned(),
        Some(text) => format!("'{}'", text.replace('\\', "\\\\").replace('\r', "\\r").replace('\n', "\\n")),
    }
}

fn link(url: Option<&Uri>) -> String {
    url.map_or_else(|| "-".to_owned(), ToString::to_string)
}

fn or_none(text: Option<&str>) -> &str {
    text.unwrap_or(NO_VALUE)
}

fn value(value: Option<impl ToString>) -> String {
    value.map_or_else(|| NO_VALUE.to_owned(), |value| value.to_string())
}

fn name(value: Option<impl Debug>) -> String {
    value.map_or_else(|| NO_VALUE.to_owned(), |value| format!("{value:?}"))
}

fn flag(value: bool) -> u8 {
    value.into()
}

fn join(values: &[impl ToString]) -> String {
    values.iter().map(ToString::to_string).collect::<Vec<_>>().join(",")
}
