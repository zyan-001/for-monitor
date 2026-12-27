"""Adapter 模板：继承 AdapterInterface 并实现 collect(context) -> list[dict]。

契约：
- 输出为统一变更事件数组，每个元素至少包含：
  entity_id / seq(正整数) / event_time(非负整数) / event_type(create|update|delete) /
  source / before / after / entity(可选)
- 使用 run(YourAdapter(), context) 作为入口即可接入平台。
"""

import json
import sys


class AdapterInterface:
    def collect(self, context: dict) -> list:
        raise NotImplementedError("请实现 collect(context) 并返回统一变更事件数组")


def run(adapter: AdapterInterface, context: dict) -> None:
    events = adapter.collect(context)
    if not isinstance(events, list):
        raise TypeError("collect(context) 必须返回列表")
    print(json.dumps(events, ensure_ascii=False))


if __name__ == "__main__":
    raise RuntimeError("这是模板文件，请在 adapters/ 下继承 AdapterInterface 实现插件")
