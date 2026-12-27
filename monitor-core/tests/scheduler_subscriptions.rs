#![allow(non_snake_case)]
//! M3 业务功能测试：调度器与订阅表（AC-M3-1..4）。

use monitor_core::event::{ChangeEvent, EventType, Payload};
use monitor_core::scheduler::{resolve_subscriptions, RuleGroup, Scheduler, ViewDependencies};
use std::collections::{BTreeMap, BTreeSet};

fn change(source: &str, entity_id: &str, event_time: u64) -> ChangeEvent {
    let mut after = Payload::new();
    after.insert("verdict".into(), "有责".into());
    ChangeEvent {
        entity: "判责结果".into(),
        entity_id: entity_id.into(),
        event_type: EventType::Create,
        before: None,
        after: Some(after),
        event_time,
        source: source.into(),
        seq: 1,
    }
}

fn sample_graph() -> (Vec<RuleGroup>, ViewDependencies, monitor_core::scheduler::SubscriptionTable) {
    let groups = vec![
        RuleGroup { name: "判责引擎监控组".into(), view_names: vec!["判责趋势".into()] },
        RuleGroup { name: "罚款监控组".into(), view_names: vec!["罚款明细".into()] },
    ];
    let mut views = ViewDependencies::new();
    views.insert("判责趋势".into(), BTreeSet::from(["判责事件表".into()]));
    views.insert("罚款明细".into(), BTreeSet::from(["罚款表".into()]));
    let subs = resolve_subscriptions(&groups, &views);
    (groups, views, subs)
}

#[test]
fn ac_m3_1_有变更时派发评估事件_无变化时不派发() {
    let (_, _, subs) = sample_graph();
    let scheduler = Scheduler::new(60);
    let changed = vec!["判责事件表".to_string()];
    let events = vec![change("判责事件表", "L-1", 100)];

    let fired = scheduler.tick(&subs, &changed, &events, 0, 60);
    assert_eq!(fired.len(), 1, "有变化时派发一次评估事件");
    assert_eq!(fired[0].group, "判责引擎监控组");

    let idle = scheduler.tick(&subs, &[], &events, 60, 120);
    assert!(idle.is_empty(), "无变化时不派发评估事件");
}

#[test]
fn ac_m3_2_订阅关系由依赖图自动解析_无需手写映射() {
    let (_, _, subs) = sample_graph();
    assert_eq!(
        subs.get("判责事件表"),
        Some(&BTreeSet::from(["判责引擎监控组".to_string()]))
    );
    assert_eq!(
        subs.get("罚款表"),
        Some(&BTreeSet::from(["罚款监控组".to_string()]))
    );
}

#[test]
fn ac_m3_3_数据源变化时只唤醒依赖该源的规则组() {
    let (_, _, subs) = sample_graph();
    let scheduler = Scheduler::new(60);
    let changed = vec!["判责事件表".to_string()];
    let events = vec![change("判责事件表", "L-1", 100)];

    let fired = scheduler.tick(&subs, &changed, &events, 0, 60);
    let groups: Vec<&str> = fired.iter().map(|e| e.group.as_str()).collect();
    assert_eq!(groups, vec!["判责引擎监控组"]);
    assert!(!groups.contains(&"罚款监控组"), "无关组不应被唤醒");
}

#[test]
fn ac_m3_5_同周期多个依赖来源同时变化只唤醒该组一次() {
    let groups = vec![
        RuleGroup { name: "对账组".into(), view_names: vec!["对账视图".into()] },
    ];
    let mut views = ViewDependencies::new();
    views.insert("对账视图".into(), BTreeSet::from(["判责事件表".into(), "罚款表".into()]));
    let subs = resolve_subscriptions(&groups, &views);
    let scheduler = Scheduler::new(60);
    let events = vec![
        change("判责事件表", "L-1", 100),
        change("罚款表", "L-1", 110),
    ];

    let fired = scheduler.tick(&subs, &["判责事件表".into(), "罚款表".into()], &events, 0, 60);
    assert_eq!(fired.len(), 1, "同周期同组只派发一次评估，避免重复落结果记录");
    assert_eq!(fired[0].group, "对账组");
}

#[test]
fn ac_m3_4_规则组之间互不依赖_一组变化不触发另一组() {
    let mut groups = vec![
        RuleGroup { name: "组内A".into(), view_names: vec!["视图A".into()] },
        RuleGroup { name: "组内B".into(), view_names: vec!["视图B".into()] },
    ];
    groups[0].view_names.push("组内B".into()); // 组 A 引用了组 B 的视图名，但不应产生跨组触发
    let mut views = BTreeMap::new();
    views.insert("视图A".into(), BTreeSet::from(["源A".into()]));
    views.insert("视图B".into(), BTreeSet::from(["源B".into()]));
    let subs = resolve_subscriptions(&groups, &views);
    let scheduler = Scheduler::new(60);

    let fired = scheduler.tick(&subs, &["源A".to_string()], &[change("源A", "L-1", 100)], 0, 60);
    let targets: Vec<&str> = fired.iter().map(|e| e.group.as_str()).collect();
    assert_eq!(targets, vec!["组内A"], "源 A 变化只应触发组内 A，不应触发组内 B");
}
