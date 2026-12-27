//! monitor-cli — 深模块入口。
//!
//! 对外只暴露 `execute(args) -> Outcome` 与 `inspect_view(...)` 两个业务动作：
//! 命令解析、阶段门禁、严格视图门禁、求值调用、诊断与渐进输出全部封装在内部。
//! 复用 `monitor-server` 的 catalog / service / acl 深模块，与 HTTP API 严格同源。

mod gate;
mod render;

use gate::{Diagnostic, GateReport};
use monitor_core::view::Operator;
use monitor_server::{acl, catalog, python, registry, runtime};
use render::Envelope;
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// 一次命令执行的完整结果（成功与失败都返回充足信息）。
#[derive(Debug, Clone)]
pub struct Outcome {
    pub status: &'static str,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub json: Value,
}

/// 视图定义门禁检查（供 agent 提交新视图时复用同一套严格规则）。
pub fn inspect_view(name: &str, source: &str, operators: &[Operator]) -> Value {
    let sources = gate::registered_sources();
    let report = gate::inspect_view(name, source, operators, Some(&sources));
    json!({
        "passed": report.is_passed(),
        "gate": report.to_json(),
        "diagnostics": report.diagnostics.iter().map(Diagnostic::to_json).collect::<Vec<_>>(),
    })
}

/// 深模块唯一命令入口。
pub fn execute(args: &[String]) -> Outcome {
    let mut positional: Vec<String> = Vec::new();
    let mut verbose = false;
    let mut json_mode = false;
    for arg in args {
        match arg.as_str() {
            "--verbose" | "-v" => verbose = true,
            "--json" => json_mode = true,
            _ => positional.push(arg.clone()),
        }
    }
    let command = positional.join(" ");
    let command_ref: Vec<&str> = positional.iter().map(String::as_str).collect();

    let envelope = dispatch(&command, &command_ref);
    let status = envelope.status;
    let exit_code = match status {
        "ok" => 0,
        "denied" => 2,
        "error" => 64,
        _ => 1,
    };
    let value = envelope.to_json();
    let (stdout, stderr) = envelope.render(verbose, json_mode);
    Outcome { status, exit_code, stdout, stderr, json: value }
}

struct Context {
    command: String,
    stage: &'static str,
    gate: Value,
    diagnostics: Vec<Diagnostic>,
    next_actions: Vec<String>,
}

impl Context {
    fn new(command: &str, stage: &'static str) -> Self {
        Self {
            command: command.to_string(),
            stage,
            gate: json!({ "passed": [], "failed": [] }),
            diagnostics: Vec::new(),
            next_actions: Vec::new(),
        }
    }

    fn set_gate(&mut self, report: &GateReport) {
        self.gate = report.to_json();
        self.diagnostics = report.diagnostics.clone();
    }

    fn set_passed(&mut self, codes: &[&'static str]) {
        self.gate = json!({ "passed": codes, "failed": [] });
        self.diagnostics.clear();
    }

    fn finish(&self, status: &'static str, data: Value) -> Envelope {
        let next_actions = if self.next_actions.is_empty() {
            vec![
                "monitor-cli views list".into(),
                "monitor-cli check".into(),
                "monitor-cli doctor".into(),
            ]
        } else {
            self.next_actions.clone()
        };
        Envelope {
            command: self.command.clone(),
            stage: self.stage,
            status,
            gate: self.gate.clone(),
            data,
            diagnostics: self.diagnostics.clone(),
            next_actions,
        }
    }
}

fn usage(ctx: &mut Context, message: &str, hint: &str) -> Envelope {
    ctx.next_actions = vec![
        "monitor-cli views list".into(),
        "monitor-cli views show current-verdict".into(),
        "monitor-cli check".into(),
        "monitor-cli doctor".into(),
    ];
    ctx.diagnostics.push(Diagnostic::new(
        "USAGE_ERROR",
        message,
        "args",
        "全部命令：views list | views show <id> | views data <id> | views trace <id> | extensions list | extensions check | extensions run <name> | check [id] | doctor [--verbose|--json]",
        if ctx.command.is_empty() { "无参数".to_string() } else { ctx.command.clone() },
        hint,
    ));
    ctx.gate = json!({ "passed": [], "failed": ["USAGE_ERROR"] });
    ctx.finish("error", Value::Null)
}

fn view_ids() -> Vec<String> {
    catalog::all().iter().map(|s| s.id.clone()).collect()
}

fn find_spec(id: &str) -> Option<catalog::ViewSpec> {
    catalog::all().into_iter().find(|s| s.id == id)
}

fn view_meta(spec: &catalog::ViewSpec) -> Value {
    json!({
        "id": spec.id,
        "name": spec.name,
        "description": spec.description,
        "source": spec.view.source,
    })
}

fn operator_params(op: &Operator) -> String {
    match op {
        Operator::FoldLatest => String::new(),
        Operator::Filter { field, equals } => format!("field={}, equals={}", field, equals),
        Operator::WindowAgg { window_sec, metric } => format!("{}s, metric={}", window_sec, metric),
        Operator::Compare { source_a, source_b, field } => {
            format!("{} vs {}, field={}", source_a, source_b, field)
        }
        Operator::Join { right_source, entity_field } => {
            format!("right={}, on {}", right_source, entity_field)
        }
    }
}

fn operators_json(ops: &[Operator]) -> Vec<Value> {
    ops.iter()
        .map(|op| {
            let kind = match op {
                Operator::FoldLatest => "FoldLatest",
                Operator::Filter { .. } => "Filter",
                Operator::WindowAgg { .. } => "WindowAgg",
                Operator::Compare { .. } => "Compare",
                Operator::Join { .. } => "Join",
            };
            json!({ "type": kind, "params": operator_params(op) })
        })
        .collect()
}

fn dispatch(command: &str, args: &[&str]) -> Envelope {
    match args {
        ["views", "list"] => cmd_list(command),
        ["views", "show", id] => cmd_show(command, id),
        ["views", "data", id] => cmd_data(command, id),
        ["views", "trace", id] => cmd_trace(command, id),
        ["views", "create", id, rest @ ..] => cmd_view_create(command, id, rest),
        ["views", "update", id, rest @ ..] => cmd_view_update(command, id, rest),
        ["views", "delete", id] => cmd_view_delete(command, id),
        ["sources", "list"] => cmd_sources_list(command),
        ["sources", "register", name, rest @ ..] => cmd_source_register(command, name, rest),
        ["results", "list", rest @ ..] => cmd_results_list(command, rest),
        ["run", id, rest @ ..] => cmd_run(command, id, rest),
        ["check"] => cmd_check(command, None),
        ["check", id] => cmd_check(command, Some(id)),
        ["doctor"] => cmd_doctor(command),
        ["extensions", "list"] => cmd_extensions_list(command),
        ["extensions", "check"] => cmd_extensions_check(command),
        ["extensions", "run", name] => cmd_extensions_run(command, name),
        ["extensions", "register", name, rest @ ..] => cmd_extension_register(command, name, rest),
        _ => {
            let mut ctx = Context::new(command, "S1");
            let hint = match args {
                [] => "请指定子命令，例如 monitor-cli views list",
                ["views", ..] => "views 子命令：list | show <id> | data <id> | trace <id> | create <id> | update <id> | delete <id>",
                ["sources", ..] => "sources 子命令：list | register <name> --adapter <ext> [--context <json>]",
                ["extensions", ..] => "extensions 子命令：list | check | run <name> | register <name> --kind <adapter|evaluator> --script <path>",
                ["results", ..] => "results 子命令：list [--view <id>]",
                ["run", ..] => "run <view-id> [--evaluator <name>]",
                _ => "可用命令：views list/show/data/trace/create/update/delete、sources list/register、extensions list/check/run/register、results list、run <view-id>、check [id]、doctor",
            };
            usage(&mut ctx, "无法识别的命令或缺少必要参数", hint)
        }
    }
}

/// 解析 `--key value` 形式的命令选项，未知选项返回明确诊断。
fn parse_options(rest: &[&str], allowed: &[&str]) -> Result<std::collections::BTreeMap<String, String>, String> {
    let mut opts = std::collections::BTreeMap::new();
    let mut i = 0;
    while i < rest.len() {
        let key = rest[i].trim_start_matches("--");
        if !allowed.contains(&key) || !rest[i].starts_with("--") {
            return Err(format!("未知选项或位置参数 {}；允许选项：{}", rest[i], allowed.join(" / ")));
        }
        let Some(value) = rest.get(i + 1) else {
            return Err(format!("选项 --{} 缺少取值", key));
        };
        opts.insert(key.to_string(), value.to_string());
        i += 2;
    }
    Ok(opts)
}

fn option_error(command: &str, stage: &'static str, message: &str) -> Envelope {
    let mut ctx = Context::new(command, stage);
    usage(&mut ctx, message, "请检查选项名与取值；可用 --json 查看完整诊断")
}

fn registry_error(command: &str, stage: &'static str, err: &str) -> Envelope {
    let mut ctx = Context::new(command, stage);
    ctx.diagnostics.push(Diagnostic::new(
        "G8_REGISTRY_WRITE",
        "持久化注册中心必须可读写且格式合法",
        "registry",
        "合法且可写的注册表文件",
        err.to_string(),
        "检查 MONITOR_REGISTRY_PATH 指向的路径与文件内容，或移除损坏文件后重试",
    ));
    ctx.gate = json!({ "passed": [], "failed": ["G8_REGISTRY_WRITE"] });
    ctx.finish("denied", Value::Null)
}

fn deny_unknown_view(ctx: &mut Context, id: &str) -> Envelope {
    let candidates = view_ids().join("、");
    ctx.diagnostics.push(Diagnostic::new(
        "G1_VIEW_EXISTS",
        "目标视图必须已注册",
        format!("views.{}", id),
        "已注册视图 ID",
        format!("未找到视图 {}", id),
        format!("从已注册视图中选择：{}", candidates),
    ));
    ctx.gate = json!({ "passed": [], "failed": ["G1_VIEW_EXISTS"] });
    ctx.next_actions = vec!["monitor-cli views list".into()];
    ctx.finish("denied", Value::Null)
}

fn cmd_list(command: &str) -> Envelope {
    let mut ctx = Context::new(command, "S1");
    let specs = catalog::all();
    let mut passed = vec!["G2_LAZY_INSPECT"];
    let mut def_gate = GateReport { passed: vec![], diagnostics: vec![] };
    for spec in &specs {
        let report = gate::inspect_view(&spec.name, catalog::primary_source(&spec), &spec.view.operators, None);
        if !report.is_passed() {
            def_gate = report;
            break;
        }
        def_gate.passed = report.passed;
    }
    if def_gate.is_passed() {
        passed.extend(def_gate.passed);
    }
    ctx.set_passed(&passed);
    ctx.next_actions = vec![
        "monitor-cli views show current-verdict".into(),
        "monitor-cli check".into(),
        "monitor-cli doctor".into(),
    ];
    let data = json!({
        "kind": "view_list",
        "views": acl::list_dto().views,
        "lazy": true,
    });
    ctx.finish("ok", data)
}

fn cmd_show(command: &str, id: &str) -> Envelope {
    let mut ctx = Context::new(command, "S1");
    let Some(spec) = find_spec(id) else {
        return deny_unknown_view(&mut ctx, id);
    };
    let report = gate::inspect_view(&spec.name, catalog::primary_source(&spec), &spec.view.operators, None);
    let mut passed = vec!["G1_VIEW_EXISTS", "G2_LAZY_INSPECT"];
    passed.extend(report.passed);
    ctx.set_passed(&passed);
    ctx.next_actions = vec![
        format!("monitor-cli views data {}", id),
        format!("monitor-cli views trace {}", id),
    ];
    let data = json!({
        "kind": "view_detail",
        "view": view_meta(&spec),
        "operators": operators_json(&spec.view.operators),
        "lazy": true,
    });
    ctx.finish("ok", data)
}

fn cmd_data(command: &str, id: &str) -> Envelope {
    let mut ctx = Context::new(command, "S2");
    let Some(spec) = find_spec(id) else {
        return deny_unknown_view(&mut ctx, id);
    };
    let sources = gate::registered_sources();
    let report = gate::inspect_view(&spec.name, catalog::primary_source(&spec), &spec.view.operators, Some(&sources));
    if !report.is_passed() {
        ctx.set_gate(&report);
        return ctx.finish("denied", Value::Null);
    }
    let mut passed = vec!["G1_VIEW_EXISTS", "G2_LAZY_INSPECT"];
    passed.extend(report.passed);
    ctx.set_passed(&passed);

    let dto = acl::data_dto(id).expect("已通过门禁的视图必然存在");
    let events = catalog::events_for(id).unwrap_or_default();
    let (total, event_sources) = gate::source_distribution(&events);
    ctx.next_actions = vec![
        format!("monitor-cli views trace {}", id),
        format!("monitor-cli views trace {} --verbose", id),
        format!("monitor-cli check {}", id),
    ];
    let data = json!({
        "kind": "view_data",
        "view": view_meta(&spec),
        "columns": dto.columns,
        "rows": dto.rows,
        "row_count": dto.rows.len(),
        "sources": event_sources,
        "events": { "total": total, "by_source": event_sources },
        "now_sec": catalog::now_sec(),
    });
    ctx.finish("ok", data)
}

fn cmd_trace(command: &str, id: &str) -> Envelope {
    let mut ctx = Context::new(command, "S2");
    let Some(spec) = find_spec(id) else {
        return deny_unknown_view(&mut ctx, id);
    };
    let sources = gate::registered_sources();
    let report = gate::inspect_view(&spec.name, catalog::primary_source(&spec), &spec.view.operators, Some(&sources));
    if !report.is_passed() {
        ctx.set_gate(&report);
        return ctx.finish("denied", Value::Null);
    }
    let mut passed = vec!["G1_VIEW_EXISTS", "G2_LAZY_INSPECT"];
    passed.extend(report.passed);
    ctx.set_passed(&passed);

    let dto = acl::trace_dto(id).expect("已通过门禁的视图必然存在");
    ctx.next_actions = vec![
        format!("monitor-cli views trace {} --verbose", id),
        format!("monitor-cli views data {}", id),
        "monitor-cli doctor".into(),
    ];
    let data = json!({
        "kind": "view_trace",
        "view": view_meta(&spec),
        "nodes": dto.nodes,
        "edges": dto.edges,
        "result": dto.result,
    });
    ctx.finish("ok", data)
}

fn cmd_check(command: &str, target: Option<&str>) -> Envelope {
    let mut ctx = Context::new(command, "S3");
    if let Some(id) = target {
        if find_spec(id).is_none() {
            return deny_unknown_view(&mut ctx, id);
        }
    }
    let sources = gate::registered_sources();
    let mut results = Vec::new();
    let mut all_passed = true;
    for spec in catalog::all() {
        if let Some(id) = target {
            if spec.id.as_str() != id {
                continue;
            }
        }
        let report = gate::inspect_view(&spec.name, catalog::primary_source(&spec), &spec.view.operators, Some(&sources));
        all_passed &= report.is_passed();
        results.push(json!({
            "view_id": spec.id,
            "name": spec.name,
            "passed": report.is_passed(),
            "operator_count": spec.view.operators.len(),
            "source_count": sources.len(),
            "gate": report.to_json(),
        }));
    }
    let mut passed = vec![];
    if target.is_some() {
        passed.push("G1_VIEW_EXISTS");
    }
    if all_passed {
        passed.extend(["G3_OPERATOR_WHITELIST", "G4_OPERATOR_SEMANTICS", "G5_SOURCE_BOUND"]);
    }
    ctx.set_passed(&passed);
    ctx.next_actions = vec![
        "monitor-cli doctor".into(),
        "monitor-cli views list --verbose".into(),
    ];
    let data = json!({ "kind": "check", "results": results });
    ctx.finish(if all_passed { "ok" } else { "denied" }, data)
}

fn cmd_doctor(command: &str) -> Envelope {
    let mut ctx = Context::new(command, "S3");
    let sources: BTreeSet<String> = gate::registered_sources();
    let mut consistency = Vec::new();
    let mut all_ok = true;
    for spec in catalog::all() {
        let report = gate::inspect_view(&spec.name, catalog::primary_source(&spec), &spec.view.operators, Some(&sources));
        if !report.is_passed() {
            all_ok = false;
            ctx.diagnostics.extend(report.diagnostics);
        }
        let data = acl::data_dto(&spec.id).expect("已注册视图必然可求值");
        let trace = acl::trace_dto(&spec.id).expect("已注册视图必然可求值");
        let matched = data.rows == trace.result.rows;
        all_ok &= matched;
        consistency.push(json!({
            "view_id": spec.id,
            "data_rows": data.rows.len(),
            "trace_rows": trace.result.rows.len(),
            "matched": matched,
        }));
    }
    if all_ok {
        ctx.set_passed(&[
            "G3_OPERATOR_WHITELIST",
            "G4_OPERATOR_SEMANTICS",
            "G5_SOURCE_BOUND",
            "G6_RESULT_CONSISTENCY",
        ]);
    } else {
        ctx.gate = json!({ "passed": [], "failed": ["G6_RESULT_CONSISTENCY"] });
    }
    ctx.next_actions = vec![
        "monitor-cli check".into(),
        "monitor-cli views list".into(),
    ];
    let data = json!({ "kind": "doctor", "consistency": consistency });
    ctx.finish(if all_ok { "ok" } else { "denied" }, data)
}

fn extension_kind_label(kind: python::ExtensionKind) -> &'static str {
    match kind {
        python::ExtensionKind::Adapter => "adapter",
        python::ExtensionKind::Evaluator => "evaluator",
    }
}

fn protocol_label(protocol: acl::Protocol) -> &'static str {
    match protocol {
        acl::Protocol::Json => "json",
        acl::Protocol::ArrowIpc => "arrow_ipc",
    }
}

fn extension_meta(spec: &python::ExtensionSpec) -> Value {
    let script = match &spec.script {
        python::ScriptSource::File(path) => path.clone(),
        python::ScriptSource::Inline(_) => "<inline>".to_string(),
    };
    json!({
        "name": spec.name,
        "kind": extension_kind_label(spec.kind),
        "protocol": protocol_label(spec.protocol),
        "timeout_ms": spec.timeout_ms,
        "script": script,
    })
}

fn events_json(events: &[monitor_core::event::ChangeEvent]) -> Vec<Value> {
    events.iter().map(|e| {
        json!({
            "entity": e.entity,
            "entity_id": e.entity_id,
            "event_type": format!("{:?}", e.event_type).to_ascii_lowercase(),
            "event_time": e.event_time,
            "source": e.source,
            "seq": e.seq,
            "before": e.before,
            "after": e.after,
        })
    }).collect()
}

fn cmd_extensions_list(command: &str) -> Envelope {
    let mut ctx = Context::new(command, "S1");
    let specs = python::registered();
    ctx.set_passed(&["G2_LAZY_INSPECT", "G7_PYTHON_CONTRACT"]);
    ctx.next_actions = vec![
        "monitor-cli extensions check".into(),
        "monitor-cli extensions run verdict-log-adapter".into(),
    ];
    let data = json!({
        "kind": "extension_list",
        "extensions": specs.iter().map(extension_meta).collect::<Vec<_>>(),
        "lazy": true,
    });
    ctx.finish("ok", data)
}

fn cmd_extensions_check(command: &str) -> Envelope {
    let mut ctx = Context::new(command, "S3");
    let mut results = Vec::new();
    let mut all_ok = true;
    for spec in python::registered() {
        match python::check(&spec) {
            Ok(report) => {
                all_ok &= report.ok;
                results.push(json!({
                    "name": spec.name,
                    "kind": extension_kind_label(spec.kind),
                    "ok": report.ok,
                    "detail": report.detail,
                }));
            }
            Err(err) => {
                all_ok = false;
                results.push(json!({
                    "name": spec.name,
                    "kind": extension_kind_label(spec.kind),
                    "ok": false,
                    "detail": format!("{}: {}", err.code, err.message),
                }));
                ctx.diagnostics.push(Diagnostic::new(
                    "G7_PYTHON_CONTRACT",
                    "Python 扩展点契约体检",
                    format!("extensions.{}", spec.name),
                    "脚本存在且输出满足统一事件 / Verdict 契约",
                    format!("{}: {}", err.code, err.message),
                    if err.stderr.is_empty() { "检查脚本路径与 Python 环境".into() } else { err.stderr },
                ));
            }
        }
    }
    if all_ok {
        ctx.set_passed(&["G7_PYTHON_CONTRACT"]);
    } else {
        ctx.gate = json!({ "passed": [], "failed": ["G7_PYTHON_CONTRACT"] });
    }
    ctx.next_actions = vec![
        "monitor-cli extensions list".into(),
        "monitor-cli extensions run verdict-log-adapter".into(),
    ];
    ctx.finish(if all_ok { "ok" } else { "denied" },
        json!({ "kind": "extension_check", "results": results }))
}

fn cmd_extensions_run(command: &str, name: &str) -> Envelope {
    let mut ctx = Context::new(command, "S2");
    let specs = python::registered();
    let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
    let report = gate::inspect_extension(name, &names);
    if !report.is_passed() {
        ctx.set_gate(&report);
        return ctx.finish("denied", Value::Null);
    }
    let spec = specs.iter().find(|s| s.name == name).unwrap();
    ctx.set_passed(&["G7_PYTHON_CONTRACT"]);
    ctx.next_actions = vec![
        format!("monitor-cli extensions run {} --json", name),
        "monitor-cli extensions check".into(),
    ];

    let execution = match spec.kind {
        python::ExtensionKind::Adapter => {
            match python::run_adapter(spec, r#"{"source":"判责引擎日志"}"#) {
                Ok(events) => Ok(json!({ "events": events_json(&events), "event_count": events.len() })),
                Err(err) => Err(err),
            }
        }
        python::ExtensionKind::Evaluator => {
            let mut sample = monitor_core::Row::new();
            sample.insert("entity_id".into(), "L-4".into());
            sample.insert("verdict".into(), "有责".into());
            match python::run_evaluator(spec, &[sample]) {
                Ok(verdict) => Ok(json!({
                    "verdict": {
                        "hit": verdict.hit,
                        "reason": verdict.reason,
                        "evidence": verdict.evidence,
                    }
                })),
                Err(err) => Err(err),
            }
        }
    };

    match execution {
        Ok(extra) => {
            let mut data = json!({ "kind": "extension_run", "extension": extension_meta(spec) });
            for (k, v) in extra.as_object().unwrap() {
                data[k] = v.clone();
            }
            ctx.finish("ok", data)
        }
        Err(err) => {
            ctx.diagnostics.push(Diagnostic::new(
                "G7_PYTHON_CONTRACT",
                "Python 扩展点执行契约校验",
                format!("extensions.{}", name),
                "脚本正常退出且输出满足统一变更事件 / Verdict schema",
                format!("{}: {}（耗时 {}ms）", err.code, err.message, err.elapsed_ms),
                if err.stderr.is_empty() { "检查脚本内容与超时设置".into() } else { err.stderr },
            ));
            ctx.gate = json!({ "passed": [], "failed": ["G7_PYTHON_CONTRACT"] });
            ctx.finish("denied", Value::Null)
        }
    }
}

// ============================================================================
// S4 · 变更维护（持久化 + 严格写门禁 + 充足诊断）
// ============================================================================

fn cmd_view_create(command: &str, id: &str, rest: &[&str]) -> Envelope {
    let mut ctx = Context::new(command, "S4");
    let opts = match parse_options(rest, &["name", "description", "source", "operators"]) {
        Ok(opts) => opts,
        Err(msg) => return option_error(command, "S4", &msg),
    };
    let (Some(name), Some(source), Some(ops_text)) = (
        opts.get("name"), opts.get("source"), opts.get("operators")
    ) else {
        return option_error(command, "S4", "views create 需要 --name、--source、--operators");
    };

    let mut reg = match registry::load() {
        Ok(reg) => reg,
        Err(err) => return registry_error(command, "S4", &err),
    };
    let write_report = gate::inspect_new_asset(
        "views", id, registry::is_builtin_view(id), reg.views.iter().any(|v| v.id == id), true,
    );
    if !write_report.is_passed() {
        ctx.set_gate(&write_report);
        return ctx.finish("denied", Value::Null);
    }
    let operators = match gate::parse_operators_json(ops_text) {
        Ok(ops) => ops,
        Err(report) => {
            ctx.set_gate(&report);
            return ctx.finish("denied", Value::Null);
        }
    };
    let sources = gate::registered_sources();
    let view_report = gate::inspect_view(name, source, &operators, Some(&sources));
    if !view_report.is_passed() {
        ctx.set_gate(&view_report);
        return ctx.finish("denied", Value::Null);
    }

    let def = registry::ViewDef {
        id: id.into(),
        name: name.clone(),
        description: opts.get("description").cloned().unwrap_or_default(),
        source: source.clone(),
        operators: acl::operators_to_json(&operators),
    };
    reg.views.push(def.clone());
    if let Err(err) = registry::save(&reg) {
        return registry_error(command, "S4", &err);
    }
    let mut passed = vec!["G8_REGISTRY_WRITE", "G2_LAZY_INSPECT"];
    passed.extend(view_report.passed);
    ctx.set_passed(&passed);
    ctx.next_actions = vec![
        format!("monitor-cli views show {}", id),
        format!("monitor-cli views data {}", id),
        format!("monitor-cli views trace {}", id),
    ];
    ctx.finish("ok", json!({
        "kind": "view_created",
        "view": { "id": def.id, "name": def.name, "description": def.description, "source": def.source },
        "operators": def.operators,
        "lazy": true,
    }))
}

fn cmd_view_update(command: &str, id: &str, rest: &[&str]) -> Envelope {
    let mut ctx = Context::new(command, "S4");
    let opts = match parse_options(rest, &["name", "description", "source", "operators"]) {
        Ok(opts) => opts,
        Err(msg) => return option_error(command, "S4", &msg),
    };
    if opts.is_empty() {
        return option_error(command, "S4", "views update 至少需要一个可更新选项");
    }
    let mut reg = match registry::load() {
        Ok(reg) => reg,
        Err(err) => return registry_error(command, "S4", &err),
    };
    let idx = reg.views.iter().position(|v| v.id == id);
    let existing = reg.views.iter().find(|v| v.id == id);
    let write_report = gate::inspect_existing_asset(
        "views", id, registry::is_builtin_view(id), existing.is_some(),
    );
    if !write_report.is_passed() {
        ctx.set_gate(&write_report);
        return ctx.finish("denied", Value::Null);
    }
    let mut def = reg.views.remove(idx.unwrap());
    if let Some(name) = opts.get("name") { def.name = name.clone(); }
    if let Some(desc) = opts.get("description") { def.description = desc.clone(); }
    if let Some(source) = opts.get("source") { def.source = source.clone(); }
    if let Some(ops_text) = opts.get("operators") {
        let operators = match gate::parse_operators_json(ops_text) {
            Ok(ops) => ops,
            Err(report) => {
                ctx.set_gate(&report);
                return ctx.finish("denied", Value::Null);
            }
        };
        def.operators = acl::operators_to_json(&operators);
    }
    let operators = match acl::operators_from_json(&Value::Array(def.operators.clone())) {
        Ok(ops) => ops,
        Err(err) => {
            ctx.diagnostics.push(Diagnostic::new(
                "G8_REGISTRY_WRITE", "持久化视图算子链必须合法", "operators",
                "静态算子白名单", err.message, "重新提交合法的算子链",
            ));
            ctx.gate = json!({ "passed": [], "failed": ["G8_REGISTRY_WRITE"] });
            return ctx.finish("denied", Value::Null);
        }
    };
    let sources = gate::registered_sources();
    let view_report = gate::inspect_view(&def.name, &def.source, &operators, Some(&sources));
    if !view_report.is_passed() {
        ctx.set_gate(&view_report);
        return ctx.finish("denied", Value::Null);
    }
    reg.views.push(def.clone());
    if let Err(err) = registry::save(&reg) {
        return registry_error(command, "S4", &err);
    }
    let mut passed = vec!["G8_REGISTRY_WRITE", "G2_LAZY_INSPECT"];
    passed.extend(view_report.passed);
    ctx.set_passed(&passed);
    ctx.next_actions = vec![
        format!("monitor-cli views show {}", id),
        format!("monitor-cli views data {}", id),
    ];
    ctx.finish("ok", json!({
        "kind": "view_updated",
        "view": { "id": def.id, "name": def.name, "description": def.description, "source": def.source },
        "operators": def.operators,
        "lazy": true,
    }))
}

fn cmd_view_delete(command: &str, id: &str) -> Envelope {
    let mut ctx = Context::new(command, "S4");
    let mut reg = match registry::load() {
        Ok(reg) => reg,
        Err(err) => return registry_error(command, "S4", &err),
    };
    let write_report = gate::inspect_existing_asset(
        "views", id, registry::is_builtin_view(id), reg.views.iter().any(|v| v.id == id),
    );
    if !write_report.is_passed() {
        ctx.set_gate(&write_report);
        return ctx.finish("denied", Value::Null);
    }
    reg.views.retain(|v| v.id != id);
    if let Err(err) = registry::save(&reg) {
        return registry_error(command, "S4", &err);
    }
    ctx.set_passed(&["G8_REGISTRY_WRITE"]);
    ctx.next_actions = vec!["monitor-cli views list".into()];
    ctx.finish("ok", json!({ "kind": "view_deleted", "id": id }))
}

fn cmd_sources_list(command: &str) -> Envelope {
    let mut ctx = Context::new(command, "S1");
    let reg = match registry::load() {
        Ok(reg) => reg,
        Err(err) => {
            ctx.diagnostics.push(Diagnostic::new(
                "G8_REGISTRY_WRITE", "注册表格式合法", "registry",
                "合法 JSON 注册表", err, "检查注册表文件或删除损坏文件",
            ));
            ctx.gate = json!({ "passed": [], "failed": ["G8_REGISTRY_WRITE"] });
            return ctx.finish("denied", Value::Null);
        }
    };
    ctx.set_passed(&["G2_LAZY_INSPECT"]);
    ctx.next_actions = vec![
        "monitor-cli sources register <name> --adapter <extension>".into(),
        "monitor-cli extensions list".into(),
    ];
    ctx.finish("ok", json!({
        "kind": "source_list",
        "builtin": registry::BUILTIN_SOURCES,
        "custom": reg.sources,
        "lazy": true,
    }))
}

fn cmd_source_register(command: &str, name: &str, rest: &[&str]) -> Envelope {
    let mut ctx = Context::new(command, "S4");
    let opts = match parse_options(rest, &["adapter", "context"]) {
        Ok(opts) => opts,
        Err(msg) => return option_error(command, "S4", &msg),
    };
    let Some(adapter) = opts.get("adapter") else {
        return option_error(command, "S4", "sources register 需要 --adapter <扩展点名>");
    };
    let mut reg = match registry::load() {
        Ok(reg) => reg,
        Err(err) => return registry_error(command, "S4", &err),
    };
    let write_report = gate::inspect_new_asset(
        "sources", name, registry::is_builtin_source(name), reg.sources.iter().any(|s| s.name == name), false,
    );
    if !write_report.is_passed() {
        ctx.set_gate(&write_report);
        return ctx.finish("denied", Value::Null);
    }
    let context = opts.get("context")
        .cloned()
        .unwrap_or_else(|| json!({ "source": name }).to_string());
    if serde_json::from_str::<Value>(&context).map(|v| !v.is_object()).unwrap_or(true) {
        ctx.diagnostics.push(Diagnostic::new(
            "G8_REGISTRY_WRITE", "adapter 上下文必须是 JSON 对象", "context",
            "合法 JSON 对象，例如 {\"source\":\"...\"}", context,
            "提供合法的 JSON 上下文，供 Python adapter 读取",
        ));
        ctx.gate = json!({ "passed": [], "failed": ["G8_REGISTRY_WRITE"] });
        return ctx.finish("denied", Value::Null);
    }
    let specs = python::registered();
    let spec = specs.iter().find(|s| s.name == *adapter);
    let Some(spec) = spec.filter(|s| s.kind == python::ExtensionKind::Adapter) else {
        let known: Vec<&str> = specs.iter()
            .filter(|s| s.kind == python::ExtensionKind::Adapter)
            .map(|s| s.name.as_str()).collect();
        let report = gate::inspect_extension(adapter, &known);
        ctx.set_gate(&report);
        return ctx.finish("denied", Value::Null);
    };
    if let Err(err) = python::check(spec) {
        ctx.diagnostics.push(Diagnostic::new(
            "G7_PYTHON_CONTRACT", "adapter 必须通过契约体检后才可绑定数据源",
            format!("sources.{}.adapter", name),
            "脚本存在且产出统一变更事件",
            format!("{}: {}", err.code, err.message),
            if err.stderr.is_empty() { "检查 adapter 脚本".into() } else { err.stderr },
        ));
        ctx.gate = json!({ "passed": [], "failed": ["G7_PYTHON_CONTRACT"] });
        return ctx.finish("denied", Value::Null);
    }
    let def = registry::SourceDef {
        name: name.into(),
        adapter: adapter.clone(),
        context,
    };
    reg.sources.push(def.clone());
    if let Err(err) = registry::save(&reg) {
        return registry_error(command, "S4", &err);
    }
    ctx.set_passed(&["G8_REGISTRY_WRITE", "G7_PYTHON_CONTRACT"]);
    ctx.next_actions = vec![
        format!("monitor-cli views create <id> --source {} --operators '[{{\"type\":\"FoldLatest\"}}]'", name),
        "monitor-cli sources list".into(),
    ];
    ctx.finish("ok", json!({ "kind": "source_registered", "source": def }))
}

fn cmd_extension_register(command: &str, name: &str, rest: &[&str]) -> Envelope {
    let mut ctx = Context::new(command, "S4");
    let opts = match parse_options(rest, &["kind", "script", "protocol", "timeout-ms"]) {
        Ok(opts) => opts,
        Err(msg) => return option_error(command, "S4", &msg),
    };
    let (Some(kind), Some(script)) = (opts.get("kind"), opts.get("script")) else {
        return option_error(command, "S4", "extensions register 需要 --kind 与 --script");
    };
    let protocol = opts.get("protocol").map(String::as_str).unwrap_or("json");
    let timeout_ms = match opts.get("timeout-ms") {
        Some(v) => v.parse::<u64>().unwrap_or(0),
        None => 5000,
    };

    let mut reg = match registry::load() {
        Ok(reg) => reg,
        Err(err) => return registry_error(command, "S4", &err),
    };
    let write_report = gate::inspect_new_asset(
        "extensions", name, registry::is_builtin_extension(name),
        reg.extensions.iter().any(|e| e.name == name), true,
    );
    if !write_report.is_passed() {
        ctx.set_gate(&write_report);
        return ctx.finish("denied", Value::Null);
    }
    if !matches!(kind.as_str(), "adapter" | "evaluator")
        || !matches!(protocol, "json" | "arrow_ipc")
        || timeout_ms == 0
    {
        ctx.diagnostics.push(Diagnostic::new(
            "G8_REGISTRY_WRITE", "扩展点元数据必须合法", format!("extensions.{}", name),
            "kind ∈ {adapter, evaluator}，protocol ∈ {json, arrow_ipc}，timeout-ms > 0",
            format!("kind={}, protocol={}, timeout-ms={}", kind, protocol, timeout_ms),
            "补齐合法的扩展点类型、协议与超时时间",
        ));
        ctx.gate = json!({ "passed": [], "failed": ["G8_REGISTRY_WRITE"] });
        return ctx.finish("denied", Value::Null);
    }
    let ext_kind = if kind == "adapter" { python::ExtensionKind::Adapter } else { python::ExtensionKind::Evaluator };
    let ext_protocol = if protocol == "json" { acl::Protocol::Json } else { acl::Protocol::ArrowIpc };
    let candidate = python::ExtensionSpec {
        name: name.into(),
        kind: ext_kind,
        script: python::ScriptSource::File(script.clone()),
        timeout_ms,
        protocol: ext_protocol,
    };
    if let Err(err) = python::check(&candidate) {
        ctx.diagnostics.push(Diagnostic::new(
            "G7_PYTHON_CONTRACT", "Python 扩展点必须通过契约体检才可注册",
            format!("extensions.{}", name),
            "脚本存在且按协议产出统一变更事件 / Verdict",
            format!("{}: {}（耗时 {}ms）", err.code, err.message, err.elapsed_ms),
            if err.stderr.is_empty() { "检查脚本路径与输出格式".into() } else { err.stderr },
        ));
        ctx.gate = json!({ "passed": [], "failed": ["G7_PYTHON_CONTRACT"] });
        return ctx.finish("denied", Value::Null);
    }
    let def = registry::ExtensionDef {
        name: name.into(),
        kind: kind.clone(),
        script: script.clone(),
        protocol: protocol.into(),
        timeout_ms,
    };
    reg.extensions.push(def.clone());
    if let Err(err) = registry::save(&reg) {
        return registry_error(command, "S4", &err);
    }
    ctx.set_passed(&["G8_REGISTRY_WRITE", "G7_PYTHON_CONTRACT"]);
    ctx.next_actions = vec![
        format!("monitor-cli extensions run {}", name),
        "monitor-cli extensions check".into(),
    ];
    ctx.finish("ok", json!({ "kind": "extension_registered", "extension": def }))
}

fn cmd_results_list(command: &str, rest: &[&str]) -> Envelope {
    let mut ctx = Context::new(command, "S2");
    let opts = match parse_options(rest, &["view", "limit"]) {
        Ok(opts) => opts,
        Err(msg) => return option_error(command, "S2", &msg),
    };
    let mut records = runtime::results_for(opts.get("view").map(String::as_str));
    if let Some(limit) = opts.get("limit") {
        if let Ok(n) = limit.parse::<usize>() {
            let start = records.len().saturating_sub(n);
            records = records[start..].to_vec();
        }
    }
    ctx.set_passed(&["G2_LAZY_INSPECT"]);
    ctx.next_actions = vec![
        "monitor-cli run current-verdict".into(),
        "monitor-cli check".into(),
    ];
    ctx.finish("ok", json!({
        "kind": "result_list",
        "results": records,
        "count": records.len(),
    }))
}

fn cmd_run(command: &str, id: &str, rest: &[&str]) -> Envelope {
    let mut ctx = Context::new(command, "S2");
    let opts = match parse_options(rest, &["evaluator"]) {
        Ok(opts) => opts,
        Err(msg) => return option_error(command, "S2", &msg),
    };
    let evaluator_name = opts.get("evaluator").map(String::as_str).unwrap_or(runtime::DEFAULT_EVALUATOR);
    let specs = python::registered();
    let evaluators: Vec<&str> = specs.iter()
        .filter(|s| s.kind == python::ExtensionKind::Evaluator)
        .map(|s| s.name.as_str()).collect();
    let ext_report = gate::inspect_extension(evaluator_name, &evaluators);
    if !ext_report.is_passed() {
        ctx.set_gate(&ext_report);
        return ctx.finish("denied", Value::Null);
    }
    if find_spec(id).is_none() {
        return deny_unknown_view(&mut ctx, id);
    }
    let record = match runtime::run_once_for_view(id, evaluator_name, catalog::now_sec()) {
        Ok(record) => record,
        Err(err) => {
            ctx.diagnostics.push(Diagnostic::new(
                "G8_REGISTRY_WRITE", "评估结果必须落盘为结果记录", id,
                "来源可用且注册表可写", err.clone(),
                "检查来源注册与 MONITOR_REGISTRY_PATH 权限",
            ));
            ctx.gate = json!({ "passed": [], "failed": ["G8_REGISTRY_WRITE"] });
            return ctx.finish("denied", Value::Null);
        }
    };
    let mut passed = vec!["G1_VIEW_EXISTS", "G7_PYTHON_CONTRACT", "G8_REGISTRY_WRITE"];
    if !record.failed {
        passed.push("G6_RESULT_CONSISTENCY");
    }
    ctx.set_passed(&passed);
    ctx.next_actions = vec![
        "monitor-cli results list --json".into(),
        format!("monitor-cli views trace {}", id),
    ];
    ctx.finish("ok", json!({
        "kind": "evaluation_run",
        "record": runtime::record_to_json(&record),
    }))
}
