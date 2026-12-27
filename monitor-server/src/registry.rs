//! 深模块：S4 变更维护的持久化注册中心。
//!
//! 对外只暴露「加载 / 保存 / 内置资产边界 / 结果记录追加」这几类业务动作，
//! 隐藏文件路径解析、原子写、结构版本、损坏诊断与结果记录裁剪等复杂度。
//! 本模块只存数据，不依赖 catalog / python，避免循环依赖；跨模块编排交给上层。

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// 内置样例视图（不可被用户定义覆盖或删除）。
pub const BUILTIN_VIEWS: &[&str] = &[
    "current-verdict",
    "verdict-trend",
    "inconsistency",
    "fine-detail",
];

/// 内置样例来源（由内置表构造事件，不可重名覆盖）。
pub const BUILTIN_SOURCES: &[&str] = &[
    "判责引擎CDC",
    "判责引擎日志",
    "人工认定CDC",
    "订单CDC",
];

/// 内置 Python 扩展点（不可重名覆盖）。
pub const BUILTIN_EXTENSIONS: &[&str] = &["verdict-log-adapter", "verdict-evaluator"];

/// 结果/日志/告警/定时执行记录保留上限（防止注册表无限膨胀）。
const MAX_RESULTS: usize = 1000;
const MAX_LOGS: usize = 1000;
const MAX_ALERTS: usize = 1000;
const MAX_TICKS: usize = 200;

/// 从当前 crate 目录向上定位 workspace 根，保证任意 cwd 下均可定位资源。
pub fn workspace_root() -> PathBuf {
    let mut dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for _ in 0..5 {
        let manifest = dir.join("Cargo.toml");
        if let Ok(text) = std::fs::read_to_string(&manifest) {
            if text.contains("[workspace]") {
                return dir;
            }
        }
        if !dir.pop() {
            break;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// 注册表默认路径，支持 MONITOR_REGISTRY_PATH 覆盖（便于隔离测试与部署）。
pub fn registry_path() -> PathBuf {
    if let Some(path) = std::env::var_os("MONITOR_REGISTRY_PATH") {
        if !path.is_empty() {
            return PathBuf::from(path);
        }
    }
    workspace_root().join("data").join("registry.json")
}

/// 用户自定义视图定义（算子链以 ACL 协议 JSON 表达，core 不依赖 serde）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ViewDef {
    pub id: String,
    pub name: String,
    pub description: String,
    pub source: String,
    pub operators: Vec<serde_json::Value>,
}

/// 用户注册数据源：通过已注册的 Python adapter 采集统一变更事件。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SourceDef {
    pub name: String,
    pub adapter: String,
    pub context: String,
}

/// 用户注册 Python 扩展点定义。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExtensionDef {
    pub name: String,
    pub kind: String,
    pub script: String,
    pub protocol: String,
    pub timeout_ms: u64,
}

/// 定时任务配置（默认不启用，需显式指定或页面开启）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SchedulerConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_interval_sec")]
    pub interval_sec: u64,
}

fn default_interval_sec() -> u64 {
    60
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self { enabled: false, interval_sec: default_interval_sec() }
    }
}

/// 注册表快照（唯一持久化结构）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Registry {
    pub schema_version: String,
    pub views: Vec<ViewDef>,
    pub sources: Vec<SourceDef>,
    pub extensions: Vec<ExtensionDef>,
    pub results: Vec<serde_json::Value>,
    #[serde(default)]
    pub logs: Vec<serde_json::Value>,
    #[serde(default)]
    pub alerts: Vec<serde_json::Value>,
    #[serde(default)]
    pub scheduler: SchedulerConfig,
    #[serde(default)]
    pub ticks: Vec<serde_json::Value>,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            schema_version: "1.0".into(),
            views: Vec::new(),
            sources: Vec::new(),
            extensions: Vec::new(),
            results: Vec::new(),
            logs: Vec::new(),
            alerts: Vec::new(),
            scheduler: SchedulerConfig::default(),
            ticks: Vec::new(),
        }
    }
}

impl Registry {
    /// 追加一条结果记录（命中与否都记），超出上限时丢弃最旧记录。
    pub fn append_result(&mut self, record: serde_json::Value) {
        self.results.push(record);
        if self.results.len() > MAX_RESULTS {
            let excess = self.results.len() - MAX_RESULTS;
            self.results.drain(0..excess);
        }
    }

    /// 审计日志单调递增序号。
    pub fn next_log_seq(&self) -> u64 {
        self.logs.last().and_then(|v| v["seq"].as_u64()).unwrap_or(0) + 1
    }

    /// 告警单调递增序号。
    pub fn next_alert_seq(&self) -> u64 {
        self.alerts.last().and_then(|v| v["seq"].as_u64()).unwrap_or(0) + 1
    }

    pub fn append_log(&mut self, entry: serde_json::Value) {
        self.logs.push(entry);
        if self.logs.len() > MAX_LOGS {
            let excess = self.logs.len() - MAX_LOGS;
            self.logs.drain(0..excess);
        }
    }

    pub fn append_alert(&mut self, entry: serde_json::Value) {
        self.alerts.push(entry);
        if self.alerts.len() > MAX_ALERTS {
            let excess = self.alerts.len() - MAX_ALERTS;
            self.alerts.drain(0..excess);
        }
    }

    /// 定时执行记录单调递增序号。
    pub fn next_tick_seq(&self) -> u64 {
        self.ticks.last().and_then(|v| v["seq"].as_u64()).unwrap_or(0) + 1
    }

    pub fn append_tick(&mut self, entry: serde_json::Value) {
        self.ticks.push(entry);
        if self.ticks.len() > MAX_TICKS {
            let excess = self.ticks.len() - MAX_TICKS;
            self.ticks.drain(0..excess);
        }
    }
}

pub fn is_builtin_view(id: &str) -> bool {
    BUILTIN_VIEWS.contains(&id)
}

pub fn is_builtin_source(name: &str) -> bool {
    BUILTIN_SOURCES.contains(&name)
}

pub fn is_builtin_extension(name: &str) -> bool {
    BUILTIN_EXTENSIONS.contains(&name)
}

/// 合法的业务标识：字母 / 数字 / 下划线 / 连字符。
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// 从指定路径加载注册表；不存在时返回空注册表；损坏时返回明确诊断。
pub fn load_from(path: &Path) -> Result<Registry, String> {
    if !path.exists() {
        return Ok(Registry::default());
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("无法读取注册表 {}：{}", path.display(), e))?;
    if text.trim().is_empty() {
        return Ok(Registry::default());
    }
    let reg: Registry = serde_json::from_str(&text)
        .map_err(|e| format!("注册表 {} 损坏：{}", path.display(), e))?;
    if reg.schema_version != "1.0" {
        return Err(format!(
            "注册表 schema_version 不兼容：期望 1.0，实际 {}",
            reg.schema_version
        ));
    }
    Ok(reg)
}

/// 从默认路径加载注册表。
pub fn load() -> Result<Registry, String> {
    load_from(&registry_path())
}

/// 原子保存到指定路径（临时文件 + 替换），失败不留半成品。
pub fn save_to(path: &Path, reg: &Registry) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("无法创建注册表目录 {}：{}", parent.display(), e))?;
    }
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(reg)
        .map_err(|e| format!("注册表序列化失败：{}", e))?;
    std::fs::write(&tmp, text)
        .map_err(|e| format!("无法写入临时注册表 {}：{}", tmp.display(), e))?;
    if path.exists() {
        std::fs::remove_file(path)
            .map_err(|e| format!("无法替换旧注册表 {}：{}", path.display(), e))?;
    }
    std::fs::rename(&tmp, path)
        .map_err(|e| format!("无法提交注册表 {}：{}", path.display(), e))?;
    Ok(())
}

/// 原子保存到默认路径。
pub fn save(reg: &Registry) -> Result<(), String> {
    save_to(&registry_path(), reg)
}
