#![allow(non_snake_case)]
//! M5 业务功能测试：端到端判责监控场景（AC-M5-1）。

use monitor_core::adapter::{InMemoryTable, TableAdapter};
use monitor_core::evaluator::{Evaluator, Verdict};
use monitor_core::pipeline::Pipeline;
use monitor_core::scheduler::{resolve_subscriptions, RuleGroup, Scheduler, ViewDependencies};
use monitor_core::view::{Operator, View};
use monitor_core::Row;
use std::collections::{BTreeMap, BTreeSet};

struct VerdictEvaluator;

impl Evaluator for VerdictEvaluator {
    fn evaluate(&self, rows: &[Row]) -> Result<Verdict, String> {
        let all_guilty = !rows.is_empty() && rows.iter().all(|r| r.get("verdict").map(String::as_str) == Some("有责"));
        Ok(Verdict {
            hit: all_guilty,
            reason: if all_guilty { "存在有责判责".into() } else { "无有责判责".into() },
            evidence: rows.iter().map(|r| format!("{:?}", r)).collect(),
        })
    }
}

#[test]
fn ac_m5_1_判责改判后全链路结果记录如实反映新结论() {
    // 1. 业务事实：责任单 L-1 初判「有责」，随后被改判「无责」。
    let mut table = InMemoryTable::new("判责结果", true);
    table.create("L-1", BTreeMap::from([("verdict".into(), "有责".into())]), 1000);
    table.update("L-1", BTreeMap::from([("verdict".into(), "无责".into())]), 2000);
    let mut adapter = TableAdapter::new(table);

    // 2. 依赖图自动解析订阅表。
    let groups = vec![RuleGroup {
        name: "判责引擎监控组".into(),
        view_names: vec!["当前判责状态".into()],
    }];
    let mut view_deps = ViewDependencies::new();
    view_deps.insert("当前判责状态".into(), BTreeSet::from(["判责结果".into()]));
    let subs = resolve_subscriptions(&groups, &view_deps);

    // 3. 视图与流水线。
    let view = View::new("当前判责状态", "判责结果", vec![Operator::FoldLatest]);
    let evaluator = VerdictEvaluator;
    let pipeline = Pipeline {
        scheduler: Scheduler::new(60),
        subscriptions: subs,
        view,
        evaluator: &evaluator,
    };

    // 4. 一次调度周期：改判事件 → 唤醒规则组 → 折叠 → 判定 → 结果记录。
    let records = pipeline.run_once(&mut adapter, 3000);

    assert_eq!(records.len(), 1, "应产出一条结果记录");
    assert!(!records[0].verdict.hit, "改判为无责后，命中状态应如实翻转");
    assert_eq!(records[0].rule, "判责引擎监控组");
}
