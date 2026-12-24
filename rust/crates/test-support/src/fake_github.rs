//! 依網址路由的假 GitHub（FakeGitHub.cs）。只回應手寫的假資料，不會連到任何真實主機。

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Weak};

use iigy_core::BoxFuture;
use iigy_core::http::{HttpRequest, HttpResponse, HttpTransport, Method, TransportError};
use iigy_core::time::{DateTimeOffset, TimeProvider, TimeSpan};
use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::fake_data::{self, Item};
use crate::http::{RecordedRequest, Reply};

pub const API_HOST: &str = "api.github.com";
pub const API_BASE: &str = "https://api.github.com";

/// job log 的假下載主機（簽名網址）。
pub const LOG_HOST: &str = "logs.example.test";

/// 簽名網址的查詢字串，log 裡絕對不能出現。
pub const LOG_SIGNATURE: &str = "SIGNED0000SECRET";

pub const RATE_LIMIT: i32 = 5000;

const OK: u16 = 200;
const CREATED: u16 = 201;
const ACCEPTED: u16 = 202;
const MOVED_PERMANENTLY: u16 = 301;
const FOUND: u16 = 302;
const NOT_MODIFIED: u16 = 304;
const NOT_FOUND: u16 = 404;

/// 一個假 repo 在 API 上的樣子：workflow、E4 第 1 頁、不在第 1 頁的舊 run、開啟中 PR、job 與 log。
pub struct RepoWorld {
    pub repo: Item,
    pub workflows: Mutex<Vec<Item>>,
    /// E4 第 1 頁。
    pub runs: Mutex<Vec<Item>>,
    /// 不在 E4 第 1 頁、但 E5、E6、head_sha 補抓查得到的 run。
    pub older_runs: Mutex<Vec<Item>>,
    pub pulls: Mutex<Vec<Item>>,
    /// run id → job。
    pub jobs: Mutex<HashMap<i64, Vec<Item>>>,
    /// job id → log 的每一行。
    pub logs: Mutex<HashMap<i64, Vec<String>>>,
    listed: AtomicBool,
}

impl RepoWorld {
    fn new(repo: Item) -> Self {
        let full_name = repo.text("full_name").expect("full_name");
        let workflow = fake_data::workflow_of(
            fake_data::WORKFLOW_ID,
            fake_data::WORKFLOW_NAME,
            fake_data::WORKFLOW_PATH,
            &full_name,
        );
        Self {
            repo,
            workflows: Mutex::new(vec![workflow]),
            runs: Mutex::default(),
            older_runs: Mutex::default(),
            pulls: Mutex::default(),
            jobs: Mutex::default(),
            logs: Mutex::default(),
            listed: AtomicBool::new(true),
        }
    }

    pub fn full_name(&self) -> String {
        self.repo.text("full_name").expect("full_name")
    }

    pub fn id(&self) -> i64 {
        self.repo.id()
    }

    /// `false` 時 repo 清單與探測都看不到它，但它自己的端點照常回應（例如失去清單存取）。
    pub fn set_listed(&self, listed: bool) {
        self.listed.store(listed, Ordering::Relaxed);
    }

    pub fn set_pushed_at(&self, pushed_at: DateTimeOffset) {
        self.repo.set("pushed_at", fake_data::time(pushed_at));
    }

    pub fn all_runs(&self) -> Vec<Item> {
        let mut all = self.runs.lock().clone();
        let older = self.older_runs.lock().clone();
        let page: Vec<i64> = all.iter().map(Item::id).collect();
        all.extend(older.into_iter().filter(|run| !page.contains(&run.id())));
        all
    }

    /// 從第 1 頁移除這一筆（`Runs.Remove(run)`）。
    pub fn remove_run(&self, run: &Item) {
        self.runs.lock().retain(|candidate| !candidate.is_same(run));
    }

    fn run(&self, id: &str) -> Option<Item> {
        self.all_runs().into_iter().find(|run| run.id().to_string() == id)
    }
}

type Responder = dyn Fn(&FakeGitHub, &HttpRequest) -> Result<Reply, TransportError> + Send + Sync;
type RequestHook = dyn Fn(&HttpRequest) -> BoxFuture<'static, ()> + Send + Sync;

struct OverrideRule {
    path_and_query: String,
    respond: Arc<Responder>,
    remaining: usize,
}

#[derive(Default)]
struct State {
    owned: Vec<Arc<RepoWorld>>,
    collaborated: Vec<Arc<RepoWorld>>,
    user: Option<Item>,
    overrides: Vec<OverrideRule>,
    moved: HashMap<String, String>,
    requests: Vec<RecordedRequest>,
    responses: Vec<(String, u16)>,
    extra_headers: HashMap<String, Vec<(String, String)>>,
    /// 用這把 token 送出的 api.github.com 請求，回應帶的 X-OAuth-Scopes；沒有登記的 token 不帶這個標頭。
    scopes_by_token: HashMap<String, String>,
    on_request: Option<Arc<RequestHook>>,
}

/// 回應由 [`RepoWorld`] 的內容產生，ETag 是內容的雜湊，內容沒變而請求帶了同一個 ETag 時回 304。
/// 可以對特定網址覆寫回應（錯誤、連線失敗、panic）。
///
/// C# 版的 `AbortWhenCancelled` 在這裡不需要：取消就是丟掉傳輸層的 future，被擋住的請求不會再有回應，和真實的傳輸層一樣。
pub struct FakeGitHub {
    me: Weak<Self>,
    time: Arc<dyn TimeProvider>,
    state: Mutex<State>,
    network_down: AtomicBool,
    rate_remaining: AtomicI32,
}

impl FakeGitHub {
    pub fn new(time: Arc<dyn TimeProvider>) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            time,
            state: Mutex::default(),
            network_down: AtomicBool::new(false),
            rate_remaining: AtomicI32::new(RATE_LIMIT - 1),
        })
    }

    /// 清單 A（affiliation=owner,organization_member）多一個 repo。
    pub fn add_repo(&self, repo: Item) -> Arc<RepoWorld> {
        let world = Arc::new(RepoWorld::new(repo));
        self.state.lock().owned.push(world.clone());
        world
    }

    /// 清單 B（affiliation=collaborator）多一個 repo。
    pub fn add_collaborated_repo(&self, repo: Item) -> Arc<RepoWorld> {
        let world = Arc::new(RepoWorld::new(repo));
        self.state.lock().collaborated.push(world.clone());
        world
    }

    /// 改掉清單 A 的內容（移除、換順序）。
    pub fn change_owned(&self, change: impl FnOnce(&mut Vec<Arc<RepoWorld>>)) {
        change(&mut self.state.lock().owned);
    }

    /// 改掉清單 B 的內容。
    pub fn change_collaborated(&self, change: impl FnOnce(&mut Vec<Arc<RepoWorld>>)) {
        change(&mut self.state.lock().collaborated);
    }

    pub fn world(&self, full_name: &str) -> Arc<RepoWorld> {
        self.find(full_name).unwrap_or_else(|| panic!("no fake repo {full_name}"))
    }

    fn find(&self, full_name: &str) -> Option<Arc<RepoWorld>> {
        let state = self.state.lock();
        state.owned.iter().chain(&state.collaborated).find(|world| world.full_name() == full_name).cloned()
    }

    pub fn set_user(&self, user: Item) {
        self.state.lock().user = Some(user);
    }

    /// 設為 `true` 時每個請求都是連線層錯誤。
    pub fn set_network_down(&self, down: bool) {
        self.network_down.store(down, Ordering::Relaxed);
    }

    pub fn set_rate_remaining(&self, remaining: i32) {
        self.rate_remaining.store(remaining, Ordering::Relaxed);
    }

    /// 每個請求進來時先呼叫 `hook` 再產生回應。取代原本的那一個。
    pub fn on_request(&self, hook: impl Fn(&HttpRequest) + Send + Sync + 'static) {
        self.on_request_async(move |request| {
            hook(request);
            Box::pin(std::future::ready(()))
        });
    }

    /// 同 [`Self::on_request`]，而且等 `hook` 回傳的 future 完成才產生回應（例如在請求進行中送出另一個操作）。
    pub fn on_request_async(&self, hook: impl Fn(&HttpRequest) -> BoxFuture<'static, ()> + Send + Sync + 'static) {
        self.state.lock().on_request = Some(Arc::new(hook));
    }

    pub fn clear_on_request(&self) {
        self.state.lock().on_request = None;
    }

    /// 擋住符合條件的請求，直到 [`Hold::release`]（C# 測試在 `OnRequest` 裡用 `ManualResetEventSlim` 卡住執行緒的寫法）。
    /// 會取代原本的 [`Self::on_request`]。
    pub fn hold(&self, matches: impl Fn(&HttpRequest) -> bool + Send + Sync + 'static) -> Hold {
        let hold = Hold { seen: CancellationToken::new(), released: CancellationToken::new() };
        let inner = hold.clone();
        self.on_request_async(move |request| {
            if !matches(request) {
                return Box::pin(std::future::ready(()));
            }
            inner.seen.cancel();
            Box::pin(inner.released.clone().cancelled_owned())
        });
        hold
    }

    /// 同 [`Self::hold`]，看路徑加查詢字串。
    pub fn hold_path(&self, path_and_query: &str) -> Hold {
        let path_and_query = path_and_query.to_owned();
        self.hold(move |request| request.url.path_and_query() == path_and_query)
    }

    /// 送出的所有請求，依送出順序。
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.state.lock().requests.clone()
    }

    /// 送往 api.github.com 的請求的路徑加查詢字串，依送出順序。
    pub fn api_requests(&self) -> Vec<String> {
        let state = self.state.lock();
        api_only(&state.requests).map(|request| request.url.path_and_query()).collect()
    }

    /// 送往 api.github.com 的 POST（寫入，第二階段 spec §3.1）的路徑，依送出順序。
    pub fn posts(&self) -> Vec<String> {
        let state = self.state.lock();
        api_only(&state.requests)
            .filter(|request| request.method == Method::Post)
            .map(|request| request.url.path_and_query())
            .collect()
    }

    pub fn count(&self, path_and_query: &str) -> usize {
        self.api_requests().iter().filter(|path| *path == path_and_query).count()
    }

    /// 每個回應的路徑加查詢字串與狀態碼；連線失敗的請求沒有。
    pub fn responses(&self) -> Vec<(String, u16)> {
        self.state.lock().responses.clone()
    }

    /// repo 改名：清單用新名稱，舊名稱底下的網址回 301 到新名稱。
    pub fn rename(&self, old_name: &str, new_name: &str) {
        let world = self.world(old_name);
        let (_, name) = new_name.split_once('/').expect("owner/name");
        world.repo.set("full_name", new_name);
        world.repo.set("name", name);
        world.repo.set("html_url", format!("https://github.com/{new_name}"));
        self.state.lock().moved.insert(old_name.to_owned(), new_name.to_owned());
    }

    /// 這個路徑（含查詢字串）改用 `respond` 回應。先設定的優先。
    pub fn override_path(
        &self,
        path_and_query: &str,
        respond: impl Fn(&Self, &HttpRequest) -> Result<Reply, TransportError> + Send + Sync + 'static,
    ) {
        self.override_times(path_and_query, usize::MAX, respond);
    }

    /// 同 [`Self::override_path`]，最多 `times` 次，之後照原本的規則回應。
    pub fn override_times(
        &self,
        path_and_query: &str,
        times: usize,
        respond: impl Fn(&Self, &HttpRequest) -> Result<Reply, TransportError> + Send + Sync + 'static,
    ) {
        let respond = Arc::new(respond);
        self.state.lock().overrides.push(OverrideRule {
            path_and_query: path_and_query.to_owned(),
            respond,
            remaining: times,
        });
    }

    /// 這個路徑一直回錯誤（[`Self::error`]）。
    pub fn override_error(&self, path_and_query: &str, status: u16, message: &str) {
        let message = message.to_owned();
        self.override_path(path_and_query, move |github, _| Ok(github.error(status, &message, &[])));
    }

    pub fn remove_overrides(&self, path_and_query: &str) {
        self.state.lock().overrides.retain(|rule| rule.path_and_query != path_and_query);
    }

    /// 這個路徑的回應另外加上標頭（例如 x-poll-interval）。
    pub fn add_header(&self, path_and_query: &str, name: &str, value: &str) {
        let mut state = self.state.lock();
        let headers = state.extra_headers.entry(path_and_query.to_owned()).or_default();
        headers.retain(|(existing, _)| !existing.eq_ignore_ascii_case(name));
        headers.push((name.to_owned(), value.to_owned()));
    }

    /// 用 `token` 送出的 api.github.com 請求，回應都帶 `X-OAuth-Scopes: <scopes>`（classic token 的樣子）。
    pub fn set_oauth_scopes(&self, token: &str, scopes: &str) {
        self.state.lock().scopes_by_token.insert(token.to_owned(), scopes.to_owned());
    }

    /// api.github.com 的錯誤回應：JSON message 加上額度與 Date 標頭，`headers` 會蓋過預設值。
    pub fn error(&self, status: u16, message: &str, headers: &[(&str, &str)]) -> Reply {
        self.json(status, &json!({ "message": message }), headers)
    }

    /// api.github.com 的回應：JSON 內容加上額度與 Date 標頭（沒有 ETag），`headers` 會蓋過預設值。
    pub fn json(&self, status: u16, body: &Value, headers: &[(&str, &str)]) -> Reply {
        self.with_standard_headers(Reply::json(status, body.to_string()), headers)
    }

    pub fn reset_epoch(&self, from_now: TimeSpan) -> i64 {
        (self.time.utc_now() + from_now).to_unix_seconds()
    }

    fn with_standard_headers(&self, mut reply: Reply, headers: &[(&str, &str)]) -> Reply {
        let remaining = self.rate_remaining.load(Ordering::Relaxed);
        let standard = [
            ("x-ratelimit-limit", RATE_LIMIT.to_string()),
            ("x-ratelimit-remaining", remaining.to_string()),
            ("x-ratelimit-used", (RATE_LIMIT - remaining).to_string()),
            ("x-ratelimit-reset", self.reset_epoch(TimeSpan::from_hours(1)).to_string()),
            ("x-ratelimit-resource", "core".to_owned()),
            ("Date", http_date(self.time.utc_now())),
        ];
        for (name, value) in &standard {
            if !headers.iter().any(|(given, _)| given.eq_ignore_ascii_case(name)) {
                reply = reply.header(name, value);
            }
        }
        for (name, value) in headers {
            reply = reply.header(name, value);
        }
        reply
    }

    async fn respond(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        let hook = self.state.lock().on_request.clone();
        if let Some(hook) = hook {
            hook(&request).await;
        }
        if self.network_down.load(Ordering::Relaxed) {
            return Err(TransportError::new("模擬的連線失敗"));
        }

        let key = request.url.path_and_query();
        let to_api = request.url.host() == API_HOST;
        let overridden = {
            let mut state = self.state.lock();
            state.overrides.iter_mut().find(|rule| to_api && rule.remaining > 0 && rule.path_and_query == key).map(
                |rule| {
                    rule.remaining -= 1;
                    rule.respond.clone()
                },
            )
        };
        let mut reply = match overridden {
            Some(respond) => respond(self, &request)?,
            None if request.url.host() == LOG_HOST => self.log_response(request.url.path()),
            None => self.route(&request),
        };

        let mut state = self.state.lock();
        state.responses.push((key.clone(), reply.status));
        for (name, value) in state.extra_headers.get(&key).into_iter().flatten() {
            reply = reply.header(name, value);
        }
        let token = request.headers.get("Authorization").and_then(|value| value.strip_prefix("Bearer "));
        if to_api && let Some(scopes) = token.and_then(|token| state.scopes_by_token.get(token)) {
            reply = reply.header("X-OAuth-Scopes", scopes);
        }
        Ok(reply.into_response())
    }

    fn route(&self, request: &HttpRequest) -> Reply {
        let path = request.url.path();
        let query = parse_query(request.url.query());
        let segments: Vec<&str> = path.split('/').filter(|segment| !segment.is_empty()).collect();
        match segments.as_slice() {
            ["user"] => {
                let user = self.state.lock().user.clone().unwrap_or_else(fake_data::user);
                self.conditional_json(request, &user.to_value())
            }
            ["rate_limit"] => {
                let remaining = self.rate_remaining.load(Ordering::Relaxed);
                let core = json!({
                    "limit": RATE_LIMIT,
                    "remaining": remaining,
                    "used": RATE_LIMIT - remaining,
                    "reset": self.reset_epoch(TimeSpan::from_hours(1)),
                });
                self.json(OK, &json!({ "resources": { "core": core } }), &[])
            }
            ["user", "repos"] => self.repo_page(request, &query),
            ["repos", owner, name, rest @ ..] => {
                let full_name = format!("{}/{}", unescape(owner), unescape(name));
                self.repo_route(request, &full_name, rest, &query)
            }
            _ => self.not_found(),
        }
    }

    /// repo 清單的一頁：照 per_page 與 page 切，後面還有 repo 時帶 Link next（spec §4.1 分頁）。
    fn repo_page(&self, request: &HttpRequest, query: &HashMap<String, String>) -> Reply {
        let mut repos: Vec<Value> = {
            let state = self.state.lock();
            let collaborator = query.get("affiliation").is_some_and(|value| value == "collaborator");
            let list = if collaborator { &state.collaborated } else { &state.owned };
            list.iter()
                .filter(|world| world.listed.load(Ordering::Relaxed))
                .map(|world| world.repo.to_value())
                .collect()
        };
        if query.get("sort").is_some_and(|value| value == "pushed") {
            repos.sort_by(|a, b| b["pushed_at"].as_str().cmp(&a["pushed_at"].as_str()));
        }

        let per_page: usize = query["per_page"].parse().expect("per_page");
        let page: usize = query.get("page").map_or(1, |page| page.parse().expect("page"));
        let more = page * per_page < repos.len();
        let items: Vec<Value> = repos.into_iter().skip((page - 1) * per_page).take(per_page).collect();
        let reply = self.conditional_json(request, &Value::Array(items));
        if !more {
            return reply;
        }

        let current = request.url.path_and_query();
        let first_page = current.rfind("&page=").map_or(current.as_str(), |at| &current[..at]);
        reply.header("Link", &format!("<{API_BASE}{first_page}&page={}>; rel=\"next\"", page + 1))
    }

    fn repo_route(
        &self,
        request: &HttpRequest,
        full_name: &str,
        rest: &[&str],
        query: &HashMap<String, String>,
    ) -> Reply {
        let moved_to = self.state.lock().moved.get(full_name).cloned();
        if let Some(moved_to) = moved_to {
            // 改名後舊網址回 301 到新名稱（spec §4.1 轉址）。
            let tail = &request.url.path_and_query()["/repos/".len() + full_name.len()..];
            let location = format!("{API_BASE}/repos/{moved_to}{tail}");
            return self.with_standard_headers(Reply::status(MOVED_PERMANENTLY), &[("Location", &location)]);
        }

        let Some(world) = self.find(full_name) else {
            return self.not_found();
        };
        if request.method == Method::Post {
            return self.write_route(&world, rest);
        }

        match rest {
            ["actions", "workflows"] => {
                let workflows = values(&world.workflows.lock());
                self.conditional_json(request, &json!({ "total_count": workflows.len(), "workflows": workflows }))
            }
            ["actions", "runs"] => {
                let runs = match query.get("head_sha") {
                    Some(sha) => {
                        let mut runs = world.all_runs();
                        runs.retain(|run| run.text("head_sha").as_ref() == Some(sha));
                        runs
                    }
                    None => world.runs.lock().clone(),
                };
                self.runs_page(request, &runs)
            }
            ["actions", "workflows", workflow_id, "runs"] => {
                let mut runs = world.all_runs();
                runs.retain(|run| {
                    run.get("workflow_id").as_i64() == workflow_id.parse().ok()
                        && run.text("head_branch").as_ref() == query.get("branch")
                });
                runs.sort_by_key(|run| std::cmp::Reverse(run.get("run_number").as_i64()));
                runs.truncate(query.get("per_page").map_or(30, |size| size.parse().expect("per_page")));
                self.runs_page(request, &runs)
            }
            ["actions", "runs", run_id] => match world.run(run_id) {
                Some(run) => self.conditional_json(request, &run.to_value()),
                None => self.not_found(),
            },
            ["actions", "runs", run_id, "jobs"] => {
                let run_id: i64 = run_id.parse().expect("run id");
                let jobs = world.jobs.lock().get(&run_id).map(|jobs| values(jobs)).unwrap_or_default();
                self.json(OK, &json!({ "total_count": jobs.len(), "jobs": jobs }), &[])
            }
            ["actions", "jobs", job_id, "logs"] => {
                if !world.logs.lock().contains_key(&job_id.parse().expect("job id")) {
                    return self.not_found();
                }
                let location =
                    format!("https://{LOG_HOST}/jobs/{job_id}?sig={LOG_SIGNATURE}&se=2026-10-24T02%3A01%3A00Z");
                self.with_standard_headers(Reply::status(FOUND), &[("Location", &location)])
            }
            ["pulls"] => self.conditional_json(request, &Value::Array(values(&world.pulls.lock()))),
            _ => self.not_found(),
        }
    }

    /// 四個寫入端點（第二階段 spec §3.1）的 POST：run 存在時重跑回 201、取消回 202（空物件），不改 run 的內容；
    /// 其他路徑的 POST 與不存在的 run 回 404。同樣的路徑用 GET 送也是 404（不在讀取的路由裡）。
    fn write_route(&self, world: &RepoWorld, rest: &[&str]) -> Reply {
        let ["actions", "runs", run_id, action] = rest else {
            return self.not_found();
        };
        let status = match *action {
            "rerun-failed-jobs" | "rerun" => CREATED,
            "cancel" | "force-cancel" => ACCEPTED,
            _ => return self.not_found(),
        };
        if world.run(run_id).is_none() {
            return self.not_found();
        }
        self.json(status, &json!({}), &[])
    }

    fn log_response(&self, path: &str) -> Reply {
        let lines = path.strip_prefix("/jobs/").and_then(|id| id.parse::<i64>().ok()).and_then(|job_id| {
            let state = self.state.lock();
            state.owned.iter().chain(&state.collaborated).find_map(|world| world.logs.lock().get(&job_id).cloned())
        });
        match lines {
            Some(lines) => {
                Reply::status(OK).header("Content-Type", "text/plain; charset=utf-8").body(lines.join("\n") + "\n")
            }
            None => Reply::status(NOT_FOUND),
        }
    }

    fn runs_page(&self, request: &HttpRequest, runs: &[Item]) -> Reply {
        self.conditional_json(request, &json!({ "total_count": runs.len(), "workflow_runs": values(runs) }))
    }

    fn not_found(&self) -> Reply {
        self.error(NOT_FOUND, "Not Found", &[])
    }

    /// 200（帶 ETag）；請求帶的 If-None-Match 和目前內容的 ETag 相同時回 304。
    fn conditional_json(&self, request: &HttpRequest, body: &Value) -> Reply {
        let text = body.to_string();
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        let etag = format!("W/\"{:016X}\"", hasher.finish());
        let unchanged = request.headers.get_all("If-None-Match").any(|value| value == etag);
        let reply = if unchanged { Reply::status(NOT_MODIFIED) } else { Reply::json(OK, text) };
        self.with_standard_headers(reply, &[("ETag", &etag)])
    }
}

impl HttpTransport for FakeGitHub {
    fn send(&self, request: HttpRequest) -> BoxFuture<'static, Result<HttpResponse, TransportError>> {
        self.state.lock().requests.push(RecordedRequest {
            method: request.method,
            url: request.url.clone(),
            headers: request.headers.clone(),
        });
        let me = self.me.upgrade().expect("the fake is alive while it is used");
        Box::pin(async move { me.respond(request).await })
    }
}

/// 被 [`FakeGitHub::hold`] 擋住的請求。
#[derive(Clone)]
pub struct Hold {
    seen: CancellationToken,
    released: CancellationToken,
}

impl Hold {
    /// 等到有請求被擋住。
    pub async fn seen(&self) {
        self.seen.cancelled().await;
    }

    pub fn is_seen(&self) -> bool {
        self.seen.is_cancelled()
    }

    /// 放行被擋住的與之後的請求。
    pub fn release(&self) {
        self.released.cancel();
    }
}

fn api_only(requests: &[RecordedRequest]) -> impl Iterator<Item = &RecordedRequest> {
    requests.iter().filter(|request| request.url.host() == API_HOST)
}

fn values(items: &[Item]) -> Vec<Value> {
    items.iter().map(Item::to_value).collect()
}

fn parse_query(query: &str) -> HashMap<String, String> {
    query
        .trim_start_matches('?')
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (name, value) = part.split_once('=').unwrap_or((part, ""));
            (unescape(name), unescape(value))
        })
        .collect()
}

/// `Uri.UnescapeDataString`。
fn unescape(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        let decoded = (*first == b'%')
            .then(|| tail.get(..2).and_then(|hex| std::str::from_utf8(hex).ok()))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        bytes.push(decoded.unwrap_or(*first));
        rest = if decoded.is_some() { &tail[2..] } else { tail };
    }
    String::from_utf8(bytes).expect("UTF-8")
}

/// HTTP 的 Date 標頭（.NET 的 "r" 格式）：`Sat, 24 Oct 2026 02:00:00 GMT`。
pub fn http_date(at: DateTimeOffset) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    // 0001-01-01 是星期一。
    let day = DAYS[((at.utc_ticks() / TimeSpan::TICKS_PER_DAY + 1) % 7) as usize];
    let at = at.to_utc().civil();
    let month = MONTHS[at.month as usize - 1];
    format!("{day}, {:02} {month} {:04} {:02}:{:02}:{:02} GMT", at.day, at.year, at.hour, at.minute, at.second)
}
