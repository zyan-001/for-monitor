//! 深模块：Python 插件登记、模板一致性验活与加载/移除。
//!
//! 登记来源是 `python_plugins/register.json`；插件必须位于 `adapters/` 或 `rules/`
//! 子目录，继承 `interface/` 下对应模板并实现约定方法，才可通过验活与加载。
//! 本模块隐藏文件定位、模板探针、进程隔离与原子写，对外只暴露业务动作。

use crate::acl::{self, Protocol};
use crate::python::{self, ExtensionFailure, ExtensionKind, ExtensionSpec, ScriptSource};
use crate::registry;
use monitor_core::event::ChangeEvent;
use monitor_core::evaluator::Verdict;
use monitor_core::Row;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// 插件类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginKind {
    Adapter,
    Rule,
}

impl PluginKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PluginKind::Adapter => "adapter",
            PluginKind::Rule => "rule",
        }
    }

    pub fn dir(self) -> &'static str {
        match self {
            PluginKind::Adapter => "adapters",
            PluginKind::Rule => "rules",
        }
    }

    pub fn interface(self) -> &'static str {
        match self {
            PluginKind::Adapter => "interface/adapter.py",
            PluginKind::Rule => "interface/rule.py",
        }
    }

    pub fn base_class(self) -> &'static str {
        match self {
            PluginKind::Adapter => "AdapterInterface",
            PluginKind::Rule => "RuleInterface",
        }
    }

    pub fn method(self) -> &'static str {
        match self {
            PluginKind::Adapter => "collect",
            PluginKind::Rule => "evaluate",
        }
    }
}

/// 注册文件中的一项插件登记。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PluginEntry {
    pub name: String,
    pub script: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub view: String,
    #[serde(default)]
    pub loaded: bool,
}

/// 插件注册文件（唯一登记来源）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginRegister {
    pub schema_version: String,
    #[serde(default)]
    pub adapters: Vec<PluginEntry>,
    #[serde(default)]
    pub rules: Vec<PluginEntry>,
}

impl Default for PluginRegister {
    fn default() -> Self {
        Self {
            schema_version: "1.0".into(),
            adapters: Vec::new(),
            rules: Vec::new(),
        }
    }
}

impl PluginRegister {
    fn entries_mut(&mut self, kind: PluginKind) -> &mut Vec<PluginEntry> {
        match kind {
            PluginKind::Adapter => &mut self.adapters,
            PluginKind::Rule => &mut self.rules,
        }
    }
}

/// 验活报告（只看 ok 与简短说明）。
#[derive(Debug, Clone)]
pub struct CheckReport {
    pub ok: bool,
    pub detail: String,
}

/// 注册文件路径，支持 MONITOR_PLUGIN_REGISTER 覆盖（便于隔离测试与部署）。
pub fn register_path() -> PathBuf {
    if let Some(path) = std::env::var_os("MONITOR_PLUGIN_REGISTER") {
        if !path.is_empty() {
            return PathBuf::from(path);
        }
    }
    registry::workspace_root().join("python_plugins").join("register.json")
}

pub fn load_from(path: &Path) -> Result<PluginRegister, String> {
    if !path.exists() {
        return Ok(PluginRegister::default());
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("无法读取插件注册文件 {}：{}", path.display(), e))?;
    if text.trim().is_empty() {
        return Ok(PluginRegister::default());
    }
    let reg: PluginRegister = serde_json::from_str(&text)
        .map_err(|e| format!("插件注册文件 {} 损坏：{}", path.display(), e))?;
    if reg.schema_version != "1.0" {
        return Err(format!("插件注册文件版本不兼容：期望 1.0，实际 {}", reg.schema_version));
    }
    Ok(reg)
}

pub fn load() -> Result<PluginRegister, String> {
    load_from(&register_path())
}

fn save_to(path: &Path, reg: &PluginRegister) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("无法创建插件目录 {}：{}", parent.display(), e))?;
    }
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(reg)
        .map_err(|e| format!("插件注册文件序列化失败：{}", e))?;
    std::fs::write(&tmp, text)
        .map_err(|e| format!("无法写入临时注册文件 {}：{}", tmp.display(), e))?;
    if path.exists() {
        std::fs::remove_file(path)
            .map_err(|e| format!("无法替换旧注册文件 {}：{}", path.display(), e))?;
    }
    std::fs::rename(&tmp, path)
        .map_err(|e| format!("无法提交注册文件 {}：{}", path.display(), e))?;
    Ok(())
}

fn save(reg: &PluginRegister) -> Result<(), String> {
    save_to(&register_path(), reg)
}

/// 已登记插件清单（只读，不执行脚本）。
pub fn entries(kind: PluginKind) -> Vec<PluginEntry> {
    let reg = load().unwrap_or_default();
    match kind {
        PluginKind::Adapter => reg.adapters,
        PluginKind::Rule => reg.rules,
    }
}

pub fn adapters() -> Vec<PluginEntry> {
    entries(PluginKind::Adapter)
}

pub fn rules() -> Vec<PluginEntry> {
    entries(PluginKind::Rule)
}

pub fn find(kind: PluginKind, name: &str) -> Option<PluginEntry> {
    entries(kind).into_iter().find(|e| e.name == name)
}

/// 已加载 adapter 声明的来源名（用于视图消费与 G5 来源边界）。
pub fn loaded_sources() -> std::collections::BTreeSet<String> {
    adapters()
        .into_iter()
        .filter(|e| e.loaded && !e.source.trim().is_empty())
        .map(|e| e.source)
        .collect()
}

/// 查找产出指定来源的已加载 adapter。
pub fn adapter_for_source(source: &str) -> Option<PluginEntry> {
    adapters().into_iter().find(|e| e.loaded && e.source == source)
}

/// 已加载且绑定指定视图的规则。
pub fn rule_for_view(view_id: &str) -> Option<PluginEntry> {
    rules().into_iter().find(|e| e.loaded && e.view == view_id)
}

fn script_path(entry: &PluginEntry, kind: PluginKind) -> Result<PathBuf, String> {
    let relative = PathBuf::from(&entry.script);
    let allowed_prefix = format!("{}/", kind.dir());
    let relative_str = entry.script.replace('\\', "/");
    if !relative_str.starts_with(&allowed_prefix) || relative_str.contains("..") {
        return Err(format!(
            "{} 必须位于 python_plugins/{}/ 下，实际 {}",
            entry.name, kind.dir(), entry.script
        ));
    }
    Ok(registry::workspace_root().join("python_plugins").join(relative))
}

fn spec_of(entry: &PluginEntry, kind: PluginKind) -> Result<ExtensionSpec, String> {
    let path = script_path(entry, kind)?;
    if !path.exists() {
        return Err(format!("脚本不存在：{}", path.display()));
    }
    let ext_kind = match kind {
        PluginKind::Adapter => ExtensionKind::Adapter,
        PluginKind::Rule => ExtensionKind::Evaluator,
    };
    Ok(ExtensionSpec {
        name: entry.name.clone(),
        kind: ext_kind,
        script: ScriptSource::File(path.to_string_lossy().into_owned()),
        timeout_ms: 5000,
        protocol: Protocol::Json,
    })
}

/// 模板一致性探针：加载 interface 模板与插件脚本，校验继承与实现，并执行一次样例调用。
const PROBE: &str = r#"
import importlib.util, json, sys

iface_path, script_path, kind, sample = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4]
base_name = 'AdapterInterface' if kind == 'adapter' else 'RuleInterface'
method = 'collect' if kind == 'adapter' else 'evaluate'

def load(path, name):
    spec = importlib.util.spec_from_file_location(name, path)
    if spec is None or spec.loader is None:
        raise RuntimeError('无法加载模块 ' + path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod

try:
    iface_name = 'adapter' if kind == 'adapter' else 'rule'
    iface = load(iface_path, iface_name)
    sys.modules[iface_name] = iface
    base = getattr(iface, base_name)
    mod = load(script_path, 'monitor_plugin')
    classes = [v for v in vars(mod).values()
               if isinstance(v, type) and issubclass(v, base) and v is not base]
    if not classes:
        print(json.dumps({'ok': False, 'detail': '未继承 ' + base_name}, ensure_ascii=False))
        sys.exit(0)
    cls = classes[0]
    if method not in cls.__dict__:
        print(json.dumps({'ok': False, 'detail': '未实现 ' + method + '()'}, ensure_ascii=False))
        sys.exit(0)
    payload = cls().evaluate(json.loads(sample)) if kind == 'rule' else cls().collect(json.loads(sample))
    print(json.dumps({'ok': True, 'detail': '模板契约通过', 'payload': payload}, ensure_ascii=False))
except Exception as exc:
    print(json.dumps({'ok': False, 'detail': '%s: %s' % (type(exc).__name__, exc)}, ensure_ascii=False))
"#;

fn probe(entry: &PluginEntry, kind: PluginKind) -> Result<CheckReport, String> {
    let script = script_path(entry, kind)?;
    let iface = registry::workspace_root().join("python_plugins").join(kind.interface());
    if !iface.exists() {
        return Err(format!("模板文件不存在：{}", iface.display()));
    }
    let sample = match kind {
        PluginKind::Adapter => r#"{"source":"判责引擎日志"}"#,
        PluginKind::Rule => r#"[{"entity_id":"L-1","verdict":"有责"}]"#,
    };
    let args = vec![
        iface.to_string_lossy().into_owned(),
        script.to_string_lossy().into_owned(),
        kind.as_str().to_string(),
        sample.to_string(),
    ];
    let (stdout, stderr, _elapsed) = python::invoke_inline(PROBE, &args, 5000)
        .map_err(|e: ExtensionFailure| format!("{}: {}", e.code, e.message))?;
    let value: serde_json::Value = serde_json::from_str(stdout.trim())
        .map_err(|e| format!("模板探针输出非法：{}；stderr={}", e, stderr.trim()))?;
    if value["ok"] != true {
        return Ok(CheckReport {
            ok: false,
            detail: value["detail"].as_str().unwrap_or("未满足模板契约").to_string(),
        });
    }
    let payload = serde_json::to_string(&value["payload"]).unwrap_or_default();
    let detail = match kind {
        PluginKind::Adapter => {
            let events = acl::events_from_json(&payload)
                .map_err(|e| format!("输出不满足统一变更事件契约：{}", e.message))?;
            format!("正常，产出 {} 条变更事件", events.len())
        }
        PluginKind::Rule => {
            let verdict = acl::verdict_from_json(&payload)
                .map_err(|e| format!("输出不满足 Verdict 契约：{}", e.message))?;
            format!("正常，样例命中={}", verdict.hit)
        }
    };
    Ok(CheckReport { ok: true, detail })
}

/// 验活：模板继承与方法实现校验 + 样例执行 + 输出契约校验。
pub fn check(kind: PluginKind, name: &str) -> Result<CheckReport, String> {
    let entry = find(kind, name).ok_or_else(|| format!("未登记 {} {}", kind.as_str(), name))?;
    probe(&entry, kind)
}

/// 加载/卸载插件。加载前必须通过模板验活；卸载仅改登记状态。
pub fn set_loaded(kind: PluginKind, name: &str, loaded: bool) -> Result<PluginEntry, String> {
    let mut reg = load()?;
    let idx = reg.entries_mut(kind).iter().position(|e| e.name == name)
        .ok_or_else(|| format!("未登记 {} {}", kind.as_str(), name))?;
    if loaded {
        let report = probe(&reg.entries_mut(kind)[idx], kind)?;
        if !report.ok {
            return Err(format!("模板验活未通过：{}", report.detail));
        }
    }
    reg.entries_mut(kind)[idx].loaded = loaded;
    let entry = reg.entries_mut(kind)[idx].clone();
    save(&reg)?;
    Ok(entry)
}

/// 从注册文件移除登记（不删除脚本文件）。
pub fn remove(kind: PluginKind, name: &str) -> Result<(), String> {
    let mut reg = load()?;
    let before = reg.entries_mut(kind).len();
    reg.entries_mut(kind).retain(|e| e.name != name);
    if reg.entries_mut(kind).len() == before {
        return Err(format!("未登记 {} {}", kind.as_str(), name));
    }
    save(&reg)
}

/// 执行 adapter，产出统一变更事件。
pub fn run_adapter(entry: &PluginEntry, context: &str) -> Result<Vec<ChangeEvent>, String> {
    let spec = spec_of(entry, PluginKind::Adapter)?;
    python::run_adapter(&spec, context).map_err(|e| format!("{}: {}", e.code, e.message))
}

/// 执行 rule，产出 Verdict。
pub fn run_rule(entry: &PluginEntry, rows: &[Row]) -> Result<Verdict, String> {
    let spec = spec_of(entry, PluginKind::Rule)?;
    python::run_evaluator(&spec, rows).map_err(|e| format!("{}: {}", e.code, e.message))
}

/// 供 CLI 复用的扩展点清单：登记文件 + 命令行自定义扩展点。
pub fn extension_specs() -> Vec<ExtensionSpec> {
    let mut specs = Vec::new();
    for entry in adapters() {
        if let Ok(spec) = spec_of(&entry, PluginKind::Adapter) {
            specs.push(spec);
        }
    }
    for entry in rules() {
        if let Ok(spec) = spec_of(&entry, PluginKind::Rule) {
            specs.push(spec);
        }
    }
    if let Ok(reg) = registry::load() {
        for def in &reg.extensions {
            if let Some(spec) = ExtensionSpec::from_def(def) {
                specs.push(spec);
            }
        }
    }
    specs
}
