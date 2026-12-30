"""Read-only spreadsheet/text adapter. Output is a private, short-lived CSV."""
import csv
import json
import posixpath
import re
import sys
from datetime import datetime, timedelta
from decimal import Decimal
from pathlib import Path
from xml.etree import ElementTree as ET
from zipfile import ZipFile

MIB = 1024 * 1024
SEPARATORS = {"comma": ",", "semicolon": ";", "tab": "\t", "whitespace": " "}
MISSING = {"", "na", "n/a", "nan", "null", "missing", "-9999", "-9999.0"}
NAMES = {
    "site_id": ("siteid", "stationid", "站号", "站点编号", "站点id", "站点代码", "站点编码", "测站编号",
                "site", "station", "站点", "站名", "站点名称", "sitename"),
    "lat": ("lat", "latitude", "sitelatitude", "纬度", "站点纬度", "北纬"),
    "lon": ("lon", "lng", "longitude", "sitelongitude", "经度", "站点经度", "东经"),
    "landtype": ("landtype", "landcover", "igbp", "usgs", "classification", "地类", "地类编号", "土地覆盖", "土地覆盖类型", "地表覆盖", "地表类型"),
    "utc_offset": ("utcoffset", "utcoffsethours", "timezoneoffset", "tzoffset", "时区", "utc偏移", "utc偏移小时", "时区偏移"),
    "time": ("time", "时间", "时刻"),
    "date": ("date", "日期"),
}


def columns(header, required=()):
    found = {}
    keys = [re.sub(r"[\[(（【].*$|[_\s-]", "", value.lower()) for value in header]
    for name, aliases in NAMES.items():
        indices = [i for i, key in enumerate(keys) if key in aliases]
        if name == "site_id" and indices:
            best = min((keys[i] for i in indices), key=aliases.index)
            indices = [i for i in indices if keys[i] == best]
        if len(indices) == 1:
            found[name] = indices[0]
        elif len(indices) > 1 and name in required:
            raise ValueError(f"多列同时匹配 {name}，请保留一个明确的列名")
    return dict(sorted(found.items(), key=lambda pair: pair[1]))


def offset_minutes(value):
    match = re.fullmatch(r"([+-])(\d{2}):([0-5]\d)", value)
    if match:
        minutes = (int(match[2]) * 60 + int(match[3])) * (-1 if match[1] == "-" else 1)
    else:
        hours = float(value)
        if not -12 <= hours <= 14 or abs(round(hours * 60) / 60 - hours) > 1e-9:
            raise ValueError(f"无效的 UTC 偏移：{value}")
        minutes = round(hours * 60)
    if not -720 <= minutes <= 840:
        raise ValueError(f"无效的 UTC 偏移：{value}")
    return minutes


def read_xml(book, name):
    if book.getinfo(name).file_size > 32 * MIB:
        raise ValueError(f"Excel 元数据 {name} 超过 32 MiB，请按站点或年份拆分")
    return ET.fromstring(book.read(name))


def xlsx_sheets(book):
    parts = book.infolist()
    if len(parts) > 10000 or sum(p.file_size for p in parts) > 512 * MIB:
        raise ValueError("工作簿展开后超过 512 MiB 或条目过多，请拆分工作簿")
    workbook = read_xml(book, "xl/workbook.xml")
    relations = read_xml(book, "xl/_rels/workbook.xml.rels")
    targets = {item.get("Id"): posixpath.normpath(posixpath.join("xl", item.get("Target"))).lstrip("/")
               for item in relations if item.get("Type", "").endswith("/worksheet")
               and item.get("TargetMode") != "External"}
    sheets = {}
    for s in workbook.findall("./{*}sheets/{*}sheet"):
        rid = next((v for k, v in s.items() if k.endswith("}id")), None)
        if rid in targets and s.get("state", "visible") == "visible":
            sheets[s.get("name")] = targets[rid]
    if not sheets:
        raise ValueError("没有可读取的可见工作表")
    props = workbook.find("{*}workbookPr")
    return sheets, props is not None and props.get("date1904") in ("1", "true")


def xlsx_styles(book):
    if "xl/styles.xml" not in book.namelist():
        return []
    styles = read_xml(book, "xl/styles.xml")
    custom = {int(x.get("numFmtId")): x.get("formatCode") for x in styles.findall("./{*}numFmts/{*}numFmt")}
    result = []
    for xf in styles.findall("./{*}cellXfs/{*}xf"):
        number = int(xf.get("numFmtId", "0"))
        fmt = re.sub(r'"[^"]*"|\[[^\]]*\]|\\.', "", custom.get(number, "").lower()).split(";")[0]
        if number in (9, 10) or "%" in fmt:
            result.append("percent")
            continue
        date = number in (14, 15, 16, 17, 22) or 27 <= number <= 31 or number == 36 or 50 <= number <= 54 or number in (57, 58) or re.search("[yd]", fmt)
        clock = number in (18, 19, 20, 21, 22, 32, 33, 34, 35, 45, 46, 47, 55, 56) or re.search("[hs]", fmt)
        result.append("datetime" if date and clock else "date" if date else "clock" if clock else fmt)
    return result


def rich_text(item):
    return "".join(t.text or "" for t in item.findall("{*}t") + item.findall("{*}r/{*}t"))


class ExcelClock(str):
    """Keep the displayed time separate from any hidden date until the header is known."""


class ExcelPercent(str):
    """Excel stores 80% as 0.8. Resolve the scale only after reading the units row."""


def cell_value(cell, strings, styles, mac):
    kind = cell.get("t", "n")
    value = cell.findtext("{*}v", "")
    cached_empty_string = kind == "str" and cell.find("{*}v") is not None
    if kind == "e" or (cell.find("{*}f") is not None and not value and not cached_empty_string):
        raise ValueError(f"{cell.get('r')} 单元格错误或公式没有缓存结果，请重新计算并粘贴为值")
    if kind == "inlineStr":
        inline = cell.find("{*}is")
        return rich_text(inline) if inline is not None else value
    if kind == "s" and value.isdigit():
        return strings[int(value)]
    if not value or kind != "n" or not styles:
        return value
    fmt = styles[int(cell.get("s", "0"))]
    if fmt == "percent" and value.lower() not in MISSING:
        return ExcelPercent(value.strip())
    if fmt in ("date", "clock", "datetime"):
        serial = float(value)
        if not mac and 60 <= serial < 61:
            raise ValueError(f"{cell.get('r')} 的 Excel 日期 1900-02-29 不存在")
        epoch = datetime(1904, 1, 1) if mac else datetime(1899, 12, 30 if serial >= 61 else 31)
        seconds = serial * 86400
        if abs(seconds - round(seconds)) > 0.001:
            raise ValueError(f"{cell.get('r')} 时间含小数秒，请先核对时间精度")
        stamp = epoch + timedelta(seconds=round(seconds))
        if fmt == "clock":
            clock = ExcelClock(stamp.time().isoformat() if 0 <= serial < 1 else stamp.isoformat())
            clock.time = stamp.time().isoformat()
            clock.rollover = round(seconds) > int(serial) * 86400 and round(seconds) % 86400 == 0
            return clock
        return stamp.date().isoformat() if fmt == "date" and stamp.time() == datetime.min.time() else stamp.isoformat()
    if re.fullmatch("0{2,64}", fmt) and re.fullmatch(r"\d+(?:\.0+)?", value):
        return value.split(".")[0].zfill(len(fmt))
    return value


def xlsx_rows(book, target, mac):
    strings = []
    if "xl/sharedStrings.xml" in book.namelist():
        if book.getinfo("xl/sharedStrings.xml").file_size > 64 * MIB:
            raise ValueError("Excel 共享文本超过 64 MiB，请按年份拆分")
        with book.open("xl/sharedStrings.xml") as source:
            for _, elem in ET.iterparse(source):
                if elem.tag.endswith("}si"):
                    strings.append(rich_text(elem))
                    elem.clear()
    styles = xlsx_styles(book)
    n = 0
    with book.open(target) as source:
        for _, elem in ET.iterparse(source):
            if not elem.tag.endswith("}row"):
                continue
            n = int(elem.get("r", n + 1))
            row = []
            length = 0
            for cell in elem.findall("{*}c"):
                address = cell.get("r")
                column = len(row) + 1
                if address:
                    column = 0
                    for char in re.fullmatch(r"([A-Z]{1,3})\d+", address)[1]:
                        column = column * 26 + ord(char) - 64
                if column <= len(row) or column > 16384:
                    raise ValueError(f"单元格位置异常：{address}")
                row.extend([""] * (column - len(row) - 1))
                value = cell_value(cell, strings, styles, mac)
                length += len(value)
                if length > MIB:
                    raise ValueError(f"Excel 第 {n} 行文字超过 1 MiB")
                row.append(value if isinstance(value, (ExcelPercent, ExcelClock)) else value.strip())
            elem.clear()
            while row and not row[-1]:
                row.pop()
            if row:
                yield n, row


def source_rows(path, opt, info):
    if not path.is_file() or path.stat().st_size > 256 * MIB:
        raise ValueError(f"{path.name} 应为不超过 256 MiB 的普通文件")
    ext = path.suffix.lower()
    if ext == ".xlsx":
        with ZipFile(path) as book:
            sheets, mac = xlsx_sheets(book)
            requested = opt.get("sheet")
            selected = next((k for k in sheets if re.search(r"气象|强迫|^(met|weather|forcing)", k, re.I)), next(iter(sheets)))
            if requested and requested != "__list__":
                if requested not in sheets:
                    raise ValueError(f"{path.name} 中没有工作表 {requested}")
                selected = requested
            info.update(sheets=list(sheets), sheet=selected, delimiter="xlsx", encoding="xlsx")
            if requested != "__list__":
                yield from xlsx_rows(book, sheets[selected], mac)
        return
    if ext not in (".csv", ".txt", ".tsv", ".dat"):
        raise ValueError("请将文件另存为 .xlsx 或 UTF-8 CSV 后导入")
    enc = (opt.get("encoding") or "auto").lower()
    if enc == "auto":
        try:
            with path.open(encoding="utf-8") as f:
                while f.read(65536):
                    pass
            enc = "utf-8"
        except UnicodeDecodeError:
            enc = "gb18030"
    if enc not in ("utf8", "utf-8", "gbk", "gb18030"):
        raise ValueError(f"不支持的文本编码 {enc}")
    sep = opt.get("delimiter") or "auto"
    with path.open(encoding="utf-8-sig" if enc.startswith("utf") else "gb18030") as f:
        for n, line in enumerate(f, 1):
            if n < (opt.get("header_row") or 1) or not line.strip() or line.lstrip().startswith("#"):
                continue
            if sep == "auto":
                sep = max(("comma", "tab", "semicolon"), key=lambda k: line.count(SEPARATORS[k]))
                if SEPARATORS[sep] not in line:
                    sep = "whitespace"
            info.update(delimiter=sep, encoding=enc)
            if sep == "whitespace":
                # Keep double-quoted fields intact, including escaped quotes and literal backslashes.
                line = re.sub(r'"(?:[^"]|"")*"|\s+',
                              lambda m: m[0] if m[0][0] == '"' else " ", line.strip())
            row = next(csv.reader([line], delimiter=SEPARATORS[sep], strict=True))
            yield n, [v.strip() for v in row]


def rows(path, opt, info):
    header = opt.get("header_row")
    units = opt.get("units_row")
    if (header is not None and header < 1) or (units is not None and units <= (header or 1)):
        raise ValueError("表头从第 1 行开始，单位行须位于表头之后")
    data = source_rows(path, opt, info)
    n, labels = next(((i, r) for i, r in data if not header or i >= header), (None, []))
    if not n or (header and n != header) or len(labels) < 2 or not all(labels):
        raise ValueError(f"{path.name} 表头为空或不足两列，请检查分隔符和表头行号")
    if any(len(v) > 512 or "\n" in v or "\r" in v or "\x00" in v for v in labels):
        raise ValueError(f"{path.name} 第 {n} 行表头含换行、空字符或过长，请使用单行短列名")
    info["header_row"] = n
    if units:
        u, line = next(((i, r) for i, r in data if i >= units), (None, []))
        if u != units or len(line) > len(labels):
            raise ValueError(f"{path.name} 第 {units} 行单位与表头不匹配")
        for i, unit in enumerate(line):
            unit = unit.strip()
            if len(unit) >= 2 and unit[0] + unit[-1] in ("[]", "()", "（）", "【】"):
                unit = unit[1:-1].strip()
            if unit and unit != "-":
                labels[i] += "[" + unit + "]"
    original = labels[:]
    excel = path.suffix.lower() == ".xlsx"
    known = columns(labels)
    idx = known.get("date") if "time" in known else None
    # The CLI strips bracketed units. Keep alternate clock labels distinct for manual mapping.
    if "time" not in known:
        for i, label in enumerate(labels):
            if re.match(r"^(time|时间|时刻)\s*[\[(（【]", label, re.I):
                labels[i] = re.sub(r"[\[(（【](.*?)[\])）】]", r"_\1", label)
    width = len(labels)
    if idx is not None:
        labels[known["time"]] = "time"
        labels.pop(idx)
    yield labels
    for n, row in data:
        if excel and len(row) < width:
            row.extend([""] * (width - len(row)))
        if len(row) != width:
            raise ValueError(f"{path.name} 第 {n} 行有 {len(row)} 列，表头有 {width} 列")
        if excel:
            for i, value in enumerate(row):
                if not isinstance(value, ExcelPercent):
                    continue
                match = re.search(r"[\[(（【]([^\])）】]+)[\])）】]$", original[i])
                unit = match[1].strip().lower() if match else ""
                if unit in ("%", "％", "百分比", "percent", "percentage"):
                    row[i] = str(Decimal(value) * 100)
                elif unit in ("1", "fraction"):
                    row[i] = str(value)
                else:
                    raise ValueError(f"{path.name} 第 {n} 行 {original[i]} 使用 Excel 百分比格式，"
                                     "请在表头标注 [%] 或 [1]（比例）")
        if idx is not None:
            t = known["time"]
            date, clock = row[idx], row[t]
            if not date or not clock:
                raise ValueError(f"{path.name} 第 {n} 行的日期或时间为空")
            if re.fullmatch(r"\d{8}", date):
                date = f"{date[:4]}-{date[4:6]}-{date[6:]}"
            if isinstance(clock, ExcelClock):
                if clock.rollover:
                    date = date.replace("/", "-")
                    try:
                        stamp = datetime.fromisoformat(date)
                    except ValueError:
                        stamp = datetime.strptime(date, "%Y-%m-%d")
                    date = (stamp + timedelta(days=1)).date().isoformat()
                clock = clock.time
            if clock.isdigit() and len(clock) < 6:
                stamp_unit = original[t].lower()
                if "hhmmss" in stamp_unit:
                    clock = clock.zfill(6)
                elif "hhmm" in stamp_unit and len(clock) < 4:
                    clock = clock.zfill(4)
            if re.fullmatch(r"\d{5,6}", clock):
                clock = clock[:-4] + ":" + clock[-4:-2] + ":" + clock[-2:]
            elif re.fullmatch(r"\d{3,4}", clock):
                clock = clock[:-2] + ":" + clock[-2:]
            row[t] = date + "T" + clock
            row.pop(idx)
        yield n, row


def metadata(path):
    it = rows(Path(path), {}, {})
    fields = columns(next(it), ("site_id", "lat", "lon", "landtype", "utc_offset"))
    if "site_id" not in fields:
        raise ValueError("站点清单缺少 site_id 列")
    table = {}
    for n, row in it:
        key = row[fields["site_id"]]
        if not key or key in table:
            raise ValueError(f"站点清单第 {n} 行站号为空或重复：{key}")
        table[key] = {k: row[i] for k, i in fields.items() if k in ("lat", "lon", "landtype", "utc_offset")}
    if not table:
        raise ValueError("站点清单无数据")
    return table


def prepare(path, output, opt):
    info = dict(path="", sheet="", sheets=[], header_row=1, delimiter="", encoding="", preview=[])
    if opt.get("sheet") == "__list__":
        next(source_rows(path, opt, info), None)
        return info
    sites = metadata(opt["site_path"]) if opt.get("site_path") else None
    expected = None
    with output.open("x", encoding="utf-8", newline="") as dest:
        # The CLI treats an unquoted leading '#' as a comment, even when it is a site ID.
        writer = csv.writer(dest, lineterminator="\n", quoting=csv.QUOTE_ALL)
        for name in [path, *(opt.get("append_paths") or [])]:
            source = Path(name)
            data = rows(source, opt, info if expected is None else {})
            labels = next(data)
            if expected is None:
                expected = labels[:]
                if sites:
                    fields = columns(labels, ("site_id", *next(iter(sites.values()))))
                    if "site_id" not in fields:
                        raise ValueError("关联站点清单需要气象表有 site_id 列")
                    for key in next(iter(sites.values())):
                        if key not in fields:
                            fields[key] = len(labels)
                            labels.append(key)
                writer.writerow(labels)
                info["preview"].append(labels[:40])
            elif labels != expected:
                raise ValueError(f"{source.name} 的列名、顺序或单位与首个表格不一致")
            for n, row in data:
                if sites:
                    site = row[fields["site_id"]]
                    if site not in sites:
                        raise ValueError(f"{source.name} 第 {n} 行的站号 {site} 未出现在站点清单中")
                    for key, value in sites[site].items():
                        i = fields[key]
                        if i == len(row):
                            row.append(value)
                        elif value.lower() in MISSING:
                            continue
                        elif row[i].lower() in MISSING:
                            row[i] = value
                        elif value != row[i]:
                            parse = offset_minutes if key == "utc_offset" else float
                            if parse(value) == parse(row[i]):
                                continue
                            raise ValueError(f"{source.name} 第 {n} 行站点 {site} 的 {key} 与清单不符")
                if any("\n" in s or "\r" in s or "\x00" in s for s in row):
                    raise ValueError(f"{source.name} 第 {n} 行含换行或空字符，请整理成单行记录")
                if len(info["preview"]) < 6:
                    info["preview"].append([v[:160] for v in row[:40]])
                writer.writerow(row)
                if dest.tell() > 256 * MIB:
                    raise ValueError("合并后的数据超过 256 MiB，请按站点或年份分批导入")
    if len(info["preview"]) < 2:
        raise ValueError("表头后没有可用数据")
    info["path"] = str(output)
    return info


if __name__ == "__main__":
    try:
        print(json.dumps(prepare(Path(sys.argv[1]), Path(sys.argv[2]), json.loads(sys.argv[3]))))
    except Exception as exc:
        print("读取站点表格失败：" + str(exc)[:500], file=sys.stderr)
        sys.exit(2)
