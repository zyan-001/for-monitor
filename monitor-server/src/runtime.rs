//! 深模块：adapters → 视图 → 规则 的定时流水线与结果记录落地（D5 / D6 / D8 / D9 / D11）。
//!
//! 对外暴露 `run_once_for_view` / `tick_once` / `execute_once` / `config` /
//! `update_config` / `tick_records` / `start_periodic`：
//! 隐藏来源采集、模板插件执行、依赖图解析、订阅表自动推导、无状态重算、
//! 规则判定、结果记录无条件落盘、执行记录、审计日志与异常/命中告警的全部复杂度。

use crate::{audit, catalog, plugins, registry};
use monitor_core::event::ChangeEvent;
use monitor_core::evaluator::{ResultRecord, Verdict};
use monitor_core::scheduler::{resolve_subscriptions, RuleGroup, Scheduler, ViewDependencies};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

/// 串行化 tick 执行，避免定时线程与手动执行并发写注册表。
static TICK_LOCK: Mutex<()> = Mutex::new(());

/// 默认规则名（python_plugins/register.json 中登记）。
pub const DEFAULT_EVALUATOR: &str = "verdict-evaluator";

/// 定时运行配置。
#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    pub interval_sec: u64,
    pub evaluator: String,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            interval_sec: 60,
            evaluator: DEFAULT_EVALUATOR.into(),
        }
    }
}

/// 一次定时 tick 的业务报告。
#[derive(Debug, Clone)]
pub struct TickReport {
    pub changed_sources: Vec<String>,
    pub fired_groups: Vec<String>,
    pub results: Vec<ResultRecord>,
}

/// 结果记录 → 持久化 JSON（结果记录是一等公民，命中与否都记）。
pub fn record_to_json(record: &ResultRecord) -> serde_json::Value {
    json!({
        "rule": record.rule,
        "window": record.window,
        "verdict": {
            "hit": record.verdict.hit,
            "reason": record.verdict.reason,
            "evidence": record.verdict.evidence,
        },
        "event_time": record.event_time,
        "failed": record.failed,
    })
}

fn persist_result(record: &ResultRecord) -> Result<(), String> {
    let mut reg = registry::load()?;
    reg.append_result(record_to_json(record));
    registry::save(&reg)
}

/// 采集已加载 adapter，同时写审计日志与异常告警。
fn collect_loaded_adapters() -> BTreeMap<String, Vec<ChangeEvent>> {
    let mut snapshot = BTreeMap::new();
    for entry in plugins::adapters().into_iter().filter(|e| e.loaded) {
        let context = json!({ "source": entry.source }).to_string();
        match plugins::run_adapter(&entry, &context) {
            Ok(events) => {
                let _ = audit::record("adapter.collect", &entry.name, &format!("{} 条变更事件", events.len()));
                if !entry.source.trim().is_empty() {
                    snapshot.insert(entry.source.clone(), events);
                }
            }
            Err(err) => {
                let _ = audit::record("adapter.collect", &entry.name, &err);
                let _ = audit::alert(&entry.name, &format!("采集异常：{}", err));
            }
        }
    }
    snapshot
}

/// 依据规则评估视图并落结果记录、审计与告警（命中或异常都告警）。
fn evaluate_rule_for_view(
    rule: &plugins::PluginEntry,
    view_id: &str,
    rows: &[monitor_core::Row],
    now: u64,
    window: &str,
) -> ResultRecord {
    let input = format!("{} / {} 行", view_id, rows.len());
    match plugins::run_rule(rule, rows) {
        Ok(verdict) => {
            let _ = audit::record("rule.eval", &input, &format!("hit={} {}", verdict.hit, verdict.reason));
            if verdict.hit || verdict.reason.contains("PY_") {
                let _ = audit::alert(&rule.name, &verdict.reason);
            }
            ResultRecord {
                rule: view_id.to_string(),
                window: window.to_string(),
                verdict,
                event_time: now,
                failed: false,
            }
        }
        Err(err) => {
            let _ = audit::record("rule.eval", &input, &err);
            let _ = audit::alert(&rule.name, &format!("执行异常：{}", err));
            ResultRecord {
                rule: view_id.to_string(),
                window: window.to_string(),
                verdict: Verdict { hit: false, reason: err, evidence: vec![] },
                event_time: now,
                failed: true,
            }
        }
    }
}

/// 对单个视图执行无状态快照重算并落一条结果记录（D8 / D9）。
/// 规则异常或缺失时宿主不受影响，记录为 failed 并产生异常告警。
pub fn run_once_for_view(view_id: &str, evaluator_name: &str, now: u64) -> Result<ResultRecord, String> {
    let spec = catalog::all().into_iter().find(|s| s.id == view_id)
        .ok_or_else(|| format!("未找到视图 {}", view_id))?;
    let events = catalog::events_for(view_id)
        .ok_or_else(|| format!("视图 {} 的来源暂不可用", view_id))?;
    let rows = spec.view.evaluate(&events, now);
    let window = format!("0-{}", now);
    let record = match plugins::find(plugins::PluginKind::Rule, evaluator_name) {
        Some(rule) => evaluate_rule_for_view(&rule, view_id, &rows, now, &window),
        None => {
            let reason = format!("规则 {} 未登记", evaluator_name);
            let _ = audit::record("rule.eval", view_id, &reason);
            let _ = audit::alert(evaluator_name, &reason);
            ResultRecord {
                rule: view_id.to_string(),
                window,
                verdict: Verdict { hit: false, reason: reason.clone(), evidence: vec![] },
                event_time: now,
                failed: true,
            }
        }
    };
    persist_result(&record)?;
    Ok(record)
}

/// 一个调度周期：采集已加载 adapter → 依赖图解析 → 唤醒已加载规则 → 视图求值 → 判定 → 落盘。
pub fn tick_once(config: &RuntimeConfig, now: u64) -> Result<TickReport, String> {
    let mut snapshot = collect_loaded_adapters();
    let mut names = catalog::source_names();
    for source in snapshot.keys() {
        names.remove(source);
    }
    snapshot.extend(catalog::collect_sources(&names));

    let changed_sources: Vec<String> = snapshot
        .iter()
        .filter(|(_, events)| !events.is_empty())
        .map(|(name, _)| name.clone())
        .collect();

    let specs = catalog::all();
    let loaded_rules: Vec<plugins::PluginEntry> = plugins::rules()
        .into_iter()
        .filter(|r| r.loaded)
        .collect();
    let groups: Vec<RuleGroup> = loaded_rules
        .iter()
        .map(|r| RuleGroup { name: r.name.clone(), view_names: vec![r.view.clone()] })
        .collect();
    let view_deps: ViewDependencies = specs
        .iter()
        .map(|s| (s.id.clone(), catalog::referenced_sources(s)))
        .collect();
    let subscriptions = resolve_subscriptions(&groups, &view_deps);
    let scheduler = Scheduler::new(config.interval_sec);
    let eval_events = scheduler.tick(
        &subscriptions,
        &changed_sources,
        &snapshot.values().flatten().cloned().collect::<Vec<_>>(),
        now.saturating_sub(config.interval_sec),
        now,
    );

    let mut results = Vec::new();
    let mut fired_groups = Vec::new();
    for eval_event in eval_events {
        let Some(rule) = loaded_rules.iter().find(|r| r.name == eval_event.group) else { continue };
        let Some(spec) = specs.iter().find(|s| s.id == rule.view) else { continue };
        let Some(events) = catalog::events_for_from(&spec.id, &snapshot) else { continue };
        let rows = spec.view.evaluate(&events, now);
        let window = format!("{}-{}", eval_event.window_start, eval_event.window_end);
        let record = evaluate_rule_for_view(rule, &spec.id, &rows, now, &window);
        persist_result(&record)?;
        fired_groups.push(rule.name.clone());
        results.push(record);
    }

    Ok(TickReport { changed_sources, fired_groups, results })
}

fn unix_sec() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 当前持久化的定时任务配置（未启用时周期为默认 60 秒）。
pub fn config() -> registry::SchedulerConfig {
    registry::load().map(|r| r.scheduler).unwrap_or_default()
}

/// 调整定时任务配置并持久化，周期限定 1..=86400 秒。
pub fn update_config(enabled: bool, interval_sec: u64) -> Result<registry::SchedulerConfig, String> {
    if !(1..=86400).contains(&interval_sec) {
        return Err(format!("调度周期必须为 1..=86400 秒，实际 {}", interval_sec));
    }
    let mut reg = registry::load()?;
    reg.scheduler = registry::SchedulerConfig { enabled, interval_sec };
    registry::save(&reg)?;
    Ok(reg.scheduler)
}

/// 定时任务执行记录（只读取，不触发求值）。
pub fn tick_records() -> Vec<Value> {
    registry::load().map(|r| r.ticks).unwrap_or_default()
}

/// 执行一次完整流水线并落执行记录（trigger: manual | periodic）。
pub fn execute_once(trigger: &str) -> Result<Value, String> {
    let _guard = TICK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let cfg = config();
    let now = unix_sec();
    let started = std::time::Instant::now();
    let runtime_cfg = RuntimeConfig { interval_sec: cfg.interval_sec, ..Default::default() };
    let (ok, detail) = match tick_once(&runtime_cfg, now) {
        Ok(report) => (
            true,
            format!(
                "{} 个来源变化，{} 条规则评估，{} 条结果记录",
                report.changed_sources.len(),
                report.fired_groups.len(),
                report.results.len()
            ),
        ),
        Err(err) => (false, err),
    };
    let mut reg = registry::load()?;
    let record = json!({
        "seq": reg.next_tick_seq(),
        "time": audit::now_text(),
        "trigger": trigger,
        "interval_sec": cfg.interval_sec,
        "ok": ok,
        "detail": detail,
    });
    reg.append_tick(record.clone());
    registry::save(&reg)?;
    if !ok {
        let _ = audit::alert("scheduler", &format!("调度执行失败：{}", detail));
        eprintln!("[scheduler] tick 失败: {}", detail);
    } else {
        println!(
            "[scheduler] tick ({}): {}, 耗时 {}ms",
            trigger,
            detail,
            started.elapsed().as_millis()
        );
    }
    Ok(record)
}

/// 启动后台调度检查循环：按持久化配置决定是否执行，调整配置即时生效。
pub fn start_periodic() {
    std::thread::spawn(move || {
        let mut last_run = 0u64;
        loop {
            let now = unix_sec();
            let cfg = config();
            if cfg.enabled
                && cfg.interval_sec > 0
                && now.saturating_sub(last_run) >= cfg.interval_sec
            {
                last_run = now;
                let _ = execute_once("periodic");
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    });
}

/// 当前已落盘的结果记录（只读取，不触发求值）。
pub fn stored_results() -> Vec<serde_json::Value> {
    registry::load().map(|r| r.results).unwrap_or_default()
}

/// 按视图过滤结果记录。
pub fn results_for(view_id: Option<&str>) -> Vec<serde_json::Value> {
    stored_results().into_iter()
        .filter(|r| view_id.map(|id| r["rule"] == id).unwrap_or(true))
        .collect()
}

/// 当前涉及的来源集合（供体检展示，不触发求值）。
pub fn known_sources() -> BTreeSet<String> {
    catalog::source_names()
}
