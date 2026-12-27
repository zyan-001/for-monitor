"""零依赖 .xlsx 读取器（标准库 zipfile + xml.etree.ElementTree）。

兼容 inlineStr / sharedStrings / 数值单元格；按单元格引用（A1、B2…）定位列，
支持 workbook.xml.rels 指向任意 worksheets/sheetN.xml。并提供把 Excel 行
重建为平台统一变更事件的公共函数，供各 Excel adapter 复用。
"""

import os
import re
import zipfile
import xml.etree.ElementTree as ET

NS_MAIN = "http://schemas.openxmlformats.org/spreadsheetml/2006/main"
NS_REL = "http://schemas.openxmlformats.org/package/2006/relationships"
NS_OFFICE_REL = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"

COL_REF = re.compile(r"^([A-Z]+)")
META_COLUMNS = {"entity_id", "seq", "event_time", "event_type"}


def _local(tag: str) -> str:
    return tag.rsplit("}", 1)[-1]


def _col_index(ref: str) -> int:
    letters = COL_REF.match(ref or "")
    if not letters:
        return 0
    idx = 0
    for ch in letters.group(1):
        idx = idx * 26 + (ord(ch) - 64)
    return idx - 1


def _shared_strings(zf: zipfile.ZipFile) -> list:
    if "xl/sharedStrings.xml" not in zf.namelist():
        return []
    root = ET.fromstring(zf.read("xl/sharedStrings.xml"))
    strings = []
    for si in root:
        if _local(si.tag) != "si":
            continue
        parts = [t.text or "" for t in si.iter() if _local(t.tag) == "t"]
        strings.append("".join(parts))
    return strings


def _sheet_path(zf: zipfile.ZipFile) -> str:
    rels = "xl/_rels/workbook.xml.rels"
    if rels in zf.namelist():
        root = ET.fromstring(zf.read(rels))
        for rel in root:
            if _local(rel.tag) != "Relationship":
                continue
            rtype = rel.attrib.get("Type", "")
            if rtype.endswith("/worksheet") or rtype == NS_OFFICE_REL + "/worksheet":
                target = rel.attrib.get("Target", "").replace("\\", "/")
                if target.startswith("/"):
                    return target.lstrip("/")
                return os.path.normpath(os.path.join("xl", target)).replace("\\", "/")
    return "xl/worksheets/sheet1.xml"


def _cell_text(cell: ET.Element, shared: list) -> str:
    ctype = cell.attrib.get("t", "")
    if ctype == "inlineStr":
        parts = [t.text or "" for t in cell.iter() if _local(t.tag) == "t"]
        return "".join(parts)
    v = None
    for child in cell:
        if _local(child.tag) == "v":
            v = child.text or ""
            break
    if v is None:
        return ""
    if ctype == "s":
        try:
            return shared[int(v)]
        except (ValueError, IndexError):
            return ""
    if ctype == "b":
        return "TRUE" if v == "1" else "FALSE"
    # 数值单元格：整数去掉多余的 .0 尾缀
    if v.endswith(".0") and v[:-2].lstrip("-").isdigit():
        return v[:-2]
    return v


def read_table(path: str):
    """读取 .xlsx 第一张工作表，返回 (headers, list[dict[str, str]])。"""
    with zipfile.ZipFile(path, "r") as zf:
        shared = _shared_strings(zf)
        root = ET.fromstring(zf.read(_sheet_path(zf)))
        matrix = []
        for row in root.iter():
            if _local(row.tag) != "row":
                continue
            values = {}
            for cell in row:
                if _local(cell.tag) != "c":
                    continue
                values[_col_index(cell.attrib.get("r", ""))] = _cell_text(cell, shared)
            if values:
                width = max(values) + 1
                matrix.append([values.get(i, "") for i in range(width)])

    if not matrix:
        return [], []
    width = max(len(r) for r in matrix)
    headers = [(matrix[0][i] if i < len(matrix[0]) else "").strip() for i in range(width)]
    records = []
    for raw in matrix[1:]:
        record = {}
        for i, head in enumerate(headers):
            if head:
                record[head] = raw[i].strip() if i < len(raw) else ""
        if any(record.values()):
            records.append(record)
    return headers, records


def build_events(xlsx_path: str, source: str, entity: str = "判责结果", context=None) -> list:
    """按 entity_id 维护前值，把 Excel 行重建为统一变更事件列表。

    context 仅允许用 xlsx_path / path 覆盖文件路径；source 固定由调用方传入，
    不受探针 context["source"] 影响。
    """
    opts = context if isinstance(context, dict) else {}
    path = opts.get("xlsx_path") or opts.get("path") or xlsx_path
    _, records = read_table(path)
    state = {}
    last_seq = {}
    events = []
    for row in records:
        entity_id = row.get("entity_id", "").strip()
        seq_text = row.get("seq", "").strip()
        time_text = row.get("event_time", "").strip()
        event_type = row.get("event_type", "").strip().lower()
        if not entity_id or not seq_text.isdigit() or not time_text.isdigit():
            raise ValueError("Excel 行缺少合法 entity_id / seq / event_time：%r" % (row,))
        if event_type not in ("create", "update", "delete"):
            raise ValueError("Excel 行 event_type 非法：%r" % (event_type,))
        seq = int(seq_text)
        event_time = int(time_text)
        if seq <= last_seq.get(entity_id, 0):
            raise ValueError("同一实体 %s 的 seq 未递增：%d" % (entity_id, seq))
        last_seq[entity_id] = seq

        before = state.get(entity_id) if event_type in ("update", "delete") else None
        if event_type == "delete":
            after = None
            state.pop(entity_id, None)
        else:
            after = {k: v for k, v in row.items() if k and k not in META_COLUMNS}
            state[entity_id] = after

        events.append({
            "entity": entity,
            "entity_id": entity_id,
            "seq": seq,
            "event_time": event_time,
            "event_type": event_type,
            "source": source,
            "before": before,
            "after": after,
        })
    return events
