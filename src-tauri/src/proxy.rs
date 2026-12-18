//! The usage limits of a CLI proxy's (CLIProxyAPI) Claude and Codex accounts, read through its management API.

use crate::claude::UsageSample;
use crate::model::{AccountUsage, CodexLimits, ModelWeek, ProxySettings, Ts, UsageWindow};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;

const USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";

const NO_MANAGEMENT_KEY: &str = "Add the CLI proxy's management key in Settings to see its accounts' usage limits.";

/// Why the proxy could not report usage.
#[derive(Debug)]
pub struct Failure {
    pub message: String,
    /// It turned the management key down: asking again with the same key only brings on its ban.
    pub refused: bool,
}

fn failure(message: impl Into<String>) -> Failure {
    Failure { message: message.into(), refused: false }
}

/// Makes aws-lc-rs every TLS connection's crypto, offering post-quantum key exchange (X25519MLKEM768) first.
/// The first provider installed stays, and the updater installs ring when none is, so this runs before anything
/// can connect.
pub(crate) fn install_tls_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

/// An HTTP client. reqwest's TLS comes with no crypto provider of its own, so one is installed first:
/// without it, building a client panics.
pub(crate) fn client() -> reqwest::Client {
    install_tls_provider();
    reqwest::Client::new()
}

/// A management API call and its JSON answer.
async fn management(client: &reqwest::Client, p: &ProxySettings, path: &str, body: Option<Value>) -> Result<Value, Failure> {
    let url = format!("{}/v0/management/{path}", p.url);
    let req = match body {
        Some(b) => client.post(url).json(&b),
        None => client.get(url),
    };
    let res = req
        .bearer_auth(&p.management_key)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|_| failure(format!("OmegaStar could not reach the CLI proxy at {}.", p.url)))?;
    let status = res.status();
    let answer: Value = res.json().await.unwrap_or(Value::Null);
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        let why = answer["error"].as_str().unwrap_or("no reason given");
        return Err(Failure { message: format!("The CLI proxy refused the management key ({why}). Check it in Settings."), refused: true });
    }
    if !status.is_success() {
        return Err(failure(format!("The CLI proxy answered HTTP {}.", status.as_u16())));
    }
    Ok(answer)
}

#[derive(Debug)]
pub struct Readings {
    pub claude: Result<UsageSample, Failure>,
    pub codex: Option<CodexLimits>,
}

/// List the accounts once. A refused management key stops both reads until Settings changes.
pub async fn usage(p: &ProxySettings, include_codex: bool) -> Result<Readings, Failure> {
    if p.management_key.is_empty() {
        return Err(failure(NO_MANAGEMENT_KEY));
    }
    let client = client();
    let files = management(&client, p, "auth-files", None).await?;
    let files = files["files"].as_array().ok_or_else(|| failure("The CLI proxy did not list its accounts."))?;
    let (mut claude, mut codex) = (vec![], vec![]);
    let mut codex_count = 0;
    for f in files.iter().filter(|f| f["disabled"] != true) {
        // The proxy fills in the account's own token for `$TOKEN$`.
        let (url, header) = match f["provider"].as_str() {
            Some("claude") => {
                (USAGE_URL, json!({ "Authorization": "Bearer $TOKEN$", "anthropic-beta": "oauth-2025-04-20" }))
            }
            Some("codex") if include_codex => {
                codex_count += 1;
                let mut header = json!({ "Authorization": "Bearer $TOKEN$", "Content-Type": "application/json" });
                if let Some(id) = f["id_token"]["chatgpt_account_id"].as_str().filter(|id| !id.is_empty()) {
                    header["Chatgpt-Account-Id"] = json!(id);
                }
                ("https://chatgpt.com/backend-api/wham/usage", header)
            }
            _ => continue,
        };
        let call = json!({ "auth_index": f["auth_index"], "method": "GET", "url": url, "header": header });
        let body = match management(&client, p, "api-call", Some(call)).await {
            Err(f) if f.refused => return Err(f),
            Ok(res) if (200..300).contains(&res["status_code"].as_u64().unwrap_or(0)) => {
                serde_json::from_str::<Value>(res["body"].as_str().unwrap_or("")).ok()
            }
            _ => None,
        };
        if f["provider"] == "claude" {
            claude.push((f, body));
        } else if let Some(a) = body.and_then(|u| codex_account(f, &u)) {
            codex.push(a);
        }
    }
    let claude = claude_accounts(&claude, chrono::Utc::now());
    let claude = if !claude.is_empty() && claude.iter().all(|a| a.five_hour.is_none() && a.seven_day.is_none()) {
        Err(failure("The CLI proxy could not read its Claude accounts' usage."))
    } else {
        Ok(pool(claude))
    };
    Ok(Readings { claude, codex: include_codex.then(|| codex_limits(codex, codex_count)) })
}

fn blocked_by_week(five_hour: &Option<UsageWindow>, seven_day: &Option<UsageWindow>) -> bool {
    match (five_hour, seven_day) {
        (Some(five), Some(week)) if week.percent >= 100.0 => match (five.resets_at, week.resets_at) {
            (Some(session_reset), Some(week_reset)) => five.percent < 100.0 || week_reset >= session_reset,
            (_, None) => true,
            (None, Some(_)) => five.percent < 100.0,
        },
        _ => false,
    }
}

/// A weekly-only plan puts the week in the primary slot.
fn codex_account(file: &Value, usage: &Value) -> Option<(AccountUsage, Option<f64>)> {
    let limits = &usage["rate_limit"];
    let window = |seconds: u64| {
        ["primary_window", "secondary_window"].into_iter().find_map(|key| {
            let w = &limits[key];
            let percent = w["used_percent"].as_f64()?;
            if w["limit_window_seconds"].as_u64()? != seconds || !(0.0..=100.0).contains(&percent) {
                return None;
            }
            let resets_at = w["reset_at"].as_i64().filter(|t| *t > 0).and_then(|t| chrono::DateTime::from_timestamp(t, 0));
            Some(UsageWindow { percent, resets_at, resets_text: None })
        })
    };
    let five_hour = window(18_000);
    let seven_day = window(604_800);
    if five_hour.is_none() && seven_day.is_none() {
        return None;
    }
    let token = &file["id_token"];
    let plan = [&usage["plan_type"], &token["plan_type"], &token["chatgpt_plan_type"]]
        .into_iter().filter_map(Value::as_str).map(str::trim).find(|s| !s.is_empty());
    let weight = match plan.map(str::to_ascii_lowercase).as_deref() {
        Some("plus") => Some(1.0),
        Some("prolite") => Some(5.0),
        Some("pro") => Some(20.0),
        _ => None,
    };
    let blocked_by_week = blocked_by_week(&five_hour, &seven_day);
    let account = AccountUsage {
        name: account_name(file, "Codex account"), five_hour, seven_day, blocked_by_week, signed_out: false,
        model_weeks: vec![], five_hour_share: None, seven_day_share: None,
    };
    Some((account, weight))
}

/// An unknown plan makes the weights incomparable only for windows it reports.
fn codex_average(
    accounts: &mut [(AccountUsage, Option<f64>)],
    pick: fn(&mut AccountUsage) -> (&Option<UsageWindow>, &mut Option<f64>),
) -> Option<UsageWindow> {
    let reporters: Vec<_> = accounts.iter_mut().filter_map(|(account, weight)| {
        let (window, share) = pick(account);
        Some((window.as_ref()?, *weight, share))
    }).collect();
    if reporters.is_empty() {
        return None;
    }
    let weights: Option<f64> = reporters.iter().map(|(_, weight, _)| *weight).sum();
    let total = weights.unwrap_or(reporters.len() as f64);
    let resets_at = reporters.iter().filter_map(|(w, _, _)| w.resets_at).min();
    let mut used = 0.0;
    for (window, weight, share) in reporters {
        let weight = weights.and(weight).unwrap_or(1.0);
        *share = Some(weight / total);
        used += window.percent * weight;
    }
    Some(UsageWindow { percent: used / total, resets_at, resets_text: None })
}

fn codex_limits(mut accounts: Vec<(AccountUsage, Option<f64>)>, total: usize) -> CodexLimits {
    let note = match (accounts.len(), total) {
        (_, 0) => Some("The CLI proxy has no enabled Codex accounts.".into()),
        (0, _) => Some("The CLI proxy could not read Codex usage.".into()),
        (n, _) if n < total => Some(format!("The CLI proxy read usage for {n} of {total} Codex accounts.")),
        _ => None,
    };
    CodexLimits {
        five_hour: codex_average(&mut accounts, |a| {
            (if a.blocked_by_week { &a.seven_day } else { &a.five_hour }, &mut a.five_hour_share)
        }),
        seven_day: codex_average(&mut accounts, |a| (&a.seven_day, &mut a.seven_day_share)),
        accounts: accounts.into_iter().map(|(a, _)| a).collect(),
        note,
    }
}

/// When a pool of Codex accounts that has run out has room again: each account waits for the later of its full
/// windows, and the pool for its soonest account. `None` while an account still has room, when a full window names
/// no reset, or when that time has passed by `now`. Pure.
pub fn codex_pool_reset(accounts: &[AccountUsage], now: crate::model::Ts) -> Option<crate::model::Ts> {
    let back = |a: &AccountUsage| {
        let full = [&a.five_hour, &a.seven_day].into_iter().flatten().filter(|w| w.percent >= 100.0);
        full.map(|w| w.resets_at).collect::<Option<Vec<_>>>()?.into_iter().max()
    };
    accounts.iter().map(back).collect::<Option<Vec<_>>>()?.into_iter().min().filter(|t| *t > now)
}

fn account_name(file: &Value, fallback: &str) -> String {
    ["email", "label", "name"].iter().filter_map(|k| file[k].as_str()).find(|n| !n.is_empty()).unwrap_or(fallback).to_string()
}

/// A usage window from the usage API, its use as 0-100 under `key` (`utilization` on a window, `percent` in `limits`).
fn window(w: &Value, key: &str) -> Option<UsageWindow> {
    let resets_at = w["resets_at"].as_str().and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()).map(|t| t.to_utc());
    Some(UsageWindow { percent: w[key].as_f64()?.clamp(0.0, 100.0), resets_at, resets_text: None })
}

/// An account's usage: its auth file names it, the usage API's answer `u` holds its windows. A weekly limit on one
/// model is only in `limits`, as `weekly_scoped` with the model in its scope.
fn account(file: &Value, u: &Value) -> AccountUsage {
    let model_weeks = u["limits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|l| l["kind"] == "weekly_scoped")
        .filter_map(|l| {
            Some(ModelWeek { model: l["scope"]["model"]["display_name"].as_str()?.to_string(), window: window(l, "percent")? })
        })
        .collect();
    let five_hour = window(&u["five_hour"], "utilization");
    let seven_day = window(&u["seven_day"], "utilization");
    claude_account(file, five_hour, seven_day, model_weeks)
}

fn claude_account(file: &Value, five_hour: Option<UsageWindow>, seven_day: Option<UsageWindow>, model_weeks: Vec<ModelWeek>) -> AccountUsage {
    let blocked_by_week = blocked_by_week(&five_hour, &seven_day);
    AccountUsage {
        name: account_name(file, "Claude account"), five_hour, seven_day, blocked_by_week, signed_out: false, model_weeks,
        five_hour_share: None, seven_day_share: None,
    }
}

/// Each Claude account's usage from its auth file and the usage API's answer, if any. The usage API turns many
/// reads away (HTTP 429), so the rate-limit headers the proxy kept from the account's last answer stand in for a
/// failed one: every request the office makes with the account goes through the proxy.
fn claude_accounts(read: &[(&Value, Option<Value>)], now: Ts) -> Vec<AccountUsage> {
    let names: HashMap<&str, &str> = read.iter()
        .flat_map(|(_, u)| u.iter().flat_map(|u| u["limits"].as_array().into_iter().flatten()))
        .filter_map(|l| Some((l["scope_key"].as_str()?, l["scope"]["model"]["display_name"].as_str()?)))
        .collect();
    read.iter().map(|(file, u)| {
        if needs_sign_in(file) {
            return AccountUsage { signed_out: true, ..claude_account(file, None, None, vec![]) };
        }
        let a = account(file, u.as_ref().unwrap_or(&Value::Null));
        if a.five_hour.is_some() || a.seven_day.is_some() { a } else { observed(file, &names, now).unwrap_or(a) }
    }).collect()
}

/// The proxy cannot use an account whose sign-in it lost until someone signs in to it again.
fn needs_sign_in(file: &Value) -> bool {
    file["requires_sign_in"] == true
        || file["unavailable"] == true && file["status_message"].as_str().is_some_and(|m| m.starts_with("unauthorized"))
}

/// A rate-limit header the proxy kept, whatever its case.
fn signal<'a>(signals: &'a Value, name: &str) -> Option<&'a str> {
    signals.as_object()?.iter().find(|(k, _)| k.eq_ignore_ascii_case(name))?.1.as_str()
}

/// A window from a header reading (`used` 0-1) taken at some point before `now`. A window that has since run out
/// has not started again: a request after it would have left newer headers.
fn observed_window(used: f64, resets_at: Option<Ts>, now: Ts) -> UsageWindow {
    match resets_at {
        Some(t) if t <= now => UsageWindow { percent: 0.0, resets_at: None, resets_text: None },
        _ => UsageWindow { percent: ((used * 10_000.0).round() / 100.0).clamp(0.0, 100.0), resets_at, resets_text: None },
    }
}

fn unix(t: Option<i64>) -> Option<Ts> {
    t.and_then(|t| chrono::DateTime::from_timestamp(t, 0))
}

/// An account's windows from the rate-limit headers of its last answer through the proxy (`quota`). A weekly
/// limit on one model is a usage scope named only by an id; the model whose request claimed it gives its name,
/// as the usage API's `scope_key` does (`names` maps those keys to display names).
fn observed(file: &Value, names: &HashMap<&str, &str>, now: Ts) -> Option<AccountUsage> {
    let signals = &file["quota"]["signals"];
    let header = |window: &str| {
        let field = |name: &str| signal(signals, &format!("anthropic-ratelimit-unified-{window}-{name}"));
        let used = field("utilization")?.parse::<f64>().ok()?;
        Some(observed_window(used, unix(field("reset").and_then(|t| t.parse().ok())), now))
    };
    let (five_hour, seven_day) = (header("5h"), header("7d"));
    if five_hour.is_none() && seven_day.is_none() {
        return None;
    }
    let scopes = |signals: &Value| -> Value {
        signal(signals, "anthropic-ratelimit-unified-usage-scopes").and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default()
    };
    let claimers: HashMap<String, &str> = file["model_quotas"].as_object().into_iter().flatten()
        .filter_map(|(model, q)| Some((scopes(&q["signals"])["claimed"]["usage_scope"].as_str()?.to_string(), model.as_str())))
        .collect();
    let latest = scopes(signals);
    let claimed = latest["claimed"]["usage_scope"].as_str().map(|id| (id, &latest["claimed"]));
    let others = latest["others"].as_object().into_iter().flatten().map(|(id, s)| (id.as_str(), s));
    let model_weeks = claimed.into_iter().chain(others).filter_map(|(id, s)| {
        let family = claimers.get(id)?.strip_prefix("claude-")?.split('-').next()?;
        let model = match names.get(family) {
            Some(name) => name.to_string(),
            None => {
                let mut letters = family.chars();
                letters.next()?.to_uppercase().chain(letters).collect()
            }
        };
        Some(ModelWeek { model, window: observed_window(s["utilization"].as_f64()?, unix(s["resets_at"].as_i64()), now) })
    }).collect();
    Some(claude_account(file, five_hour, seven_day, model_weeks))
}

fn average(accounts: &[AccountUsage], pick: fn(&AccountUsage) -> &Option<UsageWindow>) -> Option<UsageWindow> {
    let seen: Vec<&UsageWindow> = accounts.iter().filter_map(|a| pick(a).as_ref()).collect();
    if seen.is_empty() {
        return None;
    }
    let percent = seen.iter().map(|w| w.percent).sum::<f64>() / seen.len() as f64;
    Some(UsageWindow { percent, resets_at: seen.iter().filter_map(|w| w.resets_at).min(), resets_text: None })
}

/// Average the accounts reporting each window. A session can be blocked by the
/// all-model week, but a full session leaves the rest of the week available later.
fn pool(accounts: Vec<AccountUsage>) -> UsageSample {
    let five_hour = average(&accounts, |a| if a.blocked_by_week { &a.seven_day } else { &a.five_hour });
    UsageSample { five_hour, seven_day: average(&accounts, |a| &a.seven_day), accounts }
}

#[cfg(test)]
/// A proxy on a free port that knows the management key `right-key` and has two enabled Claude
/// accounts at 90% and 30% of their 5-hour window, and an enabled Codex account. Both providers also have a disabled account.
pub(crate) async fn fake_proxy() -> String {
    fake_proxy_with(None, None, 34).await
}

#[cfg(all(test, unix))]
/// `fake_proxy` with its Codex account's 5-hour window used up. Unix only, as the one test that asks for it is.
pub(crate) async fn fake_proxy_out_of_codex() -> String {
    fake_proxy_with(None, None, 100).await
}

#[cfg(test)]
async fn fake_proxy_with_failure(failed_url: Option<&'static str>, failed_account: Option<&'static str>) -> String {
    fake_proxy_with(failed_url, failed_account, 34).await
}

#[cfg(test)]
async fn fake_proxy_with(failed_url: Option<&'static str>, failed_account: Option<&'static str>, codex_used: u64) -> String {
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{get, post};
    use axum::Json;
    let files = |h: HeaderMap| async move {
        if h.get("authorization").is_none_or(|v| v != "Bearer right-key") {
            return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "invalid management key" })));
        }
        let files = json!([
            { "auth_index": "a", "provider": "claude", "email": "a@example.com", "label": "a label" },
            { "auth_index": "b", "provider": "claude", "disabled": true },
            { "auth_index": "c", "provider": "codex", "id_token": { "chatgpt_account_id": "seat" } },
            { "auth_index": "e", "provider": "codex", "disabled": true },
            { "auth_index": "d", "provider": "claude", "email": "", "label": "d label" },
        ]);
        (StatusCode::OK, Json(json!({ "files": files })))
    };
    let call = move |Json(c): Json<Value>| async move {
        if failed_url.is_some_and(|url| c["url"] == url) || failed_account.is_some_and(|id| c["auth_index"] == id) {
            return Json(json!({ "status_code": 401, "body": "" }));
        }
        if c["url"] == "https://chatgpt.com/backend-api/wham/usage" && c["auth_index"] == "c"
            && c["method"] == "GET" && c["header"]["Content-Type"] == "application/json"
            && c["header"]["Chatgpt-Account-Id"] == "seat" && c["header"]["Authorization"] == "Bearer $TOKEN$" {
            let body = json!({ "rate_limit": {
                "primary_window": { "used_percent": codex_used, "limit_window_seconds": 18000, "reset_at": 2000000000 },
                "secondary_window": { "used_percent": 51, "limit_window_seconds": 604800, "reset_at": 2000100000 }
            } });
            return Json(json!({ "status_code": 200, "body": body.to_string() }));
        }
        if c["url"] != USAGE_URL || c["header"]["Authorization"] != "Bearer $TOKEN$" {
            return Json(json!({ "status_code": 400, "body": "" }));
        }
        let used = if c["auth_index"] == "a" { 90.0 } else { 30.0 };
        Json(json!({ "status_code": 200, "body": json!({ "five_hour": { "utilization": used, "resets_at": null } }).to_string() }))
    };
    let app = axum::Router::new().route("/v0/management/auth-files", get(files)).route("/v0/management/api-call", post(call));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_week_blocks_unused_session_capacity() {
        let accounts = [(0, 100), (66, 59), (100, 66), (100, 25), (100, 99)]
            .into_iter()
            .map(|(five, week)| account(&json!({}), &json!({
                "five_hour": { "utilization": five }, "seven_day": { "utilization": week }
            })))
            .collect();
        let s = pool(accounts);
        assert_eq!(s.five_hour.unwrap().percent, 93.2);
        assert_eq!(s.seven_day.unwrap().percent, 69.8);
        assert!(s.accounts[0].blocked_by_week);
        assert_eq!(s.accounts[0].five_hour.as_ref().unwrap().percent, 0.0, "keep the reported reading");
    }

    #[test]
    fn only_a_full_all_model_week_can_block_a_reported_session() {
        let partial = account(&json!({}), &json!({
            "five_hour": { "utilization": 10 }, "seven_day": { "utilization": 99.9 },
            "limits": [{ "kind": "weekly_scoped", "percent": 100, "scope": { "model": { "display_name": "Fable" } } }]
        }));
        let weekly_only = account(&json!({}), &json!({ "seven_day": { "utilization": 100 } }));
        let s = pool(vec![partial, weekly_only]);
        assert_eq!(s.five_hour.unwrap().percent, 10.0);
    }

    #[test]
    fn the_first_reset_is_when_an_account_can_work_again() {
        let early = "2030-01-01T10:00:00+00:00";
        let late = "2030-01-01T12:00:00+00:00";
        let seat = |five, session_reset, week, week_reset| account(&json!({}), &json!({
            "five_hour": { "utilization": five, "resets_at": session_reset },
            "seven_day": { "utilization": week, "resets_at": week_reset }
        }));
        let blocked = seat(20, early, 100, late);
        let full = seat(100, late, 40, early);
        let five = pool(vec![blocked, full]).five_hour.unwrap();
        assert_eq!(five.percent, 100.0, "no account has room in both windows");
        assert_eq!(five.resets_at.unwrap().to_rfc3339(), late);
        let both = pool(vec![seat(100, late, 100, early)]).five_hour.unwrap();
        assert_eq!(both.resets_at.unwrap().to_rfc3339(), late);
    }

    #[test]
    fn the_pool_is_full_only_when_every_account_is() {
        let file = json!({ "email": "a@example.com" });
        let accounts = vec![
            account(&file, &json!({ "five_hour": { "utilization": 100.0, "resets_at": "2030-01-01T12:00:00+00:00" }, "seven_day": { "utilization": 40.0, "resets_at": null } })),
            account(&file, &json!({ "five_hour": { "utilization": 20.0, "resets_at": "2030-01-01T10:00:00+00:00" }, "seven_day": null })),
        ];
        let s = pool(accounts);
        let five = s.five_hour.unwrap();
        assert_eq!(five.percent, 60.0);
        assert_eq!(five.resets_at.unwrap().to_rfc3339(), "2030-01-01T10:00:00+00:00");
        let week = s.seven_day.unwrap();
        assert_eq!((week.percent, week.resets_at), (40.0, None), "an account without the window does not count");
        assert_eq!(pool(vec![]), UsageSample::default());
        assert_eq!(s.accounts.len(), 2, "each account is kept as well");
    }

    #[test]
    fn a_weekly_limit_on_one_model_is_kept_by_its_name() {
        let u = json!({
            "five_hour": { "utilization": 50.0, "resets_at": null },
            "limits": [
                { "kind": "session", "percent": 50, "resets_at": null, "scope": null },
                { "kind": "weekly_scoped", "percent": 95, "resets_at": "2030-01-05T20:59:59.7+00:00", "scope": { "model": { "id": null, "display_name": "Fable" } } },
                { "kind": "weekly_scoped", "percent": 10, "resets_at": null, "scope": { "model": null, "surface": "x" } },
            ],
        });
        let a = account(&json!({ "label": "spare" }), &u);
        assert_eq!(a.name, "spare");
        assert_eq!(a.model_weeks.len(), 1, "a scope that names no model is not a model's limit");
        assert_eq!((a.model_weeks[0].model.as_str(), a.model_weeks[0].window.percent), ("Fable", 95.0));
        assert!(a.model_weeks[0].window.resets_at.is_some());
        assert_eq!(a.seven_day, None);
    }

    /// An auth file as the proxy lists it, with the rate-limit headers of the account's last answer.
    fn kept_headers(five: &str, five_reset: i64, week: &str, scopes: Value) -> Value {
        json!({
            "email": "spare@example.com",
            "quota": { "signals": {
                "Anthropic-Ratelimit-Unified-5h-Utilization": five, "Anthropic-Ratelimit-Unified-5h-Reset": five_reset.to_string(),
                "Anthropic-Ratelimit-Unified-7d-Utilization": week, "Anthropic-Ratelimit-Unified-7d-Reset": "2000100000",
                "Anthropic-Ratelimit-Unified-Usage-Scopes": scopes.to_string(),
            } },
            "model_quotas": {
                "claude-blue-9-1": { "signals": { "Anthropic-Ratelimit-Unified-Usage-Scopes":
                    json!({ "claimed": { "usage_scope": "a1b2", "utilization": 0.3, "resets_at": 2000100000 }, "others": {} }).to_string() } },
                "claude-green-9-1": { "signals": { "Anthropic-Ratelimit-Unified-Usage-Scopes":
                    json!({ "others": { "a1b2": { "utilization": 0.3, "resets_at": 2000100000 } } }).to_string() } },
            },
        })
    }

    #[test]
    fn a_turned_away_read_falls_back_to_the_headers_the_proxy_kept() {
        let now = chrono::DateTime::from_timestamp(1_999_990_000, 0).unwrap();
        let scopes = json!({ "others": { "a1b2": { "utilization": 0.42, "resets_at": 2000100000 }, "ffff": { "utilization": 0.9 } } });
        let file = kept_headers("0.28", 2_000_000_000, "0.57", scopes);
        let read = [(&file, None)];
        let [a] = claude_accounts(&read, now).try_into().unwrap();
        assert_eq!(a.name, "spare@example.com");
        let five = a.five_hour.unwrap();
        assert_eq!((five.percent, five.resets_at.unwrap().timestamp()), (28.0, 2_000_000_000));
        assert_eq!(a.seven_day.unwrap().percent, 57.0);
        assert!(!a.signed_out);
        assert_eq!(a.model_weeks.len(), 1, "a scope no model claimed has no name");
        assert_eq!((a.model_weeks[0].model.as_str(), a.model_weeks[0].window.percent), ("Blue", 42.0));

        let answered = json!({ "five_hour": { "utilization": 5 }, "limits": [
            { "kind": "weekly_scoped", "percent": 10, "scope_key": "blue", "scope": { "model": { "display_name": "Blue Max" } } },
        ] });
        let read = [(&file, None), (&file, Some(answered))];
        let accounts = claude_accounts(&read, now);
        assert_eq!(accounts[0].model_weeks[0].model, "Blue Max", "the usage API names the scope where it can");
        assert_eq!(accounts[1].five_hour.as_ref().unwrap().percent, 5.0, "an answer outranks the kept headers");
    }

    #[test]
    fn a_kept_window_that_has_run_out_starts_empty() {
        let now = chrono::DateTime::from_timestamp(2_000_050_000, 0).unwrap();
        let file = kept_headers("0.95", 2_000_000_000, "0.6", json!({}));
        let [a] = claude_accounts(&[(&file, None)], now).try_into().unwrap();
        assert_eq!(a.five_hour.unwrap(), UsageWindow { percent: 0.0, resets_at: None, resets_text: None });
        assert_eq!(a.seven_day.unwrap().percent, 60.0);
        let bare = json!({ "email": "bare@example.com" });
        let [a] = claude_accounts(&[(&bare, None)], now).try_into().unwrap();
        assert!(a.five_hour.is_none() && a.seven_day.is_none() && !a.signed_out, "no headers, no reading");
    }

    #[test]
    fn an_account_that_must_sign_in_again_is_signed_out_whatever_it_last_reported() {
        let now = chrono::DateTime::from_timestamp(1_999_990_000, 0).unwrap();
        let mut lost = kept_headers("0.59", 2_000_000_000, "0.69", json!({}));
        lost["unavailable"] = json!(true);
        lost["status_message"] = json!("unauthorized (refresh token invalid)");
        let mut flagged = kept_headers("0.1", 2_000_000_000, "0.1", json!({}));
        flagged["requires_sign_in"] = json!(true);
        let mut capped = kept_headers("0.1", 2_000_000_000, "1.0", json!({}));
        capped["unavailable"] = json!(true);
        capped["status_message"] = json!("{\"type\":\"error\",\"error\":{\"type\":\"rate_limit_error\"}}");
        let answered = json!({ "five_hour": { "utilization": 5 } });
        let read = [(&lost, Some(answered)), (&flagged, None), (&capped, None)];
        let accounts = claude_accounts(&read, now);
        for a in &accounts[..2] {
            assert!(a.signed_out && a.five_hour.is_none() && a.seven_day.is_none() && a.model_weeks.is_empty());
        }
        assert!(!accounts[2].signed_out, "a capped account is still signed in");
        assert_eq!(accounts[2].seven_day.as_ref().unwrap().percent, 100.0);
    }

    #[test]
    fn codex_averages_only_reported_durations_and_keeps_the_earliest_reset() {
        let weekly = codex_account(&json!({ "label": "weekly" }), &json!({ "rate_limit": {
            "primary_window": { "limit_window_seconds": 604800, "used_percent": 40, "reset_at": 2000000000 }
        }})).unwrap();
        assert_eq!(weekly.0.name, "weekly");
        assert!(weekly.0.five_hour.is_none());
        let both = codex_account(&json!({}), &json!({ "rate_limit": {
            "primary_window": { "limit_window_seconds": 604800, "used_percent": 100, "reset_at": 2000100000 },
            "secondary_window": { "limit_window_seconds": 18000, "used_percent": 12 }
        }})).unwrap();
        assert_eq!(both.0.five_hour.as_ref().unwrap().percent, 12.0);
        let limits = codex_limits(vec![weekly, both], 3);
        let session = limits.five_hour.unwrap();
        assert_eq!(session.percent, 100.0);
        assert_eq!(session.resets_at.unwrap().timestamp(), 2000100000);
        assert!(limits.accounts[1].blocked_by_week);
        let week = limits.seven_day.unwrap();
        assert_eq!(week.percent, 70.0);
        assert_eq!(week.resets_at.unwrap().timestamp(), 2000000000);
        assert!(limits.note.is_some());
    }

    #[test]
    fn codex_weights_only_the_reporters_of_each_window() {
        let seat = |token: Value, plan: Option<&str>, used, week| codex_account(&json!({ "id_token": token }), &json!({ "plan_type": plan, "rate_limit": {
            "primary_window": { "limit_window_seconds": 18000, "used_percent": used, "reset_at": 2000000000 },
            "secondary_window": { "limit_window_seconds": 604800, "used_percent": week, "reset_at": 2000100000 }
        }})).unwrap();
        let limits = codex_limits(vec![
            seat(json!({"plan_type": "plus", "chatgpt_plan_type": "pro"}), None, Some(60), 60),
            seat(json!({"chatgpt_plan_type": "prolite"}), None, Some(40), 20),
            seat(json!({"plan_type": "plus"}), Some("pro"), Some(0), 10),
            seat(json!({"plan_type": "pro"}), Some("other"), None, 30),
        ], 4);
        assert_eq!(limits.five_hour.unwrap().percent, 10.0);
        assert_eq!(limits.seven_day.unwrap().percent, 30.0);
        assert_eq!(limits.accounts[2].five_hour_share, Some(20.0 / 26.0));
        assert_eq!(limits.accounts[2].seven_day_share, Some(0.25));
        assert_eq!(limits.accounts[3].five_hour_share, None);
    }

    #[test]
    fn codex_waits_for_the_later_of_two_exhausted_windows() {
        let both = codex_account(&json!({}), &json!({ "rate_limit": {
            "primary_window": { "limit_window_seconds": 18000, "used_percent": 100, "reset_at": 2000100000 },
            "secondary_window": { "limit_window_seconds": 604800, "used_percent": 100, "reset_at": 2000000000 }
        }})).unwrap();
        let limits = codex_limits(vec![both], 1);
        assert_eq!(limits.five_hour.unwrap().resets_at.unwrap().timestamp(), 2000100000);
    }

    #[test]
    fn a_codex_pool_that_ran_out_has_room_again_at_its_soonest_accounts_reset() {
        let seat = |session: u64, session_reset: u64, week: u64| codex_account(&json!({}), &json!({ "rate_limit": {
            "primary_window": { "limit_window_seconds": 18000, "used_percent": session, "reset_at": session_reset },
            "secondary_window": { "limit_window_seconds": 604800, "used_percent": week, "reset_at": 2000500000 }
        }})).unwrap().0;
        let at = |t: i64| chrono::DateTime::from_timestamp(t, 0).unwrap();
        let out = [seat(100, 2000100000, 40), seat(100, 2000050000, 100)];
        assert_eq!(codex_pool_reset(&out, at(2000000000)), Some(at(2000100000)), "the second seat waits for its week");
        assert_eq!(codex_pool_reset(&out, at(2000100000)), None, "that time has come");
        assert_eq!(codex_pool_reset(&[seat(100, 2000100000, 40), seat(99, 2000050000, 40)], at(2000000000)), None, "a seat has room");
        assert_eq!(codex_pool_reset(&[seat(100, 0, 40)], at(2000000000)), None, "its full window names no reset");
        assert_eq!(codex_pool_reset(&[], at(2000000000)), None);
    }

    #[test]
    fn invalid_codex_windows_do_not_report_zero() {
        assert!(codex_account(&json!({}), &json!({ "rate_limit": {
            "primary_window": { "limit_window_seconds": 3600, "used_percent": 10 },
            "secondary_window": { "limit_window_seconds": 604800, "used_percent": -1 }
        }})).is_none());
        assert!(codex_limits(vec![], 0).note.is_some());
    }

    #[tokio::test]
    async fn missing_claude_readings_keep_their_account_without_diluting_the_average() {
        let url = fake_proxy_with_failure(None, Some("d")).await;
        let proxy = ProxySettings { url, management_key: "right-key".into(), ..ProxySettings::default() };
        let sample = usage(&proxy, false).await.unwrap().claude.unwrap();
        assert_eq!(sample.five_hour.unwrap().percent, 90.0);
        assert_eq!(sample.accounts.len(), 2);
        let missing = &sample.accounts[1];
        assert_eq!(missing.name, "d label");
        assert!(missing.five_hour.is_none() && missing.seven_day.is_none());
    }

    #[tokio::test]
    async fn upstream_failures_leave_the_other_provider_readable() {
        let proxy = |url| ProxySettings { url, management_key: "right-key".into(), ..ProxySettings::default() };
        let url = fake_proxy_with_failure(Some(USAGE_URL), None).await;
        let readings = usage(&proxy(url), true).await.unwrap();
        assert!(!readings.claude.unwrap_err().refused);
        assert_eq!(readings.codex.unwrap().five_hour.unwrap().percent, 34.0);

        let url = fake_proxy_with_failure(Some("https://chatgpt.com/backend-api/wham/usage"), None).await;
        let readings = usage(&proxy(url), true).await.unwrap();
        assert_eq!(readings.claude.unwrap().five_hour.unwrap().percent, 60.0);
        let limits = readings.codex.unwrap();
        assert!(limits.note.is_some() && limits.five_hour.is_none() && limits.seven_day.is_none());
    }

    #[tokio::test]
    async fn usage_comes_from_enabled_claude_accounts_and_a_wrong_key_is_refused() {
        let url = fake_proxy().await;
        let proxy = |url: &str, key: &str| ProxySettings { url: url.into(), api_key: "api-key".into(), management_key: key.into() };
        let settings = proxy(&url, "right-key");
        assert!(usage(&settings, false).await.unwrap().codex.is_none());
        let readings = usage(&settings, true).await.unwrap();
        let codex = readings.codex.unwrap();
        assert_eq!(codex.accounts.len(), 1);
        assert_eq!(codex.note, None, "disabled seats do not count as failures");
        assert_eq!(codex.five_hour.unwrap().percent, 34.0);
        assert_eq!(codex.seven_day.unwrap().percent, 51.0);
        let sample = readings.claude.unwrap();
        assert_eq!(sample.five_hour.map(|w| w.percent), Some(60.0));
        let each: Vec<(String, Option<f64>)> = sample.accounts.iter().map(|a| (a.name.clone(), a.five_hour.as_ref().map(|w| w.percent))).collect();
        assert_eq!(each, vec![("a@example.com".into(), Some(90.0)), ("d label".into(), Some(30.0))], "named by email, else by label");
        let wrong = usage(&proxy(&url, "api-key"), true).await.unwrap_err();
        assert!(wrong.refused && wrong.message.contains("invalid management key"), "{}", wrong.message);
        let away = usage(&proxy("http://127.0.0.1:1", "right-key"), true).await.unwrap_err();
        assert!(!away.refused, "a proxy that is down is asked again later");
        let keyless = usage(&proxy(&url, ""), true).await.unwrap_err();
        assert_eq!((keyless.message.as_str(), keyless.refused), (NO_MANAGEMENT_KEY, false), "no key says how to show the limits");
    }

    #[test]
    fn clients_offer_post_quantum_key_exchange_first() {
        let _ = client();
        let provider = rustls::crypto::CryptoProvider::get_default().expect("a client installs a provider");
        assert_eq!(provider.kx_groups[0].name(), rustls::NamedGroup::X25519MLKEM768);
    }
}
