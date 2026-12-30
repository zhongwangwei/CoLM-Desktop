import csv
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from zipfile import ZipFile

from station_table import prepare


class StationTableTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.out = self.root / "normalized.csv"

    def test_gb18030_units_split_time_metadata_and_append(self):
        site = self.root / "sites.csv"
        site.write_text("站号,纬度,经度,时区,地类\n001,31.25,120.5,8,10\n", encoding="utf8")
        parts = [self.root / "a.txt", self.root / "b.txt"]
        for i, part in enumerate(parts):
            part.write_text("说明\n站号;日期;时间;气温\n;;;degC\n"
                            f"001;2024-01-01;0{i}:00;20\n", encoding="gb18030")
        options = dict(site_path=str(site), append_paths=[str(parts[1])], header_row=2, units_row=3)
        info = prepare(parts[0], self.out, options)
        self.assertEqual(info["encoding"], "gb18030")
        self.assertEqual(info["delimiter"], "semicolon")
        with self.out.open(encoding="utf8") as source:
            rows = list(csv.reader(source))
        self.assertEqual(rows, info["preview"])
        self.assertEqual(rows[0], ["站号", "time", "气温[degC]", "lat", "lon", "utc_offset", "landtype"])
        self.assertEqual(rows[2], ["001", "2024-01-01T01:00", "20", "31.25", "120.5", "8", "10"])

    def test_conflicting_coordinate_is_not_replaced(self):
        site = self.root / "sites.csv"
        site.write_text("site_id,lat,lon\nA,35,120\n")
        source = self.root / "a.dat"
        source.write_text("site_id lat time\nA 36 2020-01-01T00:00\n")
        with self.assertRaisesRegex(ValueError, "A.*lat"):
            prepare(source, self.out, dict(site_path=str(site)))

    def test_station_code_wins_over_display_name_on_both_sides(self):
        site = self.root / "sites.csv"
        site.write_text("站点代码,站名,lat,lon\n001,甲,35,120\n", encoding="utf8")
        source = self.root / "a.csv"
        source.write_text("站名,站点编码,time\n别名,001,2020-01-01T00:00\n", encoding="utf8")
        result = prepare(source, self.out, dict(site_path=str(site)))
        self.assertEqual(result["preview"][1], ["别名", "001", "2020-01-01T00:00", "35", "120"])

    def test_whitespace_ids_and_compact_time(self):
        source = self.root / "stations.txt"
        source.write_text('site_id date time Tair\n"#001" 20240701 003000 21\n'
                          'F\\01 20240701 13000 22\nF01 20240701 1400 23\n'
                          '"A ""Test"""   20240701 1400 23\n')
        result = prepare(source, self.out, {})
        self.assertEqual(result["preview"][1:], [
            ["#001", "2024-07-01T00:30:00", "21"],
            ["F\\01", "2024-07-01T1:30:00", "22"],
            ["F01", "2024-07-01T14:00", "23"],
            ['A "Test"', "2024-07-01T14:00", "23"],
        ])
        self.assertTrue(self.out.read_text().splitlines()[1].startswith('"#001"'))

    def test_declared_hhmm_preserves_half_past_midnight(self):
        source = self.root / "midnight.csv"
        source.write_text("date,time[HHMM],Tair\n20240701,30,21\n")
        self.assertEqual(prepare(source, self.out, {})["preview"][1][0], "2024-07-01T00:30")

    def test_station_join_uses_only_available_values(self):
        site = self.root / "sites.csv"
        site.write_text("site_id,lat,lon,utc_offset\nA,35,NA,8\n")
        source = self.root / "met.csv"
        source.write_text("site_id,lat,lon,time,utc_offset\nA,NA,120,202407010000,-9999\n")
        self.assertEqual(prepare(source, self.out, {"site_path": str(site)})["preview"][1],
                         ["A", "35", "120", "202407010000", "8"])

    def test_same_site_append_preserves_both_times(self):
        parts = [self.root / "first.csv", self.root / "second.csv"]
        for i, part in enumerate(parts):
            part.write_text(f"time,lat,lon,Tair\n202407010{i}00,35,120,20\n")
        data = prepare(parts[0], self.out, {"append_paths": [str(parts[1])]})
        self.assertEqual([r[0] for r in data["preview"][1:]], ["202407010000", "202407010100"])

    def workbook(self, cell, mac=False, label="Tair", id_format="000", clock_format=20):
        book = self.root / "test.xlsx"
        with ZipFile(book, "w") as z:
            z.writestr("xl/workbook.xml", f"""<workbook xmlns="x" xmlns:r="r">
              <workbookPr date1904="{int(mac)}"/><sheets>
              <sheet name="说明" r:id="r1"/><sheet name="气象" r:id="r2"/></sheets></workbook>""")
            z.writestr("xl/_rels/workbook.xml.rels", """<Relationships>
              <Relationship Id="r1" Type="x/worksheet" Target="worksheets/1.xml"/>
              <Relationship Id="r2" Type="x/worksheet" Target="/xl/worksheets/2.xml"/></Relationships>""")
            z.writestr("xl/styles.xml", f"""<styleSheet xmlns="x"><numFmts>
              <numFmt numFmtId="160" formatCode="{id_format}"/>
              <numFmt numFmtId="161" formatCode="0.0%"/></numFmts><cellXfs>
              <xf numFmtId="0"/><xf numFmtId="22"/><xf numFmtId="160"/>
              <xf numFmtId="10"/><xf numFmtId="161"/><xf numFmtId="{clock_format}"/></cellXfs></styleSheet>""")
            z.writestr("xl/sharedStrings.xml", '<sst xmlns="x"><si><t>site_id</t></si></sst>')
            z.writestr("xl/worksheets/2.xml", f"""<worksheet xmlns="x"><sheetData>
              <row r="1"><c r="A1" t="s"><v>0</v></c>
              <c r="B1" t="inlineStr"><is><t>time</t></is></c>
              <c r="C1" t="inlineStr"><is><t>{label}</t></is></c></row>
              <row r="2"><c r="A2" s="2"><v>1</v></c>{cell}</row></sheetData></worksheet>""")
        return book

    def test_chinese_time_formats_and_empty_string_formula(self):
        for fmt in (32, 33, 34, 35, 55, 56):
            with self.subTest(fmt=fmt):
                book = self.workbook('<c r="B2" s="5"><v>0.5</v></c><c r="C2" t="str"><f>""</f><v/></c>', clock_format=fmt)
                result = prepare(book, self.out, {"sheet": "气象"})
                self.assertEqual(result["preview"][1], ["001", "12:00:00", ""])
                self.out.unlink()

    def test_ambiguous_aliases_are_selectable_except_for_join_keys(self):
        source = self.root / "met.csv"
        source.write_text("site_id,time(UTC),time(BJT),IGBP,USGS,lat,latitude\nA,0,8,1,2,31,32\n")
        labels = prepare(source, self.out, {})["preview"][0]
        self.assertEqual(labels, ["site_id", "time_UTC", "time_BJT", "IGBP", "USGS", "lat", "latitude"])
        site = self.root / "sites.csv"
        site.write_text("site_id,lat\nA,31\n")
        self.out.unlink()
        with self.assertRaisesRegex(ValueError, "多列.*lat"):
            prepare(source, self.out, {"site_path": str(site)})

    def test_gb18030_after_ascii_prefix(self):
        source = self.root / "met.csv"
        source.write_text("#" + "a" * 70000 + "\n站号,lat\n甲,31\n", encoding="gb18030")
        self.assertEqual(prepare(source, self.out, {})["preview"][1], ["甲", "31"])

    def test_join_offset_as_hours_and_signed_minutes(self):
        site = self.root / "sites.csv"
        site.write_text("site_id,utc_offset\nA,+08:00\nB,-00:30\n")
        source = self.root / "met.csv"
        source.write_text("site_id,utc_offset\nA,8\nB,-0.5\n")
        self.assertEqual(prepare(source, self.out, {"site_path": str(site)})["preview"][2], ["B", "-0.5"])
        self.out.unlink()
        source.write_text("site_id,utc_offset\nA,+08:30\n")
        with self.assertRaisesRegex(ValueError, "utc_offset.*不符"):
            prepare(source, self.out, {"site_path": str(site)})

    def test_split_clock_uses_separate_date_and_rounds_into_next_day(self):
        for date, serial, expected in [("20240229", "45292.5", "2024-02-29T12:00:00"),
                                       ("20240229", "0.99999999", "2024-03-01T00:00:00"),
                                       ("2024/2/9", "0.99999999", "2024-02-10T00:00:00")]:
            book = self.workbook(f'<c r="B2" s="5"><v>{serial}</v></c><c r="C2" t="str"><v>{date}</v></c>', label="date")
            self.assertEqual(prepare(book, self.out, {})["preview"][1][1], expected)
            self.out.unlink()

    def test_units_only_remove_outer_pairs_and_skip_empty_placeholders(self):
        source = self.root / "units.csv"
        source.write_text("time,SWdown,RH,Qair,LWdown\n-,W/(m2),（）,【 】,[W/(m2)]\n202401010000,0,80,0.01,300\n", encoding="utf8")
        labels = prepare(source, self.out, {"units_row": 2})["preview"][0]
        self.assertEqual(labels, ["time", "SWdown[W/(m2)]", "RH", "Qair", "LWdown[W/(m2)]"])

    def test_percent_with_fullwidth_units_row(self):
        for units in ("（%）", "【%】"):
            book = self.workbook(f'<c r="C2" t="str"><v>{units}</v></c></row><row r="3">'
                                 '<c r="C3" s="3"><v>0.8</v></c>', label="RH")
            self.assertEqual(prepare(book, self.out, {"units_row": 2})["preview"][1][2], "80.0")
            self.out.unlink()

    def test_percentage_unit_and_multisection_padded_id(self):
        for style, unit, expected in [(3, "[%]", 80), (4, "（％）", 80), (3, "[1]", 0.8)]:
            book = self.workbook(f'<c r="C2" s="{style}"><v>0.8</v></c>',
                                 label=f"RH{unit}", id_format="000;000;000")
            row = prepare(book, self.out, {})["preview"][1]
            self.assertEqual(row[0], "001")
            self.assertEqual(float(row[2]), expected)
            self.out.unlink()

    def test_unlabelled_percentage_is_ambiguous(self):
        book = self.workbook('<c r="C2" s="3"><v>0.8</v></c>', label="RH")
        with self.assertRaisesRegex(ValueError, "RH.*百分比"):
            prepare(book, self.out, {})

    def test_list_and_read_1904_clock_padded_id_sparse_row(self):
        book = self.workbook('<c r="B2" s="1"><v>1.5</v></c>', mac=True)
        info = prepare(book, self.out, dict(sheet="__list__"))
        self.assertEqual(info["sheets"], ["说明", "气象"])
        self.assertEqual(info["sheet"], "气象")
        self.assertFalse(self.out.exists())
        info = prepare(book, self.out, dict(sheet="气象"))
        self.assertEqual(info["preview"][1], ["001", "1904-01-02T12:00:00", ""])

    def test_1900_date_system(self):
        book = self.workbook('<c r="B2" s="1"><v>45292.5</v></c>')
        self.assertEqual(prepare(book, self.out, {})["preview"][1][1], "2024-01-01T12:00:00")

    def test_empty_inline_string_keeps_the_next_measurement_in_place(self):
        book = self.workbook('<c r="B2" t="inlineStr"/><c r="C2"><v>287.5</v></c>')
        self.assertEqual(prepare(book, self.out, {})["preview"][1], ["001", "", "287.5"])

    def test_uncached_formula_fails(self):
        book = self.workbook('<c r="B2"><f>1+1</f></c>')
        with self.assertRaisesRegex(ValueError, "B2"):
            prepare(book, self.out, {})


if __name__ == "__main__":
    unittest.main()
