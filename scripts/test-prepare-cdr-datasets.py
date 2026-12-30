"""Small synthetic NetCDF/CSV tests for prepare-cdr-datasets.py."""
import argparse
import importlib.util
import tempfile
import unittest
import zipfile
from pathlib import Path

import netCDF4 as nc
import numpy as np

spec = importlib.util.spec_from_file_location("prepare_cdr", Path(__file__).with_name("prepare-cdr-datasets.py"))
cdr = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cdr)


class DatasetTests(unittest.TestCase):
    def test_single_sample_uses_centre_and_leaves_uncovered_cells_missing(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for variable in ["phh2o", "cec"]:
                for tag, _, _ in cdr.HORIZONS:
                    with nc.Dataset(root / f"{variable}_{tag}_mean_250m.nc", "w") as source:
                        for name, coords in [("lat", [45, 20]), ("lon", [20, 45])]:
                            source.createDimension(name, 2)
                            source.createVariable(name, "f8", (name,))[:] = coords
                        source.createVariable("Band1", "i2", ("lat", "lon"))[:] = [[10, 70], [20, 30]]
            path = root / "soil.nc"
            cdr.cmd_soilgrids_from_dir(argparse.Namespace(input_dir=root, out=path, res=90, samples_per_cell=1))
            with nc.Dataset(path) as dataset:
                ph = dataset["phh2o"][:]
                self.assertEqual(ph.count(), len(cdr.HORIZONS))
                np.testing.assert_array_equal(ph[:, 1, 2], 7.0)
                np.testing.assert_array_equal(dataset["cec"][:, 1, 2], 70.0)

    def test_independent_detection_limits_and_bicarbonate_fallback(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with zipfile.ZipFile(root / "input.zip", "w") as archive:
                archive.writestr("sampling_locations.csv", "STAT_ID,Latitude,Longitude\nA,45,45\n")
                archive.writestr("hydrochemistry.csv",
                                 "STAT_ID,Alkalinity,Alkalinity_vrc,HCO3,HCO3_vrc,Ca,Ca_vrc,Mg,Mg_vrc,pH,pH_vrc,Temp_water,Temp_water_vrc\n"
                                 "A,800,<,100,,20,,40,,8,,30,<\n"
                                 "A,,,900,<,500,<,600,<,6,<,,\n")
            path = root / "chemistry.nc"
            cdr.cmd_glorich_to_grid(argparse.Namespace(zip=root / "input.zip", out=path, res=90))
            with nc.Dataset(path) as dataset:
                expected = {"bg_alk_mol_l": 100e-6, "bg_ca_mol_l": 20e-6, "bg_mg_mol_l": 40e-6,
                            "bg_ph": 8.0, "bg_dic_mol_l": cdr.dic_from_alk_ph(100e-6, 8.0, 15.0)}
                for name, value in expected.items():
                    np.testing.assert_allclose(dataset[name][1, 2], value, rtol=1e-6)


if __name__ == "__main__":
    unittest.main()
