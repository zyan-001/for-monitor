#![allow(non_snake_case)]
//! S4 持久化注册中心业务验收测试（先红后绿）。
//! 关注业务语义：定义可持久保存、内置资产受保护、结果记录无条件落盘。

use monitor_server::registry::{self, Registry, SourceDef, ViewDef};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_registry() -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "monitor-registry-test-{}-{}.json",
        std::process::id(),
        n
    ))
}

fn view_def(id: &str, source: &str, ops: serde_json::Value) -> ViewDef {
    ViewDef {
        id: id.into(),
        name: format!("视图 {}", id),
        description: "agent 自定义视图".into(),
        source: source.into(),
        operators: ops.as_array().unwrap().clone(),
    }
}

#[test]
fn 自定义视图写入后重新加载仍然存在() {
    let path = temp_registry();
    let mut reg = Registry::default();
    reg.views.push(view_def(
        "my-verdict",
        "判责引擎CDC",
        serde_json::json!([{"type": "FoldLatest"}]),
    ));
    registry::save_to(&path, &reg).expect("持久化应成功");

    let reloaded = registry::load_from(&path).expect("应能重新加载");
    assert_eq!(reloaded.views.len(), 1);
    assert_eq!(reloaded.views[0].id, "my-verdict");
    assert_eq!(reloaded.views[0].source, "判责引擎CDC");
    std::fs::remove_file(&path).ok();
}

#[test]
fn 注册数据源与Python扩展点后重新加载保持完整关联() {
    let path = temp_registry();
    let mut reg = Registry::default();
    reg.extensions.push(registry::ExtensionDef {
        name: "custom-adapter".into(),
        kind: "adapter".into(),
        script: "python_plugins/verdict_log_adapter.py".into(),
        protocol: "json".into(),
        timeout_ms: 5000,
    });
    reg.sources.push(SourceDef {
        name: "自建日志源".into(),
        adapter: "custom-adapter".into(),
        context: r#"{"source":"自建日志源"}"#.into(),
    });
    registry::save_to(&path, &reg).expect("持久化应成功");

    let reloaded = registry::load_from(&path).expect("应能重新加载");
    assert_eq!(reloaded.sources.len(), 1);
    assert_eq!(reloaded.sources[0].adapter, "custom-adapter");
    assert_eq!(reloaded.extensions[0].timeout_ms, 5000);
    std::fs::remove_file(&path).ok();
}

#[test]
fn 结果记录无条件落盘且命中与否都保留() {
    let path = temp_registry();
    let mut reg = Registry::default();
    reg.append_result(serde_json::json!({
        "rule": "判责监控组",
        "window": "0-3600",
        "verdict": { "hit": false, "reason": "未超过阈值", "evidence": [] },
        "event_time": 3600,
        "failed": false,
    }));
    reg.append_result(serde_json::json!({
        "rule": "判责监控组",
        "window": "0-3600",
        "verdict": { "hit": true, "reason": "改判后命中", "evidence": ["L-4"] },
        "event_time": 3600,
        "failed": false,
    }));
    registry::save_to(&path, &reg).expect("持久化应成功");

    let reloaded = registry::load_from(&path).expect("应能重新加载");
    assert_eq!(reloaded.results.len(), 2);
    assert_eq!(reloaded.results[0]["verdict"]["hit"], false);
    assert_eq!(reloaded.results[1]["verdict"]["hit"], true);
    std::fs::remove_file(&path).ok();
}

#[test]
fn 损坏的注册表文件不会静默丢失数据而是给出明确诊断() {
    let path = temp_registry();
    std::fs::write(&path, "{ not json").expect("写入损坏文件");
    let err = registry::load_from(&path).expect_err("损坏文件必须返回错误");
    assert!(err.contains("注册表"), "诊断应指明注册表损坏：{}", err);
    std::fs::remove_file(&path).ok();
}

#[test]
fn 内置视图来源与扩展点受保护不可被用户定义覆盖() {
    assert!(registry::is_builtin_view("current-verdict"));
    assert!(!registry::is_builtin_view("my-verdict"));
    assert!(registry::is_builtin_source("判责引擎CDC"));
    assert!(registry::is_builtin_extension("verdict-log-adapter"));
    assert!(!registry::is_builtin_extension("custom-adapter"));
}
