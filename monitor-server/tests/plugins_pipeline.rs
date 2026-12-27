#![allow(non_snake_case)]
//! 插件目录、模板契约与五页数据的业务验收测试（先红后绿）。

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use monitor_server::api::router;
use monitor_server::{audit, plugins, registry, runtime};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use tower::ServiceExt;

static LOCK: Mutex<()> = Mutex::new(());
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// 测试基线登记：与用户正式 register.json 解耦，避免业务演示插件影响验收断言。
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
        let reg = std::env::temp_dir().join(format!("monitor-plugins-reg-{}-{}.json", std::process::id(), n));
        let plugins = std::env::temp_dir().join(format!("monitor-plugins-cfg-{}-{}.json", std::process::id(), n));
        std::fs::write(&plugins, BASELINE_REGISTER).expect("写入测试基线注册文件");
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

async fn req(app: &Router, method: Method, uri: &str) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(Request::builder().method(method).uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

#[test]
fn 注册文件驱动adapters与rules且模板验活通过() {
    let _env = IsolatedEnv::new();
    let adapters = plugins::adapters();
    let rules = plugins::rules();
    assert_eq!(adapters.len(), 1);
    assert_eq!(adapters[0].name, "verdict-log-adapter");
    assert_eq!(adapters[0].loaded, true);
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].name, "verdict-evaluator");
    assert_eq!(rules[0].loaded, true);

    let a = plugins::check(plugins::PluginKind::Adapter, "verdict-log-adapter").expect("adapter 验活应执行");
    assert!(a.ok, "{}", a.detail);
    let r = plugins::check(plugins::PluginKind::Rule, "verdict-evaluator").expect("rule 验活应执行");
    assert!(r.ok, "{}", r.detail);
}

#[test]
fn 不符合模板的插件验活失败且加载被拒绝() {
    let _env = IsolatedEnv::new();
    let bad = registry::workspace_root().join("python_plugins").join("adapters").join("bad_probe.py");
    std::fs::write(&bad, "def collect(context):\n    return []\n").expect("写入临时不合规脚本");
    let mut cfg = plugins::load().unwrap();
    cfg.adapters.push(plugins::PluginEntry {
        name: "bad-probe".into(),
        script: "adapters/bad_probe.py".into(),
        source: "坏来源".into(),
        view: String::new(),
        loaded: false,
    });
    // 写回隔离注册文件
    let text = serde_json::to_string_pretty(&cfg).unwrap();
    std::fs::write(&_env.plugins, text).unwrap();

    let report = plugins::check(plugins::PluginKind::Adapter, "bad-probe").expect("验活应返回报告");
    assert!(!report.ok, "未继承 AdapterInterface 必须验活失败");
    assert!(report.detail.contains("AdapterInterface"), "{}", report.detail);
    assert!(plugins::set_loaded(plugins::PluginKind::Adapter, "bad-probe", true).is_err());

    std::fs::remove_file(&bad).ok();
}

#[test]
fn 加载与移除会持久化到注册文件() {
    let _env = IsolatedEnv::new();
    plugins::set_loaded(plugins::PluginKind::Rule, "verdict-evaluator", false).expect("卸载应成功");
    assert!(!plugins::rules()[0].loaded);
    assert_eq!(plugins::load().unwrap().rules[0].loaded, false, "卸载必须持久化");

    plugins::set_loaded(plugins::PluginKind::Rule, "verdict-evaluator", true).expect("加载应成功");
    assert!(plugins::rules()[0].loaded);

    plugins::remove(plugins::PluginKind::Adapter, "verdict-log-adapter").expect("移除应成功");
    assert!(plugins::adapters().is_empty(), "移除后登记清单应为空");
    assert!(plugins::load().unwrap().adapters.is_empty(), "移除必须持久化");
}

#[test]
fn adapter异常产生异常告警且宿主不被中断() {
    let _env = IsolatedEnv::new();
    let bad = registry::workspace_root().join("python_plugins").join("adapters").join("boom_probe.py");
    std::fs::write(&bad, "raise RuntimeError('boom')\n").expect("写入异常脚本");
    let mut cfg = plugins::load().unwrap();
    cfg.adapters.push(plugins::PluginEntry {
        name: "boom-adapter".into(),
        script: "adapters/boom_probe.py".into(),
        source: "异常来源".into(),
        view: String::new(),
        loaded: true,
    });
    std::fs::write(&_env.plugins, serde_json::to_string_pretty(&cfg).unwrap()).unwrap();

    let config = runtime::RuntimeConfig { interval_sec: 3600, evaluator: runtime::DEFAULT_EVALUATOR.into() };
    let report = runtime::tick_once(&config, 3600).expect("异常 adapter 不应中断宿主");
    assert_eq!(report.fired_groups, vec![runtime::DEFAULT_EVALUATOR]);
    assert!(audit::alerts().iter().any(|a| a["rule_id"] == "boom-adapter"
        && a["content"].as_str().unwrap().contains("采集异常")), "异常必须产生告警");

    std::fs::remove_file(&bad).ok();
}

#[tokio::test]
async fn 五页所需HTTP接口只返回指定字段并支持验活加载移除() {
    let _env = IsolatedEnv::new();
    let app = router();

    let (status, adapters) = req(&app, Method::GET, "/api/adapters").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(adapters["adapters"][0]["name"], "verdict-log-adapter");
    assert_eq!(adapters["adapters"][0].as_object().unwrap().len(), 2, "数据源页只返回名称与加载状态");

    let (status, rules) = req(&app, Method::GET, "/api/rules").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rules["rules"][0]["name"], "verdict-evaluator");
    assert_eq!(rules["rules"][0].as_object().unwrap().len(), 2, "规则页只返回名称与加载状态");

    let (status, check) = req(&app, Method::POST, "/api/adapters/verdict-log-adapter/check").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(check["ok"], true);
    assert!(check.as_object().unwrap().len() == 2, "验活只返回 ok 与 detail");

    let (status, _) = req(&app, Method::POST, "/api/rules/verdict-evaluator/load").await;
    assert_eq!(status, StatusCode::OK);

    let (status, views) = req(&app, Method::GET, "/api/views").await;
    assert_eq!(status, StatusCode::OK);
    let (status, data) = req(&app, Method::GET, "/api/views/current-verdict/data").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(data["rows"].as_array().unwrap().len(), 3);
    assert_eq!(views["views"].as_array().unwrap().len(), 4);

    let config = runtime::RuntimeConfig { interval_sec: 3600, evaluator: runtime::DEFAULT_EVALUATOR.into() };
    runtime::tick_once(&config, 3600).expect("定时周期应产生日志与告警");

    let (status, logs) = req(&app, Method::GET, "/api/logs").await;
    assert_eq!(status, StatusCode::OK);
    let log = &logs["logs"][0];
    assert_eq!(log.as_object().unwrap().len(), 5, "日志页只返回 序列/时间/动作/输入/输出");
    for key in ["seq", "time", "action", "input", "output"] {
        assert!(log.get(key).is_some(), "缺少字段 {}", key);
    }

    let (status, alerts) = req(&app, Method::GET, "/api/alerts").await;
    assert_eq!(status, StatusCode::OK);
    let alert = &alerts["alerts"][0];
    assert_eq!(alert.as_object().unwrap().len(), 4, "告警页只返回 序列/时间/命中的规则id/告警内容");
    for key in ["seq", "time", "rule_id", "content"] {
        assert!(alert.get(key).is_some(), "缺少字段 {}", key);
    }

    let (status, _) = req(&app, Method::DELETE, "/api/rules/verdict-evaluator").await;
    assert_eq!(status, StatusCode::OK);
    let (_, rules_after) = req(&app, Method::GET, "/api/rules").await;
    assert_eq!(rules_after["rules"].as_array().unwrap().len(), 0);
}
