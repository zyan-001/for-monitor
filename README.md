# for-monitor

事件驱动、Python 可插拔的**临时监控与数据实验平台**。Rust 宿主负责事件折叠、静态算子链与调度；业务自由度严格限制在两端——Python **adapter**（进入端）与 **rule**（产出端）；前端只提供五个极简页面用于查看，不做业务配置。

> 平台只是工具：暴露干净的抽象与契约，具体折叠/判定逻辑由业务侧按模板编写并登记。

## 快速开始

```bash
# 1. 构建并启动（默认只提供页面与 API，不执行定时任务）
cargo run -p monitor-server
# 浏览器打开 http://127.0.0.1:3000

# 2. 需要定时执行流水线时，显式指定周期（秒）
cargo run -p monitor-server -- --interval 5
# 也可在页面「定时任务」中启用/调整周期/手动执行
```

仓库自带两个 Excel 测试数据源（`python_plugins/data/*.xlsx`，标准库解析，零第三方依赖），启动后即可在五个页面看到真实数据、审计日志与命中告警。

## 五页界面

| 页面 | 内容 |
|---|---|
| 数据源 | 已登记 adapter 名称、状态图标（绿勾=已加载可用 / 空心圆=未加载可用 / 红叉=不可用）、刷新验活、加载/移除 |
| 规则 | 同上，管理已登记 rule |
| 视图 | 可折叠视图清单 + 当前数据（惰性求值） |
| 日志 | `序列 \| 时间 \| 动作 \| 输入 \| 输出` |
| 告警 | `序列 \| 时间 \| 命中的规则id \| 告警内容` |
| 定时任务 | 周期/启用配置、手动执行、执行记录 |

## 插件契约

```
python_plugins/
├── interface/adapter.py      # AdapterInterface.collect(context) -> list[dict]
├── interface/rule.py         # RuleInterface.evaluate(rows) -> dict
├── adapters/*.py             # 继承模板，实现 collect()
├── rules/*.py                # 继承模板，实现 evaluate()
├── data/*.xlsx               # 示例数据源（可换成真实导出）
└── register.json             # 唯一登记来源，决定加载与移除状态
```

- adapter 登记 `{name, script, source, loaded}`，rule 登记 `{name, script, view, loaded}`；`script` 须位于 `adapters/` 或 `rules/` 下。
- 平台用 `importlib` 探针校验「继承模板 + 实现约定方法 + 样例输出符合契约」，通过才允许加载。
- 统一变更事件字段：`entity_id / seq / event_time / event_type / before / after / source / entity`。
- 独立子进程执行 + 超时 kill + stderr 采集，异常不中断宿主，并写审计日志与告警。
- 环境变量 `MONITOR_PLUGIN_REGISTER` 可覆盖登记文件，`MONITOR_REGISTRY_PATH` 可覆盖运行态注册表。

## 架构要点

`adapters → 统一变更事件 → 视图（Rust 静态算子链）→ rules → 结果记录 / 告警 / 审计日志`

- **事件第一等公民**：当前状态 = 事件流折叠；支持改判、撤销、乱序按 `seq` 收敛。
- **懒视图**：只存算子链定义，谁查谁现算，无"就绪"状态，不做预计算。
- **静态算子链**：`FoldLatest / Filter / WindowAgg / Compare / Join`，白名单，不使用 SQL / Calcite。
- **无状态快照重算**：不跨次去重，改判导致命中翻转是忠实反映。
- **按需定时**：默认不跑定时任务；周期限定 1..=86400 秒，后台每秒读配置，页面改动即时生效。
- **分层**：`monitor-core` 纯净领域层 / `monitor-server` 深模块 + `acl.rs` 唯一防腐层 + 薄路由 / `monitor-cli` 渐进门禁。

## 工程与验证

```bash
cargo test --workspace          # 92 passed / 0 failed / 0 warnings
monitor-cli views list          # CLI 只读观测
monitor-cli check               # 门禁体检
```

详细契约与决策见 `docs/`：`architecture-decisions.md`（D1–D19）、`acceptance-criteria.md`（M0–M7）、`cli-contract.md`、`python-extensions.md`。
