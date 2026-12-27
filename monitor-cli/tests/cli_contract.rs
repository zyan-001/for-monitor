#![allow(non_snake_case)]
//! CLI 业务功能契约测试：渐进能力、严格门禁、充足返回。
//! 测试表达的是「agent 通过 CLI 操作平台时应有的业务行为」，不绑定实现细节。

use monitor_cli::{execute, inspect_view, Outcome};
use monitor_core::view::Operator;
use serde_json::Value;

fn run(args: &[&str]) -> Outcome {
    execute(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
}

fn passed_codes(json: &Value) -> Vec<&str> {
    json["gate"]["passed"]
        .as_array()
        .expect("应返回门禁通过清单")
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect()
}

fn diagnostics(json: &Value) -> &Vec<Value> {
    json["diagnostics"].as_array().expect("应返回诊断清单")
}

#[test]
fn 只读清单不触发求值且给出充足上下文与下一步() {
    let outcome = run(&["views", "list"]);
    assert_eq!(outcome.status, "ok");
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(outcome.json["schema_version"], "1.0");
    assert_eq!(outcome.json["stage"], "S1");
    assert!(passed_codes(&outcome.json).contains(&"G2_LAZY_INSPECT"));

    let views = outcome.json["data"]["views"].as_array().expect("应返回视图清单");
    assert_eq!(views.len(), 4, "应列出全部已注册视图");
    assert!(outcome.json["data"].get("rows").is_none(), "清单不得携带结果行");
    assert!(outcome.json["data"].get("events").is_none(), "清单不得触发事件统计");
    assert!(outcome.stdout.contains("当前判责状态"));
    assert!(outcome.stdout.contains("罚款明细"));
    assert!(outcome.stdout.contains("门禁"), "摘要应展示门禁状态");

    let next = outcome.json["next_actions"].as_array().expect("应给出下一步动作");
    assert!(next.iter().any(|a| a.as_str().unwrap().contains("views show")));
    assert!(diagnostics(&outcome.json).is_empty());
}

#[test]
fn 视图详情展示惰性算子链而不产出数据() {
    let outcome = run(&["views", "show", "fine-detail"]);
    assert_eq!(outcome.status, "ok");
    assert_eq!(outcome.json["stage"], "S1");
    assert_eq!(outcome.json["data"]["view"]["id"], "fine-detail");
    assert!(outcome.json["data"].get("rows").is_none(), "详情不得产出结果行");

    let ops = outcome.json["data"]["operators"].as_array().expect("应展示算子链");
    assert_eq!(ops.len(), 4, "罚款明细应由 4 个静态算子构成");
    assert!(ops.iter().any(|o| o["type"] == "FoldLatest"));
    assert!(ops.iter().any(|o| o["type"] == "Join"));
    assert!(outcome.json["next_actions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a.as_str().unwrap().contains("views data fine-detail")));
}

#[test]
fn 当前数据命令返回改判撤销后的结果及充足上下文() {
    let outcome = run(&["views", "data", "current-verdict"]);
    assert_eq!(outcome.status, "ok");
    assert_eq!(outcome.exit_code, 0);
    assert_eq!(outcome.json["stage"], "S2");

    let gate = passed_codes(&outcome.json);
    for code in ["G1_VIEW_EXISTS", "G2_LAZY_INSPECT", "G3_OPERATOR_WHITELIST", "G4_OPERATOR_SEMANTICS", "G5_SOURCE_BOUND"] {
        assert!(gate.contains(&code), "应通过门禁 {}", code);
    }

    let columns = outcome.json["data"]["columns"].as_array().unwrap();
    let id_col = columns.iter().position(|c| c == "entity_id").unwrap();
    let verdict_col = columns.iter().position(|c| c == "verdict").unwrap();
    let rows = outcome.json["data"]["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 3, "L-3 已撤销，不出现在当前状态");
    let l1 = rows.iter().find(|r| r[id_col] == "L-1").unwrap();
    assert_eq!(l1[verdict_col], "无责", "L-1 改判后应为无责");

    assert_eq!(outcome.json["data"]["events"]["total"], 6, "应报告本次读取的事件总数");
    assert!(outcome.json["data"]["sources"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s == "判责引擎CDC"));
    assert!(outcome.json["next_actions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a.as_str().unwrap().contains("views trace current-verdict")));
    assert!(outcome.stdout.contains("3 行"), "人读摘要应给出行数");
}

#[test]
fn 轨迹命令与数据命令严格同源且每步输入输出完整() {
    let data = run(&["views", "data", "current-verdict"]);
    let trace = run(&["views", "trace", "current-verdict"]);

    assert_eq!(trace.status, "ok");
    assert_eq!(trace.json["data"]["result"]["rows"], data.json["data"]["rows"], "轨迹结果必须与数据严格同源");

    let nodes = trace.json["data"]["nodes"].as_array().unwrap();
    let kinds: Vec<&str> = nodes.iter().map(|n| n["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds.first(), Some(&"source"));
    assert!(kinds.contains(&"adapt"));
    assert!(kinds.contains(&"op"));
    assert_eq!(kinds.last(), Some(&"out"));

    let ops: Vec<_> = nodes.iter().filter(|n| n["kind"] == "op").collect();
    assert!(!ops.is_empty());
    for op in &ops {
        assert!(op["input"].is_object(), "每个算子节点应展示输入表");
        assert!(op["output"].is_object(), "每个算子节点应展示输出表");
    }
    assert!(trace.json["next_actions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a.as_str().unwrap().contains("--verbose")));
}

#[test]
fn 未知视图被门禁拒绝并列出全部候选与修复建议() {
    let outcome = run(&["views", "data", "no-such-view"]);
    assert_eq!(outcome.status, "denied");
    assert_eq!(outcome.exit_code, 2, "门禁拒绝应使用独立退出码");

    let d = &diagnostics(&outcome.json)[0];
    assert_eq!(d["code"], "G1_VIEW_EXISTS");
    assert_eq!(d["severity"], "error");
    assert!(d["rule"].as_str().unwrap().contains("已注册"));
    assert!(d["location"].as_str().unwrap().contains("no-such-view"));
    assert!(d["expected"].as_str().unwrap().contains("已注册视图"));
    assert!(d["actual"].as_str().unwrap().contains("no-such-view"));
    let hint = d["hint"].as_str().unwrap();
    assert!(hint.contains("current-verdict") && hint.contains("fine-detail"), "拒绝信息应列出候选视图");
    assert!(outcome.json["data"].is_null(), "门禁拒绝时不得产出业务数据");
    assert!(outcome.json["next_actions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a.as_str().unwrap().contains("views list")));
    assert!(outcome.stdout.contains("G1_VIEW_EXISTS") || outcome.stderr.contains("G1_VIEW_EXISTS"));
}

#[test]
fn S4写命令开放但内置资产受严格写门禁保护() {
    let outcome = run(&[
        "views", "create", "current-verdict",
        "--name", "覆盖内置",
        "--source", "判责引擎CDC",
        "--operators", r#"[{"type":"FoldLatest"}]"#,
    ]);
    assert_eq!(outcome.status, "denied");
    assert_eq!(outcome.exit_code, 2);
    assert_eq!(outcome.json["stage"], "S4");

    let d = &diagnostics(&outcome.json)[0];
    assert_eq!(d["code"], "G8_REGISTRY_WRITE");
    assert!(d["hint"].as_str().unwrap().contains("内置"), "应说明保护原因");
    assert!(outcome.json["data"].is_null());
    assert!(!outcome.json["next_actions"].as_array().unwrap().is_empty());
}

#[test]
fn 门禁体检对全部已注册视图严格通过() {
    let outcome = run(&["check"]);
    assert_eq!(outcome.status, "ok");
    assert_eq!(outcome.json["stage"], "S3");
    let gate = passed_codes(&outcome.json);
    for code in ["G3_OPERATOR_WHITELIST", "G4_OPERATOR_SEMANTICS", "G5_SOURCE_BOUND"] {
        assert!(gate.contains(&code), "体检应覆盖门禁 {}", code);
    }

    let results = outcome.json["data"]["results"].as_array().unwrap();
    assert_eq!(results.len(), 4);
    for item in results {
        assert_eq!(item["passed"], true, "视图 {} 应通过门禁", item["view_id"]);
        assert!(item["operator_count"].as_u64().unwrap() > 0);
        assert!(item["source_count"].as_u64().unwrap() > 0);
        assert!(!item["gate"]["passed"].as_array().unwrap().is_empty());
    }
    assert!(outcome.stdout.contains("4"), "摘要应给出体检视图数");
}

#[test]
fn doctor校验所有视图数据与轨迹结果一致() {
    let outcome = run(&["doctor"]);
    assert_eq!(outcome.status, "ok");
    assert!(passed_codes(&outcome.json).contains(&"G6_RESULT_CONSISTENCY"));

    let checks = outcome.json["data"]["consistency"].as_array().unwrap();
    assert_eq!(checks.len(), 4);
    for item in checks {
        assert_eq!(item["matched"], true, "视图 {} 数据与轨迹不一致", item["view_id"]);
        assert_eq!(item["data_rows"], item["trace_rows"]);
    }
}

#[test]
fn 非法视图定义被严格门禁拦截并指出位置与修复建议() {
    let report = |ops: Vec<Operator>| -> Value {
        inspect_view("实验视图", "判责引擎CDC", &ops)
    };

    let empty = report(vec![]);
    assert_eq!(empty["passed"], false);
    assert_eq!(empty["diagnostics"][0]["code"], "G3_OPERATOR_WHITELIST");
    assert!(empty["diagnostics"][0]["hint"].as_str().unwrap().contains("算子"));

    let join_first = report(vec![Operator::Join {
        right_source: "订单CDC".into(),
        entity_field: "entity_id".into(),
    }]);
    assert_eq!(join_first["passed"], false);
    assert_eq!(join_first["diagnostics"][0]["code"], "G4_OPERATOR_SEMANTICS");
    assert!(join_first["diagnostics"][0]["location"].as_str().unwrap().contains("operators[0]"));

    let after_terminal = report(vec![
        Operator::WindowAgg { window_sec: 3600, metric: "判责量".into() },
        Operator::Filter { field: "verdict".into(), equals: "有责".into() },
    ]);
    assert_eq!(after_terminal["diagnostics"][0]["code"], "G4_OPERATOR_SEMANTICS");

    let zero_window = report(vec![Operator::WindowAgg { window_sec: 0, metric: "判责量".into() }]);
    assert_eq!(zero_window["diagnostics"][0]["code"], "G4_OPERATOR_SEMANTICS");

    let same_source = report(vec![Operator::Compare {
        source_a: "判责引擎CDC".into(),
        source_b: "判责引擎CDC".into(),
        field: "verdict".into(),
    }]);
    assert_eq!(same_source["diagnostics"][0]["code"], "G4_OPERATOR_SEMANTICS");

    let unknown_source = report(vec![
        Operator::FoldLatest,
        Operator::Join { right_source: "不存在的源".into(), entity_field: "entity_id".into() },
    ]);
    assert_eq!(unknown_source["diagnostics"][0]["code"], "G5_SOURCE_BOUND");
    let hint = unknown_source["diagnostics"][0]["hint"].as_str().unwrap();
    assert!(hint.contains("判责引擎CDC") && hint.contains("订单CDC"), "应告知已注册来源");

    for report in [&empty, &join_first, &after_terminal, &zero_window, &same_source, &unknown_source] {
        let d = &report["diagnostics"][0];
        for field in ["code", "severity", "rule", "location", "expected", "actual", "hint"] {
            assert!(!d[field].as_str().unwrap_or("").is_empty(), "诊断必须包含 {}", field);
        }
    }

    let valid = report(vec![
        Operator::FoldLatest,
        Operator::Filter { field: "verdict".into(), equals: "有责".into() },
    ]);
    assert_eq!(valid["passed"], true);
    assert!(valid["diagnostics"].as_array().unwrap().is_empty());
}

#[test]
fn 信息按摘要详情JSON渐进展开() {
    let brief = run(&["views", "trace", "current-verdict"]);
    let verbose = run(&["views", "trace", "current-verdict", "--verbose"]);
    assert_eq!(brief.status, "ok");
    assert_eq!(verbose.status, "ok");
    assert!(!brief.stdout.contains("verdict=无责"), "默认摘要不展开每步数据行");
    assert!(verbose.stdout.contains("verdict=无责"), "verbose 应展开每步输入输出表");
    assert!(verbose.stdout.contains("FoldLatest"), "verbose 应展示算子节点");

    let json_out = run(&["views", "data", "current-verdict", "--json"]);
    let parsed: Value = serde_json::from_str(&json_out.stdout).expect("--json 应输出合法 JSON");
    for field in ["schema_version", "command", "stage", "status", "gate", "data", "diagnostics", "next_actions"] {
        assert!(!parsed[field].is_null(), "JSON 信封必须包含 {}", field);
    }
    assert_eq!(parsed["command"], "views data current-verdict");
}

#[test]
fn 用法错误返回可用命令与示例() {
    let empty = run(&[]);
    assert_eq!(empty.exit_code, 64);
    assert_eq!(empty.status, "error");
    assert!(empty.stdout.contains("views list") || empty.stderr.contains("views list"));
    assert!(empty.stdout.contains("check") || empty.stderr.contains("check"));

    let missing_id = run(&["views", "data"]);
    assert_eq!(missing_id.exit_code, 64);
    let text = format!("{}{}", missing_id.stdout, missing_id.stderr);
    assert!(text.contains("current-verdict"), "应给出可用视图示例");

    let unknown = run(&["frobnicate"]);
    assert_eq!(unknown.exit_code, 64);
    let text = format!("{}{}", unknown.stdout, unknown.stderr);
    assert!(text.contains("frobnicate"));
    assert!(text.contains("doctor"));
}
