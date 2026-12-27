#![allow(non_snake_case)]
//! S4 变更维护与结果记录的业务验收测试（先红后绿）。
//! 严格门禁、原子持久化、Python 来源接入、结果记录无条件落盘。

use monitor_cli::execute;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

static LOCK: Mutex<()> = Mutex::new(());
static COUNTER: AtomicU64 = AtomicU64::new(0);

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

struct IsolatedRegistry {
    path: PathBuf,
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl IsolatedRegistry {
    fn new() -> Self {
        let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "monitor-cli-s4-{}-{}.json",
            std::process::id(),
            n
        ));
        std::env::set_var("MONITOR_REGISTRY_PATH", &path);
        Self { path, _guard: guard }
    }
}

impl Drop for IsolatedRegistry {
    fn drop(&mut self) {
        std::fs::remove_file(&self.path).ok();
        std::env::remove_var("MONITOR_REGISTRY_PATH");
    }
}

#[test]
fn 创建的视图立即进入清单且惰性定义不触发求值() {
    let _iso = IsolatedRegistry::new();
    let created = execute(&args(&[
        "views", "create", "my-verdict",
        "--name", "我的判责视图",
        "--description", "实验视图",
        "--source", "判责引擎CDC",
        "--operators", r#"[{"type":"FoldLatest"}]"#,
        "--json",
    ]));
    assert_eq!(created.status, "ok", "{}", created.stdout);

    let shown = execute(&args(&["views", "show", "my-verdict", "--json"]));
    assert_eq!(shown.status, "ok", "{}", shown.stdout);
    assert_eq!(shown.json["data"]["view"]["name"], "我的判责视图");
    assert_eq!(shown.json["data"]["lazy"], true);

    let list = execute(&args(&["views", "list", "--json"]));
    assert_eq!(list.status, "ok");
    assert!(list.json["data"]["views"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["id"] == "my-verdict"));
}

#[test]
fn 非法算子链被门禁拒绝且不会写入注册表() {
    let _iso = IsolatedRegistry::new();
    let denied = execute(&args(&[
        "views", "create", "bad-view",
        "--name", "非法视图",
        "--source", "判责引擎CDC",
        "--operators", r#"[{"type":"Join","right_source":"订单CDC","entity_field":"entity_id"}]"#,
        "--json",
    ]));
    assert_eq!(denied.status, "denied");
    assert!(denied.json["gate"]["failed"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c == "G4_OPERATOR_SEMANTICS"));
    assert!(!denied.json["diagnostics"].as_array().unwrap().is_empty());

    let shown = execute(&args(&["views", "show", "bad-view", "--json"]));
    assert_eq!(shown.status, "denied", "被拒绝的视图不得落盘");
}

#[test]
fn 引用未注册来源被门禁G5拒绝() {
    let _iso = IsolatedRegistry::new();
    let denied = execute(&args(&[
        "views", "create", "bad-source-view",
        "--name", "越界来源视图",
        "--source", "不存在的源",
        "--operators", r#"[{"type":"FoldLatest"}]"#,
        "--json",
    ]));
    assert_eq!(denied.status, "denied");
    assert!(denied.json["gate"]["failed"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c == "G5_SOURCE_BOUND"));
}

#[test]
fn 内置视图不可覆盖也不可删除() {
    let _iso = IsolatedRegistry::new();
    let overwrite = execute(&args(&[
        "views", "create", "current-verdict",
        "--name", "覆盖内置",
        "--source", "判责引擎CDC",
        "--operators", r#"[{"type":"FoldLatest"}]"#,
        "--json",
    ]));
    assert_eq!(overwrite.status, "denied");
    assert!(overwrite.json["gate"]["failed"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c == "G8_REGISTRY_WRITE"));

    let delete = execute(&args(&["views", "delete", "current-verdict", "--json"]));
    assert_eq!(delete.status, "denied");
    assert!(delete.json["gate"]["failed"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c == "G8_REGISTRY_WRITE"));
}

#[test]
fn 更新与删除自定义视图后目录如实反映() {
    let _iso = IsolatedRegistry::new();
    assert_eq!(execute(&args(&[
        "views", "create", "temp-view",
        "--name", "初始名称",
        "--source", "判责引擎CDC",
        "--operators", r#"[{"type":"FoldLatest"}]"#,
    ])).status, "ok");

    let updated = execute(&args(&[
        "views", "update", "temp-view",
        "--name", "更新后的名称",
        "--operators", r#"[{"type":"FoldLatest"},{"type":"Filter","field":"verdict","equals":"有责"}]"#,
        "--json",
    ]));
    assert_eq!(updated.status, "ok", "{}", updated.stdout);

    let shown = execute(&args(&["views", "show", "temp-view", "--json"]));
    assert_eq!(shown.json["data"]["view"]["name"], "更新后的名称");
    assert_eq!(shown.json["data"]["operators"].as_array().unwrap().len(), 2);

    let data = execute(&args(&["views", "data", "temp-view", "--json"]));
    assert_eq!(data.status, "ok", "{}", data.stdout);
    assert_eq!(data.json["data"]["row_count"], 1, "仅 L-4 为有责");

    let trace = execute(&args(&["views", "trace", "temp-view", "--json"]));
    assert_eq!(trace.json["data"]["result"]["rows"], data.json["data"]["rows"],
        "数据与轨迹必须同源");

    let deleted = execute(&args(&["views", "delete", "temp-view", "--json"]));
    assert_eq!(deleted.status, "ok");
    let after = execute(&args(&["views", "show", "temp-view", "--json"]));
    assert_eq!(after.status, "denied");
}

#[test]
fn 注册Python扩展点需通过契约体检且脚本缺失被拒() {
    let _iso = IsolatedRegistry::new();
    let missing = execute(&args(&[
        "extensions", "register", "broken-adapter",
        "--kind", "adapter",
        "--script", "python_plugins/not_exist.py",
        "--json",
    ]));
    assert_eq!(missing.status, "denied");
    assert!(missing.json["gate"]["failed"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c == "G7_PYTHON_CONTRACT"));

    let ok = execute(&args(&[
        "extensions", "register", "my-verdict-adapter",
        "--kind", "adapter",
        "--script", "python_plugins/adapters/verdict_log_adapter.py",
        "--json",
    ]));
    assert_eq!(ok.status, "ok", "{}", ok.stdout);

    let listed = execute(&args(&["extensions", "list", "--json"]));
    assert_eq!(listed.status, "ok");
    assert!(listed.json["data"]["extensions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["name"] == "my-verdict-adapter"));
}

#[test]
fn 注册Python数据源后视图消费其真实变更事件() {
    let _iso = IsolatedRegistry::new();
    assert_eq!(execute(&args(&[
        "extensions", "register", "log-adapter",
        "--kind", "adapter",
        "--script", "python_plugins/adapters/verdict_log_adapter.py",
    ])).status, "ok");

    assert_eq!(execute(&args(&[
        "sources", "register", "自建判责日志",
        "--adapter", "log-adapter",
        "--context", r#"{"source":"自建判责日志"}"#,
    ])).status, "ok");

    assert_eq!(execute(&args(&[
        "views", "create", "custom-log-view",
        "--name", "自建日志判责",
        "--source", "自建判责日志",
        "--operators", r#"[{"type":"FoldLatest"}]"#,
    ])).status, "ok");

    let data = execute(&args(&["views", "data", "custom-log-view", "--json"]));
    assert_eq!(data.status, "ok", "{}", data.stdout);
    assert!(data.json["data"]["row_count"].as_u64().unwrap() > 0,
        "应消费 Python adapter 产出的真实事件");
    assert!(data.json["data"]["events"]["by_source"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s == "自建判责日志"));
}

#[test]
fn 执行一次评估后结果记录无条件落盘且可查询() {
    let _iso = IsolatedRegistry::new();
    let run = execute(&args(&["run", "current-verdict", "--json"]));
    assert_eq!(run.status, "ok", "{}", run.stdout);
    assert!(run.json["data"]["record"]["verdict"].is_object());

    let results = execute(&args(&["results", "list", "--json"]));
    assert_eq!(results.status, "ok", "{}", results.stdout);
    assert!(results.json["data"]["count"].as_u64().unwrap() >= 1);
    assert_eq!(results.json["data"]["results"][0]["rule"], "current-verdict");
    assert!(results.json["data"]["results"][0]["verdict"]["reason"].is_string());
}
