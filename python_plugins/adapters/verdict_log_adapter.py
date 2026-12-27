"""Adapter 示例：从追加日志重建带 before/after 的统一变更事件。"""

import json
import os
import sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "interface"))
from adapter import AdapterInterface, run

DEFAULT_LOGS = [
    "L-1|create|有责|100",
    "L-1|update|无责|200",
    "L-3|create|有责|120",
    "L-3|delete||250",
    "L-4|create|有责|300",
]


class VerdictLogAdapter(AdapterInterface):
    def collect(self, context: dict) -> list:
        raw_logs = context.get("raw_logs") or DEFAULT_LOGS
        source = context.get("source", "判责引擎日志")

        seq_by_entity = {}
        state = {}
        events = []
        for line in raw_logs:
            entity_id, action, verdict, ts = line.split("|")
            seq_by_entity[entity_id] = seq_by_entity.get(entity_id, 0) + 1
            before = state.get(entity_id) if action != "create" else None
            after = {"verdict": verdict} if action != "delete" else None

            if action == "delete":
                state.pop(entity_id, None)
            elif after is not None:
                state[entity_id] = after

            events.append({
                "entity": "判责结果",
                "entity_id": entity_id,
                "event_type": action,
                "event_time": int(ts),
                "source": source,
                "seq": seq_by_entity[entity_id],
                "before": before,
                "after": after,
            })
        return events


if __name__ == "__main__":
    run(VerdictLogAdapter(), json.loads(sys.stdin.read() or "{}"))
