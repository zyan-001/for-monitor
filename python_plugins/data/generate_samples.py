"""零依赖生成两个最小合规 .xlsx 测试数据源（标准库 zipfile + ElementTree）。

运行：python python_plugins/data/generate_samples.py
输出：
- verdict_engine.xlsx  对应登记来源「判责引擎CDC」
- manual_review.xlsx   对应登记来源「人工认定CDC」

数据中刻意安排同一 entity_id 跨源 verdict 不一致的样本，供内置
inconsistency（Compare）视图与 excel-consistency-rule 产生真实告警。
"""

import os
import zipfile
from xml.sax.saxutils import escape

HERE = os.path.dirname(os.path.abspath(__file__))

HEADERS = ["entity_id", "seq", "event_time", "event_type", "verdict", "amount", "order_id"]

# 判责引擎CDC：同一实体 seq 递增，含 create / update / delete；
# 折叠后为 L-1(无责) / L-2(无责) / L-4(有责)，L-3 已撤销。
VERDICT_ENGINE_ROWS = [
    ["L-1", 1, 100, "create", "有责", "5000", "O-101"],
    ["L-1", 2, 200, "update", "无责", "5000", "O-101"],
    ["L-2", 1, 110, "create", "无责", "3200", "O-102"],
    ["L-3", 1, 120, "create", "有责", "8000", "O-103"],
    ["L-3", 2, 250, "delete", "", "", "O-103"],
    ["L-4", 1, 300, "create", "有责", "12000", "O-103"],
]

# 人工认定CDC：L-1（引擎最终「无责」 vs 人工「有责」）形成 1/3 不一致率，
# 另含未配对实体 L-5（含 update）、L-6，体现复核队列的增量认定。
MANUAL_REVIEW_ROWS = [
    ["L-1", 1, 210, "create", "有责", "5000", "O-101"],
    ["L-2", 1, 220, "create", "无责", "3200", "O-102"],
    ["L-4", 1, 310, "create", "有责", "12000", "O-103"],
    ["L-5", 1, 340, "create", "有责", "6800", "O-105"],
    ["L-5", 2, 410, "update", "无责", "6800", "O-105"],
    ["L-6", 1, 450, "create", "有责", "9600", "O-106"],
]


def column_name(index: int) -> str:
    """0 -> A, 25 -> Z, 26 -> AA。"""
    name = ""
    index += 1
    while index > 0:
        index, rem = divmod(index - 1, 26)
        name = chr(65 + rem) + name
    return name


def cell_xml(ref: str, value: str) -> str:
    if value == "":
        return ""
    # seq / event_time 写为数值单元格，其余为 inlineStr，覆盖两种常见 OOXML 形式。
    if ref.startswith(("B", "C")) and value.isdigit():
        return f'<c r="{ref}"><v>{escape(value)}</v></c>'
    return f'<c r="{ref}" t="inlineStr"><is><t xml:space="preserve">{escape(value)}</t></is></c>'


def sheet_xml(headers, rows) -> str:
    parts = ['<?xml version="1.0" encoding="UTF-8" standalone="yes"?>',
             '<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>']
    lines = [list(headers)] + [list(r) for r in rows]
    for row_no, values in enumerate(lines, start=1):
        cells = []
        for col_no, value in enumerate(values):
            cells.append(cell_xml(f"{column_name(col_no)}{row_no}", str(value)))
        parts.append(f'<row r="{row_no}">{"".join(cells)}</row>')
    parts.append('</sheetData></worksheet>')
    return "".join(parts)


CONTENT_TYPES = '''<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
<Default Extension="xml" ContentType="application/xml"/>
<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
<Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
</Types>'''

ROOT_RELS = '''<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>'''

WORKBOOK = '''<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
<sheets><sheet name="变更事件" sheetId="1" r:id="rId1"/></sheets>
</workbook>'''

WORKBOOK_RELS = '''<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>'''


def write_xlsx(path: str, rows) -> None:
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as zf:
        zf.writestr("[Content_Types].xml", CONTENT_TYPES)
        zf.writestr("_rels/.rels", ROOT_RELS)
        zf.writestr("xl/workbook.xml", WORKBOOK)
        zf.writestr("xl/_rels/workbook.xml.rels", WORKBOOK_RELS)
        zf.writestr("xl/worksheets/sheet1.xml", sheet_xml(HEADERS, rows))


def main() -> None:
    write_xlsx(os.path.join(HERE, "verdict_engine.xlsx"), VERDICT_ENGINE_ROWS)
    write_xlsx(os.path.join(HERE, "manual_review.xlsx"), MANUAL_REVIEW_ROWS)
    print("generated verdict_engine.xlsx (%d rows) and manual_review.xlsx (%d rows)" % (
        len(VERDICT_ENGINE_ROWS), len(MANUAL_REVIEW_ROWS)))


if __name__ == "__main__":
    main()
