#![allow(non_snake_case)]
//! M4 业务功能测试：判定器、Arrow IPC 与结果记录（AC-M4-1..4）。

use monitor_core::evaluator::{
    decode_arrow_ipc, encode_arrow_ipc, record_evaluations, run_python_worker, Evaluator, Verdict,
};
use monitor_core::Row;
use std::collections::BTreeMap;

struct CountThresholdEvaluator {
    field: &'static str,
    threshold: f64,
}

impl Evaluator for CountThresholdEvaluator {
    fn evaluate(&self, rows: &[Row]) -> Result<Verdict, String> {
        let value: f64 = rows
            .first()
            .and_then(|r| r.get(self.field))
            .and_then(|v| v.parse().ok())
            .unwrap_or(0.0);
        let hit = value > self.threshold;
        Ok(Verdict {
            hit,
            reason: if hit { "超过阈值".into() } else { "未超过阈值".into() },
            evidence: rows.iter().map(|r| format!("{:?}", r)).collect(),
        })
    }
}

fn rows_with_count(count: &str) -> Vec<Row> {
    let mut row = BTreeMap::new();
    row.insert("count".into(), count.into());
    vec![row]
}

#[test]
fn ac_m4_1_每次评估无条件落结果记录_命中与否都记() {
    let evaluator = CountThresholdEvaluator { field: "count", threshold: 10.0 };
    let hit = record_evaluations("判责量告警", "0-60", &rows_with_count("20"), &evaluator, 60);
    let miss = record_evaluations("判责量告警", "0-60", &rows_with_count("3"), &evaluator, 60);

    assert_eq!(hit.len(), 1);
    assert_eq!(miss.len(), 1, "未命中也必须落一条结果记录");
    assert!(hit[0].verdict.hit);
    assert!(!miss[0].verdict.hit);
    assert_eq!(hit[0].rule, "判责量告警");
    assert_eq!(miss[0].window, "0-60");
    assert!(hit[0].verdict.evidence.len() >= 1, "结果记录应携带证据");
}

#[test]
fn ac_m4_2_同一事件流重复评估一致_改判后结论如实更新() {
    let evaluator = CountThresholdEvaluator { field: "count", threshold: 10.0 };
    let first = record_evaluations("判责量告警", "0-60", &rows_with_count("20"), &evaluator, 60);
    let repeat = record_evaluations("判责量告警", "0-60", &rows_with_count("20"), &evaluator, 60);
    assert_eq!(first[0].verdict, repeat[0].verdict, "无状态快照重算应得到一致结论");

    let after_rejudge = record_evaluations("判责量告警", "0-60", &rows_with_count("5"), &evaluator, 120);
    assert_ne!(first[0].verdict.hit, after_rejudge[0].verdict.hit, "改判后结论应如实翻转");
}

#[test]
fn ac_m4_3_判定器异常时宿主不受影响且记录失败() {
    let script = "import sys; sys.exit(1)";
    let result = run_python_worker(script, &rows_with_count("20"), 3000);
    assert!(result.is_err(), "判定器异常应返回错误而不是影响宿主");
    assert!(!result.unwrap_err().is_empty());
}

#[test]
fn ac_m4_3b_判定器超时时宿主不受影响() {
    let script = "import time; time.sleep(10)";
    let result = run_python_worker(script, &rows_with_count("20"), 300);
    assert!(result.is_err(), "判定器超时应返回错误而不是无限等待");
}

#[test]
fn ac_m4_4_结果集经ArrowIPC编解码后等价() {
    let mut row1 = BTreeMap::new();
    row1.insert("entity_id".into(), "L-1".into());
    row1.insert("verdict".into(), "有责".into());
    let mut row2 = BTreeMap::new();
    row2.insert("entity_id".into(), "L-2".into());
    row2.insert("verdict".into(), "无责".into());
    let rows = vec![row1, row2];

    let bytes = encode_arrow_ipc(&rows).expect("应能编码为 Arrow IPC");
    assert!(!bytes.is_empty());
    let decoded = decode_arrow_ipc(&bytes).expect("应能解码回结果集");

    assert_eq!(decoded, rows, "编解码后结果集应等价");
}
