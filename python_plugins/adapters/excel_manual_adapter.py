"""Excel adapter：固定读取 data/manual_review.xlsx，产出「人工认定CDC」变更事件。"""

import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "interface"))
from adapter import AdapterInterface, run
from excel_reader import build_events

SOURCE = "人工认定CDC"
DEFAULT_XLSX = os.path.join(
    os.path.dirname(os.path.abspath(__file__)), "..", "data", "manual_review.xlsx"
)


class ExcelManualAdapter(AdapterInterface):
    def collect(self, context: dict) -> list:
        return build_events(DEFAULT_XLSX, SOURCE, "人工认定", context)


if __name__ == "__main__":
    run(ExcelManualAdapter(), json.loads(sys.stdin.read() or "{}"))
