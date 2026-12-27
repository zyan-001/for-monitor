"""Rule 示例：视图结果集中出现有责判责即命中。"""

import json
import os
import sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "interface"))
from rule import RuleInterface, run


class VerdictRule(RuleInterface):
    def evaluate(self, rows: list) -> dict:
        guilty = [r.get("entity_id", "") for r in rows if r.get("verdict") == "有责"]
        return {
            "hit": len(guilty) > 0,
            "reason": "发现 %d 条有责判责" % len(guilty),
            "evidence": guilty,
        }


if __name__ == "__main__":
    run(VerdictRule(), json.loads(sys.stdin.read() or "[]"))
