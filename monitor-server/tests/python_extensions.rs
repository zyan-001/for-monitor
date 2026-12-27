#![allow(non_snake_case)]
//! Python 双扩展点业务功能测试（D15）：
//! adapter 高自由度定制、判定器高自由度定制、统一事件契约、进程隔离与双协议等价。

use monitor_core::event::EventType;
use monitor_core::view::{Operator, View};
use monitor_server::acl::{events_from_json, rows_to_payload, verdict_from_json, Protocol};
use monitor_server::python::{
    check, registered, run_adapter, run_evaluator, ExtensionKind, ExtensionSpec, ScriptSource,
};
use monitor_core::Row;

fn inline(name: &'static str, kind: ExtensionKind, script: &'static str, timeout_ms: u64) -> ExtensionSpec {
    ExtensionSpec {
        name: name.to_string(),
        kind,
        script: ScriptSource::Inline(script.to_string()),
        timeout_ms,
        protocol: Protocol::Json,
    }
}

const LOG_ADAPTER: &str = r#"
import json, sys
ctx = json.loads(sys.stdin.read() or "{}")
raw = ctx.get("raw_logs") or [
    "L-1|create|有责|100",
    "L-1|update|无责|200",
    "L-3|create|有责|120",
    "L-3|delete||250",
    "L-4|create|有责|300",
]
out = []
seqs = {}
for line in raw:
    entity_id, action, verdict, ts = line.split("|")
    seqs[entity_id] = seqs.get(entity_id, 0) + 1
    evt = {
        "entity": "判责结果",
        "entity_id": entity_id,
        "event_type": action,
        "event_time": int(ts),
        "source": ctx.get("source", "判责引擎日志"),
        "seq": seqs[entity_id],
    }
    if action != "delete":
        evt["after"] = {"verdict": verdict}
    out.append(evt)
print(json.dumps(out, ensure_ascii=False))
"#;

const BUSINESS_EVALUATOR: &str = r#"
import json, sys
rows = json.loads(sys.stdin.read() or "[]")
guilty = [r.get("entity_id", "") for r in rows if r.get("verdict") == "有责"]
print(json.dumps({
    "hit": len(guilty) > 0,
    "reason": "发现 %d 条有责判责" % len(guilty),
    "evidence": guilty,
}, ensure_ascii=False))
"#;

#[test]
fn python_adapter能按自定义清洗逻辑产出统一变更事件() {
    let spec = inline("日志清洗", ExtensionKind::Adapter, LOG_ADAPTER, 5000);
    let events = run_adapter(&spec, r#"{"source":"判责引擎日志"}"#)
        .expect("Python adapter 应能产出统一变更事件");

    assert_eq!(events.len(), 5, "应按日志行数产出 5 条事件");
    assert_eq!(events[0].entity_id, "L-1");
    assert_eq!(events[0].event_type, EventType::Create);
    assert_eq!(events[0].seq, 1);
    assert_eq!(events[0].event_time, 100);
    assert_eq!(events[0].source, "判责引擎日志");

    let l1_update = events.iter().find(|e| e.entity_id == "L-1" && e.seq == 2).unwrap();
    assert_eq!(l1_update.event_type, EventType::Update);
    assert_eq!(l1_update.after.as_ref().unwrap().get("verdict").map(String::as_str), Some("无责"));

    let l3_delete = events.iter().find(|e| e.entity_id == "L-3" && e.event_type == EventType::Delete).unwrap();
    assert!(l3_delete.after.is_none(), "Delete 不应携带 after");
}

#[test]
fn python_adapter产出的事件能直接驱动静态算子链与执行轨迹() {
    let spec = inline("日志清洗", ExtensionKind::Adapter, LOG_ADAPTER, 5000);
    let events = run_adapter(&spec, "{}").expect("adapter 应成功");
    let view = View::new("当前判责状态", "判责结果", vec![Operator::FoldLatest]);
    let trace = view.evaluate_with_trace(&events, 3600);

    let table = monitor_core::trace::TraceTable::from_rows(&trace.result);
    assert_eq!(table.columns.len() > 0, true, "应产出稳定列顺序");
    assert_eq!(trace.result.len(), 2, "L-3 已撤销，剩余 L-1 / L-4 共 2 条当前状态");
    let l1 = trace.result.iter().find(|r| r.get("entity_id").map(String::as_str) == Some("L-1")).unwrap();
    assert_eq!(l1.get("verdict").map(String::as_str), Some("无责"), "L-1 改判后应为无责");
    let l4 = trace.result.iter().find(|r| r.get("entity_id").map(String::as_str) == Some("L-4")).unwrap();
    assert_eq!(l4.get("verdict").map(String::as_str), Some("有责"));
    assert!(trace.result.iter().all(|r| r.get("entity_id").map(String::as_str) != Some("L-3")));
    assert!(!trace.nodes.is_empty() && !trace.edges.is_empty(), "应产出真实轨迹");
}

#[test]
fn python_adapter输出缺失必填字段时被拒绝并指出具体下标与字段() {
    let bad = inline("坏输出", ExtensionKind::Adapter,
        r#"import json; print(json.dumps([{"entity_id":"L-1","event_type":"create","event_time":1,"source":"S"}]))"#, 5000);
    let err = run_adapter(&bad, "{}").expect_err("缺少 seq 必须被门禁拒绝");
    assert_eq!(err.code, "PY_BAD_PAYLOAD");
    assert!(err.message.contains("seq"), "诊断必须指出缺失字段 seq：{}", err.message);
    assert!(err.message.contains("events[0]"), "诊断必须指出具体事件下标：{}", err.message);
}

#[test]
fn python_adapter死循环被超时隔离且给出充足诊断() {
    let spec = inline("死循环", ExtensionKind::Adapter, "import time; time.sleep(10)", 300);
    let err = run_adapter(&spec, "{}").expect_err("超时必须被隔离");
    assert_eq!(err.code, "PY_TIMEOUT");
    assert!(err.elapsed_ms < 3000, "超时后应及时终止进程");
    assert!(!err.message.is_empty());
}

#[test]
fn python_adapter异常退出返回stderr诊断() {
    let spec = inline("崩溃", ExtensionKind::Adapter,
        "import sys; sys.stderr.write('custom failure'); sys.exit(2)", 5000);
    let err = run_adapter(&spec, "{}").expect_err("非零退出必须失败");
    assert_eq!(err.code, "PY_EXIT_NONZERO");
    assert!(err.stderr.contains("custom failure"), "应带回 stderr 供诊断");
}

#[test]
fn python判定器能按高自由度业务规则输出verdict与证据() {
    let spec = inline("业务判定", ExtensionKind::Evaluator, BUSINESS_EVALUATOR, 5000);
    let mut r1 = Row::new();
    r1.insert("entity_id".into(), "L-1".into());
    r1.insert("verdict".into(), "无责".into());
    let mut r2 = Row::new();
    r2.insert("entity_id".into(), "L-4".into());
    r2.insert("verdict".into(), "有责".into());

    let verdict = run_evaluator(&spec, &[r1, r2]).expect("判定器应成功");
    assert!(verdict.hit, "存在有责判责时应命中");
    assert!(verdict.reason.contains("1 条有责判责"));
    assert_eq!(verdict.evidence, vec!["L-4".to_string()]);
}

#[test]
fn python判定器同样受进程超时隔离保护() {
    let spec = inline("判定超时", ExtensionKind::Evaluator, "import time; time.sleep(10)", 300);
    let rows = vec![Row::new()];
    let err = run_evaluator(&spec, &rows).expect_err("判定器超时必须被隔离");
    assert_eq!(err.code, "PY_TIMEOUT");
    assert!(err.elapsed_ms < 3000);
}

#[test]
fn 结果集在json与arrow_ipc双协议下等价() {
    let mut r1 = Row::new();
    r1.insert("entity_id".into(), "L-1".into());
    r1.insert("verdict".into(), "无责".into());
    let mut r2 = Row::new();
    r2.insert("entity_id".into(), "L-4".into());
    r2.insert("verdict".into(), "有责".into());
    let rows = vec![r1, r2];

    let json_bytes = rows_to_payload(&rows, Protocol::Json).expect("json 编码应成功");
    let ipc_bytes = rows_to_payload(&rows, Protocol::ArrowIpc).expect("Arrow IPC 编码应成功");
    let json_rows: Vec<Row> = serde_json::from_slice(&json_bytes).unwrap();
    let ipc_rows = monitor_core::evaluator::decode_arrow_ipc(&ipc_bytes).expect("Arrow IPC 应可解码");
    assert_eq!(json_rows, rows);
    assert_eq!(ipc_rows, rows, "双协议结果集必须严格等价");
}

#[test]
fn 已注册Python扩展点可通过契约体检且判定器输出可解析() {
    let specs = registered();
    assert!(specs.len() >= 2, "应至少注册 1 个 adapter 与 1 个判定器");
    assert!(specs.iter().any(|s| s.kind == ExtensionKind::Adapter));
    assert!(specs.iter().any(|s| s.kind == ExtensionKind::Evaluator));
    for spec in &specs {
        let report = check(spec).expect("内置扩展点应通过契约体检");
        assert!(report.ok, "扩展点 {} 体检失败：{}", spec.name, report.detail);
    }

    let verdict = verdict_from_json(r#"{"hit":true,"reason":"命中","evidence":["L-4"]}"#).unwrap();
    assert!(verdict.hit);
    assert_eq!(verdict.evidence, vec!["L-4".to_string()]);

    let events = events_from_json(r#"[{"entity_id":"L-1","event_type":"UPDATE","event_time":200,"seq":2,"source":"S","after":{"verdict":"无责"}}]"#).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_type, EventType::Update);
}
