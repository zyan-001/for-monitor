#![allow(non_snake_case)]
//! 定时调度与结果记录落地的业务验收测试（先红后绿）。
//! 关注业务语义：已加载 adapter 采集 → 依赖图自动解析 → 已加载规则评估 → 审计与告警落盘。

use monitor_server::runtime::{self, RuntimeConfig};
use monitor_server::registry;
use monitor_server::audit;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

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

struct IsolatedRegistry {
    path: PathBuf,
    plugins: PathBuf,
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl IsolatedRegistry {
    fn new() -> Self {
        let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "monitor-runtime-test-{}-{}.json",
            std::process::id(),
            n
        ));
        let plugins = std::env::temp_dir().join(format!(
            "monitor-runtime-plugins-{}-{}.json",
            std::process::id(),
            n
        ));
        std::fs::write(&plugins, BASELINE_REGISTER).expect("写入测试基线注册文件");
        std::env::set_var("MONITOR_REGISTRY_PATH", &path);
        std::env::set_var("MONITOR_PLUGIN_REGISTER", &plugins);
        Self { path, plugins, _guard: guard }
    }
}

impl Drop for IsolatedRegistry {
    fn drop(&mut self) {
        std::fs::remove_file(&self.path).ok();
        std::fs::remove_file(&self.plugins).ok();
        std::env::remove_var("MONITOR_REGISTRY_PATH");
        std::env::remove_var("MONITOR_PLUGIN_REGISTER");
    }
}

#[test]
fn 一个调度周期采集已加载adapter并唤醒已加载规则落审计与告警() {
    let _iso = IsolatedRegistry::new();
    let config = RuntimeConfig { interval_sec: 3600, evaluator: runtime::DEFAULT_EVALUATOR.into() };
    let report = runtime::tick_once(&config, 3600).expect("定时周期应正常完成");

    assert!(!report.changed_sources.is_empty(), "已有来源产生变更事件");
    assert_eq!(report.fired_groups, vec![runtime::DEFAULT_EVALUATOR], "已加载规则应被自动解析并唤醒");
    assert_eq!(report.results.len(), 1, "每次规则评估无条件落一条结果记录");
    assert!(!report.results[0].failed, "内置规则应正常工作");

    let reg = registry::load().expect("注册表应可读取");
    assert_eq!(reg.results.len(), 1, "结果记录必须持久化");
    assert_eq!(reg.results[0]["verdict"]["hit"], true, "当前判责状态中存在有责判责");
    assert_eq!(reg.results[0]["window"], "0-3600");

    let logs = audit::logs();
    assert!(logs.iter().any(|l| l["action"] == "adapter.collect"), "应记录 adapter 采集审计");
    assert!(logs.iter().any(|l| l["action"] == "rule.eval"), "应记录规则评估审计");
    assert_eq!(logs[0]["seq"], 1, "审计序列从 1 单调递增");
    for (idx, l) in logs.iter().enumerate() {
        assert_eq!(l["seq"], (idx + 1) as u64);
        assert!(l["time"].as_str().unwrap().len() == 19, "时间格式 YYYY-MM-DD HH:MM:SS");
        assert!(l["input"].is_string() && l["output"].is_string());
    }

    let alerts = audit::alerts();
    assert_eq!(alerts.len(), 1, "命中规则应产生告警");
    assert_eq!(alerts[0]["seq"], 1);
    assert_eq!(alerts[0]["rule_id"], runtime::DEFAULT_EVALUATOR);
    assert!(alerts[0]["content"].as_str().unwrap().contains("有责"));
}

#[test]
fn 手动评估与定时周期共用同一结果记录结构() {
    let _iso = IsolatedRegistry::new();
    let manual = runtime::run_once_for_view("current-verdict", runtime::DEFAULT_EVALUATOR, 3600)
        .expect("手动评估应成功");
    let config = RuntimeConfig { interval_sec: 3600, evaluator: runtime::DEFAULT_EVALUATOR.into() };
    let tick = runtime::tick_once(&config, 3600).expect("定时周期应成功");

    assert_eq!(manual.rule, "current-verdict");
    assert!(!manual.failed);
    assert!(tick.results.iter().any(|r| r.rule == "current-verdict" && r.verdict == manual.verdict),
        "同一事件流重复评估应得到一致结论（无状态快照重算）");
    assert_eq!(registry::load().unwrap().results.len(), 2);
}

#[test]
fn 规则未登记时宿主不受影响并如实记录失败与异常告警() {
    let _iso = IsolatedRegistry::new();
    let record = runtime::run_once_for_view("current-verdict", "not-registered", 3600)
        .expect("宿主应正常返回失败结果记录而非崩溃");
    assert!(record.failed, "规则缺失必须标记为 failed");
    assert!(record.verdict.reason.contains("未登记"));
    assert_eq!(registry::load().unwrap().results.len(), 1, "失败评估也必须落一条结果记录");
    assert!(audit::alerts().iter().any(|a| a["rule_id"] == "not-registered" && a["content"].as_str().unwrap().contains("未登记")));
}
