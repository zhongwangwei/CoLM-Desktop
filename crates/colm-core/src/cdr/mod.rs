//! Carbon Dioxide Removal (CDR) and Enhanced Rock Weathering (ERW) kernels.
//!
//! Pure-Rust physical-chemical core shared between land soil column reactions
//! and grid river-lake chemistry (`colm-runtime`).  Contains no I/O, NetCDF,
//! or TOML dependencies; all parameters are passed as typed structs.

pub mod bgc_link;
pub mod carbonate;
pub mod config;
pub mod erw_river;
pub mod erw_soil;

/// Number of CoLM soil layers (`nl_soil`).
pub const SOIL_LAYERS: usize = 10;

/// Ideal gas constant in `kJ mol-1 K-1` for Palandri & Kharaka Arrhenius kinetics.
pub const GAS_CONSTANT_KJ_MOL_K: f64 = 8.314_462_618e-3;

/// Ideal gas constant in `m3 atm mol-1 K-1` for soil-gas CO2 partial pressure.
pub const GAS_CONSTANT_M3_ATM_MOL_K: f64 = 8.205_736_608e-5;

/// Standard reference temperature `[K]` (25 °C).
pub const TEMP_REF_K: f64 = 298.15;

/// Liquid water density `[kg m-3]` (`1 kg_w ≈ 1 L`).
pub const WATER_DENSITY_KG_M3: f64 = 1000.0;

/// Ordered internal non-negative conservative aqueous tracers mounted in `MaterialSet`.
pub const CDR_SOLUTE_NAMES: [&str; 6] = [
    "CDR_CA",
    "CDR_MG",
    "CDR_NAK",
    "CDR_ACID",
    "CDR_DIC",
    "CDR_SI",
];

pub const IDX_CDR_CA: usize = 0;
pub const IDX_CDR_MG: usize = 1;
pub const IDX_CDR_NAK: usize = 2;
pub const IDX_CDR_ACID: usize = 3;
pub const IDX_CDR_DIC: usize = 4;
pub const IDX_CDR_SI: usize = 5;

pub use bgc_link::{
    denit_ph_n2_n2o_factor, denit_ph_rate_factor, effective_n_cycle_ph, nh3_free_fraction,
    nitrif_ph_factor, nox_n2o_ratio, soc_ca_stabilization_scalar, soc_ph_decomp_scalar,
    BgcCdrCoupling, BgcCdrDiagnostics, BASELINE_NITRIF_PH_FACTOR,
};
pub use carbonate::{
    al_hydrolysis_speciation, davies_gamma, k1_k2_carbonic, kh_co2, ksp_amorphous_silica,
    ksp_calcite, ksp_gibbsite, kw_water, ocean_capture_efficiency, solve_closed, solve_open,
    AlSpeciation, CarbonateInput, CarbonateState,
};
pub use config::{
    build_default_psd, builtin_minerals, find_mineral, parse_psd_csv_str, resolve_basalt_preset,
    AffinityLaw, ApplicationMode, BgcCdrConfig, BufferMode, CdrConfig, ErwApplicationConfig,
    ErwFeedstockConfig, ErwSoilConfig, MineralSpec, RiverBackgroundMode, RiverCdrConfig,
    SoilTextureClass, WettingMode, DEFAULT_PSD_BINS, MAX_ERW_MINERALS,
};
pub use erw_river::{
    accumulate_cell_cdr_state, evaluate_river_carbonate, gas_transfer_velocity_co2_m_s,
    record_terminal_exports, river_cell_step, river_step, river_temp_k_from_air_k,
    schmidt_co2_freshwater, RiverAqueousPools, RiverCdrState, RiverCellForcing,
    RiverCellStepResult, RiverStepSummary, MAX_RIVER_SUBSTEPS, OMEGA_RISK_THRESHOLDS,
    RIVER_V_DRY_OFF_M3,
};
pub use erw_soil::{
    apply_rock_to_column, compute_lab_soil_ph, mineral_dissolution_rate_m_s, mineral_omega,
    pore_scale_wetting_factor, shrink_psd_bin, soil_step, solve_layer_cec_carbonate,
    solve_soil_pco2_profile, AqueousLayerPools, ErwLayerState, ErwPatchState, ErwStepFluxes,
    PsdBinState, SoilColumnForcing, SoilLayerForcing,
};
