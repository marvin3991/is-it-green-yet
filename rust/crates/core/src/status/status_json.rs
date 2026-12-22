//! 狀態表與命令列輸出共用的 JSON（StatusPayload.cs 的 `StatusJson`；第二階段 spec §10.3）。
//!
//! 寫：camelCase、一行、純 ASCII（第二階段 spec §11.3），版本字串的 `+` 這類字元也會跳脫，解析後的值不變。
//! 沒有值的欄位照樣寫成 `null`。時間一律寫成 UTC、結尾 `Z`（例如 `2026-10-29T02:00:00Z`）。
//!
//! 讀：嚴格。缺少任何一個欄位（可以是 null 的也算）、不可為 null 的欄位是 null，都是 [`CoreError::Json`]，
//! 不會補成 0、`false`、最小日期或 `None`（命令列靠這些欄位判斷退出碼，讀不懂就當成 db_error）。

use super::{StatusConnection, StatusCounts, StatusPayload, StatusRun};
use crate::json::{JsonReader, JsonWriter, WriteJson, parse_iso_8601};
use crate::time::DateTimeOffset;
use crate::{CoreError, Result};

pub fn serialize(value: &impl WriteJson) -> String {
    JsonWriter::status(value)
}

/// JSON 本身是 `null` 時回 `None`。
pub fn deserialize(json: &str) -> Result<Option<StatusPayload>> {
    let mut reader = JsonReader::strict(json);
    let payload = reader.nullable(read_payload)?;
    reader.end()?;
    Ok(payload)
}

// ── 讀 ────────────────────────────────────────────────────────────

fn read_payload(reader: &mut JsonReader) -> Result<StatusPayload> {
    let mut app_version = None;
    let mut snapshot_at = None;
    let mut overall = None;
    let mut signed_in = None;
    let mut api_version_error = None;
    let mut refresh_mode = None;
    let mut counts = None;
    let mut monitored_repos = None;
    let mut stale_repos = None;
    let mut connection = None;
    let mut last_updated_at = None;
    let mut runs = None;
    reader.object(|reader, name| {
        match name {
            "appVersion" => app_version = Some(reader.string()?),
            "snapshotAt" => snapshot_at = Some(read_time(reader)?),
            "overall" => overall = Some(reader.string()?),
            "signedIn" => signed_in = Some(reader.nullable(JsonReader::bool)?),
            "apiVersionError" => api_version_error = Some(reader.bool()?),
            "refreshMode" => refresh_mode = Some(reader.string()?),
            "counts" => counts = Some(read_counts(reader)?),
            "monitoredRepos" => monitored_repos = Some(reader.i32()?),
            "staleRepos" => stale_repos = Some(reader.i32()?),
            "connection" => connection = Some(read_connection(reader)?),
            "lastUpdatedAt" => last_updated_at = Some(reader.nullable(read_time)?),
            "runs" => {
                let mut items = Vec::new();
                reader.array(|reader| {
                    items.push(read_run(reader)?);
                    Ok(())
                })?;
                runs = Some(items);
            }
            _ => reader.skip()?,
        }
        Ok(())
    })?;
    Ok(StatusPayload {
        app_version: required(app_version, "appVersion")?,
        snapshot_at: required(snapshot_at, "snapshotAt")?,
        overall: required(overall, "overall")?,
        signed_in: required(signed_in, "signedIn")?,
        api_version_error: required(api_version_error, "apiVersionError")?,
        refresh_mode: required(refresh_mode, "refreshMode")?,
        counts: required(counts, "counts")?,
        monitored_repos: required(monitored_repos, "monitoredRepos")?,
        stale_repos: required(stale_repos, "staleRepos")?,
        connection: required(connection, "connection")?,
        last_updated_at: required(last_updated_at, "lastUpdatedAt")?,
        runs: required(runs, "runs")?,
    })
}

fn read_counts(reader: &mut JsonReader) -> Result<StatusCounts> {
    let mut failing = None;
    let mut in_progress = None;
    reader.object(|reader, name| {
        match name {
            "failing" => failing = Some(reader.i32()?),
            "inProgress" => in_progress = Some(reader.i32()?),
            _ => reader.skip()?,
        }
        Ok(())
    })?;
    Ok(StatusCounts { failing: required(failing, "failing")?, in_progress: required(in_progress, "inProgress")? })
}

fn read_connection(reader: &mut JsonReader) -> Result<StatusConnection> {
    let mut offline = None;
    let mut paused_until = None;
    let mut server_errors = None;
    reader.object(|reader, name| {
        match name {
            "offline" => offline = Some(reader.bool()?),
            "pausedUntil" => paused_until = Some(reader.nullable(read_time)?),
            "serverErrors" => server_errors = Some(reader.bool()?),
            _ => reader.skip()?,
        }
        Ok(())
    })?;
    Ok(StatusConnection {
        offline: required(offline, "offline")?,
        paused_until: required(paused_until, "pausedUntil")?,
        server_errors: required(server_errors, "serverErrors")?,
    })
}

fn read_run(reader: &mut JsonReader) -> Result<StatusRun> {
    let mut repo = None;
    let mut workflow = None;
    let mut run_id = None;
    let mut run_number = None;
    let mut attempt = None;
    let mut title = None;
    let mut branch = None;
    let mut event = None;
    let mut status = None;
    let mut conclusion = None;
    let mut state = None;
    let mut cancelling = None;
    let mut started_at = None;
    let mut url = None;
    reader.object(|reader, name| {
        match name {
            "repo" => repo = Some(reader.string()?),
            "workflow" => workflow = Some(reader.string()?),
            "runId" => run_id = Some(reader.i64()?),
            "runNumber" => run_number = Some(reader.i32()?),
            "attempt" => attempt = Some(reader.i32()?),
            "title" => title = Some(reader.string()?),
            "branch" => branch = Some(reader.nullable(JsonReader::string)?),
            "event" => event = Some(reader.string()?),
            "status" => status = Some(reader.nullable(JsonReader::string)?),
            "conclusion" => conclusion = Some(reader.nullable(JsonReader::string)?),
            "state" => state = Some(reader.string()?),
            "cancelling" => cancelling = Some(reader.bool()?),
            "startedAt" => started_at = Some(reader.nullable(read_time)?),
            "url" => url = Some(reader.string()?),
            _ => reader.skip()?,
        }
        Ok(())
    })?;
    Ok(StatusRun {
        repo: required(repo, "repo")?,
        workflow: required(workflow, "workflow")?,
        run_id: required(run_id, "runId")?,
        run_number: required(run_number, "runNumber")?,
        attempt: required(attempt, "attempt")?,
        title: required(title, "title")?,
        branch: required(branch, "branch")?,
        event: required(event, "event")?,
        status: required(status, "status")?,
        conclusion: required(conclusion, "conclusion")?,
        state: required(state, "state")?,
        cancelling: required(cancelling, "cancelling")?,
        started_at: required(started_at, "startedAt")?,
        url: required(url, "url")?,
    })
}

fn required<T>(value: Option<T>, name: &str) -> Result<T> {
    value.ok_or_else(|| CoreError::Json(format!("The JSON object is missing the required property '{name}'.")))
}

/// 接受 ISO 8601 的兩種時區寫法（`Z`、`±hh:mm`，例如 `+08:00`），回傳同一個時間點。
/// 沒有時區的時間（`2026-10-29T02:00:00`、`2026-10-29`）不知道是哪個時區，拒收，不當成本機時間。
fn read_time(reader: &mut JsonReader) -> Result<DateTimeOffset> {
    let text = reader.string()?;
    parse_iso_8601(&text)
        .filter(|_| has_explicit_offset(&text))
        .and_then(|(local, offset)| Some(local.checked_add(-offset?)?.to_offset(offset?)))
        // 訊息是英文：命令列的 stderr 只能有英文。
        .ok_or_else(|| CoreError::Json("Timestamp must be an ISO 8601 string ending with Z or a +hh:mm offset.".into()))
}

/// 只有小時的 `±hh` 也是合法的 ISO 8601，但這裡不收。
fn has_explicit_offset(text: &str) -> bool {
    const COLON_FROM_END: usize = 3;
    text.ends_with('Z') || text.as_bytes().iter().nth_back(COLON_FROM_END - 1) == Some(&b':')
}

// ── 寫 ────────────────────────────────────────────────────────────

impl WriteJson for StatusPayload {
    fn write_json(&self, writer: &mut JsonWriter) {
        writer.object(|writer| {
            writer.field("appVersion", &self.app_version);
            writer.field("snapshotAt", &self.snapshot_at);
            writer.field("overall", &self.overall);
            writer.field("signedIn", &self.signed_in);
            writer.field("apiVersionError", &self.api_version_error);
            writer.field("refreshMode", &self.refresh_mode);
            writer.field("counts", &self.counts);
            writer.field("monitoredRepos", &self.monitored_repos);
            writer.field("staleRepos", &self.stale_repos);
            writer.field("connection", &self.connection);
            writer.field("lastUpdatedAt", &self.last_updated_at);
            writer.field("runs", &self.runs);
        });
    }
}

impl WriteJson for StatusCounts {
    fn write_json(&self, writer: &mut JsonWriter) {
        writer.object(|writer| {
            writer.field("failing", &self.failing);
            writer.field("inProgress", &self.in_progress);
        });
    }
}

impl WriteJson for StatusConnection {
    fn write_json(&self, writer: &mut JsonWriter) {
        writer.object(|writer| {
            writer.field("offline", &self.offline);
            writer.field("pausedUntil", &self.paused_until);
            writer.field("serverErrors", &self.server_errors);
        });
    }
}

impl WriteJson for StatusRun {
    fn write_json(&self, writer: &mut JsonWriter) {
        writer.object(|writer| {
            writer.field("repo", &self.repo);
            writer.field("workflow", &self.workflow);
            writer.field("runId", &self.run_id);
            writer.field("runNumber", &self.run_number);
            writer.field("attempt", &self.attempt);
            writer.field("title", &self.title);
            writer.field("branch", &self.branch);
            writer.field("event", &self.event);
            writer.field("status", &self.status);
            writer.field("conclusion", &self.conclusion);
            writer.field("state", &self.state);
            writer.field("cancelling", &self.cancelling);
            writer.field("startedAt", &self.started_at);
            writer.field("url", &self.url);
        });
    }
}
