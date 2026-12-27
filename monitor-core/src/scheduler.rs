//! 调度器与订阅表（D5 / D6 / D11）：
//! 周期可配置；有变化才派发；订阅关系由依赖图自动解析；组间不依赖。

use crate::event::ChangeEvent;
use std::collections::{BTreeMap, BTreeSet};

/// 规则组：按监控主题划分，承担执行隔离 + 订阅路由 + 权限边界。
#[derive(Debug, Clone, PartialEq)]
pub struct RuleGroup {
    pub name: String,
    pub view_names: Vec<String>,
}

/// 视图 → 数据源 的依赖声明（供订阅表自动解析）。
pub type ViewDependencies = BTreeMap<String, BTreeSet<String>>;

/// 订阅表：数据源 → 关心它的规则组。
pub type SubscriptionTable = BTreeMap<String, BTreeSet<String>>;

/// 一次评估事件（D5：「数据变化可用」，而非「视图就绪」）。
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluationEvent {
    pub source: String,
    pub group: String,
    pub changed_entity_count: usize,
    pub window_start: u64,
    pub window_end: u64,
}

/// 中心调度器（周期可配置）。
#[derive(Debug, Clone)]
pub struct Scheduler {
    pub interval_sec: u64,
}

impl Scheduler {
    pub fn new(interval_sec: u64) -> Self {
        Self { interval_sec }
    }

    /// 一个调度周期：仅当本周期有变化时派发评估事件。
    pub fn tick(
        &self,
        subscriptions: &SubscriptionTable,
        changed_sources: &[String],
        events: &[ChangeEvent],
        window_start: u64,
        window_end: u64,
    ) -> Vec<EvaluationEvent> {
        let mut fired = Vec::new();
        let mut dispatched_groups = BTreeSet::new();
        let sources: BTreeSet<&str> = changed_sources.iter().map(String::as_str).collect();

        for source in sources {
            let Some(groups) = subscriptions.get(source) else {
                continue;
            };
            let matched: Vec<&ChangeEvent> = events.iter().filter(|e| e.source == source).collect();
            let relevant: Vec<&ChangeEvent> = if matched.is_empty() {
                events.iter().collect()
            } else {
                matched
            };
            let changed_entity_count = relevant
                .iter()
                .map(|e| e.entity_id.as_str())
                .collect::<BTreeSet<_>>()
                .len();

            for group in groups {
                // 同一调度周期内，一个规则组无论有多少个依赖来源变化，只派发一次评估：
                // 无状态重算会读取该组视图的全部依赖来源最新状态，重复派发只会重复落结果记录。
                if !dispatched_groups.insert(group.clone()) {
                    continue;
                }
                fired.push(EvaluationEvent {
                    source: source.to_string(),
                    group: group.clone(),
                    changed_entity_count,
                    window_start,
                    window_end,
                });
            }
        }
        fired
    }
}

/// 由「规则组 → 视图 → 数据源」依赖图自动解析订阅表（不手写）。
pub fn resolve_subscriptions(
    groups: &[RuleGroup],
    view_deps: &ViewDependencies,
) -> SubscriptionTable {
    let mut subscriptions = SubscriptionTable::new();
    for group in groups {
        for view_name in &group.view_names {
            if let Some(sources) = view_deps.get(view_name) {
                for source in sources {
                    subscriptions
                        .entry(source.clone())
                        .or_default()
                        .insert(group.name.clone());
                }
            }
        }
    }
    subscriptions
}
