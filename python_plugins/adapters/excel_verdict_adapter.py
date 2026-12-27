"""Excel adapter：固定读取 data/verdict_engine.xlsx，产出「判责引擎CDC」变更事件。"""

import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "interface"))
from adapter import AdapterInterface, run
from excel_reader import build_events

SOURCE = "判责引擎CDC"
DEFAULT_XLSX = os.path.join(
    os.path.dirname(os.path.abspath(__file__)), "..", "data", "verdict_engine.xlsx"
)


class ExcelVerdictAdapter(AdapterInterface):
    def collect(self, context: dict) -> list:
        return build_events(DEFAULT_XLSX, SOURCE, "判责结果", context)


if __name__ == "__main__":
    run(ExcelVerdictAdapter(), json.loads(sys.stdin.read() or "{}"))
