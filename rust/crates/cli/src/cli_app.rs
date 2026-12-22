//! IsItGreenYet-cli 的邏輯（CliApp.cs；第二階段 spec §10）：讀 App 寫的狀態表，依 §10.6 的順序表決定退出碼，
//! stdout 印一行純 ASCII 的 JSON。不打 GitHub API（D11）；`--refresh` 只透過具名事件請正在執行的 App 刷新，等它寫完再讀（§10.5）。
//! 另有 `notices`：輸出內嵌的 LICENSE 與第三方聲明全文，規格之外的指令，不讀狀態表（見 docs/spec-deviations.md）。
//!
//! 只讀資料：`status_snapshot_reader`（唯讀、不共用連線、不建檔、不改名），不讀 settings.json。
//! stdout 只有一個 JSON 物件加換行；stderr 只寫固定的英文說明，絕不寫錯誤的訊息（可能有中文）。

use std::io::Write;
use std::rc::Rc;

use iigy_core::data::{StatusReadKind, StatusSnapshotRow, status_snapshot_reader};
use iigy_core::error::attempt;
use iigy_core::status::{StatusPayload, status_json};
use iigy_core::time::DateTimeOffset;
use iigy_core::{CoreError, NEW_LINE, Result, tuning};
use iigy_win::AppProbe;

use crate::cli_environment::{CliEnvironment, SignalOpen};
use crate::cli_output::{CliDecision, CliOutput, exit_code, reason, state};

/// `notices` 失敗時 stderr 的一行英文說明（固定的文字，不含錯誤訊息）。
const NOTICES_ERROR_LINE: &str = "Error: Cannot print the embedded license and third-party notices.";

/// 狀態表 overall 的四種值（§10.3）；其他值當成 status_json 不能用。
const KNOWN_OVERALL: [&str; 4] = [state::FAILURE, state::IN_PROGRESS, state::SUCCESS, state::NO_DATA];

enum Command {
    Invalid,
    Help,
    Status,
    StatusRefresh,
    Notices,
}

/// 讀狀態表的結果，依 §10.6 的分法歸類。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusReadProblem {
    /// 讀到資料列，status_json 也能用。
    None,
    /// 第 4 列 db_error：鎖定逾時、檔案損毀、其他 SQLite 錯誤、資料列內容不能用。
    DbError,
    /// 第 4 列 schema_mismatch。
    SchemaMismatch,
    /// 第 5 列 no_status：沒有 cache.db、沒有 status_snapshot 表、或表裡沒有資料。
    NoStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusRead {
    pub problem: StatusReadProblem,
    /// 讀到資料列時有值；status_json 不能用（[`StatusReadProblem::DbError`]）時也有，用來附上資料列層級的欄位。
    pub row: Option<StatusSnapshotRow>,
    /// 只有 [`StatusReadProblem::None`] 時有值。
    pub payload: Option<StatusPayload>,
}

/// §10.6 各列的條件。
#[derive(Clone, Copy, Debug)]
pub struct CliFacts<'a> {
    /// 第 1 列。
    pub invalid_arguments: bool,
    /// 第 2 列。
    pub unexpected: bool,
    /// 第 3 列：`--refresh` 步驟 1、2 失敗的原因代碼。
    pub refresh_failure: Option<&'static str>,
    /// 第 4 列以後用的讀取結果；第 1、2 列可以沒有。
    pub read: Option<&'a StatusRead>,
    /// 第 6 列。
    pub refresh_timed_out: bool,
    /// 命令列的現在時間（牆鐘，和狀態表的時間比）。
    pub now: DateTimeOffset,
}

impl CliFacts<'_> {
    const NOTHING: Self = Self {
        invalid_arguments: false,
        unexpected: false,
        refresh_failure: None,
        read: None,
        refresh_timed_out: false,
        now: DateTimeOffset::MIN,
    };
}

/// 執行一次命令列，回傳退出碼。C# 版是非同步的，但只有等刷新時會等，這裡直接在目前的執行緒上等。
pub fn run(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write, env: &dyn CliEnvironment) -> i32 {
    let mut session = Session { env, last_read: None, stdout_used: false };
    attempt(|| run_core(args, stdout, stderr, &mut session))
        .unwrap_or_else(|_| write_unexpected(stdout, stderr, &mut session))
}

/// §10.6 的順序表：由上往下判斷，第一個成立的就是結果，一列對一個分支。
pub fn decide(facts: &CliFacts) -> CliDecision {
    let error = |reason| CliDecision { exit_code: exit_code::ERROR, state: Some(state::ERROR), reason: Some(reason) };

    // 1. 參數錯誤：不輸出 JSON
    if facts.invalid_arguments {
        return CliDecision { exit_code: exit_code::ERROR, state: None, reason: None };
    }

    // 2. 未預期的錯誤
    if facts.unexpected {
        return error(reason::INTERNAL_ERROR);
    }

    // 3. --refresh 的步驟 1、2 失敗
    if let Some(refresh_failure) = facts.refresh_failure {
        return error(refresh_failure);
    }

    let read = facts.read.expect("a read result is required after row 3");
    match read.problem {
        // 4. 讀 DB 失敗：鎖定逾時、檔案損毀、其他 SQLite 錯誤、資料列內容不能用；schema 版本不符
        StatusReadProblem::DbError => return error(reason::DB_ERROR),
        StatusReadProblem::SchemaMismatch => return error(reason::SCHEMA_MISMATCH),

        // 5. 沒有 cache.db、沒有 status_snapshot 表、或表裡沒有資料
        StatusReadProblem::NoStatus => {
            return CliDecision {
                exit_code: exit_code::NO_DATA,
                state: Some(state::NO_DATA),
                reason: Some(reason::NO_STATUS),
            };
        }
        StatusReadProblem::None => {}
    }

    // 6. --refresh 逾時
    if facts.refresh_timed_out {
        return error(reason::REFRESH_TIMEOUT);
    }

    let (Some(row), Some(payload)) = (&read.row, &read.payload) else {
        panic!("a usable read must carry the row and its payload");
    };

    // 7. App 已正常結束
    if row.stopped_at.is_some() {
        return error(reason::APP_NOT_RUNNING);
    }

    // 8. 心跳太舊：App 沒有在執行，或停住了
    if is_heartbeat_stale(row.heartbeat_at, facts.now) {
        return error(reason::STALE);
    }

    // 9. 未登入；None 是還在確認，不算
    if payload.signed_in == Some(false) {
        return error(reason::SIGNED_OUT);
    }

    // 10. API 版本錯誤
    if payload.api_version_error {
        return error(reason::VERSION_ERROR);
    }

    // 11. 資料過舊
    if is_data_stale(payload, facts.now) {
        return error(reason::DATA_STALE);
    }

    let same = |exit_code, state| CliDecision { exit_code, state: Some(state), reason: None };
    match payload.overall.as_str() {
        // 12～14
        state::FAILURE => same(exit_code::FAILURE, state::FAILURE),
        state::IN_PROGRESS => same(exit_code::IN_PROGRESS, state::IN_PROGRESS),
        state::SUCCESS => same(exit_code::SUCCESS, state::SUCCESS),

        // 15. 以上都不成立：overall 是 no_data（不認得的值在讀取時就算 db_error）
        _ => CliDecision { exit_code: exit_code::NO_DATA, state: Some(state::NO_DATA), reason: Some(reason::NO_DATA) },
    }
}

/// 一次執行的狀態：最近一次讀取的結果與 stdout 是否已經寫過，給未預期的錯誤用。
struct Session<'a> {
    env: &'a dyn CliEnvironment,
    /// 未預期的錯誤時照樣附上（§10.6：錯誤時讀得到狀態表就附上資料）。
    last_read: Option<Rc<StatusRead>>,
    /// 已經開始寫 stdout：stdout 只能有一個 JSON 物件。
    stdout_used: bool,
}

impl Session<'_> {
    fn read(&mut self) -> Result<Rc<StatusRead>> {
        let read = Rc::new(read_status(self.env)?);
        self.last_read = Some(read.clone());
        Ok(read)
    }
}

struct Outcome {
    read: Rc<StatusRead>,
    /// §10.6 第 3 列的原因代碼。
    refresh_failure: Option<&'static str>,
    /// done 追上了這次訊號的序號。
    refreshed: bool,
    /// §10.6 第 6 列。
    timed_out: bool,
}

impl From<Rc<StatusRead>> for Outcome {
    fn from(read: Rc<StatusRead>) -> Self {
        Self { read, refresh_failure: None, refreshed: false, timed_out: false }
    }
}

/// 讀一次狀態表，依 §10.6 歸類。鎖定、損毀以外的 SQLite 錯誤（開不了檔、磁碟錯誤）與時間欄位不是 ISO 8601，
/// 都算讀 DB 失敗（第 4 列），不是未預期的錯誤。
fn read_status(env: &dyn CliEnvironment) -> Result<StatusRead> {
    let without_row = |problem| StatusRead { problem, row: None, payload: None };
    let result = match status_snapshot_reader::read(&env.database_path()?, tuning::CLI_DB_BUSY_TIMEOUT) {
        Err(CoreError::Sqlite(_) | CoreError::Data(_)) => return Ok(without_row(StatusReadProblem::DbError)),
        result => result?,
    };

    Ok(match (result.kind, result.row) {
        (StatusReadKind::Ok, Some(row)) => from_row(row),
        (StatusReadKind::Ok, None) => {
            return Err(CoreError::InvalidOperation("A row was read but not returned.".into()));
        }
        (StatusReadKind::NoDatabase | StatusReadKind::NoTable | StatusReadKind::NoRow, _) => {
            without_row(StatusReadProblem::NoStatus)
        }
        (StatusReadKind::Locked | StatusReadKind::Corrupt, _) => without_row(StatusReadProblem::DbError),
        (StatusReadKind::SchemaMismatch, _) => without_row(StatusReadProblem::SchemaMismatch),
    })
}

fn run_core(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write, session: &mut Session) -> Result<i32> {
    match parse(args) {
        Command::Help => {
            write_usage(stdout)?;
            // §10.1：--help 退出碼 0（不在 §10.6 的表裡）
            Ok(exit_code::SUCCESS)
        }

        Command::Notices => write_notices(stderr, session.env),

        Command::Status => {
            let outcome = session.read()?.into();
            finish(stdout, stderr, session, &outcome)
        }

        Command::StatusRefresh => {
            let outcome = refresh(session)?;
            finish(stdout, stderr, session, &outcome)
        }

        Command::Invalid => {
            write_usage(stderr)?;
            Ok(decide(&CliFacts { invalid_arguments: true, ..CliFacts::NOTHING }).exit_code)
        }
    }
}

/// `--help`、`notices` 要單獨出現；`status` 要在第一個，後面接 `--json` 與選用的 `--refresh`，
/// 這兩個順序不限、各一次。大小寫要完全相同。其他一律是參數錯誤（§10.1）。
fn parse(args: &[String]) -> Command {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let options = match args.as_slice() {
        ["--help"] => return Command::Help,
        ["notices"] => return Command::Notices,
        ["status", options @ ..] => options,
        _ => return Command::Invalid,
    };

    let mut json = false;
    let mut refresh = false;
    for option in options {
        match *option {
            "--json" if !json => json = true,
            "--refresh" if !refresh => refresh = true,
            _ => return Command::Invalid,
        }
    }

    match (json, refresh) {
        (false, _) => Command::Invalid,
        (true, true) => Command::StatusRefresh,
        (true, false) => Command::Status,
    }
}

/// 輸出內嵌的 LICENSE 與第三方聲明全文。內容有非 ASCII，做不到 JSON 那種純 ASCII（§10.3），每一種編碼都有接法會亂碼（§11.3 的實測），
/// 所以固定寫 UTF-8 的位元組，由文件說明亂碼時怎麼處理（導向檔案），也不改主控台的字碼頁：改到的字碼頁在程式結束後還留在使用者的主控台。
/// 讀不到或寫入時回報錯誤就在 stderr 寫固定的英文說明，退出碼 4；這個指令不輸出 JSON。
/// 管線另一端先關閉、stdout 不能寫入時不回報（`console`），退出碼仍是 0（docs/cli）。
fn write_notices(stderr: &mut dyn Write, env: &dyn CliEnvironment) -> Result<i32> {
    let printed = attempt(|| {
        let text = env.read_notices()?;
        let mut output = env.open_raw_stdout()?;
        output.write_all(text.as_bytes())?;
        output.flush()?;
        Ok(())
    });
    if printed.is_err() {
        write_line(stderr, NOTICES_ERROR_LINE)?;
        return Ok(exit_code::ERROR);
    }
    Ok(exit_code::SUCCESS)
}

/// §10.5 命令列端的 1～6 步。App 在刷新途中結束或停住時 done 不會前進，所以等待中出現下列情況之一就不再等，
/// 照那一次的讀取判斷（§10.6，通常是第 7、8 列），`refreshed` 是 `false`：
///
/// - 讀到的 stopped_at 有值，而且和送出訊號前讀到的不同：App 在這之後寫了新的結束時間。
///   送出訊號前就有的值可能是上一次執行留下的（App 剛啟動、還沒寫第一次），不算。
/// - 已經等了 `STATUS_HEARTBEAT_STALE`（命令列的單調時鐘），而且沒有任何一次讀到和送出訊號前不同的心跳：
///   這段期間 App 什麼都沒寫。
///
/// 這兩個判斷只看讀得到資料列的那幾次；暫時讀不到（例如鎖定）不中止，繼續等到逾時。
fn refresh(session: &mut Session) -> Result<Outcome> {
    let env = session.env;

    // 1. 只檢查 App 的 Mutex 是否存在，不握著
    match env.probe_app()? {
        AppProbe::Running => {}
        AppProbe::NotRunning => return refresh_failed(session, reason::APP_NOT_RUNNING),
        AppProbe::AccessDenied => return refresh_failed(session, reason::REFRESH_UNREACHABLE),
    }

    // 2. 開事件
    let signal = match env.open_refresh_signal()? {
        SignalOpen::Opened(signal) => signal,
        SignalOpen::Missing => return refresh_failed(session, reason::REFRESH_UNSUPPORTED),
        SignalOpen::AccessDenied => return refresh_failed(session, reason::REFRESH_UNREACHABLE),
    };

    // 3. 讀 s0 與 d0；讀不到就不發訊號，照 §10.6 判斷這次的讀取（第 4、5 列）
    let first = session.read()?;
    let Some(baseline) = &first.row else {
        return Ok(first.into());
    };

    // 4. 發訊號，開始等之前就關掉事件。
    // s0 == d0：等這次訊號觸發的刷新；s0 > d0（App 正在刷新）：訊號排在進行中的那一次之後，要多等一次
    let target = baseline.refresh_started_seq.max(baseline.refresh_done_seq) + 1;
    signal.set()?;
    drop(signal);

    // 5、6. 每 CLI_REFRESH_POLL_INTERVAL 讀一次，直到 done 追上或等滿 CLI_REFRESH_TIMEOUT（單調時鐘）
    let started_at = env.time().timestamp();
    let mut heartbeat_advanced = false;
    loop {
        env.delay(tuning::CLI_REFRESH_POLL_INTERVAL)?;
        let poll = session.read()?;
        if let Some(current) = &poll.row {
            if current.refresh_done_seq >= target {
                return Ok(Outcome { refreshed: true, ..poll.into() });
            }

            // 比「不同」不比大小：App 寫心跳用牆鐘，牆鐘往回調時新的心跳可能比送出訊號前的舊
            heartbeat_advanced |= current.heartbeat_at != baseline.heartbeat_at;
            let stopped_since_signal = current.stopped_at.is_some() && current.stopped_at != baseline.stopped_at;
            let silent_since_signal =
                !heartbeat_advanced && env.time().elapsed_since(started_at) >= tuning::STATUS_HEARTBEAT_STALE;
            if stopped_since_signal || silent_since_signal {
                return Ok(poll.into());
            }
        }

        if env.time().elapsed_since(started_at) >= tuning::CLI_REFRESH_TIMEOUT {
            // 照樣輸出目前的資料：逾時之後重新讀一次
            return Ok(Outcome { timed_out: true, ..session.read()?.into() });
        }
    }
}

/// §10.6 第 3 列；讀得到狀態表就附上資料。
fn refresh_failed(session: &mut Session, reason: &'static str) -> Result<Outcome> {
    Ok(Outcome { refresh_failure: Some(reason), ..session.read()?.into() })
}

fn finish(stdout: &mut dyn Write, stderr: &mut dyn Write, session: &mut Session, outcome: &Outcome) -> Result<i32> {
    let now = session.env.time().utc_now();
    let decision = decide(&CliFacts {
        refresh_failure: outcome.refresh_failure,
        read: Some(&outcome.read),
        refresh_timed_out: outcome.timed_out,
        now,
        ..CliFacts::NOTHING
    });
    emit(stdout, stderr, session, &decision, Some(&outcome.read), outcome.refreshed, now)?;
    Ok(decision.exit_code)
}

/// §10.6 第 2 列。附上錯誤之前最後一次讀到的資料；連這份輸出都寫不出來時只剩退出碼。
fn write_unexpected(stdout: &mut dyn Write, stderr: &mut dyn Write, session: &mut Session) -> i32 {
    let decision = decide(&CliFacts { unexpected: true, ..CliFacts::NOTHING });
    // 又失敗的話，沒有別的地方可以回報了。
    let _ = attempt(|| {
        if session.stdout_used {
            // stdout 已經開始寫了：不再寫第二個 JSON
            return write_line(stderr, &error_line(decision.reason));
        }
        let now = session.env.time().utc_now();
        let read = session.last_read.clone();
        emit(stdout, stderr, session, &decision, read.as_deref(), false, now)
    });
    decision.exit_code
}

/// 錯誤時先寫 stderr 的一行說明，最後才寫 stdout，整份 JSON 一次寫出。
fn emit(
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    session: &mut Session,
    decision: &CliDecision,
    read: Option<&StatusRead>,
    refreshed: bool,
    now: DateTimeOffset,
) -> Result<()> {
    let line = status_json::serialize(&CliOutput {
        state: decision.state.expect("row 1 has no JSON output"),
        exit_code: decision.exit_code,
        reason: decision.reason,
        cli_version: session.env.cli_version(),
        generated_at: now,
        refreshed,
        row: read.and_then(|read| read.row.as_ref()),
        payload: read.and_then(|read| read.payload.as_ref()),
    });
    if decision.state == Some(state::ERROR) {
        write_line(stderr, &error_line(decision.reason))?;
    }

    session.stdout_used = true;
    write_line(stdout, &line)
}

/// status_json 不能用（不是 JSON、缺少欄位、不可為 null 的欄位是 null、overall 不認得）也算讀 DB 失敗（§10.6 第 4 列），
/// 但資料列層級的欄位照附。
fn from_row(row: StatusSnapshotRow) -> StatusRead {
    let payload = status_json::deserialize(&row.status_json).ok().flatten();
    match payload.filter(|payload| KNOWN_OVERALL.contains(&payload.overall.as_str())) {
        Some(payload) => StatusRead { problem: StatusReadProblem::None, row: Some(row), payload: Some(payload) },
        None => StatusRead { problem: StatusReadProblem::DbError, row: Some(row), payload: None },
    }
}

/// §10.6 第 8 列：超過 `STATUS_HEARTBEAT_STALE` 才算（剛好等於不算）。
fn is_heartbeat_stale(heartbeat_at: DateTimeOffset, now: DateTimeOffset) -> bool {
    now - heartbeat_at > tuning::STATUS_HEARTBEAT_STALE
}

/// §10.6 第 11 列：有監看中的 repo，而且還沒有成功回應、或早於現在超過 `STALE_DATA_THRESHOLD`。
fn is_data_stale(payload: &StatusPayload, now: DateTimeOffset) -> bool {
    payload.monitored_repos > 0
        && payload.last_updated_at.is_none_or(|last_updated_at| now - last_updated_at > tuning::STALE_DATA_THRESHOLD)
}

/// 用法（英文、純 ASCII）：`--help` 印到 stdout，參數錯誤印到 stderr（§10.1）。
fn write_usage(writer: &mut dyn Write) -> Result<()> {
    use exit_code::{ERROR, FAILURE, IN_PROGRESS, NO_DATA, SUCCESS};
    for line in [
        "Usage:",
        "  IsItGreenYet-cli status --json [--refresh]",
        "  IsItGreenYet-cli notices",
        "  IsItGreenYet-cli --help",
        "",
        "Reads the status written by the running IsItGreenYet app and prints one JSON object on one line.",
        "  --refresh  Ask the running app to refresh first and wait until it finishes.",
        "",
        "notices prints the license and third-party notices as UTF-8 (they are not pure ASCII).",
        "If the console shows garbled text, redirect to a file: IsItGreenYet-cli notices > notices.txt",
        "(in Windows PowerShell 5.1, through cmd: cmd /c \"IsItGreenYet-cli notices > notices.txt\").",
        &format!(
            "It exits with {SUCCESS}, or {ERROR} if a read or write reports an error. The exit codes below are for status."
        ),
        "",
        &format!("Exit codes: {SUCCESS} success, {FAILURE} failure, {IN_PROGRESS} in progress,"),
        &format!("            {NO_DATA} no data, {ERROR} error (see \"reason\")."),
    ] {
        write_line(writer, line)?;
    }
    Ok(())
}

/// 一行連同換行一次寫出。
fn write_line(writer: &mut dyn Write, line: &str) -> Result<()> {
    writer.write_all([line, NEW_LINE].concat().as_bytes())?;
    writer.flush()?;
    Ok(())
}

/// stderr 的一行英文說明（§10.3、§14）：固定的文字，不含任何錯誤訊息。
fn error_line(reason: Option<&str>) -> String {
    let message = match reason {
        Some(reason::INTERNAL_ERROR) => "Unexpected internal error.",
        Some(reason::APP_NOT_RUNNING) => "The IsItGreenYet app is not running in this session.",
        Some(reason::REFRESH_UNREACHABLE) => "Cannot signal the running IsItGreenYet app (access denied).",
        Some(reason::REFRESH_UNSUPPORTED) => "The running IsItGreenYet app does not support --refresh; update the app.",
        Some(reason::DB_ERROR) => "Cannot read cache.db (locked, damaged or unreadable).",
        Some(reason::SCHEMA_MISMATCH) => "cache.db has a schema version this CLI does not recognize.",
        Some(reason::REFRESH_TIMEOUT) => "The app did not finish refreshing in time; printing the current status.",
        Some(reason::STALE) => "The app has not updated its status recently; it may have stopped or hung.",
        Some(reason::SIGNED_OUT) => "The app is signed out of GitHub.",
        Some(reason::VERSION_ERROR) => "The app stopped polling because of a GitHub API version error.",
        Some(reason::DATA_STALE) => "The status has not been updated from GitHub for too long.",
        _ => "Error.",
    };
    format!("Error: {message} (reason: {})", reason.unwrap_or_default())
}
