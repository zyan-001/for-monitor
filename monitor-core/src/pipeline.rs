//! 端到端业务链路（AC-M5-1）：
//! 判责结果改判 → 调度器检测到变化 → 唤醒规则组 → 视图折叠 → 判定器评估 → 结果记录。

use crate::adapter::TableAdapter;
use crate::evaluator::{record_evaluations, Evaluator, ResultRecord};
use crate::scheduler::{Scheduler, SubscriptionTable};
use crate::view::View;

pub struct Pipeline<'a> {
    pub scheduler: Scheduler,
    pub subscriptions: SubscriptionTable,
    pub view: View,
    pub evaluator: &'a dyn Evaluator,
}

impl<'a> Pipeline<'a> {
    pub fn run_once(
        &self,
        adapter: &mut TableAdapter,
        now: u64,
    ) -> Vec<ResultRecord> {
        let source = adapter.source_name().to_string();
        let events = adapter.poll();
        let changed_sources = if events.is_empty() {
            Vec::new()
        } else {
            vec![source]
        };

        let eval_events = self.scheduler.tick(
            &self.subscriptions,
            &changed_sources,
            &events,
            now.saturating_sub(self.scheduler.interval_sec),
            now,
        );
        if eval_events.is_empty() {
            return Vec::new();
        }

        let rows = self.view.evaluate(&events, now);
        let mut records = Vec::new();
        for eval_event in eval_events {
            records.extend(record_evaluations(
                &eval_event.group,
                &format!("{}-{}", eval_event.window_start, eval_event.window_end),
                &rows,
                self.evaluator,
                now,
            ));
        }
        records
    }
}
