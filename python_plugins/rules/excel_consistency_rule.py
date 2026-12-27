"""Rule：绑定 inconsistency 视图，按跨源不一致率判定并产生告警证据。"""

import json
import os
import sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "interface"))
from rule import RuleInterface, run


class ExcelConsistencyRule(RuleInterface):
    def evaluate(self, rows: list) -> dict:
        rate = None
        rate_row = None
        for row in rows or []:
            if not isinstance(row, dict) or "inconsistency_rate" not in row:
                continue
            try:
                rate = float(str(row["inconsistency_rate"]))
            except (TypeError, ValueError):
                continue
            rate_row = row
            break

        if rate is None:
            return {
                "hit": False,
                "reason": "视图未提供 inconsistency_rate，判责引擎与人工认定判定一致",
                "evidence": [],
            }
        if rate <= 0:
            return {
                "hit": False,
                "reason": "引擎与人工认定不一致率 %.4f，跨源结论一致" % rate,
                "evidence": ["inconsistency_rate=%.4f" % rate],
            }

        evidence = ["inconsistency_rate=%.4f（判责引擎CDC vs 人工认定CDC）" % rate]
        if isinstance(rate_row, dict):
            details = ["%s=%s" % (k, v) for k, v in rate_row.items() if k != "inconsistency_rate"]
            if details:
                evidence.append("对账行：" + " · ".join(details))
        for row in rows or []:
            if isinstance(row, dict) and row is not rate_row:
                evidence.append("命中摘要：" + " · ".join("%s=%s" % (k, v) for k, v in row.items()))

        return {
            "hit": True,
            "reason": "判责引擎与人工认定不一致率 %.4f（%.2f%%）> 0，命中跨源一致性校验" % (rate, rate * 100),
            "evidence": evidence,
        }


if __name__ == "__main__":
    run(ExcelConsistencyRule(), json.loads(sys.stdin.read() or "[]"))
