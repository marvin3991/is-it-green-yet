//! 由情境描述的假 GitHub：帳號、repo、run、PR、job 與 log 是一棵可以隨時改的 JSON，加上依序套用的規則（錯誤、延遲、斷線、轉址）。
//! 欄位的意義見 rust/ARCHITECTURE.md「引擎的情境比對」。C# 版在 rust/tools/engine-diff/ScenarioServer.cs，兩邊要一起改。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use iigy_core::BoxFuture;
use iigy_core::http::{HttpRequest, HttpResponse, HttpTransport, Method, TransportError};
use iigy_core::time::{TimeProvider, TimeSpan};
use iigy_test_support::Reply;
use iigy_test_support::fake_data;
use iigy_test_support::fake_github::http_date;
use parking_lot::Mutex;
use serde_json::{Map, Value, json};

use super::canonical;
use super::clock::ScenarioClock;
use super::json::{child, etag, flag, items, list, number, string, text, whole};

pub const API_BASE: &str = "https://api.github.com";
const LOG_HOST: &str = "logs.example.test";

/// 簽名網址的查詢字串，記錄檔裡絕對不能出現。
const LOG_SIGNATURE: &str = "SIGNED0000SECRET";

const DEFAULT_PAGE_SIZE: i64 = 100;
const RUNS_PAGE_SIZE: usize = 30;
const RATE_WINDOW_SECONDS: i64 = 3600;
const RATE_LIMIT: i64 = 5000;

/// 情境沒有寫 `left` 時還剩多少額度。
const RATE_LEFT: i64 = 4999;

pub type Trace = Box<dyn Fn(String) + Send + Sync>;
pub type Perform = Box<dyn Fn(&Value) + Send + Sync>;

pub struct ScenarioServer {
    me: Weak<Self>,
    clock: Arc<ScenarioClock>,
    trace: Trace,
    perform: Perform,
    state: Mutex<State>,
    network_down: AtomicBool,
    requests: AtomicU64,
    /// 時鐘跳過去（睡眠）幾次。
    jumps: AtomicU64,
}

struct State {
    world: Value,
    /// 請求等待延遲的期間規則可能被移除，所以每個請求拿著開始時的那幾條。
    rules: Vec<Rule>,
    /// 到了時間就套用的改變；時間相同時照排進來的順序。
    events: Vec<(i64, Vec<Value>)>,
}

type Rule = Arc<Mutex<Value>>;

/// 情境裡的 token 名稱對應的假 token。
pub fn token_text(name: &str) -> String {
    format!("ghp_TESTTOKEN{name}{}", "0".repeat(26))
}

impl ScenarioServer {
    pub fn new(scenario: &Value, clock: Arc<ScenarioClock>, trace: Trace, perform: Perform) -> Arc<Self> {
        let events =
            list(scenario, "events").iter().map(|item| (number(item, "t", 0), list(item, "do").to_vec())).collect();
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            clock,
            trace,
            perform,
            state: Mutex::new(State {
                world: scenario["world"].clone(),
                rules: list(scenario, "rules").iter().cloned().map(rule).collect(),
                events,
            }),
            network_down: AtomicBool::new(false),
            requests: AtomicU64::new(0),
            jumps: AtomicU64::new(0),
        })
    }

    pub fn set_network_down(&self, down: bool) {
        self.network_down.store(down, Ordering::Relaxed);
    }

    /// 送出過幾個請求。
    pub fn requests(&self) -> u64 {
        self.requests.load(Ordering::Relaxed)
    }

    /// 時鐘直接跳到後面：還在等回應的連線就斷了，之後只等得到用戶端自己的逾時。
    /// 回應與逾時同時到期時誰先，在 C# 版要看計時器的先後，沒有固定的規則可以比。
    pub fn jumped(&self) {
        self.jumps.fetch_add(1, Ordering::Relaxed);
    }

    pub fn add_rule(&self, added: Value) {
        self.state.lock().rules.push(rule(added));
    }

    /// `tag` 是 `None` 時全部移除。
    pub fn remove_rules(&self, tag: Option<&str>) {
        self.state.lock().rules.retain(|rule| tag.is_some_and(|tag| text(&rule.lock(), "tag") != Some(tag)));
    }

    pub fn apply_due_events(&self) {
        self.state.lock().apply_due_events(&self.clock);
    }

    pub fn apply(&self, op: &[Value]) {
        self.state.lock().apply(op, &self.clock);
    }

    async fn respond(&self, request: HttpRequest) -> Result<HttpResponse, TransportError> {
        self.requests.fetch_add(1, Ordering::Relaxed);
        let token = request.headers.get("Authorization").and_then(|value| value.strip_prefix("Bearer "));
        let token = {
            let state = self.state.lock();
            token.and_then(|token| state.token_name(token))
        };
        (self.trace)(canonical::request(&request, token.as_deref()));

        self.apply_due_events();
        if self.network_down.load(Ordering::Relaxed) {
            return Err(TransportError::new("模擬的連線失敗"));
        }

        let mut extra: Vec<(String, Option<String>)> = Vec::new();
        let mut terminal = None;
        let rules = self.state.lock().rules.clone();
        for rule in rules {
            let Some(rule) = take_rule(&rule, &request, &self.clock) else { continue };
            for op in list(&rule, "do") {
                (self.perform)(op);
            }

            let delay = number(&rule, "delay", 0);
            if delay > 0 {
                let jumps = self.jumps.load(Ordering::Relaxed);
                self.clock.delay(TimeSpan::from_millis(delay)).await;
                if jumps != self.jumps.load(Ordering::Relaxed) {
                    std::future::pending::<()>().await;
                }
                self.apply_due_events();
            }

            extra.extend(self.headers(&rule));
            if !rule["then"].is_null() {
                terminal = Some(rule);
                break;
            }
        }

        let mut reply = match terminal {
            Some(rule) => self.forced(&rule, &request).await?,
            None if request.url.host() == LOG_HOST => self.state.lock().log_reply(request.url.path()),
            None => self.state.lock().route(&request, token.as_deref(), false, &self.clock),
        };
        for (name, value) in extra {
            reply = without_header(reply, &name);
            if let Some(value) = value {
                reply = reply.header(&name, &value);
            }
        }
        Ok(reply.into_response())
    }

    /// 值是 `@秒數` 時換成伺服器的現在加上這麼久的 epoch；null 代表拿掉這個標頭。
    fn headers(&self, rule: &Value) -> Vec<(String, Option<String>)> {
        let Some(headers) = rule["h"].as_object() else { return Vec::new() };
        headers
            .iter()
            .map(|(name, value)| {
                let value = value.as_str().map(|value| match value.strip_prefix('@') {
                    Some(seconds) => {
                        let seconds: i64 = seconds.parse().expect("seconds");
                        (self.clock.server_now().to_unix_seconds() + seconds).to_string()
                    }
                    None => value.to_owned(),
                });
                (name.clone(), value)
            })
            .collect()
    }

    async fn forced(&self, rule: &Value, request: &HttpRequest) -> Result<Reply, TransportError> {
        let code = u16::try_from(number(rule, "code", 200)).expect("status code");
        let standard = |body: String| self.state.lock().standard_headers(reply(code, body), &self.clock);
        match string(&rule["then"]) {
            "net" => Err(TransportError::new("模擬的連線失敗")),
            "hang" => std::future::pending().await,
            "error" => Ok(standard(match (text(rule, "body"), text(rule, "msg")) {
                (Some(body), _) => body.to_owned(),
                (None, Some(message)) => json!({ "message": message }).to_string(),
                (None, None) => String::new(),
            })),
            "raw" => Ok(standard(text(rule, "body").unwrap_or_default().to_owned())),
            // 內容送到一半斷線。
            "cut" => {
                let mut whole = self.state.lock().route(request, None, true, &self.clock);
                whole.chunks.iter_mut().flatten().for_each(|bytes| bytes.truncate(bytes.len() / 2));
                Ok(whole.then_fails("模擬的連線中斷"))
            }
            other => panic!("不認得的規則：{other}"),
        }
    }
}

impl HttpTransport for ScenarioServer {
    fn send(&self, request: HttpRequest) -> BoxFuture<'static, Result<HttpResponse, TransportError>> {
        let me = self.me.upgrade().expect("the server is alive while it is used");
        Box::pin(async move { me.respond(request).await })
    }
}

// ── 世界的改變 ────────────────────────────────────────────────────

impl State {
    fn apply_due_events(&mut self, clock: &ScenarioClock) {
        let now = clock.elapsed_millis();
        loop {
            // 同時到期時取排在前面的（min_by_key 取第一筆）。
            let due = self.events.iter().enumerate().filter(|(_, (at, _))| *at <= now).min_by_key(|(_, (at, _))| *at);
            let Some((index, _)) = due else { return };
            let (_, ops) = self.events.remove(index);
            for op in ops {
                self.apply(op.as_array().expect("an operation"), clock);
            }
        }
    }

    fn apply(&mut self, op: &[Value], clock: &ScenarioClock) {
        let world = &mut self.world;
        let name = string(&op[0]);
        match name {
            "user" => {
                child(world, "users").insert(string(&op[1]).to_owned(), op[2].clone());
                return;
            }
            "bad" => {
                let bad = items(world, "bad");
                bad.retain(|item| *item != op[1]);
                if op[2] == true {
                    bad.push(op[1].clone());
                }
                return;
            }
            "scopes" => {
                child(world, "scopes").insert(string(&op[1]).to_owned(), op[2].clone());
                return;
            }
            "rate" => return merge(child(world, "rate"), &op[1]),
            "release" => {
                world["release"] = op[1].clone();
                return;
            }
            // 之後的重跑（rerun）、取消（cancel、force-cancel）受理了會怎麼樣。
            "effects" => {
                world[string(&op[1])] = op[2].clone();
                return;
            }
            "repo" => return items(world, "repos").push(op[1].clone()),
            _ => {}
        }

        let id = whole(&op[1]);
        let Some(index) = list(world, "repos").iter().position(|repo| number(repo, "id", 0) == id) else { return };
        if name == "repoDel" {
            items(world, "repos").remove(index);
            return;
        }

        if name == "rename" {
            let old = string(&world["repos"][index]["name"]).to_owned();
            child(world, "moved").insert(old, op[2].clone());
        }

        let repo = &mut world["repos"][index];
        match name {
            "repoSet" => merge(repo.as_object_mut().expect("a repo"), &op[2]),
            "rename" => repo["name"] = op[2].clone(),
            "run" => items(repo, "runs").insert(0, op[2].clone()),
            "runEnd" => items(repo, "runs").push(op[2].clone()),
            "set" => {
                let run_id = whole(&op[2]);
                for run in items(repo, "runs").iter_mut().filter(|run| number(run, "id", 0) == run_id) {
                    merge_run(run, &op[3], clock);
                }
            }
            "del" => {
                let run_id = whole(&op[2]);
                items(repo, "runs").retain(|run| number(run, "id", 0) != run_id);
            }
            "order" => {
                let wanted: Vec<i64> = op[2].as_array().expect("ids").iter().map(whole).collect();
                items(repo, "runs").sort_by_key(|run| {
                    let id = number(run, "id", 0);
                    wanted.iter().position(|wanted| *wanted == id).unwrap_or(usize::MAX)
                });
            }
            "wf" => repo["wf"] = op[2].clone(),
            "pr" => repo["prs"] = op[2].clone(),
            "jobs" | "logs" => {
                child(repo, name).insert(whole(&op[2]).to_string(), op[3].clone());
            }
            other => panic!("不認得的改變：{other}"),
        }
    }
}

/// `a` 是 `"+1"` 時加 1；沒有給 `up` 時更新時間是伺服器的現在。
fn merge_run(run: &mut Value, patch: &Value, clock: &ScenarioClock) {
    let attempt = number(run, "a", 1);
    if patch.get("up").is_none() {
        run["up"] = json!(seconds(clock.elapsed()));
    }
    merge(run.as_object_mut().expect("a run"), patch);
    if run["a"].is_string() {
        run["a"] = json!(attempt + 1);
    }
}

fn merge(target: &mut Map<String, Value>, patch: &Value) {
    for (name, value) in patch.as_object().expect("a patch") {
        target.insert(name.clone(), value.clone());
    }
}

// ── 請求 ──────────────────────────────────────────────────────────

fn rule(rule: Value) -> Rule {
    Arc::new(Mutex::new(rule))
}

/// 符合條件時把 `skip`、`n` 各減 1，回傳這條規則。
fn take_rule(rule: &Rule, request: &HttpRequest, clock: &ScenarioClock) -> Option<Value> {
    let mut rule = rule.lock();
    let now = clock.elapsed_millis();
    if text(&rule, "m").is_some_and(|method| method != request.method.as_str())
        || text(&rule, "u").is_some_and(|part| !request.url.to_string().contains(part))
        || now < number(&rule, "from", 0)
        || now >= number(&rule, "to", i64::MAX)
    {
        return None;
    }

    let skip = number(&rule, "skip", 0);
    if skip > 0 {
        rule["skip"] = json!(skip - 1);
        return None;
    }

    let left = number(&rule, "n", i64::MAX);
    if left <= 0 {
        return None;
    }
    if left != i64::MAX {
        rule["n"] = json!(left - 1);
    }
    Some(rule.clone())
}

impl State {
    fn route(&mut self, request: &HttpRequest, token: Option<&str>, as_anyone: bool, clock: &ScenarioClock) -> Reply {
        let now = seconds(clock.elapsed());
        let rate = &mut self.world["rate"];
        while number(rate, "reset", RATE_WINDOW_SECONDS) <= now {
            rate["reset"] = json!(number(rate, "reset", RATE_WINDOW_SECONDS) + RATE_WINDOW_SECONDS);
            rate["left"] = json!(number(rate, "limit", RATE_LIMIT));
        }

        let user = token.map(|name| self.world["users"][name].clone()).filter(|user| !user.is_null());
        let bad = token.is_some_and(|name| list(&self.world, "bad").iter().any(|bad| bad == name));
        if !as_anyone && (user.is_none() || bad) {
            return self.error(401, "Bad credentials", clock);
        }

        let path = request.url.path();
        let segments: Vec<&str> = path.split('/').filter(|segment| !segment.is_empty()).collect();
        let (limit, left, reset) = self.rate();
        if segments == ["rate_limit"] {
            let core = json!({
                "limit": limit,
                "remaining": left,
                "used": limit - left,
                "reset": clock.start_utc.to_unix_seconds() + reset,
            });
            let body = json!({ "resources": { "core": core } }).to_string();
            let reply = self.standard_headers(reply(200, body), clock);
            return self.scoped(reply, token);
        }

        if left <= 0 {
            return self.error(403, "API rate limit exceeded for user ID 1001.", clock);
        }

        let query = parse_query(request.url.query());
        let mut reply = match segments.as_slice() {
            ["user"] => {
                let user = user.unwrap_or_else(|| json!([1001, "alice"]));
                self.conditional(request, &json!({ "login": user[1], "id": user[0], "type": "User" }), clock)
            }
            ["user", "repos"] => self.repo_page(request, &query, clock),
            ["repos", "marvin3991", "is-it-green-yet", "releases", "latest"] => {
                let release = self.world["release"].clone();
                if release.is_object() {
                    self.conditional(request, &release, clock)
                } else {
                    self.error(404, "Not Found", clock)
                }
            }
            ["repos", owner, repo, rest @ ..] => {
                self.repo_route(request, &format!("{owner}/{repo}"), rest, &query, clock)
            }
            _ => self.error(404, "Not Found", clock),
        };
        if reply.status != 304 {
            // 304 不扣額度。
            self.world["rate"]["left"] = json!(number(&self.world["rate"], "left", RATE_LEFT) - 1);
            reply = self.standard_headers(reply, clock);
        }
        self.scoped(reply, token)
    }

    /// 上限、剩下多少、什麼時候重設（從開始起算的秒數）。
    fn rate(&self) -> (i64, i64, i64) {
        let rate = &self.world["rate"];
        (number(rate, "limit", RATE_LIMIT), number(rate, "left", RATE_LEFT), number(rate, "reset", RATE_WINDOW_SECONDS))
    }

    fn scoped(&self, reply: Reply, token: Option<&str>) -> Reply {
        match token.and_then(|name| self.world["scopes"][name].as_str()) {
            Some(scopes) => reply.header("X-OAuth-Scopes", scopes),
            None => reply,
        }
    }

    fn repo_page(&self, request: &HttpRequest, query: &HashMap<String, String>, clock: &ScenarioClock) -> Reply {
        let list_name = if query.get("affiliation").is_some_and(|value| value == "collaborator") { 'B' } else { 'A' };
        let mut repos: Vec<&Value> = list(&self.world, "repos")
            .iter()
            .filter(|repo| text(repo, "list").unwrap_or("A").contains(list_name))
            .collect();
        if query.get("sort").is_some_and(|value| value == "pushed") {
            repos.sort_by_key(|repo| std::cmp::Reverse(number(repo, "push", i64::MIN)));
        }

        // 伺服器可以給得比 per_page 少，照樣用 Link 接下一頁。
        let per_page: i64 = query["per_page"].parse().expect("per_page");
        let size = number(&self.world, "pageSize", DEFAULT_PAGE_SIZE).min(per_page) as usize;
        let page: usize = query.get("page").map_or(1, |page| page.parse().expect("page"));
        let shown: Vec<Value> =
            repos.iter().skip((page - 1) * size).take(size).map(|repo| repo_json(repo, clock)).collect();
        let reply = self.conditional(request, &Value::Array(shown), clock);
        if page * size >= repos.len() {
            return reply;
        }

        let current = request.url.path_and_query();
        let first = current.rfind("&page=").map_or(current.as_str(), |at| &current[..at]);
        reply.header("Link", &format!("<{API_BASE}{first}&page={}>; rel=\"next\"", page + 1))
    }

    fn repo_route(
        &mut self,
        request: &HttpRequest,
        full_name: &str,
        rest: &[&str],
        query: &HashMap<String, String>,
        clock: &ScenarioClock,
    ) -> Reply {
        if let Some(moved_to) = self.world["moved"][full_name].as_str() {
            // 改名後舊網址回 301 到新名稱（spec §4.1 轉址）。
            let tail = &request.url.path_and_query()["/repos/".len() + full_name.len()..];
            let location = format!("{API_BASE}/repos/{moved_to}{tail}");
            return self.standard_headers(reply(301, String::new()), clock).header("Location", &location);
        }

        let Some(repo) = list(&self.world, "repos").iter().find(|repo| text(repo, "name") == Some(full_name)) else {
            return self.error(404, "Not Found", clock);
        };
        let repo = repo.clone();
        let runs = list(&repo, "runs");
        if request.method == Method::Post {
            return match rest {
                ["actions", "runs", run_id, action] => self.write(&repo, run_id, action, clock),
                _ => self.error(404, "Not Found", clock),
            };
        }

        match rest {
            ["actions", "workflows"] => {
                let workflows: Vec<Value> =
                    list(&repo, "wf").iter().map(|workflow| workflow_json(&repo, workflow)).collect();
                self.conditional(request, &json!({ "total_count": workflows.len(), "workflows": workflows }), clock)
            }
            ["actions", "runs"] => {
                let listed: Vec<&Value> = match query.get("head_sha") {
                    Some(sha) => runs.iter().filter(|run| text(run, "sha") == Some(sha)).collect(),
                    None => runs.iter().filter(|run| !flag(run, "old")).take(RUNS_PAGE_SIZE).collect(),
                };
                self.runs_reply(request, &repo, &listed, clock)
            }
            ["actions", "workflows", workflow_id, "runs"] => {
                let branch = query.get("branch").map(String::as_str);
                let mut seeds: Vec<&Value> = runs
                    .iter()
                    .filter(|run| number(run, "wf", 0).to_string() == *workflow_id && text(run, "br") == branch)
                    .collect();
                seeds.sort_by_key(|run| std::cmp::Reverse(number(run, "n", 0)));
                seeds.truncate(query["per_page"].parse().expect("per_page"));
                self.runs_reply(request, &repo, &seeds, clock)
            }
            ["actions", "runs", run_id] => match runs.iter().find(|run| number(run, "id", 0).to_string() == *run_id) {
                Some(run) => self.conditional(request, &run_json(&repo, run, clock), clock),
                None => self.error(404, "Not Found", clock),
            },
            ["actions", "runs", run_id, "jobs"] => {
                let jobs: Vec<Value> = list(&repo["jobs"], run_id).iter().map(|job| job_json(job, clock)).collect();
                let body = json!({ "total_count": jobs.len(), "jobs": jobs }).to_string();
                self.standard_headers(reply(200, body), clock)
            }
            ["actions", "jobs", job_id, "logs"] => {
                if repo["logs"][*job_id].is_null() {
                    return self.error(404, "Not Found", clock);
                }
                let location =
                    format!("https://{LOG_HOST}/jobs/{job_id}?sig={LOG_SIGNATURE}&se=2026-10-24T02%3A01%3A00Z");
                self.standard_headers(reply(302, String::new()), clock).header("Location", &location)
            }
            ["pulls"] => {
                let pulls = list(&repo, "prs").iter().map(|pull| pull_json(&repo, pull)).collect();
                self.conditional(request, &Value::Array(pulls), clock)
            }
            _ => self.error(404, "Not Found", clock),
        }
    }

    /// 四個寫入端點：run 存在時受理，再照情境的 `rerun`、`cancel` 排好之後的改變。
    fn write(&mut self, repo: &Value, target: &str, action: &str, clock: &ScenarioClock) -> Reply {
        let run = list(repo, "runs").iter().find(|run| number(run, "id", 0).to_string() == target);
        let effects = match action {
            "rerun-failed-jobs" | "rerun" => "rerun",
            "cancel" | "force-cancel" => action,
            _ => return self.error(404, "Not Found", clock),
        };
        let Some(run) = run else {
            return self.error(404, "Not Found", clock);
        };

        let now = clock.elapsed_millis();
        for effect in list(&self.world, effects) {
            let change = json!(["set", repo["id"], run["id"], effect["set"]]);
            self.events.push((now + number(effect, "after", 0), vec![change]));
        }
        self.standard_headers(reply(if effects == "rerun" { 201 } else { 202 }, "{}".to_owned()), clock)
    }

    fn log_reply(&self, path: &str) -> Reply {
        let id = path.rsplit('/').next().expect("an id");
        let lines = list(&self.world, "repos").iter().map(|repo| &repo["logs"][id]).find(|found| !found.is_null());
        match lines {
            None => reply(404, String::new()),
            // 數字：有這麼多行。
            Some(Value::Number(count)) => {
                let count = count.as_i64().expect("a line count");
                reply(200, (1..=count).map(|line| format!("{id} line {line}\n")).collect())
            }
            Some(lines) => {
                let lines: Vec<&str> = lines.as_array().expect("lines").iter().map(string).collect();
                reply(200, lines.join("\n") + "\n")
            }
        }
    }

    fn runs_reply(&self, request: &HttpRequest, repo: &Value, runs: &[&Value], clock: &ScenarioClock) -> Reply {
        let runs: Vec<Value> = runs.iter().map(|run| run_json(repo, run, clock)).collect();
        self.conditional(request, &json!({ "total_count": runs.len(), "workflow_runs": runs }), clock)
    }

    /// 200 帶 ETag；請求帶的 If-None-Match 和目前內容的相同時回 304。
    fn conditional(&self, request: &HttpRequest, body: &Value, clock: &ScenarioClock) -> Reply {
        let body = body.to_string();
        let etag = etag(&body);
        let unchanged = request.headers.get("If-None-Match") == Some(&etag);
        let reply = if unchanged { reply(304, String::new()) } else { reply(200, body) };
        self.standard_headers(reply, clock).header("ETag", &etag)
    }

    fn error(&self, status: u16, message: &str, clock: &ScenarioClock) -> Reply {
        self.standard_headers(reply(status, json!({ "message": message }).to_string()), clock)
    }

    /// 額度與 Date；重複呼叫時換成目前的值。
    fn standard_headers(&self, mut reply: Reply, clock: &ScenarioClock) -> Reply {
        let (limit, left, reset) = self.rate();
        let left = left.max(0);
        let standard = [
            ("x-ratelimit-limit", limit.to_string()),
            ("x-ratelimit-remaining", left.to_string()),
            ("x-ratelimit-used", (limit - left).to_string()),
            ("x-ratelimit-reset", (clock.start_utc.to_unix_seconds() + reset).to_string()),
            ("x-ratelimit-resource", "core".to_owned()),
            ("Date", http_date(clock.server_now())),
        ];
        for (name, value) in standard {
            reply = without_header(reply, name).header(name, &value);
        }
        reply
    }

    fn token_name(&self, token: &str) -> Option<String> {
        let users = self.world["users"].as_object().expect("users");
        users.keys().find(|name| token_text(name) == token).cloned()
    }
}

// ── GitHub 的 JSON ────────────────────────────────────────────────

/// 時間在情境裡是「從開始起算的秒數」。
fn time(seconds: &Value, clock: &ScenarioClock) -> Value {
    match seconds {
        Value::Null => Value::Null,
        seconds => json!(fake_data::time(clock.start_utc + TimeSpan::from_secs(whole(seconds)))),
    }
}

/// `x` 裡的欄位照原樣蓋過去，用來做出缺欄位、型別不對、沒看過的值。
fn with_extra(mut json: Value, source: &Value) -> Value {
    if source["x"].is_object() {
        merge(json.as_object_mut().expect("an object"), &source["x"]);
    }
    json
}

fn repo_json(repo: &Value, clock: &ScenarioClock) -> Value {
    let full_name = string(&repo["name"]);
    let (owner, name) = full_name.split_once('/').expect("owner/name");
    let mut json = json!({
        "id": repo["id"],
        "name": name,
        "full_name": full_name,
        "owner": {
            "login": owner,
            "id": number(repo, "owner", 3001),
            "type": text(repo, "type").unwrap_or("Organization"),
        },
        "private": flag(repo, "priv"),
        "fork": flag(repo, "fork"),
        "archived": flag(repo, "archived"),
        "disabled": flag(repo, "disabled"),
        "pushed_at": time(&repo["push"], clock),
        "default_branch": text(repo, "branch").unwrap_or("main"),
        "html_url": format!("https://github.com/{full_name}"),
    });
    if !repo["perm"].is_null() {
        json["permissions"] = json!({ "admin": false, "push": repo["perm"], "pull": true });
    }
    with_extra(json, repo)
}

fn workflow_json(repo: &Value, workflow: &Value) -> Value {
    json!({
        "id": workflow[0],
        "name": workflow[1],
        "path": workflow[2],
        "state": workflow[3],
        "html_url": format!("https://github.com/{}/blob/main/{}", string(&repo["name"]), string(&workflow[2])),
    })
}

fn run_json(repo: &Value, run: &Value, clock: &ScenarioClock) -> Value {
    let full_name = string(&repo["name"]);
    let repo_id = number(repo, "id", 0);
    let head = number(run, "head", repo_id);
    let head_name = if head == repo_id { full_name } else { "someone/fork" };
    let created = &run["cr"];
    let fallback_actor = json!([1001, "alice"]);
    let actor = if run["actor"].is_null() { &fallback_actor } else { &run["actor"] };
    let actor = json!({ "login": actor[1], "id": actor[0], "type": "User" });
    let pulls: Vec<Value> = list(run, "prs").iter().map(|number| json!({ "number": number })).collect();
    let json = json!({
        "id": run["id"],
        "name": run["nm"],
        "display_title": text(run, "ti").unwrap_or("Fix login button"),
        "run_number": number(run, "n", 1),
        "run_attempt": number(run, "a", 1),
        "event": text(run, "ev").unwrap_or("push"),
        "status": run["st"],
        "conclusion": run["con"],
        "workflow_id": number(run, "wf", 0),
        "head_branch": run["br"],
        "head_sha": run["sha"],
        "path": text(run, "path").unwrap_or(".github/workflows/ci.yml"),
        "actor": actor,
        "triggering_actor": actor,
        "run_started_at": time(run.get("sa").unwrap_or(created), clock),
        "created_at": time(created, clock),
        "updated_at": time(if run["up"].is_null() { created } else { &run["up"] }, clock),
        "html_url": format!("https://github.com/{full_name}/actions/runs/{}", run["id"]),
        "pull_requests": pulls,
        "head_repository": { "id": head, "full_name": head_name, "html_url": format!("https://github.com/{head_name}") },
    });
    with_extra(json, run)
}

fn pull_json(repo: &Value, pull: &Value) -> Value {
    let full_name = string(&repo["name"]);
    let head = pull.get("head").unwrap_or(&repo["id"]);
    let head_name = if *head == repo["id"] { full_name } else { "someone/fork" };
    let head_repo = match head {
        Value::Null => Value::Null,
        head => json!({ "id": head, "full_name": head_name, "html_url": format!("https://github.com/{head_name}") }),
    };
    let json = json!({
        "number": pull["n"],
        "html_url": format!("https://github.com/{full_name}/pull/{}", pull["n"]),
        "head": { "ref": pull["ref"], "sha": pull["sha"], "repo": head_repo },
    });
    with_extra(json, pull)
}

fn job_json(job: &Value, clock: &ScenarioClock) -> Value {
    json!({
        "id": job["id"],
        "name": job["nm"],
        "status": text(job, "st").unwrap_or("completed"),
        "conclusion": job["con"],
        "started_at": time(&json!(0), clock),
        "completed_at": time(&json!(60), clock),
        "html_url": format!("https://github.com/jobs/{}", job["id"]),
    })
}

// ── 小工具 ────────────────────────────────────────────────────────

fn reply(status: u16, body: String) -> Reply {
    Reply::status(status).body(body)
}

fn without_header(mut reply: Reply, name: &str) -> Reply {
    reply.headers = reply.headers.iter().filter(|(existing, _)| !existing.eq_ignore_ascii_case(name)).collect();
    reply
}

fn seconds(elapsed: TimeSpan) -> i64 {
    elapsed.ticks() / TimeSpan::TICKS_PER_SECOND
}

fn parse_query(query: &str) -> HashMap<String, String> {
    query
        .trim_start_matches('?')
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (name, value) = part.split_once('=').unwrap_or((part, part));
            (name.to_owned(), unescape(value))
        })
        .collect()
}

/// `Uri.UnescapeDataString`。
fn unescape(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        let hex = (*first == b'%').then(|| tail.get(..2).and_then(|hex| std::str::from_utf8(hex).ok())).flatten();
        let decoded = hex.and_then(|hex| u8::from_str_radix(hex, 16).ok());
        bytes.push(decoded.unwrap_or(*first));
        rest = if decoded.is_some() { &tail[2..] } else { tail };
    }
    String::from_utf8(bytes).expect("UTF-8")
}
