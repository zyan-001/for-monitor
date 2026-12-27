#![allow(non_snake_case)]
//! CLI 对 Python 双扩展点的渐进式操作与严格门禁契约。

use monitor_cli::{execute, Outcome};
use serde_json::Value;

fn run(args: &[&str]) -> Outcome {
    execute(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
}

fn diagnostics(json: &Value) -> &Vec<Value> {
    json["diagnostics"].as_array().expect("应返回诊断清单")
}

#[test]
fn extensions_list只读展示Python扩展点且不执行脚本() {
    let outcome = run(&["extensions", "list"]);
    assert_eq!(outcome.status, "ok");
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(outcome.json["stage"], "S1");
    assert!(outcome.json["gate"]["passed"]
        .as_array().unwrap()
        .iter().any(|v| v == "G2_LAZY_INSPECT"));

    let items = outcome.json["data"]["extensions"].as_array().expect("应返回扩展点清单");
    assert!(items.len() >= 2, "应列出 adapter 与判定器");
    assert!(items.iter().any(|i| i["kind"] == "adapter"));
    assert!(items.iter().any(|i| i["kind"] == "evaluator"));
    assert!(outcome.json["data"].get("events").is_none(), "只读清单不得触发脚本执行");
    assert!(outcome.stdout.contains("adapter"));
    assert!(diagnostics(&outcome.json).is_empty());
}

#[test]
fn extensions_check对全部Python扩展点做契约体检() {
    let outcome = run(&["extensions", "check"]);
    assert_eq!(outcome.status, "ok");
    assert_eq!(outcome.json["stage"], "S3");
    assert!(outcome.json["gate"]["passed"]
        .as_array().unwrap()
        .iter().any(|v| v == "G7_PYTHON_CONTRACT"));

    let results = outcome.json["data"]["results"].as_array().unwrap();
    assert!(results.len() >= 2);
    for item in results {
        assert_eq!(item["ok"], true, "扩展点 {} 应通过体检：{}", item["name"], item["detail"]);
    }
    assert!(outcome.stdout.contains("通过"));
}

#[test]
fn extensions_run展示Python_adapter产出的真实统一变更事件() {
    let outcome = run(&["extensions", "run", "verdict-log-adapter"]);
    assert_eq!(outcome.status, "ok");
    assert_eq!(outcome.json["stage"], "S2");

    let events = outcome.json["data"]["events"].as_array().expect("应产出统一变更事件");
    assert_eq!(events.len(), 5, "示例日志应产出 5 条事件");
    assert_eq!(events[0]["entity_id"], "L-1");
    assert_eq!(events[0]["seq"], 1);
    for field in ["entity_id", "seq", "event_time", "event_type", "source"] {
        assert!(events[0].get(field).is_some(), "每条事件必须包含 {}", field);
    }
    assert!(outcome.stdout.contains("L-1"), "人读摘要应展示事件样本");
    assert!(outcome.json["next_actions"]
        .as_array().unwrap()
        .iter().any(|a| a.as_str().unwrap().contains("--json")));
}

#[test]
fn 未知Python扩展点被门禁拒绝并列出全部候选() {
    let outcome = run(&["extensions", "run", "no-such-extension"]);
    assert_eq!(outcome.status, "denied");
    assert_eq!(outcome.exit_code, 2);
    let d = &diagnostics(&outcome.json)[0];
    assert_eq!(d["code"], "G7_PYTHON_CONTRACT");
    assert!(d["hint"].as_str().unwrap().contains("verdict-log-adapter"));
    assert!(outcome.json["data"].is_null());
}

#[test]
fn extensions_register开放后内置扩展点仍受写门禁保护() {
    let outcome = run(&[
        "extensions", "register", "verdict-evaluator",
        "--kind", "evaluator",
        "--script", "python_plugins/verdict_evaluator.py",
    ]);
    assert_eq!(outcome.status, "denied");
    assert_eq!(outcome.exit_code, 2);
    assert_eq!(outcome.json["stage"], "S4");
    assert_eq!(diagnostics(&outcome.json)[0]["code"], "G8_REGISTRY_WRITE");
    assert!(diagnostics(&outcome.json)[0]["hint"].as_str().unwrap().contains("内置"));
}
