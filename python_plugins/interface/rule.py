"""Rule 模板：继承 RuleInterface 并实现 evaluate(rows) -> dict。

契约：
- 输入为视图结果集（JSON 行数组）；
- 输出为 {"hit": bool, "reason": str, "evidence": [str]}；
- 使用 run(YourRule(), rows) 作为入口即可接入平台。
"""

import json
import sys


class RuleInterface:
    def evaluate(self, rows: list) -> dict:
        raise NotImplementedError("请实现 evaluate(rows) 并返回 {'hit', 'reason', 'evidence'}")


def run(rule: RuleInterface, rows: list) -> None:
    verdict = rule.evaluate(rows)
    if not isinstance(verdict, dict) or not isinstance(verdict.get("hit"), bool):
        raise TypeError("evaluate(rows) 必须返回含布尔 hit 的字典")
    print(json.dumps({
        "hit": verdict["hit"],
        "reason": verdict.get("reason", ""),
        "evidence": verdict.get("evidence", []),
    }, ensure_ascii=False))


if __name__ == "__main__":
    raise RuntimeError("这是模板文件，请在 rules/ 下继承 RuleInterface 实现插件")
