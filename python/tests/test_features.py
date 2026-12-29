import tempfile
import unittest
from pathlib import Path

import netCDF4

from colm_hybrid.features import read_features


class FeatureTests(unittest.TestCase):
    def test_layer_numbers_are_one_based(self):
        with tempfile.TemporaryDirectory() as tmp:
            case = Path(tmp) / "run[2]"
            directory = case / "out" / "test" / "restart" / "const"
            directory.mkdir(parents=True)
            with netCDF4.Dataset(directory / "const.nc", "w") as dataset:
                dataset.createDimension("patch", 1)
                dataset.createDimension("layer", 2)
                dataset.createVariable("patchclass", "i4", ("patch",))[:] = [1]
                dataset.createVariable("soil", "f8", ("patch", "layer"))[:] = [[2, 3]]
            self.assertEqual(read_features(case, ["soil[1]", "soil[2]"]), [2, 3])
            for feature in ("soil[0]", "soil[3]"):
                with self.subTest(feature=feature), self.assertRaises(ValueError):
                    read_features(case, [feature])
