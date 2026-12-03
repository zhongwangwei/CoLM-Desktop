# CDR / ERW Field Control & Global Spatial Datasets Guide

This directory contains a paired **Single-Point Cropland Field Experiment** (`Control` vs `ERW`, modeled after US-Ne3 / UIUC Energy Farm basalt trials) ready to use with CoLM-Desktop and `colm-cli` / `colm-rs`.

## 1. Paired Single-Point Field Experiment (`US-Ne3`)

- **`us_ne3_erw_cdr.toml`**: Annual 50 t/ha/yr `Blue_Ridge_2_CaCO3` application (0–20 cm tillage on DOY 125) with measured PSD (`energy_farm_psd.csv`), `cropland_only = true`, initial soil pH = 6.1, and full BGC N-cycle + SOC/MAOM coupling.
- **`us_ne3_control_cdr.toml`**: Identical chemistry, BGC coupling, and `_cdr_hist_` diagnostics with `rate_t_ha = 0.0` (zero rock applied) for exact `ERW − Control` subtraction (also produced by **Clone as Control** in GUI / `colm-cli cdr-clone-control`).

### CLI Quick Start
1. Place `us_ne3_erw_cdr.toml` as `cdr.toml` (and `energy_farm_psd.csv`) inside your US-Ne3 case directory.
2. Run with Rust engine (`colm-cli` automatically forwards `--cdr <case>/cdr.toml`):
   ```bash
   colm-cli run <case-dir> --engine rust
   ```
3. Clone a paired Control case:
   ```bash
   colm-cli cdr-clone-control <case-dir> --dest <control-case-dir>
   colm-cli run <control-case-dir> --engine rust
   ```
4. Inspect companion CDR diagnostics & carbon ledger KPIs:
   ```bash
   colm-cli cdr-summary <case-dir>
   ```

## 2. Global Spatial Datasets (`~/.colm-desktop/cdr-data/`)

Pre-built global 0.5° datasets (or direct 250 m SoilGrids directory on `land`) can be referenced in `[erw.soil]`, `[erw.application]`, and `[erw.river]`:

```toml
[erw.soil]
soil_ph_file = "/Users/<user>/.colm-desktop/cdr-data/soilgrids_v2_phh2o_cec_0p5deg.nc"
cec_file = "/Users/<user>/.colm-desktop/cdr-data/soilgrids_v2_phh2o_cec_0p5deg.nc"
# Or directly on remote server `land`:
# soilgrids_dir = "/shr04/Datasets/Ancillary/soil/v2/reprojection/nc/250m"

[erw.application]
cropland_only = true
max_initial_ph = 6.8
application_map_file = "/Users/<user>/.colm-desktop/cdr-data/cropland_erw_rate_0p5deg.nc"

[erw.river]
enabled = true
background_file = "/Users/<user>/.colm-desktop/cdr-data/glorich_river_bg_0p5deg.nc"
```
