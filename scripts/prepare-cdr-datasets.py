#!/usr/bin/env python3
"""Prepare global NetCDF ancillary datasets for CoLM-Desktop CDR / ERW simulations.

Subcommands:
  soilgrids-from-dir   Aggregate SoilGrids v2 250 m NetCDF layers (phh2o, cec) onto a regular lat-lon grid.
  glorich-to-grid      Grid GLORICH v01 global river hydrochemistry CSV stations into background TA/DIC/Ca/Mg.
  build-application-map  Build a pH-targeted global basalt application rate map from gridded SoilGrids pH.
"""

from __future__ import annotations

import argparse
import csv
import datetime as dt
import io
import math
import os
import sys
import zipfile
from collections import defaultdict
from pathlib import Path

import netCDF4 as nc
import numpy as np


HORIZONS = [
    ("05cm", 0.0, 5.0),
    ("515cm", 5.0, 15.0),
    ("1530cm", 15.0, 30.0),
    ("3060cm", 30.0, 60.0),
    ("60100cm", 60.0, 100.0),
    ("100200cm", 100.0, 200.0),
]

DEFAULT_FILL_F32 = np.float32(-9999.0)


def build_grid(res_deg: float) -> tuple[np.ndarray, np.ndarray]:
    nlat = int(round(180.0 / res_deg))
    nlon = int(round(360.0 / res_deg))
    lat = -90.0 + (np.arange(nlat) + 0.5) * res_deg
    lon = -180.0 + (np.arange(nlon) + 0.5) * res_deg
    return lat.astype(np.float64), lon.astype(np.float64)


def nearest_cells(axis: np.ndarray, query: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
    """Nearest source centres and a mask for the actual pixel footprint."""
    if axis.ndim != 1 or not axis.size or not np.isfinite(axis).all():
        raise ValueError("SoilGrids coordinates must be finite, nonempty 1-D arrays")
    if axis.size == 1:
        return np.zeros(query.shape, dtype=int), query == axis[0]
    descending = axis[0] > axis[-1]
    centres = axis[::-1] if descending else axis
    spacing = np.diff(centres)
    if not (spacing > 0).all():
        raise ValueError("SoilGrids coordinates must be strictly monotonic")
    inside = (query >= centres[0] - spacing[0] / 2) & (query <= centres[-1] + spacing[-1] / 2)
    indices = np.searchsorted(centres[:-1] + spacing / 2, query)
    return (axis.size - 1 - indices if descending else indices), inside


def cmd_soilgrids_from_dir(args: argparse.Namespace) -> None:
    in_dir = Path(args.input_dir)
    out_path = Path(args.out)
    out_path.parent.mkdir(parents=True, exist_ok=True)

    target_lat, target_lon = build_grid(args.res)
    nlat, nlon = len(target_lat), len(target_lon)
    ndepth = len(HORIZONS)

    ph_out = np.full((ndepth, nlat, nlon), np.nan, dtype=np.float32)
    cec_out = np.full((ndepth, nlat, nlon), np.nan, dtype=np.float32)

    if args.samples_per_cell < 1:
        raise ValueError("--samples-per-cell must be positive")
    sub_offsets = (
        np.zeros(1)
        if args.samples_per_cell == 1
        else np.linspace(-0.25 * args.res, 0.25 * args.res, args.samples_per_cell)
    )

    def aggregate_var(var_prefix: str, scale: float, out_arr: np.ndarray) -> None:
        for d_idx, (tag, _, _) in enumerate(HORIZONS):
            fp = in_dir / f"{var_prefix}_{tag}_mean_250m.nc"
            if not fp.is_file():
                raise FileNotFoundError(f"Missing SoilGrids file: {fp}")
            with nc.Dataset(str(fp), "r") as ds:
                src_lat = np.asarray(ds.variables["lat"][:], dtype=np.float64)
                src_lon = np.asarray(ds.variables["lon"][:], dtype=np.float64)
                band = ds.variables["Band1"]
                band.set_auto_mask(False)
                fill = getattr(band, "_FillValue", -32768)

                # Accumulate multiple sub-samples per target cell for spatial representativeness.
                sum_acc = np.zeros((nlat, nlon), dtype=np.float64)
                cnt_acc = np.zeros((nlat, nlon), dtype=np.int32)

                columns = [nearest_cells(src_lon, target_lon + dx) for dx in sub_offsets]
                for dy in sub_offsets:
                    lat_idx, in_lat = nearest_cells(src_lat, target_lat + dy)
                    row_slice = np.asarray(band[lat_idx, :], dtype=np.float64)
                    for lon_idx, in_lon in columns:
                        raw = row_slice[:, lon_idx]
                        valid = in_lat[:, None] & in_lon[None, :]
                        valid &= np.isfinite(raw) & (raw != fill) & (raw >= 0.0)
                        sum_acc += np.where(valid, raw * scale, 0.0)
                        cnt_acc += valid.astype(np.int32)

                out_arr[d_idx] = np.where(
                    cnt_acc > 0, sum_acc / np.maximum(cnt_acc, 1), np.nan
                ).astype(np.float32)
            print(
                f"  aggregated {fp.name}: valid cells = {int(np.isfinite(out_arr[d_idx]).sum())}/{nlat * nlon}",
                flush=True,
            )

    aggregate_var("phh2o", 0.1, ph_out)
    aggregate_var("cec", 1.0, cec_out)

    depth_top = np.array([h[1] for h in HORIZONS], dtype=np.float32)
    depth_bot = np.array([h[2] for h in HORIZONS], dtype=np.float32)

    with nc.Dataset(str(out_path), "w", format="NETCDF4") as out:
        out.title = f"SoilGrids v2 gridded soil pH (H2O) and CEC at {args.res} deg"
        out.source = f"SoilGrids v2 250m NetCDF directory ({in_dir})"
        out.created_utc = dt.datetime.now(dt.timezone.utc).isoformat()
        out.createDimension("depth", ndepth)
        out.createDimension("lat", nlat)
        out.createDimension("lon", nlon)

        v_lat = out.createVariable("lat", "f8", ("lat",))
        v_lat.units = "degrees_north"
        v_lat.standard_name = "latitude"
        v_lat[:] = target_lat

        v_lon = out.createVariable("lon", "f8", ("lon",))
        v_lon.units = "degrees_east"
        v_lon.standard_name = "longitude"
        v_lon[:] = target_lon

        v_dt = out.createVariable("depth_top_cm", "f4", ("depth",))
        v_dt.units = "cm"
        v_dt[:] = depth_top

        v_db = out.createVariable("depth_bot_cm", "f4", ("depth",))
        v_db.units = "cm"
        v_db[:] = depth_bot

        v_ph = out.createVariable(
            "phh2o", "f4", ("depth", "lat", "lon"), zlib=True, complevel=4, fill_value=DEFAULT_FILL_F32
        )
        v_ph.long_name = "Soil pH in H2O (SoilGrids v2)"
        v_ph.units = "1"
        v_ph[:] = np.where(np.isfinite(ph_out), ph_out, DEFAULT_FILL_F32)

        v_cec = out.createVariable(
            "cec", "f4", ("depth", "lat", "lon"), zlib=True, complevel=4, fill_value=DEFAULT_FILL_F32
        )
        v_cec.long_name = "Soil cation exchange capacity (SoilGrids v2)"
        v_cec.units = "mmol_c kg-1"
        v_cec[:] = np.where(np.isfinite(cec_out), cec_out, DEFAULT_FILL_F32)

    print(f"Wrote SoilGrids gridded file: {out_path}")


def freshwater_k1_k2_kw(temp_k: float) -> tuple[float, float, float]:
    """Millero (1979) / Harned freshwater carbonate dissociation constants [mol kg-1]."""
    tk = max(273.15, min(315.0, temp_k))
    ln_t = math.log(tk)
    k1 = 10.0 ** (-(3404.71 / tk + 0.032786 * tk - 14.8435))
    k2 = 10.0 ** (-(2902.39 / tk + 0.02379 * tk - 6.4980))
    kw = math.exp(148.9802 - 13847.26 / tk - 23.6521 * ln_t)
    return k1, k2, kw


def dic_from_alk_ph(alk_mol_l: float, ph: float, temp_c: float) -> float:
    """Compute DIC [mol L-1] from total alkalinity [mol_c L-1], pH [-], and water temperature [C]."""
    tk = 273.15 + (temp_c if math.isfinite(temp_c) else 15.0)
    k1, k2, kw = freshwater_k1_k2_kw(tk)
    h = 10.0 ** (-max(4.0, min(10.5, ph)))
    oh = kw / h
    ta_carb = max(1.0e-7, alk_mol_l - oh + h)
    denom = (h * k1 + 2.0 * k1 * k2) / (h * h + h * k1 + k1 * k2)
    return max(1.0e-7, ta_carb / max(denom, 1.0e-6))


def gapfill_grid(grid: np.ndarray, radius_deg: float, res_deg: float) -> np.ndarray:
    """IDW/Gaussian spatial interpolation from populated cells so every river cell has valid data."""
    nlat, nlon = grid.shape
    obs_y, obs_x = np.where(np.isfinite(grid))
    if len(obs_y) == 0:
        raise RuntimeError("No valid cells to gap-fill")
    obs_val = grid[obs_y, obs_x]
    obs_lat = -90.0 + (obs_y + 0.5) * res_deg
    obs_lon = -180.0 + (obs_x + 0.5) * res_deg

    # Convert observation coordinates to 3D unit-sphere vectors for fast nearest-neighbor angular blending.
    lat_r = np.deg2rad(obs_lat)
    lon_r = np.deg2rad(obs_lon)
    ox = np.cos(lat_r) * np.cos(lon_r)
    oy = np.cos(lat_r) * np.sin(lon_r)
    oz = np.sin(lat_r)

    target_lat, target_lon = build_grid(res_deg)
    filled = grid.copy()
    scale_rad = math.radians(radius_deg)
    inv_2sig2 = 1.0 / (2.0 * scale_rad * scale_rad)

    tlon_r = np.deg2rad(target_lon)
    cos_tlon = np.cos(tlon_r)
    sin_tlon = np.sin(tlon_r)

    for j, lat_deg in enumerate(target_lat):
        missing = ~np.isfinite(filled[j])
        if not np.any(missing):
            continue
        tlat_r = math.radians(float(lat_deg))
        cos_tlat = math.cos(tlat_r)
        sin_tlat = math.sin(tlat_r)

        tx = cos_tlat * cos_tlon[missing]
        ty = cos_tlat * sin_tlon[missing]
        tz = np.full(tx.shape, sin_tlat)

        # dot shape: (n_missing, n_obs)
        dots = np.clip(tx[:, None] * ox[None, :] + ty[:, None] * oy[None, :] + tz[:, None] * oz[None, :], -1.0, 1.0)
        ang2 = 2.0 * np.maximum(0.0, 1.0 - dots)
        w = np.exp(-ang2 * inv_2sig2)
        w_sum = np.sum(w, axis=1)
        global_fallback = float(np.median(obs_val))
        filled[j, missing] = np.where(w_sum > 1.0e-30, (w @ obs_val) / np.maximum(w_sum, 1.0e-30), global_fallback)

    return filled


def parse_pos_float(text: str | None) -> float | None:
    if not text:
        return None
    try:
        v = float(text)
        return v if math.isfinite(v) and v >= 0.0 else None
    except ValueError:
        return None


def measurement(row: dict[str, str], name: str) -> float | None:
    # A detection limit censors only its own analyte, not the rest of the sample.
    if (row.get(f"{name}_vrc") or "").strip().startswith(("<", "≤")):
        return None
    return parse_pos_float(row.get(name))


def cmd_glorich_to_grid(args: argparse.Namespace) -> None:
    zip_path = Path(args.zip)
    out_path = Path(args.out)
    out_path.parent.mkdir(parents=True, exist_ok=True)

    stations: dict[str, tuple[float, float]] = {}
    with zipfile.ZipFile(zip_path, "r") as zf:
        with zf.open("sampling_locations.csv") as f:
            reader = csv.DictReader(io.TextIOWrapper(f, "utf-8", errors="replace"))
            for row in reader:
                sid = (row.get("STAT_ID") or "").strip()
                try:
                    lat = float(row["Latitude"])
                    lon = float(row["Longitude"])
                except (KeyError, TypeError, ValueError):
                    continue
                if sid and -90.0 <= lat <= 90.0 and -180.0 <= lon <= 180.0:
                    stations[sid] = (lat, lon)

        st_alk: dict[str, list[float]] = defaultdict(list)
        st_ca: dict[str, list[float]] = defaultdict(list)
        st_mg: dict[str, list[float]] = defaultdict(list)
        st_ph: dict[str, list[float]] = defaultdict(list)
        st_dic: dict[str, list[float]] = defaultdict(list)

        with zf.open("hydrochemistry.csv") as f:
            reader = csv.DictReader(io.TextIOWrapper(f, "utf-8", errors="replace"))
            for row in reader:
                sid = (row.get("STAT_ID") or "").strip()
                if sid not in stations:
                    continue
                alk_ueq = measurement(row, "Alkalinity")
                if alk_ueq is None:
                    alk_ueq = measurement(row, "HCO3")
                ca_umol = measurement(row, "Ca")
                mg_umol = measurement(row, "Mg")
                ph = measurement(row, "pH")
                tw = measurement(row, "Temp_water")
                if alk_ueq is not None and 5.0 <= alk_ueq <= 30000.0:
                    alk_mol = alk_ueq * 1.0e-6
                    st_alk[sid].append(alk_mol)
                    ph_use = ph if (ph is not None and 4.5 <= ph <= 10.0) else 7.6
                    tw_use = tw if (tw is not None and 0.0 <= tw <= 40.0) else 15.0
                    st_dic[sid].append(dic_from_alk_ph(alk_mol, ph_use, tw_use))
                if ca_umol is not None and 1.0 <= ca_umol <= 30000.0:
                    st_ca[sid].append(ca_umol * 1.0e-6)
                if mg_umol is not None and 0.5 <= mg_umol <= 30000.0:
                    st_mg[sid].append(mg_umol * 1.0e-6)
                if ph is not None and 4.5 <= ph <= 10.0:
                    st_ph[sid].append(ph)

    res = args.res
    target_lat, target_lon = build_grid(res)
    nlat, nlon = len(target_lat), len(target_lon)

    cell_alk: dict[tuple[int, int], list[float]] = defaultdict(list)
    cell_dic: dict[tuple[int, int], list[float]] = defaultdict(list)
    cell_ca: dict[tuple[int, int], list[float]] = defaultdict(list)
    cell_mg: dict[tuple[int, int], list[float]] = defaultdict(list)
    cell_ph: dict[tuple[int, int], list[float]] = defaultdict(list)

    for sid, (lat, lon) in stations.items():
        j = min(nlat - 1, max(0, int((lat + 90.0) / res)))
        i = min(nlon - 1, max(0, int((lon + 180.0) / res)))
        if sid in st_alk:
            cell_alk[(j, i)].append(float(np.median(st_alk[sid])))
            cell_dic[(j, i)].append(float(np.median(st_dic[sid])))
        if sid in st_ca:
            cell_ca[(j, i)].append(float(np.median(st_ca[sid])))
        if sid in st_mg:
            cell_mg[(j, i)].append(float(np.median(st_mg[sid])))
        if sid in st_ph:
            cell_ph[(j, i)].append(float(np.median(st_ph[sid])))

    raw_alk = np.full((nlat, nlon), np.nan, dtype=np.float64)
    raw_dic = np.full((nlat, nlon), np.nan, dtype=np.float64)
    raw_ca = np.full((nlat, nlon), np.nan, dtype=np.float64)
    raw_mg = np.full((nlat, nlon), np.nan, dtype=np.float64)
    raw_ph = np.full((nlat, nlon), np.nan, dtype=np.float64)
    count = np.zeros((nlat, nlon), dtype=np.int32)

    for (j, i), vals in cell_alk.items():
        raw_alk[j, i] = np.median(vals)
        count[j, i] = len(vals)
    for (j, i), vals in cell_dic.items():
        raw_dic[j, i] = np.median(vals)
    for (j, i), vals in cell_ca.items():
        raw_ca[j, i] = np.median(vals)
    for (j, i), vals in cell_mg.items():
        raw_mg[j, i] = np.median(vals)
    for (j, i), vals in cell_ph.items():
        raw_ph[j, i] = np.median(vals)

    print(
        f"GLORICH station cells with Alkalinity={int(np.isfinite(raw_alk).sum())}, "
        f"Ca={int(np.isfinite(raw_ca).sum())}, Mg={int(np.isfinite(raw_mg).sum())}",
        flush=True,
    )

    bg_alk = gapfill_grid(raw_alk, radius_deg=6.0, res_deg=res).astype(np.float32)
    bg_dic = gapfill_grid(raw_dic, radius_deg=6.0, res_deg=res).astype(np.float32)
    bg_ca = gapfill_grid(raw_ca, radius_deg=6.0, res_deg=res).astype(np.float32)
    bg_mg = gapfill_grid(raw_mg, radius_deg=6.0, res_deg=res).astype(np.float32)
    bg_ph = gapfill_grid(raw_ph, radius_deg=6.0, res_deg=res).astype(np.float32)

    with nc.Dataset(str(out_path), "w", format="NETCDF4") as out:
        out.title = f"GLORICH v01 gridded river background hydrochemistry at {res} deg"
        out.source = "Hartmann et al. (2019), GLORICH V01 (doi:10.1594/PANGAEA.902360)"
        out.created_utc = dt.datetime.now(dt.timezone.utc).isoformat()
        out.createDimension("lat", nlat)
        out.createDimension("lon", nlon)

        v_lat = out.createVariable("lat", "f8", ("lat",))
        v_lat.units = "degrees_north"
        v_lat[:] = target_lat
        v_lon = out.createVariable("lon", "f8", ("lon",))
        v_lon.units = "degrees_east"
        v_lon[:] = target_lon

        for name, arr, long_name, units in [
            ("bg_alk_mol_l", bg_alk, "Background river total alkalinity", "mol_c L-1"),
            ("bg_dic_mol_l", bg_dic, "Background river dissolved inorganic carbon", "mol C L-1"),
            ("bg_ca_mol_l", bg_ca, "Background river dissolved Ca2+", "mol L-1"),
            ("bg_mg_mol_l", bg_mg, "Background river dissolved Mg2+", "mol L-1"),
            ("bg_ph", bg_ph, "Background river pH", "1"),
        ]:
            v = out.createVariable(name, "f4", ("lat", "lon"), zlib=True, complevel=4, fill_value=DEFAULT_FILL_F32)
            v.long_name = long_name
            v.units = units
            v[:] = arr

        v_cnt = out.createVariable("station_count", "i4", ("lat", "lon"), zlib=True, complevel=4)
        v_cnt.long_name = "GLORICH station count with alkalinity measurements in grid cell"
        v_cnt[:] = count

    print(f"Wrote GLORICH river background file: {out_path}")


def cmd_build_application_map(args: argparse.Namespace) -> None:
    sg_path = Path(args.soilgrids)
    out_path = Path(args.out)
    out_path.parent.mkdir(parents=True, exist_ok=True)

    with nc.Dataset(str(sg_path), "r") as ds:
        lat = np.asarray(ds.variables["lat"][:], dtype=np.float64)
        lon = np.asarray(ds.variables["lon"][:], dtype=np.float64)
        ph_var = ds.variables["phh2o"]
        ph_var.set_auto_mask(False)
        fill = float(getattr(ph_var, "_FillValue", DEFAULT_FILL_F32))
        ph_arr = np.asarray(ph_var[:], dtype=np.float64)
        # Depth-weighted mean over top 30 cm (depths 0..3: 0-5, 5-15, 15-30 cm -> weights 5, 10, 15).
        ph_arr[ph_arr == fill] = np.nan
        if ph_arr.ndim == 3:
            weights = np.array([5.0, 10.0, 15.0], dtype=np.float64)[:, None, None]
            valid = np.isfinite(ph_arr[:3])
            wsum = np.sum(np.where(valid, weights, 0.0), axis=0)
            ph_top = np.where(wsum > 0.0, np.sum(np.where(valid, ph_arr[:3] * weights, 0.0), axis=0) / np.maximum(wsum, 1.0e-12), np.nan)
        else:
            ph_top = ph_arr

    max_rate = float(args.max_rate)
    rate = np.zeros_like(ph_top, dtype=np.float32)
    valid_ph = np.isfinite(ph_top)
    rate = np.where(valid_ph & (ph_top < 5.5), max_rate, rate)
    rate = np.where(valid_ph & (ph_top >= 5.5) & (ph_top < 6.5), 0.6 * max_rate, rate)
    rate = np.where(valid_ph & (ph_top >= 6.5) & (ph_top < 7.0), 0.3 * max_rate, rate)
    rate = np.where(valid_ph & (ph_top >= 7.0), 0.0, rate)

    with nc.Dataset(str(out_path), "w", format="NETCDF4") as out:
        out.title = "pH-targeted spatial rock application rate map (designed for cropland_only=true)"
        out.source = f"Derived from top-30cm SoilGrids pH ({sg_path.name})"
        out.created_utc = dt.datetime.now(dt.timezone.utc).isoformat()
        out.createDimension("lat", len(lat))
        out.createDimension("lon", len(lon))
        v_lat = out.createVariable("lat", "f8", ("lat",))
        v_lat.units = "degrees_north"
        v_lat[:] = lat
        v_lon = out.createVariable("lon", "f8", ("lon",))
        v_lon.units = "degrees_east"
        v_lon[:] = lon
        v_rate = out.createVariable("rate_t_ha", "f4", ("lat", "lon"), zlib=True, complevel=4, fill_value=DEFAULT_FILL_F32)
        v_rate.long_name = "pH-targeted annual rock application rate"
        v_rate.units = "t ha-1 yr-1"
        v_rate[:] = rate.astype(np.float32)

    print(f"Wrote spatial application map: {out_path} (nonzero cells = {int((rate > 0).sum())})")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_sg = sub.add_parser("soilgrids-from-dir", help="Aggregate SoilGrids 250m directory")
    p_sg.add_argument("--input-dir", required=True)
    p_sg.add_argument("--out", required=True)
    p_sg.add_argument("--res", type=float, default=0.5)
    p_sg.add_argument("--samples-per-cell", type=int, default=2)
    p_sg.set_defaults(func=cmd_soilgrids_from_dir)

    p_gl = sub.add_parser("glorich-to-grid", help="Convert GLORICH v01 zip to gridded river chemistry")
    p_gl.add_argument("--zip", required=True)
    p_gl.add_argument("--out", required=True)
    p_gl.add_argument("--res", type=float, default=0.5)
    p_gl.set_defaults(func=cmd_glorich_to_grid)

    p_app = sub.add_parser("build-application-map", help="Build pH-targeted spatial application map")
    p_app.add_argument("--soilgrids", required=True)
    p_app.add_argument("--out", required=True)
    p_app.add_argument("--max-rate", type=float, default=50.0)
    p_app.set_defaults(func=cmd_build_application_map)

    args = parser.parse_args()
    args.func(args)
    return 0


if __name__ == "__main__":
    sys.exit(main())
