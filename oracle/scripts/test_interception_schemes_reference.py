#!/usr/bin/env python3
"""Check canopy interception schemes 2..=7 and 9 against compiled Fortran reference."""
import argparse
import csv
import os
from pathlib import Path
import platform
import shlex
import shutil
import subprocess
import struct
import tempfile

ROOT = Path(__file__).resolve().parents[2]
FIXTURE = ROOT / "oracle/fixtures/interception_schemes_reference.csv"

HEADER = [
    "scheme",
    "case_name",
    "veg_snow",
    "deltim",
    "dewmx",
    "forc_us",
    "forc_vs",
    "chil",
    "sigf",
    "lai",
    "sai",
    "tair",
    "tleaf",
    "prc_rain",
    "prc_snow",
    "prl_rain",
    "prl_snow",
    "qflx_irrig_sprinkler",
    "ldew_in",
    "ldew_rain_in",
    "ldew_snow_in",
    "ldew_out",
    "ldew_rain_out",
    "ldew_snow_out",
    "pg_rain",
    "pg_snow",
    "qintr",
    "qintr_rain",
    "qintr_snow",
    "qdrp_rain",
    "qdrp_snow",
    "xsc_rain",
    "xsc_snow",
]

OUTPUT_COLS = HEADER[21:]

CASES = [
    # (case_name, veg_snow, deltim, dewmx, us, vs, chil, sigf, lai, sai, tair, tleaf,
    #  prc_rain, prc_snow, prl_rain, prl_snow, irrig, ldew, ldew_rain, ldew_snow)
    ("warm_rain_mixed", 1, 1800.0, 0.1, 2.0, 3.0, 0.2, 1.0, 2.0, 0.5, 288.0, 287.0, 1.0e-3, 0.0, 2.0e-4, 0.0, 1.0e-4, 0.05, 0.05, 0.0),
    ("freezing_snow_wind", 1, 1800.0, 0.1, 6.0, 8.0, -0.1, 0.9, 3.0, 0.8, 265.0, 264.0, 0.0, 5.0e-4, 0.0, 3.0e-4, 0.0, 2.5, 0.2, 2.3),
    ("mixed_melting_overflow", 1, 1800.0, 0.1, 1.5, 1.0, 0.0, 0.85, 1.8, 0.4, 276.0, 275.5, 4.0e-4, 1.0e-4, 3.0e-4, 5.0e-5, 0.0, 3.2, 1.2, 2.0),
    ("freezing_wet_canopy", 1, 900.0, 0.15, 0.5, 0.5, 0.3, 0.75, 0.6, 0.2, 271.0, 270.0, 2.0e-4, 2.0e-4, 1.0e-4, 1.0e-4, 0.0, 0.8, 0.6, 0.2),
    ("low_sigf_clamping", 1, 1800.0, 0.1, 3.0, 2.0, 0.15, 0.005, 1.2, 0.3, 278.0, 277.0, 5.0e-4, 0.0, 2.0e-4, 1.0e-4, 0.0, 0.15, 0.1, 0.05),
    ("tiny_precip", 1, 1800.0, 0.1, 2.0, 1.0, 0.2, 0.8, 2.5, 0.5, 270.0, 275.0, 1.0e-13, 0.0, 1.0e-13, 0.0, 0.0, 0.9, 0.4, 0.5),
    ("bare_ground_warm", 1, 1800.0, 0.1, 2.0, 1.0, 0.2, 0.8, 0.0, 0.0, 280.0, 281.0, 3.0e-4, 0.0, 1.0e-4, 1.0e-4, 0.0, 1.2, 0.9, 0.3),
    ("bare_ground_zero_sigf", 1, 1800.0, 0.1, 2.0, 1.0, 0.2, 0.0, 2.0, 0.5, 272.0, 271.0, 1.0e-4, 2.0e-4, 1.0e-4, 0.0, 0.0, 0.6, 0.2, 0.4),
    ("no_veg_snow_warm", 0, 1800.0, 0.1, 3.0, 4.0, 0.005, 1.0, 2.2, 0.3, 285.0, 284.0, 6.0e-4, 1.0e-4, 2.0e-4, 0.0, 0.0, 0.4, 0.4, 0.0),
]

SCHEMES = [2, 3, 4, 5, 6, 7, 9]

STUBS_F90 = """
MODULE MOD_Precision
  implicit none
  integer, parameter :: r8 = selected_real_kind(12)
END MODULE MOD_Precision

MODULE MOD_Const_Physical
  USE MOD_Precision
  implicit none
  real(r8), parameter :: denice = 917.0_r8
  real(r8), parameter :: denh2o = 1000.0_r8
  real(r8), parameter :: cpliq  = 4188.0_r8
  real(r8), parameter :: cpice  = 2117.27_r8
  real(r8), parameter :: hfus   = 0.3336e6_r8
  real(r8), parameter :: tfrz   = 273.16_r8
END MODULE MOD_Const_Physical

MODULE MOD_Namelist
  implicit none
  logical :: DEF_VEG_SNOW = .true.
  logical :: DEF_USE_CoLMDEBUG = .true.
END MODULE MOD_Namelist
"""

DRIVER_F90 = """
program driver
  USE MOD_Precision
  USE MOD_Namelist, only: DEF_VEG_SNOW, DEF_USE_CoLMDEBUG
  USE MOD_LeafInterception_Schemes
  implicit none

  integer :: scheme, veg_snow, ios
  real(r8) :: deltim, dewmx, forc_us, forc_vs, chil, sigf, lai, sai, tair, tleaf
  real(r8) :: prc_rain, prc_snow, prl_rain, prl_snow, irrig
  real(r8) :: ldew, ldew_rain, ldew_snow
  real(r8) :: pg_rain, pg_snow, qintr, qintr_rain, qintr_snow
  real(r8) :: qdrp_rain, qdrp_snow, xsc_rain, xsc_snow

  DEF_USE_CoLMDEBUG = .true.
  do
    read(*, *, iostat=ios) scheme, veg_snow, deltim, dewmx, forc_us, forc_vs, chil, sigf, &
      lai, sai, tair, tleaf, prc_rain, prc_snow, prl_rain, prl_snow, irrig, &
      ldew, ldew_rain, ldew_snow
    if (ios /= 0) exit
    DEF_VEG_SNOW = (veg_snow /= 0)
    select case (scheme)
    case (2)
      call LEAF_interception_CLM4(deltim, dewmx, forc_us, forc_vs, chil, sigf, lai, sai, tair, tleaf, &
        prc_rain, prc_snow, prl_rain, prl_snow, irrig, ldew, ldew_rain, ldew_snow, 0.1_r8, 10.0_r8, &
        pg_rain, pg_snow, qintr, qintr_rain, qintr_snow, qdrp_rain, qdrp_snow, xsc_rain, xsc_snow)
    case (3)
      call LEAF_interception_CLM5(deltim, dewmx, forc_us, forc_vs, chil, sigf, lai, sai, tair, tleaf, &
        prc_rain, prc_snow, prl_rain, prl_snow, irrig, ldew, ldew_rain, ldew_snow, 0.1_r8, 10.0_r8, &
        pg_rain, pg_snow, qintr, qintr_rain, qintr_snow, qdrp_rain, qdrp_snow, xsc_rain, xsc_snow)
    case (4)
      call LEAF_interception_NOAHMP(deltim, dewmx, forc_us, forc_vs, chil, sigf, lai, sai, tair, tleaf, &
        prc_rain, prc_snow, prl_rain, prl_snow, irrig, ldew, ldew_rain, ldew_snow, 0.1_r8, 10.0_r8, &
        pg_rain, pg_snow, qintr, qintr_rain, qintr_snow, qdrp_rain, qdrp_snow, xsc_rain, xsc_snow)
    case (5)
      call LEAF_interception_MATSIRO(deltim, dewmx, forc_us, forc_vs, chil, sigf, lai, sai, tair, tleaf, &
        prc_rain, prc_snow, prl_rain, prl_snow, irrig, ldew, ldew_rain, ldew_snow, 0.1_r8, 10.0_r8, &
        pg_rain, pg_snow, qintr, qintr_rain, qintr_snow, qdrp_rain, qdrp_snow, xsc_rain, xsc_snow)
    case (6)
      call LEAF_interception_VIC(deltim, dewmx, forc_us, forc_vs, chil, sigf, lai, sai, tair, tleaf, &
        prc_rain, prc_snow, prl_rain, prl_snow, irrig, ldew, ldew_rain, ldew_snow, 0.1_r8, 10.0_r8, &
        pg_rain, pg_snow, qintr, qintr_rain, qintr_snow, qdrp_rain, qdrp_snow, xsc_rain, xsc_snow)
    case (7)
      call LEAF_interception_JULES(deltim, dewmx, forc_us, forc_vs, chil, sigf, lai, sai, tair, tleaf, &
        prc_rain, prc_snow, prl_rain, prl_snow, irrig, ldew, ldew_rain, ldew_snow, 0.1_r8, 10.0_r8, &
        pg_rain, pg_snow, qintr, qintr_rain, qintr_snow, qdrp_rain, qdrp_snow, xsc_rain, xsc_snow)
    case (9)
      call LEAF_interception_CoLM202x(deltim, dewmx, forc_us, forc_vs, chil, sigf, lai, sai, tair, tleaf, &
        prc_rain, prc_snow, prl_rain, prl_snow, irrig, ldew, ldew_rain, ldew_snow, 0.1_r8, 10.0_r8, &
        pg_rain, pg_snow, qintr, qintr_rain, qintr_snow, qdrp_rain, qdrp_snow, xsc_rain, xsc_snow)
    case default
      stop 2
    end select
    write(*, '(12(ES26.17E3,1X))') ldew, ldew_rain, ldew_snow, pg_rain, pg_snow, &
      qintr, qintr_rain, qintr_snow, qdrp_rain, qdrp_snow, xsc_rain, xsc_snow
  end do
end program driver
"""


def run_fortran():
    rows = []
    stdin_lines = []
    for scheme in SCHEMES:
        for case in CASES:
            case_name, veg_snow, *params = case
            rows.append((scheme, case_name, veg_snow, params))
            stdin_lines.append(
                f"{scheme} {veg_snow} " + " ".join(repr(x) for x in params)
            )
    stdin_text = "\n".join(stdin_lines) + "\n"

    with tempfile.TemporaryDirectory(prefix="colm-interception-ref-") as tmp:
        tmp_path = Path(tmp)
        shutil.copy(
            ROOT / "vendor/CoLM202X/main/MOD_LeafInterception_Schemes.F90",
            tmp_path / "MOD_LeafInterception_Schemes.F90",
        )
        (tmp_path / "stubs.F90").write_text(STUBS_F90, encoding="utf-8")
        (tmp_path / "driver.F90").write_text(DRIVER_F90, encoding="utf-8")

        fc = shlex.split(os.environ.get("FC", "gfortran"))
        flags = [
            "-O2",
            "-cpp",
            f"-I{ROOT / 'vendor/CoLM202X/include'}",
            "-fdefault-real-8",
            "-fdefault-double-8",
            "-ffree-line-length-0",
        ]
        subprocess.run(
            fc + flags + [
                "stubs.F90",
                "MOD_LeafInterception_Schemes.F90",
                "driver.F90",
                "-o",
                "driver",
            ],
            cwd=tmp_path,
            check=True,
        )
        out = subprocess.run(
            [str(tmp_path / "driver")],
            input=stdin_text,
            text=True,
            capture_output=True,
            check=True,
        )
        lines = [line.split() for line in out.stdout.strip().splitlines()]
        assert len(lines) == len(rows), f"expected {len(rows)} rows, got {len(lines)}"
        return [(meta, vals) for meta, vals in zip(rows, lines)]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--write", action="store_true", help="write fixture CSV")
    args = parser.parse_args()

    results = run_fortran()
    if args.write:
        with FIXTURE.open("w", encoding="utf-8", newline="") as f:
            writer = csv.writer(f, lineterminator="\n")
            writer.writerow(HEADER)
            for (scheme, case_name, veg_snow, params), vals in results:
                writer.writerow([scheme, case_name, veg_snow] + list(params) + vals)
        print(f"Wrote {len(results)} cases to {FIXTURE}")
        return

    existing = list(csv.reader(FIXTURE.read_text(encoding="utf-8").splitlines()))
    assert existing[0] == HEADER, existing[0]
    data = existing[1:]
    assert len(data) == len(results), (len(data), len(results))
    allowance = 0 if platform.system() == "Darwin" else 16
    for expected_row, ((scheme, case_name, veg_snow, params), vals) in zip(data, results):
        assert int(expected_row[0]) == scheme and expected_row[1] == case_name
        for idx, val in enumerate(vals):
            actual = struct.unpack(">Q", struct.pack(">d", float(val)))[0]
            expected = struct.unpack(">Q", struct.pack(">d", float(expected_row[21 + idx])))[0]
            assert abs(actual - expected) <= allowance, (
                scheme, case_name, HEADER[21 + idx], val, expected_row[21 + idx]
            )
    print(f"Interception schemes reference: {len(results)} cases PASS")


if __name__ == "__main__":
    main()
