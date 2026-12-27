//! 门禁引擎（深模块内部）：把架构决策中的硬约束变成可执行的业务门禁。
//!
//! 对外仅暴露 `inspect_view` 与 `registered_sources`；每条拒绝都产出
//! 含规则码、位置、期望、实际与修复建议的完整诊断，便于 agent 自我纠错。

use monitor_core::event::ChangeEvent;
use monitor_core::view::Operator;
use monitor_server::{acl, catalog, registry};
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// 一条可执行的门禁诊断（充足信息的最小单元）。
#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub code: &'static str,
    pub severity: &'static str,
    pub rule: String,
    pub location: String,
    pub expected: String,
    pub actual: String,
    pub hint: String,
}

impl Diagnostic {
    pub fn new(
        code: &'static str,
        rule: impl Into<String>,
        location: impl Into<String>,
        expected: impl Into<String>,
        actual: impl Into<String>,
        hint: impl Into<String>,
    ) -> Self {
        Self {
            code,
            severity: "error",
            rule: rule.into(),
            location: location.into(),
            expected: expected.into(),
            actual: actual.into(),
            hint: hint.into(),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "code": self.code,
            "severity": self.severity,
            "rule": self.rule,
            "location": self.location,
            "expected": self.expected,
            "actual": self.actual,
            "hint": self.hint,
        })
    }
}

/// 一次门禁检查的结论。
#[derive(Debug, Clone)]
pub struct GateReport {
    pub passed: Vec<&'static str>,
    pub diagnostics: Vec<Diagnostic>,
}

impl GateReport {
    pub fn is_passed(&self) -> bool {
        self.diagnostics.is_empty()
    }

    pub fn to_json(&self) -> Value {
        json!({
            "passed": self.passed,
            "failed": self.diagnostics.iter().map(|d| d.code).collect::<Vec<_>>(),
        })
    }
}

/// 目录级已注册来源集合（内置来源 + 持久化注册来源；只读定义，不触发脚本执行）。
pub fn registered_sources() -> BTreeSet<String> {
    catalog::source_names()
}

/// 从一批真实事件中统计来源分布（不触发视图求值）。
pub fn source_distribution(events: &[ChangeEvent]) -> (usize, BTreeSet<String>) {
    let sources = events.iter().map(|e| e.source.clone()).collect::<BTreeSet<String>>();
    (events.len(), sources)
}

fn operator_type(op: &Operator) -> &'static str {
    match op {
        Operator::FoldLatest => "FoldLatest",
        Operator::Filter { .. } => "Filter",
        Operator::WindowAgg { .. } => "WindowAgg",
        Operator::Compare { .. } => "Compare",
        Operator::Join { .. } => "Join",
    }
}

fn is_terminal(op: &Operator) -> bool {
    matches!(op, Operator::WindowAgg { .. } | Operator::Compare { .. })
}

/// 严格校验一个视图定义。
///
/// `sources` 为 None 时只做纯定义门禁（G3/G4），用于 S1 只读查看，保证不触发事件读取；
/// 为 Some 时同时做来源边界门禁（G5），用于 S2 求值、S3 体检与 agent 提交校验。
pub fn inspect_view(
    name: &str,
    source: &str,
    operators: &[Operator],
    sources: Option<&BTreeSet<String>>,
) -> GateReport {
    let mut diagnostics = Vec::new();
    let mut passed = Vec::new();

    // G3 · 静态算子白名单：算子链非空、视图声明来源非空（D12）
    let mut g3_ok = true;
    if operators.is_empty() {
        g3_ok = false;
        diagnostics.push(Diagnostic::new(
            "G3_OPERATOR_WHITELIST",
            "视图必须由非空静态算子链构成",
            "operators",
            "至少 1 个静态算子（FoldLatest / Filter / WindowAgg / Compare / Join）",
            "空算子链",
            "从静态算子集中组合算子；不允许自定义新算子，定制逻辑下沉到 Python 判定器",
        ));
    }
    if source.trim().is_empty() {
        g3_ok = false;
        diagnostics.push(Diagnostic::new(
            "G3_OPERATOR_WHITELIST",
            "视图必须声明数据来源",
            "source",
            "非空的数据来源名称",
            "空来源",
            "在视图定义中声明主数据来源",
        ));
    }
    if g3_ok {
        passed.push("G3_OPERATOR_WHITELIST");
    }

    // G4 · 算子顺序与参数语义
    let mut g4_ok = true;
    for (idx, op) in operators.iter().enumerate() {
        let loc = format!("operators[{}]", idx);
        let kind = operator_type(op);
        match op {
            Operator::Join { .. } if idx == 0 => {
                g4_ok = false;
                diagnostics.push(Diagnostic::new(
                    "G4_OPERATOR_SEMANTICS",
                    "Join 不能作为首个算子，前置必须已构造出结果行",
                    loc.as_str(),
                    "前置存在 FoldLatest / Filter 等构造行的算子",
                    format!("{} 出现在首位", kind),
                    "在 Join 之前加入 FoldLatest 或 Filter，确保有可关联的行",
                ));
            }
            Operator::Join { right_source, entity_field } => {
                if right_source.trim().is_empty() || entity_field.trim().is_empty() {
                    g4_ok = false;
                    diagnostics.push(Diagnostic::new(
                        "G4_OPERATOR_SEMANTICS",
                        "Join 必须指定右侧来源与关联字段",
                        loc.as_str(),
                        "right_source 与 entity_field 均非空",
                        format!("right_source={}, entity_field={}", right_source, entity_field),
                        "补齐 right_source 与 entity_field（通常为 entity_id）",
                    ));
                }
            }
            Operator::Filter { field, equals } => {
                if field.trim().is_empty() || equals.trim().is_empty() {
                    g4_ok = false;
                    diagnostics.push(Diagnostic::new(
                        "G4_OPERATOR_SEMANTICS",
                        "Filter 必须指定字段与目标值",
                        loc.as_str(),
                        "field 与 equals 均非空",
                        format!("field={}, equals={}", field, equals),
                        "补齐过滤字段名与目标值",
                    ));
                }
            }
            Operator::WindowAgg { window_sec, metric } => {
                if *window_sec == 0 || metric.trim().is_empty() {
                    g4_ok = false;
                    diagnostics.push(Diagnostic::new(
                        "G4_OPERATOR_SEMANTICS",
                        "窗口统计必须为正窗口且指定指标名",
                        loc.as_str(),
                        "window_sec > 0 且 metric 非空",
                        format!("window_sec={}, metric={}", window_sec, metric),
                        "设置大于 0 的业务时间窗口（秒）与指标名",
                    ));
                }
            }
            Operator::Compare { source_a, source_b, field } => {
                if source_a == source_b || field.trim().is_empty() {
                    g4_ok = false;
                    diagnostics.push(Diagnostic::new(
                        "G4_OPERATOR_SEMANTICS",
                        "跨源对账必须比较不同来源的同一字段",
                        loc.as_str(),
                        "source_a != source_b 且 field 非空",
                        format!("{} vs {}, field={}", source_a, source_b, field),
                        "指定两个不同的已注册来源与要比较的业务字段",
                    ));
                }
            }
            Operator::FoldLatest => {}
        }

        if idx > 0 && is_terminal(&operators[idx - 1]) {
            g4_ok = false;
            diagnostics.push(Diagnostic::new(
                "G4_OPERATOR_SEMANTICS",
                "WindowAgg / Compare 为终止算子，其后不得再接算子",
                loc.as_str(),
                "终止算子位于算子链末端",
                format!("{} 跟随在终止算子之后", kind),
                "把终止算子移到链尾，或拆分为两个独立视图",
            ));
        }
        if idx > 0 && matches!(op, Operator::FoldLatest) && matches!(operators[idx - 1], Operator::FoldLatest) {
            g4_ok = false;
            diagnostics.push(Diagnostic::new(
                "G4_OPERATOR_SEMANTICS",
                "禁止连续 FoldLatest",
                loc.as_str(),
                "每个实体只折叠一次到最新状态",
                "连续两次 FoldLatest",
                "删除重复的 FoldLatest",
            ));
        }
    }
    if g4_ok {
        passed.push("G4_OPERATOR_SEMANTICS");
    }

    // G5 · 来源边界：主来源与算子引用的来源都必须在已注册集合内
    if let Some(registered) = sources {
        let mut g5_ok = true;
        let available = registered.iter().cloned().collect::<Vec<_>>().join("、");
        let mut referenced: Vec<(String, String)> = vec![("source".into(), source.to_string())];
        referenced.extend(operators
            .iter()
            .enumerate()
            .flat_map(|(idx, op)| match op {
                Operator::Compare { source_a, source_b, .. } => vec![
                    (format!("operators[{}].source_a", idx), source_a.clone()),
                    (format!("operators[{}].source_b", idx), source_b.clone()),
                ],
                Operator::Join { right_source, .. } => {
                    vec![(format!("operators[{}].right_source", idx), right_source.clone())]
                }
                Operator::Filter { field, equals } if field == "source" => {
                    vec![(format!("operators[{}].equals", idx), equals.clone())]
                }
                _ => vec![],
            }));

        for (location, actual) in referenced {
            if !registered.contains(&actual) {
                g5_ok = false;
                diagnostics.push(Diagnostic::new(
                    "G5_SOURCE_BOUND",
                    "视图主来源与算子引用的来源都必须已注册",
                    location,
                    format!("已注册来源之一：{}", available),
                    actual,
                    format!("改用已注册来源（{}），或先接入该数据源", available),
                ));
            }
        }
        if g5_ok {
            passed.push("G5_SOURCE_BOUND");
        }
    }

    let _ = name;
    GateReport { passed, diagnostics }
}

/// G7 · Python 扩展点契约门禁：校验目标扩展点已注册，未知时给出完整候选与修复建议。
pub fn inspect_extension(name: &str, known: &[&str]) -> GateReport {
    if known.contains(&name) {
        return GateReport {
            passed: vec!["G7_PYTHON_CONTRACT"],
            diagnostics: vec![],
        };
    }
    GateReport {
        passed: vec![],
        diagnostics: vec![Diagnostic::new(
            "G7_PYTHON_CONTRACT",
            "Python 扩展点必须已注册且满足输入输出契约",
            format!("extensions.{}", name),
            format!("已注册扩展点之一：{}", known.join("、")),
            format!("未找到扩展点 {}", name),
            format!("从已注册扩展点中选择：{}，或先通过 extensions register 接入", known.join("、")),
        )],
    }
}

// ============================================================================
// S4 变更维护写门禁（G8_REGISTRY_WRITE）
// ============================================================================

fn g8_deny(location: impl Into<String>, expected: impl Into<String>, actual: impl Into<String>, hint: impl Into<String>) -> GateReport {
    GateReport {
        passed: vec![],
        diagnostics: vec![Diagnostic::new(
            "G8_REGISTRY_WRITE",
            "变更维护必须满足注册表写入约束",
            location,
            expected,
            actual,
            hint,
        )],
    }
}

/// 新增类写入的通用标识门禁：合法格式、非内置、不重复。
/// `strict_id` 为 true 时要求 ASCII 标识（视图/扩展点）；数据源名允许中文业务名称。
pub fn inspect_new_asset(
    asset: &str,
    id: &str,
    builtin: bool,
    exists: bool,
    strict_id: bool,
) -> GateReport {
    let valid = if strict_id {
        registry::valid_id(id)
    } else {
        !id.trim().is_empty() && id.len() <= 64 && !id.contains('/') && !id.contains('\\')
    };
    if !valid {
        return g8_deny(
            format!("{}.{}", asset, id),
            if strict_id { "字母/数字/下划线/连字符，长度 1..=64" } else { "非空业务名称，长度 1..=64，不含路径分隔符" },
            format!("实际标识：{}", id),
            if strict_id { "使用简短的 ASCII 业务标识，例如 custom-verdict" } else { "使用清晰的数据源业务名称，例如 自建判责日志" },
        );
    }
    if builtin {
        return g8_deny(
            format!("{}.{}", asset, id),
            "用户自定义标识（内置资产受保护）",
            format!("{} 是内置资产", id),
            "改用新的业务标识；内置定义不可覆盖或删除",
        );
    }
    if exists {
        return g8_deny(
            format!("{}.{}", asset, id),
            "尚不存在的标识",
            format!("{} 已存在", id),
            "如需修改请使用 update 命令，或先 delete 后再 create",
        );
    }
    GateReport { passed: vec!["G8_REGISTRY_WRITE"], diagnostics: vec![] }
}

/// 更新/删除类写入的通用标识门禁：目标存在且非内置。
pub fn inspect_existing_asset(
    asset: &str,
    id: &str,
    builtin: bool,
    exists: bool,
) -> GateReport {
    if builtin {
        return g8_deny(
            format!("{}.{}", asset, id),
            "用户自定义资产（内置资产受保护）",
            format!("{} 是内置资产", id),
            "内置视图与扩展点不可更新或删除，请新建自定义定义",
        );
    }
    if !exists {
        return g8_deny(
            format!("{}.{}", asset, id),
            "已存在的自定义资产",
            format!("未找到 {}", id),
            "先用 views list / extensions list / sources list 确认标识",
        );
    }
    GateReport { passed: vec!["G8_REGISTRY_WRITE"], diagnostics: vec![] }
}

/// 解析外部提交的算子链 JSON；非法协议直接产出 G8 诊断，不泄漏 serde 细节。
pub fn parse_operators_json(text: &str) -> Result<Vec<Operator>, GateReport> {
    let value: Value = serde_json::from_str(text).map_err(|e| {
        g8_deny(
            "operators",
            "合法 JSON 数组，元素为静态算子对象",
            format!("JSON 解析失败：{}", e),
            "示例：[{\"type\":\"FoldLatest\"}]",
        )
    })?;
    acl::operators_from_json(&value).map_err(|e| {
        g8_deny(
            "operators",
            "静态算子白名单（FoldLatest / Filter / WindowAgg / Compare / Join）",
            e.message,
            "只组合白名单算子；定制逻辑请下沉到 Python 判定器",
        )
    })
}
