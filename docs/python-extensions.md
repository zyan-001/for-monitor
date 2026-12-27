# Python 插件目录、模板与登记契约（D15 / D17）

> 决策：**adapters 与 rules 都支持 Python 高自由度定制**，位于 Rust 静态算子链两端。
> 只要继承 `interface/` 对应模板且登记在 `python_plugins/register.json`，即可被平台注册、验活、加载与移除。

## 一、目录结构

```
python_plugins/
├── interface/
│   ├── adapter.py     # AdapterInterface + run(adapter, context)
│   └── rule.py        # RuleInterface + run(rule, rows)
├── adapters/          # 数据进入端插件（继承 AdapterInterface，实现 collect(context)）
│   └── verdict_log_adapter.py
├── rules/             # 结论产出端插件（继承 RuleInterface，实现 evaluate(rows)）
│   └── verdict_rule.py
└── register.json      # 唯一登记来源：adapters / rules 清单与 loaded 状态
```

## 二、模板契约

- **adapter**：继承 `interface/adapter.py` 的 `AdapterInterface`，实现 `collect(context) -> list[dict]`，输出统一变更事件数组（`entity_id / seq / event_time / event_type / source / before / after`）；入口用 `run(YourAdapter(), context)`。
- **rule**：继承 `interface/rule.py` 的 `RuleInterface`，实现 `evaluate(rows) -> dict`，输出 `{"hit": bool, "reason": str, "evidence": [str]}`；入口用 `run(YourRule(), rows)`。
- 插件脚本位于 `adapters/` 或 `rules/` 下，并通过相对路径把 `interface/` 加入 `sys.path` 导入模板。

**登记文件示例**

```json
{
  "schema_version": "1.0",
  "adapters": [
    { "name": "verdict-log-adapter", "script": "adapters/verdict_log_adapter.py", "source": "判责引擎日志", "loaded": true }
  ],
  "rules": [
    { "name": "verdict-evaluator", "script": "rules/verdict_rule.py", "view": "current-verdict", "loaded": true }
  ]
}
```

- `source`：adapter 事件归属的数据源名；已加载 adapter 优先于内置样例源，直接进入视图。
- `view`：rule 绑定的视图 ID；已加载 rule 在调度周期中评估该视图的结果集。
- `loaded`：是否加载进运行流水线。加载前必须通过模板验活；移除仅删除登记项，不删除脚本文件。
- 路径支持 `MONITOR_PLUGIN_REGISTER` 覆盖，便于隔离测试与部署。

## 三、模板验活（验活按钮 / `check`）

`plugins.rs` 的探针使用 `importlib` 同时加载模板与插件脚本，严格校验：
1. 插件中存在继承 `AdapterInterface` / `RuleInterface` 的类；
2. 该类在自身 `__dict__` 中实现了 `collect` / `evaluate`；
3. 以样例输入实际调用一次，输出经 ACL 校验满足统一变更事件 / Verdict schema。

未通过验活则拒绝加载，返回简短失败说明。

## 四、进程隔离与防腐层

- `monitor-core` 保持纯净，不依赖 serde / 进程 / HTTP。
- `monitor-server/src/python.rs`：统一进程执行器（独立子进程、超时 kill、stderr 采集、退出码检查）；`invoke_inline` 供模板探针复用。
- `monitor-server/src/acl.rs`：唯一协议翻译层，JSON / Arrow IPC ↔ 领域模型，含精确下标诊断。
- `monitor-server/src/plugins.rs`：深模块，对外仅暴露登记读取、验活、加载/移除、执行与扩展点清单。
- `monitor-server/src/audit.rs`：审计日志与告警深模块，采集/评估/验活/加载/移除及异常均留痕。

## 五、流水线与操作面

```
已加载 adapters ──▶ 统一变更事件 ──▶ 视图（Rust 静态算子链）──▶ 已加载 rules ──▶ 结果记录 + 审计日志 + 异常/命中告警
```

- 定时任务**仅在显式指定周期时启动**：`monitor-server --interval <秒>` 或 `MONITOR_SCHEDULER_INTERVAL_SEC=<秒>`；未指定则只提供只读 HTTP 与前端页面。
- 前端五页（数据源 / 规则 / 视图 / 日志 / 告警）通过 HTTP 接口查看登记、验活、加载、移除、查看视图数据与日志告警，页面不展示任何指定外字段。
- CLI 仍保留 `extensions list/check/run/register` 与 `sources register`、`views create/update/delete`、`run`、`results list`，与登记文件同源。
