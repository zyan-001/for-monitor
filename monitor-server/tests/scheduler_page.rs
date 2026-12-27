#![allow(non_snake_case)]
//! 定时任务页业务验收：执行记录、配置持久化与手动执行（先红后绿）。

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use monitor_server::api::router;
use monitor_server::{registry, runtime};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use tower::ServiceExt;

static LOCK: Mutex<()> = Mutex::new(());
static COUNTER: AtomicU64 = AtomicU64::new(0);

const BASELINE_REGISTER: &str = r#"{
  "schema_version": "1.0",
  "adapters": [
    { "name": "verdict-log-adapter", "script": "adapters/verdict_log_adapter.py", "source": "判责引擎日志", "loaded": true }
  ],
  "rules": [
    { "name": "verdict-evaluator", "script": "rules/verdict_rule.py", "view": "current-verdict", "loaded": true }
  ]
}"#;

struct IsolatedEnv {
    reg: PathBuf,
    plugins: PathBuf,
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl IsolatedEnv {
    fn new() -> Self {
        let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let reg = std::env::temp_dir().join(format!("monitor-sched-page-reg-{}-{}.json", std::process::id(), n));
        let plugins = std::env::temp_dir().join(format!("monitor-sched-page-cfg-{}-{}.json", std::process::id(), n));
        std::fs::write(&plugins, BASELINE_REGISTER).expect("写入基线插件登记");
        std::env::set_var("MONITOR_REGISTRY_PATH", &reg);
        std::env::set_var("MONITOR_PLUGIN_REGISTER", &plugins);
        Self { reg, plugins, _guard: guard }
    }
}

impl Drop for IsolatedEnv {
    fn drop(&mut self) {
        std::fs::remove_file(&self.reg).ok();
        std::fs::remove_file(&self.plugins).ok();
        std::env::remove_var("MONITOR_REGISTRY_PATH");
        std::env::remove_var("MONITOR_PLUGIN_REGISTER");
    }
}

async fn req(app: &Router, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let with_body = body.is_some();
    let payload = body.map(|v| serde_json::to_vec(&v).unwrap()).unwrap_or_default();
    if with_body {
        builder = builder.header("content-type", "application/json");
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(payload)).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

#[test]
fn 默认配置未启用且无执行记录() {
    let _env = IsolatedEnv::new();
    let config = runtime::config();
    assert!(!config.enabled, "默认不启动定时任务，需显式指定");
    assert_eq!(config.interval_sec, 60);
    assert!(runtime::tick_records().is_empty());
}

#[test]
fn 调整配置持久化并拒绝非法周期() {
    let _env = IsolatedEnv::new();
    let updated = runtime::update_config(true, 15).expect("合法配置应保存");
    assert!(updated.enabled);
    assert_eq!(updated.interval_sec, 15);
    assert_eq!(runtime::config(), updated, "配置必须持久化并可回读");
    assert_eq!(registry::load().unwrap().scheduler, updated);

    assert!(runtime::update_config(true, 0).is_err(), "周期必须为正整数");
    assert!(runtime::update_config(true, 100_000).is_err(), "周期应有上限");
    assert_eq!(runtime::config(), updated, "非法配置不得覆盖已保存配置");
}

#[test]
fn 手动执行产生执行记录并落结果记录() {
    let _env = IsolatedEnv::new();
    let record = runtime::execute_once("manual").expect("手动执行应成功");
    assert_eq!(record["trigger"], "manual");
    assert_eq!(record["seq"], 1, "执行记录序列从 1 单调递增");
    assert_eq!(record["time"].as_str().unwrap().len(), 19, "时间格式 YYYY-MM-DD HH:MM:SS");
    assert_eq!(record["ok"], true);
    assert!(record["detail"].as_str().unwrap().contains("规则评估"), "应给出执行摘要");
    assert_eq!(record["interval_sec"], 60);

    let records = runtime::tick_records();
    assert_eq!(records.len(), 1, "执行记录必须持久化");
    assert_eq!(registry::load().unwrap().results.len(), 1, "执行应触发结果记录落地");
}

#[tokio::test]
async fn 定时任务页HTTP接口支持查看配置调整与手动执行() {
    let _env = IsolatedEnv::new();
    let app = router();

    let (status, page) = req(&app, Method::GET, "/api/scheduler", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page.as_object().unwrap().len(), 3, "只返回启用状态、周期与执行记录");
    assert_eq!(page["enabled"], false);
    assert_eq!(page["interval_sec"], 60);
    assert_eq!(page["records"].as_array().unwrap().len(), 0);

    let (status, updated) = req(
        &app, Method::PUT, "/api/scheduler/config", Some(json!({"enabled": true, "interval_sec": 20})),
    ).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["ok"], true);

    let (status, bad) = req(
        &app, Method::PUT, "/api/scheduler/config", Some(json!({"enabled": true, "interval_sec": 0})),
    ).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(bad["ok"], false);
    assert!(!bad["detail"].as_str().unwrap().is_empty(), "非法配置应返回明确诊断");

    let (status, run) = req(&app, Method::POST, "/api/scheduler/run", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(run["ok"], true);

    let (_, page) = req(&app, Method::GET, "/api/scheduler", None).await;
    assert_eq!(page["enabled"], true);
    assert_eq!(page["interval_sec"], 20);
    let records = page["records"].as_array().unwrap();
    assert_eq!(records.len(), 1);
    let rec = &records[0];
    assert_eq!(rec.as_object().unwrap().len(), 6, "执行记录只返回 序列/时间/触发/周期/结果/耗时");
    for key in ["seq", "time", "trigger", "interval_sec", "ok", "detail"] {
        assert!(rec.get(key).is_some(), "缺少字段 {}", key);
    }
}
