//! Integration and unit tests for `colm-runtime::cdr` (P1):
//! - `cdr.toml` & PSD CSV parsing and validation;
//! - Automatic 6-solute `MaterialSet` / `MaterialRuntime` mounting & VSF guard;
//! - CoLM calendar rock application schedules;
//! - Coupled 10-layer `material_soil_water` transport + `material_balance_check` + `soil_step`;
//! - 4-year UIUC Energy Farm ERW field benchmark (`Blue_Ridge_2_CaCO3`, 50 t/ha/yr, 0–20 cm tillage).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use colm_core::cdr::{
    soil_step, solve_soil_pco2_profile, AqueousLayerPools, BufferMode, CdrConfig, ErwPatchState,
    SoilColumnForcing, SoilLayerForcing, SoilTextureClass, CDR_SOLUTE_NAMES, SOIL_LAYERS,
};
use colm_core::material::conservation::{
    material_balance_check, material_save_storage, BalanceCheckInput, BalanceSnapshot,
    BalanceTracker, SaveStorageInput,
};
use colm_core::material::precip::{material_precip, PrecipInput};
use colm_core::material::soil_water::{material_soil_water, SoilWaterInput, SoilWaterOptions};
use colm_core::material::{
    soisno_slot, MaterialPhysics, MaterialSet, PatchMaterialState, MAX_SNOW_LAYERS, SOISNO_LAYERS,
};

use super::*;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_file(stem: &str, ext: &str, contents: &str) -> PathBuf {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "colm_cdr_test_{}_{}_{}.{}",
        std::process::id(),
        seq,
        stem,
        ext
    ));
    std::fs::write(&path, contents).unwrap();
    path
}

#[test]
fn cdr_toml_loads_defaults_presets_custom_and_rejects_unknown_fields() {
    let basic = r#"
[cdr]
enabled = true
pathways = ["erw"]

[erw.feedstock]
preset = "preset:Blue_Ridge_2_CaCO3"
p80_um = 120.0

[erw.application]
mode = "annual"
rate_t_ha = 50.0
tillage_depth_m = 0.20
apply_day_of_year = 125

[erw.soil]
buffer_mode = "cec_appelo"
wetting_mode = "pore_scale"
default_soil_ph = 6.1
"#;
    let loaded = parse_cdr_toml(basic, None, PathBuf::from("cdr.toml")).unwrap();
    assert!(loaded.config.enabled);
    assert_eq!(
        loaded.config.feedstock.preset.as_deref(),
        Some("Blue_Ridge_2_CaCO3")
    );
    assert_eq!(loaded.config.feedstock.p80_um, 120.0);
    assert_eq!(loaded.config.application.rate_t_ha, 50.0);
    assert_eq!(loaded.config.application.tillage_depth_m, 0.20);
    assert_eq!(loaded.config.application.apply_day_of_year, 125);
    assert_eq!(loaded.config.soil.buffer_mode, BufferMode::CecAppelo);

    let disabled = "[cdr]\nenabled = false\n";
    let loaded_disabled = parse_cdr_toml(disabled, None, PathBuf::from("cdr.toml")).unwrap();
    assert!(!loaded_disabled.config.enabled);

    let bad_key = "[cdr]\nenabled = true\nunknown_field = 123\n";
    assert!(parse_cdr_toml(bad_key, None, PathBuf::from("cdr.toml")).is_err());

    let bad_pathway = "[cdr]\nenabled = true\npathways = [\"dac\"]\n";
    assert!(parse_cdr_toml(bad_pathway, None, PathBuf::from("cdr.toml")).is_err());

    // PSD CSV with diameter_um header + normalization
    let psd_diam = temp_file(
        "psd_d",
        "csv",
        "diameter_um,mass_fraction\n20.0,1.0\n100.0,3.0\n",
    );
    let bins = parse_psd_csv(&psd_diam).unwrap();
    let _ = std::fs::remove_file(&psd_diam);
    assert_eq!(bins.len(), 2);
    assert!((bins[0].0 - 10.0e-6).abs() < 1.0e-15);
    assert!((bins[1].0 - 50.0e-6).abs() < 1.0e-15);
    assert!((bins[0].1 - 0.25).abs() < 1.0e-12);
    assert!((bins[1].1 - 0.75).abs() < 1.0e-12);

    // PSD CSV with radius_m header
    let psd_rad = temp_file("psd_r", "csv", "radius_m,mass_fraction\n5e-5,2.0\n");
    let bins_r = parse_psd_csv(&psd_rad).unwrap();
    let _ = std::fs::remove_file(&psd_rad);
    assert_eq!(bins_r.len(), 1);
    assert!((bins_r[0].0 - 5.0e-5).abs() < 1.0e-15);
    assert!((bins_r[0].1 - 1.0).abs() < 1.0e-12);
}

fn minimal_case_document(extra: &str) -> colm_namelist::Document {
    let text = format!(
        "&nl_colm\n\
         DEF_CASE_NAME = 'cdr_test'\n\
         DEF_USE_VariablySaturatedFlow = .true.\n\
         {extra}\n\
         /\n\
         &nl_colm_material\n\
         /\n"
    );
    colm_namelist::parse(&text).unwrap()
}

#[test]
fn material_runtime_auto_mounts_six_cdr_solutes_and_requires_vsf() {
    // 1. Disabled CDR -> None when DEF_SOLUTE_NAMES is empty
    let doc_empty = minimal_case_document("");
    assert!(
        crate::material::MaterialRuntime::from_document_with_cdr(&doc_empty, false)
            .unwrap()
            .is_none()
    );

    // 2. Enabled CDR with empty DEF_SOLUTE_NAMES -> auto-mounts all 6 CDR_* tracers
    let (rt, indices) = crate::material::MaterialRuntime::from_document_with_cdr(&doc_empty, true)
        .unwrap()
        .expect("CDR must create MaterialRuntime");
    let indices = indices.expect("indices must be returned");
    assert_eq!(indices, [0, 1, 2, 3, 4, 5]);
    assert!(rt.has_transport());
    let names: Vec<_> = rt.set.materials.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, CDR_SOLUTE_NAMES);
    let charges: Vec<_> = rt.set.materials.iter().map(|m| m.charge).collect();
    assert_eq!(charges, [2, 2, 1, -1, 0, 0]);

    // 3. Enabled CDR alongside existing DEF_SOLUTE_NAMES = 'NO3'
    let doc_with_no3 = minimal_case_document("");
    let text_no3 =
        "&nl_colm\nDEF_CASE_NAME = 'cdr_no3'\nDEF_USE_VariablySaturatedFlow = .true.\n/\n\
                    &nl_colm_material\nDEF_SOLUTE_NAMES = 'NO3'\n/\n";
    let _ = doc_empty;
    let _ = doc_with_no3;
    let doc_no3 = colm_namelist::parse(text_no3).unwrap();
    let (rt_no3, idx_no3) =
        crate::material::MaterialRuntime::from_document_with_cdr(&doc_no3, true)
            .unwrap()
            .unwrap();
    assert_eq!(idx_no3.unwrap(), [1, 2, 3, 4, 5, 6]);
    assert_eq!(rt_no3.set.materials[0].name, "NO3");

    // 4. Reject explicit duplicate CDR_CA in DEF_SOLUTE_NAMES
    let doc_dup = colm_namelist::parse(
        "&nl_colm\nDEF_CASE_NAME = 'dup'\nDEF_USE_VariablySaturatedFlow = .true.\n/\n\
         &nl_colm_material\nDEF_SOLUTE_NAMES = 'CDR_CA'\n/\n",
    )
    .unwrap();
    let dup_err =
        crate::material::MaterialRuntime::from_document_with_cdr(&doc_dup, true).unwrap_err();
    assert!(
        dup_err.to_string().contains("DEF_SOLUTE_NAMES"),
        "{dup_err}"
    );

    // 5. Reject Campbell without VSF when CDR is enabled
    let doc_no_vsf = colm_namelist::parse(
        "&nl_colm\nDEF_CASE_NAME = 'novsf'\nDEF_USE_VariablySaturatedFlow = .false.\n\
         DEF_USE_Campbell_SOIL_MODEL = .true.\n/\n&nl_colm_material\n/\n",
    )
    .unwrap();
    let vsf_err =
        crate::material::MaterialRuntime::from_document_with_cdr(&doc_no_vsf, true).unwrap_err();
    assert!(
        vsf_err
            .to_string()
            .contains("DEF_USE_VariablySaturatedFlow"),
        "{vsf_err}"
    );
}

#[test]
fn rock_application_schedule_annual_single_continuous_and_year_filter() {
    let loaded = parse_cdr_toml(
        r#"
[cdr]
enabled = true
[erw.application]
mode = "annual"
rate_t_ha = 50.0
apply_day_of_year = 120
years = [2017, 2018]
"#,
        None,
        PathBuf::from("cdr.toml"),
    )
    .unwrap();
    let rt = CdrRuntime::from_loaded(&loaded, [0, 1, 2, 3, 4, 5]).unwrap();

    // Multi-step day (dt = 1800s): fires ONLY on first step (sec = 1800), NOT second step (sec = 3600).
    assert!((rt.rock_application_kg_m2([2017, 120, 1800], 1800.0, 0.0) - 5.0).abs() < 1e-12);
    assert_eq!(
        rt.rock_application_kg_m2([2017, 120, 3600], 1800.0, 5.0),
        0.0
    );
    // Daily step (dt = 86400s): end_time has sec = 86400.
    assert!((rt.rock_application_kg_m2([2018, 120, 86400], 86400.0, 5.0) - 5.0).abs() < 1e-12);
    // Excluded year
    assert_eq!(
        rt.rock_application_kg_m2([2016, 120, 1800], 1800.0, 0.0),
        0.0
    );
    assert_eq!(
        rt.rock_application_kg_m2([2019, 120, 86400], 86400.0, 10.0),
        0.0
    );

    // Single application
    let loaded_once = parse_cdr_toml(
        "[cdr]\nenabled = true\n[erw.application]\nmode = \"once\"\nrate_t_ha = 40.0\napply_day_of_year = 100\n",
        None,
        PathBuf::from("cdr.toml"),
    )
    .unwrap();
    let rt_once = CdrRuntime::from_loaded(&loaded_once, [0, 1, 2, 3, 4, 5]).unwrap();
    assert!((rt_once.rock_application_kg_m2([2020, 100, 86400], 86400.0, 0.0) - 4.0).abs() < 1e-12);
    assert_eq!(
        rt_once.rock_application_kg_m2([2021, 100, 86400], 86400.0, 4.0),
        0.0
    );

    // Continuous application spreads evenly over 365 days
    let loaded_cont = parse_cdr_toml(
        "[cdr]\nenabled = true\n[erw.application]\nmode = \"continuous\"\nrate_t_ha = 36.5\n",
        None,
        PathBuf::from("cdr.toml"),
    )
    .unwrap();
    let rt_cont = CdrRuntime::from_loaded(&loaded_cont, [0, 1, 2, 3, 4, 5]).unwrap();
    assert!((rt_cont.rock_application_kg_m2([2020, 1, 86400], 86400.0, 0.0) - 0.01).abs() < 1e-12);
}

fn colm_layer_grid_dz() -> [f64; SOIL_LAYERS] {
    let grid = colm_core::colm_soil_grid(SOIL_LAYERS).unwrap();
    let mut dz = [0.0; SOIL_LAYERS];
    dz.copy_from_slice(&grid.thickness_m);
    dz
}

#[allow(clippy::too_many_arguments)]
fn coupled_soil_forcing(
    dz: &[f64; SOIL_LAYERS],
    temp_k: f64,
    wliq: &[f64; SOIL_LAYERS],
    bulk_density_kg_m3: f64,
    om_surface_kg_m3: f64,
    f_nit_surface_g_m3_s: f64,
    dt_s: f64,
    rock_apply_kg_m2: f64,
) -> SoilColumnForcing {
    let mut z_top = 0.0;
    let layers = std::array::from_fn(|j| {
        let z_mid = z_top + 0.5 * dz[j];
        z_top += dz[j];
        let om_layer = om_surface_kg_m3 * (0.25 + 0.75 * (-z_mid / 0.25).exp());
        let f_nit_layer = if z_mid <= 0.25 {
            f_nit_surface_g_m3_s
        } else {
            0.0
        };
        SoilLayerForcing {
            dz_m: dz[j],
            temp_k,
            wliq_kg_m2: wliq[j],
            wice_kg_m2: 0.0,
            theta_sat: 0.45,
            bsw: 5.5,
            psi_s_cm: 35.0,
            bulk_density_kg_m3,
            clay_pct: 24.0,
            sand_pct: 20.0,
            om_density_kg_m3: om_layer,
            co2_resp_mol_m3_s: 3.0e-6
                * 2.0_f64.powf((temp_k - 293.15) / 10.0)
                * (-z_mid / 0.35).exp(),
            f_nit_g_m3_s: f_nit_layer,
        }
    });
    SoilColumnForcing {
        dt_s,
        atm_pco2_atm: 400.0e-6,
        npp_gc_m2_yr: 1000.0,
        is_woody: false,
        rock_apply_kg_m2,
        texture_class: SoilTextureClass::from_sand_clay_pct(20.0, 24.0),
        layers,
    }
}

struct CoupledColumnSim {
    set: MaterialSet,
    mat_state: PatchMaterialState,
    snapshot: BalanceSnapshot,
    tracker: BalanceTracker,
    erw: ErwPatchState,
    config: CdrConfig,
    minerals: Vec<(colm_core::cdr::MineralSpec, f64)>,
    psd: Vec<(f64, f64)>,
    dz: [f64; SOIL_LAYERS],
    wliq_layer: [f64; SOIL_LAYERS],
    bulk_density_kg_m3: f64,
    om_surface_kg_m3: f64,
}

impl CoupledColumnSim {
    fn new(config: CdrConfig, bulk_density_kg_m3: f64, om_surface_kg_m3: f64) -> Self {
        let soil_ph_0 = [config.soil.default_soil_ph; SOIL_LAYERS];
        Self::new_with_ph_profile(config, bulk_density_kg_m3, om_surface_kg_m3, soil_ph_0)
    }

    fn new_with_ph_profile(
        config: CdrConfig,
        bulk_density_kg_m3: f64,
        om_surface_kg_m3: f64,
        soil_ph_0: [f64; SOIL_LAYERS],
    ) -> Self {
        let mut set = MaterialSet::default();
        let _ = set.append_cdr_solutes().unwrap();
        let mut mat_state = PatchMaterialState::allocated(&set);
        let snapshot = BalanceSnapshot::new(&set);
        let tracker = BalanceTracker::default();
        let dz = colm_layer_grid_dz();
        let wliq_layer: [f64; SOIL_LAYERS] = std::array::from_fn(|j| dz[j] * 280.0);
        let minerals = config.resolve_minerals().unwrap();
        let psd =
            colm_core::cdr::build_default_psd(config.feedstock.p80_um, config.feedstock.n_bins)
                .unwrap();
        let forcing = coupled_soil_forcing(
            &dz,
            288.15,
            &wliq_layer,
            bulk_density_kg_m3,
            om_surface_kg_m3,
            0.0,
            86_400.0,
            0.0,
        );
        let pco2_0 = solve_soil_pco2_profile(
            &forcing.layers,
            forcing.atm_pco2_atm,
            Some(forcing.npp_gc_m2_yr),
        );
        let (erw, aqueous) = ErwPatchState::initialize_cold_start(
            &config,
            minerals.len(),
            &soil_ph_0,
            &pco2_0,
            &forcing,
        )
        .unwrap();
        for (j, aq) in aqueous.iter().enumerate() {
            let slot = soisno_slot((j + 1) as i32);
            let arr = aq.to_array();
            for (k, &val) in arr.iter().enumerate() {
                mat_state.pools[k].wliq_soisno[slot] = val;
            }
        }
        mat_state.pools.iter_mut().for_each(|p| p.wa = 0.0);
        Self {
            set,
            mat_state,
            snapshot,
            tracker,
            erw,
            config,
            minerals,
            psd,
            dz,
            wliq_layer,
            bulk_density_kg_m3,
            om_surface_kg_m3,
        }
    }

    fn step(
        &mut self,
        dt: f64,
        temp_k: f64,
        rain_mm_day: f64,
        f_nit_surface_g_m3_s: f64,
        rock_apply_kg_m2: f64,
    ) -> f64 {
        let physics = MaterialPhysics::default();
        let options = SoilWaterOptions {
            soil_diffusion: false,
            soil_vapor_diffusion: false,
            ..SoilWaterOptions::default()
        };
        let runtime_forced = [false; 6];
        let ratios = [0.0; 6];

        // 1. Snapshot beginning-of-step material storage
        material_save_storage(
            &self.set,
            physics,
            &mut self.mat_state,
            &mut self.snapshot,
            &SaveStorageInput {
                snl: 0,
                waterstorage: None,
                runtime_forced: &runtime_forced,
            },
        );

        let rain_rate = rain_mm_day / 86_400.0; // mm s-1
        let water_step_mm = rain_rate * dt;
        // Precip carrier (zero solute concentration)
        material_precip(
            &self.set,
            &mut self.mat_state,
            &ratios,
            &ratios,
            &PrecipInput {
                deltim: dt,
                forc_rain: rain_rate,
                pg_rain: rain_rate,
                ..PrecipInput::default()
            },
        );

        // 2. Steady percolation column through CoLM's soil_water material transport
        let mut wliq_soisno = [0.0_f64; SOISNO_LAYERS];
        for j in 1..=SOIL_LAYERS as i32 {
            wliq_soisno[soisno_slot(j)] = self.wliq_layer[(j - 1) as usize];
        }
        let wice_soisno = [0.0_f64; SOISNO_LAYERS];
        let mut qlayer = [0.0_f64; SOIL_LAYERS + 1];
        for q in qlayer.iter_mut().skip(1).take(SOIL_LAYERS - 1) {
            *q = rain_rate;
        }
        let etroot_actual = [0.0_f64; SOIL_LAYERS];
        let wblc_ice_sink = [0.0_f64; SOIL_LAYERS];
        let snow_qout = [0.0_f64; MAX_SNOW_LAYERS];
        material_soil_water(
            &self.set,
            &mut self.mat_state,
            physics,
            &options,
            &SoilWaterInput {
                ipatch: 1,
                deltim: dt,
                snl: 0,
                qlayer: &qlayer,
                qinfl: rain_rate,
                qcharge: 0.0,
                rsur: 0.0,
                rsub: rain_rate,
                qseva_in: 0.0,
                qsdew_in: 0.0,
                qsubl_in: 0.0,
                qfros_in: 0.0,
                qseva_soil: 0.0,
                qsdew_soil: 0.0,
                qsubl_soil: 0.0,
                qfros_soil: 0.0,
                qseva_snow: 0.0,
                qsdew_snow: 0.0,
                qsubl_snow: 0.0,
                qfros_snow: 0.0,
                sm: 0.0,
                fsno: 0.0,
                split_soilsnow: false,
                wliq_soisno: &wliq_soisno,
                wice_soisno: &wice_soisno,
                wliq_soisno_bef: &wliq_soisno,
                wice_soisno_bef: &wice_soisno,
                wa: 1000.0,
                wa_bef: 1000.0,
                wdsrf: 0.0,
                wdsrf_bef: 0.0,
                wetwat: 0.0,
                wetwat_bef: 0.0,
                pg_rain: rain_rate,
                pg_snow: 0.0,
                wblc_ice_sink: &wblc_ice_sink,
                etroot_actual: &etroot_actual,
                etroot_aquifer: 0.0,
                qflx_irrig_ground: 0.0,
                waterstorage_patch: Some(0.0),
                imperv_evap_wdsrf: Some(0.0),
                imperv_evap_soil: Some(0.0),
                imperv_subl_soil: Some(0.0),
                snow_qout_layer: None,
                qgtop_solver: None,
                tleaf: None,
                t_soisno: None,
                forc_q: None,
                forc_psrf: None,
                lai: Some(2.0),
                rst: None,
                ra: None,
                rss: None,
                dz_soi: Some(&self.dz),
                porsl: None,
                dz_sno: None,
                flood_material_input: None,
                flood_infil_water: None,
                etroot_surface: Some(0.0),
                dew_overflow: Some(0.0),
                frost_displaced: Some(0.0),
                late_surface_runoff: Some(0.0),
                rsub_source_layer: None,
                rsub_source_surface: None,
                rsub_source_aquifer: None,
                permeable_soil: None,
                rain_ratio: &ratios,
                vapor_ratio: &ratios,
                has_vapor: None,
            },
        )
        .unwrap();
        let _ = snow_qout;

        // 3. Hydrological material balance check (matches advance_patch order)
        material_balance_check(
            &self.set,
            physics,
            &mut self.mat_state,
            &self.snapshot,
            &mut self.tracker,
            &BalanceCheckInput {
                ipatch: 1,
                snl: 0,
                deltim: dt,
                patchtype: Some(0),
                water_err: Some(0.0),
                water_ds: Some(0.0),
                water_input: Some(water_step_mm),
                water_output: Some(water_step_mm),
                water_evap: Some(0.0),
                water_rnof: Some(water_step_mm),
                flood_heterogeneous: Some(false),
                catch_lateral_flow: false,
                runtime_forced: &runtime_forced,
            },
        );

        let max_bal_err = self
            .mat_state
            .step
            .iter()
            .map(|s| s.balance_err.abs())
            .fold(0.0_f64, f64::max);

        // 4. Soil ERW chemistry step (matches post-BGC advance_patch hook)
        let mut aqueous = [AqueousLayerPools::default(); SOIL_LAYERS];
        for (j, aq) in aqueous.iter_mut().enumerate() {
            let slot = soisno_slot((j + 1) as i32);
            let arr = std::array::from_fn(|k| self.mat_state.pools[k].wliq_soisno[slot].max(0.0));
            *aq = AqueousLayerPools::from_array(arr);
        }
        let forcing = coupled_soil_forcing(
            &self.dz,
            temp_k,
            &self.wliq_layer,
            self.bulk_density_kg_m3,
            self.om_surface_kg_m3,
            f_nit_surface_g_m3_s,
            dt,
            rock_apply_kg_m2,
        );
        let fluxes = soil_step(
            &mut self.erw,
            &mut aqueous,
            &self.config,
            &self.minerals,
            &self.psd,
            &forcing,
        )
        .unwrap();
        assert!(fluxes.mass_balance_err_kg_m2.abs() < 1.0e-10);
        assert!(fluxes.cation_balance_err_molc_m2.abs() < 1.0e-10);

        for (j, aq) in aqueous.iter().enumerate() {
            let slot = soisno_slot((j + 1) as i32);
            let arr = aq.to_array();
            for (k, &val) in arr.iter().enumerate() {
                self.mat_state.pools[k].wliq_soisno[slot] = val.max(0.0);
            }
        }

        max_bal_err
    }

    fn total_ca_eq_inventory(&self) -> f64 {
        let mut eq = 0.0;
        for (j, layer) in self.erw.layers.iter().enumerate() {
            let slot = soisno_slot((j + 1) as i32);
            eq += 2.0 * self.mat_state.pools[0].wliq_soisno[slot];
            eq += layer.exch_ca_molc_m2;
            eq += 2.0 * layer.soil_sic_mol_m2;
            // Mineral rock Ca across PSD bins
            let n_bins = self.psd.len();
            for (m_idx, (spec, _)) in self.minerals.iter().enumerate() {
                for b_idx in 0..n_bins {
                    let mass_kg = layer.bins[m_idx * n_bins + b_idx].mass_kg_m2;
                    let mols = (mass_kg * 1.0e3) / spec.molar_mass_g_mol;
                    eq += 2.0 * mols * spec.stoich_ca;
                }
            }
        }
        eq += 2.0 * self.mat_state.acc[0].rnof;
        eq
    }

    fn depth_weighted_lab_ph(&self, z0: f64, z1: f64) -> f64 {
        let mut z_top = 0.0;
        let mut num = 0.0;
        let mut den = 0.0;
        for (j, dz) in self.dz.iter().enumerate() {
            let z_bot = z_top + *dz;
            let overlap = (z_bot.min(z1) - z_top.max(z0)).max(0.0);
            z_top = z_bot;
            if overlap > 0.0 {
                num += overlap * self.erw.layers[j].soil_ph_lab;
                den += overlap;
            }
        }
        num / den
    }
}

#[test]
fn coupled_material_transport_and_erw_step_conserves_mass_and_passes_balance_check() {
    let mut config = CdrConfig {
        enabled: true,
        ..CdrConfig::default()
    };
    config.soil.default_soil_ph = 5.8;
    config.soil.buffer_mode = BufferMode::CecAppelo;

    let mut sim = CoupledColumnSim::new(config, 1300.0, 25.0);
    let mut worst_bal = 0.0_f64;

    // Day 1: apply 5 kg/m2 (50 t/ha) basalt, then percolate 30 days at 2 mm/day
    worst_bal = worst_bal.max(sim.step(86_400.0, 293.15, 2.0, 0.0, 5.0));
    let ca_after_apply = sim.total_ca_eq_inventory();
    for _ in 1..30 {
        worst_bal = worst_bal.max(sim.step(86_400.0, 293.15, 2.0, 0.0, 0.0));
    }
    let ca_end = sim.total_ca_eq_inventory();

    assert!(
        worst_bal < 1.0e-11,
        "hydrological material_balance_check drifted: {worst_bal}"
    );
    assert_eq!(sim.tracker.balance_nbad, 0);
    assert!(
        (ca_end - ca_after_apply).abs() < 1.0e-9,
        "closed Ca inventory drifted by {} mol_c/m2",
        ca_end - ca_after_apply
    );

    // Check downward transport into deeper subsoil (> 30 cm) and drainage runoff accrual
    let deep_ca: f64 = (5..SOIL_LAYERS)
        .map(|j| sim.mat_state.pools[0].wliq_soisno[soisno_slot((j + 1) as i32)])
        .sum();
    assert!(deep_ca > 0.0, "expected downward Ca advection into subsoil");
    assert!(
        sim.mat_state.acc[0].rsub > 0.0,
        "expected subsurface Ca drainage leaching"
    );
    assert!(
        sim.mat_state.acc[4].rsub > 0.0,
        "expected subsurface DIC drainage leaching"
    );
}

#[test]
fn energy_farm_4yr_erw_benchmark() {
    // Reproduces the 4-year UIUC Energy Farm Zea mays trial (Beerling et al., 2024/2025):
    // - Feedstock: Blue_Ridge_2_CaCO3, 50 t/ha/yr (5.0 kg/m2/yr), fine crushed rock (p80 = 40 um)
    // - Flanagan silt loam: rho_b = 1200 kg/m3, Ap horizon (0-20 cm) at pH 6.0 and Illinois loess
    //   subsoil (> 20 cm) at neutral pH 6.8, shallow 0-10 cm incorporation, Zea mays biotic
    //   enhancement + 100 kg N/ha/yr synthetic NH4 fertilization over 0-28.9 cm
    // - Flowrate ~ 1.0 m/yr (2.74 mm/day) matching Beerling run_models6.m Energy Farm driver
    let mut cfg = CdrConfig {
        enabled: true,
        ..CdrConfig::default()
    };
    cfg.feedstock.preset = Some("Blue_Ridge_2_CaCO3".to_owned());
    cfg.feedstock.p80_um = 40.0;
    cfg.feedstock.fractal_dim = 0.33;
    cfg.feedstock.field_factor = 1.0;
    cfg.application.tillage_depth_m = 0.10;
    cfg.soil.buffer_mode = BufferMode::CecAppelo;
    cfg.soil.enable_biotic_enhancement = true;
    cfg.soil.default_soil_ph = 6.0;

    let mut horizon_ph = [6.8; SOIL_LAYERS];
    for ph in horizon_ph.iter_mut().take(4) {
        *ph = 6.0;
    }

    let mut basalt = CoupledColumnSim::new_with_ph_profile(cfg.clone(), 1200.0, 40.0, horizon_ph);
    let mut control = CoupledColumnSim::new_with_ph_profile(cfg, 1200.0, 40.0, horizon_ph);

    let ph_0_10_pre = basalt.depth_weighted_lab_ph(0.0, 0.10);
    let mut worst_bal = 0.0_f64;

    // 100 kg N / ha / yr nitrified in top 0.289 m during warm growing season
    let f_nit_yr_avg = (10.0 / 0.2892) / (365.0 * 86_400.0);
    let step_days = 2_usize;
    let dt_s = (step_days as f64) * 86_400.0;
    for year in 0..4 {
        for doy in (1..=365).step_by(step_days) {
            let phase = 2.0 * std::f64::consts::PI * ((doy as f64 - 20.0) / 365.0);
            let temp_k = 275.15 + 10.5 * (1.0 - phase.cos()); // ~2 C to 23 C
            let rain_mm_day = 2.74; // ~1.0 m/yr drainage
            let f_nit = if (110..=260).contains(&doy) {
                f_nit_yr_avg * (365.0 / 150.0)
            } else {
                0.0
            };
            let dose = if doy == 121 { 5.0 } else { 0.0 };
            worst_bal = worst_bal.max(basalt.step(dt_s, temp_k, rain_mm_day, f_nit, dose));
            worst_bal = worst_bal.max(control.step(dt_s, temp_k, rain_mm_day, f_nit, 0.0));
        }
        let _ = year;
    }

    assert!(worst_bal < 1.0e-11, "material balance error: {worst_bal}");
    assert_eq!(basalt.tracker.balance_nbad, 0);

    let ph_0_10_basalt = basalt.depth_weighted_lab_ph(0.0, 0.10);
    let ph_0_10_ctrl = control.depth_weighted_lab_ph(0.0, 0.10);
    let ph_10_30_basalt = basalt.depth_weighted_lab_ph(0.10, 0.30);
    let ph_10_30_ctrl = control.depth_weighted_lab_ph(0.10, 0.30);

    let dph_0_10 = ph_0_10_basalt - ph_0_10_ctrl;
    let dph_10_30 = ph_10_30_basalt - ph_10_30_ctrl;

    // mol C/m2 -> tCO2/ha: * 44.0095 g/mol * 1e-6 t/g * 1e4 m2/ha = * 0.440095
    let cdr_4yr_tco2_ha =
        (basalt.erw.cdr_soil_cum_mol_m2 - control.erw.cdr_soil_cum_mol_m2) * 0.440_095;

    assert!(
        (0.30..=1.85).contains(&dph_0_10),
        "0-10 cm Energy Farm delta soil_ph_lab vs control out of expected range [0.30, 1.85]: \
         pre={ph_0_10_pre:.3}, basalt={ph_0_10_basalt:.3}, ctrl={ph_0_10_ctrl:.3}, dph={dph_0_10:.3}"
    );
    assert!(
        dph_10_30 > 0.02 && dph_10_30 < dph_0_10,
        "10-30 cm Energy Farm delta soil_ph_lab should be positive and smaller than 0-10 cm: \
         dph_10_30={dph_10_30:.3}, dph_0_10={dph_0_10:.3}"
    );
    assert!(
        (2.0..=25.0).contains(&cdr_4yr_tco2_ha),
        "4-year cumulative Energy Farm CDR ({cdr_4yr_tco2_ha:.2} tCO2/ha) outside field range [2.0, 25.0]"
    );
    assert!(
        basalt.erw.layers[0].soil_ph_pw < basalt.erw.layers[0].soil_ph_lab,
        "in-situ porewater pH ({:.3}) should be below degassed 1:1 lab pH ({:.3})",
        basalt.erw.layers[0].soil_ph_pw,
        basalt.erw.layers[0].soil_ph_lab
    );
}

#[test]
fn p2_erw_bgc_bidirectional_coupling_bridge() {
    use colm_core::bgc_driver::{run_stage, BgcPftConstants, BgcPhysics, BgcStep, BgcSwitches};
    use colm_core::bgc_state::{BgcDims, BgcState};
    use colm_core::cdr::{BgcCdrCoupling, MAX_ERW_MINERALS};
    use colm_core::colm_soil_grid;
    use colm_core::material::step::PatchMaterialTrack;

    let loaded = parse_cdr_toml(
        r#"
[cdr]
enabled = true
[erw.feedstock]
preset = "Blue_Ridge_2_CaCO3"
[erw.application]
mode = "annual"
rate_t_ha = 50.0
tillage_depth_m = 0.20
apply_day_of_year = 120
[erw.soil]
default_soil_ph = 5.2
"#,
        None,
        PathBuf::from("cdr.toml"),
    )
    .unwrap();
    let set = {
        let mut s = MaterialSet::default();
        let _ = s.append_cdr_solutes().unwrap();
        s
    };
    let solute_indices = [0, 1, 2, 3, 4, 5];
    let runtime = CdrRuntime::from_loaded(&loaded, solute_indices).unwrap();
    assert!(runtime.minerals.len() <= MAX_ERW_MINERALS);

    let dz = colm_layer_grid_dz();
    let wliq_layer: [f64; SOIL_LAYERS] = std::array::from_fn(|j| dz[j] * 280.0);
    let forcing = coupled_soil_forcing(&dz, 293.15, &wliq_layer, 1300.0, 40.0, 0.0, 86_400.0, 1.0);
    let pco2_0 = solve_soil_pco2_profile(&forcing.layers, 400.0e-6, Some(600.0));
    let (mut erw, aqueous) = ErwPatchState::initialize_cold_start(
        &runtime.config,
        runtime.minerals.len(),
        &[5.2; SOIL_LAYERS],
        &pco2_0,
        &forcing,
    )
    .unwrap();

    // Baseline check populated on cold start
    assert!((erw.baseline_soil_ph_pw[0] - erw.layers[0].soil_ph_pw).abs() < 1.0e-12);
    assert!(erw.baseline_divalent_mol_l[0] > 0.0);

    let mut mat_state = PatchMaterialState::allocated(&set);
    for (j, aq) in aqueous.iter().enumerate() {
        let slot = soisno_slot((j + 1) as i32);
        for (k, &val) in aq.to_array().iter().enumerate() {
            mat_state.pools[k].wliq_soisno[slot] = val;
        }
    }

    // Run 180 days of ERW weathering so soil_ph_pw and [Ca+Mg] increase markedly
    let mut aq_work = aqueous;
    for day in 0..180 {
        let dose = if day == 0 { 5.0 } else { 0.0 };
        let step_f =
            coupled_soil_forcing(&dz, 295.15, &wliq_layer, 1300.0, 40.0, 0.0, 86_400.0, dose);
        soil_step(
            &mut erw,
            &mut aq_work,
            &runtime.config,
            &runtime.minerals,
            &runtime.psd_template,
            &step_f,
        )
        .unwrap();
    }
    for (j, aq) in aq_work.iter().enumerate() {
        let slot = soisno_slot((j + 1) as i32);
        for (k, &val) in aq.to_array().iter().enumerate() {
            mat_state.pools[k].wliq_soisno[slot] = val;
        }
    }

    let track = PatchMaterialTrack::new(mat_state);
    let (soil_ph_buf, divalent_buf) =
        extract_bgc_cdr_arrays(&runtime, &erw, Some(&track), &wliq_layer);
    assert!(
        soil_ph_buf[0] > erw.baseline_soil_ph_pw[0] + 0.1,
        "expected porewater pH increase > 0.1: base={:.3}, now={:.3}",
        erw.baseline_soil_ph_pw[0],
        soil_ph_buf[0]
    );
    assert!(divalent_buf[0] > erw.baseline_divalent_mol_l[0]);

    // Feed ERW arrays into BGC decomp & nitrif/denitrif via BgcCdrCoupling
    let dims = BgcDims::default();
    let nl = dims.nl_soil;
    let full = dims.nl_soil_full;
    let mut bgc = BgcState::new(1, dims);
    let grid = colm_soil_grid(nl).unwrap();
    let c = &mut bgc.constants;
    c.i_met_lit = 1;
    c.i_cel_lit = 2;
    c.i_lig_lit = 3;
    c.i_cwd = 4;
    c.i_soil1 = 5;
    c.i_soil2 = 6;
    c.i_soil3 = 7;
    c.i_atm = 0;
    c.Q10 = 1.5;
    c.froz_q10 = 1.5;
    c.tau_l1 = 1.0 / 12.0;
    c.tau_l2_l3 = 0.25;
    c.tau_s1 = 0.5;
    c.tau_s2 = 5.0;
    c.tau_s3 = 100.0;
    c.tau_cwd = 1.0;
    c.surface_tension_water = 0.0728;
    c.rij_kro_a = 1.5e-10;
    c.rij_kro_alpha = 1.26;
    c.rij_kro_beta = 0.6;
    c.rij_kro_gamma = 0.6;
    c.rij_kro_delta = 0.85;
    c.organic_max = 130.0;
    c.d_con_g21 = 0.1759;
    c.d_con_g22 = 0.00117;
    c.d_con_w21 = 1.172;
    c.d_con_w22 = 0.03443;
    c.d_con_w23 = 0.0005048;
    c.denit_resp_coef = 0.15;
    c.denit_resp_exp = 0.5;
    c.denit_nitrate_coef = 0.25;
    c.denit_nitrate_exp = 0.6;
    c.k_nitr_max = 1.157_407_4e-6;
    c.compet_plant_no3 = 1.0;
    c.compet_plant_nh4 = 1.0;
    c.compet_decomp_no3 = 1.0;
    c.compet_decomp_nh4 = 1.0;
    c.compet_denit = 1.0;
    c.compet_nit = 1.0;
    c.nitrif_n2o_loss_frac = 0.02;
    bgc.invariants.floating_cn_ratio = vec![true, true, true, true, false, false, false];
    bgc.invariants.initial_cn_ratio = vec![40.0, 60.0, 80.0, 200.0, 12.0, 12.0, 10.0];
    for j in 0..nl {
        bgc.patch.decomp_cpools_vr[j + full * 5] = 1500.0;
        bgc.patch.decomp_npools_vr[j + full * 5] = 125.0;
        bgc.patch.smin_nh4_vr[j] = 10.0;
        bgc.patch.smin_no3_vr[j] = 15.0;
        bgc.patch.sminn_vr[j] = 25.0;
        bgc.patch.to2_decomp_depth_unsat[j] = 3.0e-5;
        bgc.patch.tconc_o2_unsat[j] = 6.5;
        bgc.patch_flux.gross_nmin_vr[j] = 1.0e-7;
        bgc.patch_flux.phr_vr[j] = 5.0e-6;
    }

    let mut physics = BgcPhysics {
        idate: [2020, 160, 43_200],
        pftclass: vec![17],
        patchclass: 12,
        deltim: 1800.0,
        smpmax_hr: -2.55,
        smpmin_hr: -1.0e8,
        z_soi: grid.node_depth_m,
        dz_soi: grid.thickness_m,
        zi_soi: grid.interface_depth_m[1..].to_vec(),
        pftfrac: vec![1.0],
        porsl: vec![0.45; nl],
        wfc: vec![0.30; nl],
        bsw: vec![5.5; nl],
        BD_all: vec![1300.0; nl],
        OM_density: vec![30.0; nl],
        t_soisno: vec![295.15; nl],
        smp: vec![-20_000.0; nl],
        wliq_soisno: wliq_layer.to_vec(),
        wice_soisno: vec![0.0; nl],
        ..BgcPhysics::default()
    };
    let pft = BgcPftConstants::default();
    let mut step = BgcStep {
        state: &mut bgc,
        physics: &mut physics,
        pft: &pft,
        switches: BgcSwitches {
            crop: true,
            nitrif: true,
            ..BgcSwitches::default()
        },
        irrigation: None,
        cdr: Some(BgcCdrCoupling {
            config: runtime.config.bgc_coupling,
            is_cropland: true,
            soil_ph: &soil_ph_buf,
            baseline_soil_ph: &erw.baseline_soil_ph_pw,
            divalent_mol_l: &divalent_buf,
            baseline_divalent_mol_l: &erw.baseline_divalent_mol_l,
            diag: &mut erw.last_bgc_diag,
        }),
    };
    run_stage("decomp_rate_constants_bgc", &mut step).unwrap();
    run_stage("SoilBiogeochemNitrifDenitrif", &mut step).unwrap();

    assert!(erw.last_bgc_diag.decomp_ph_scalar_vr[0] > 1.0);
    assert!(erw.last_bgc_diag.decomp_ca_stab_scalar_vr[0] < 1.0);
    assert!(
        erw.last_bgc_diag.fr_ph_n2_n2o_vr[0]
            > colm_core::cdr::denit_ph_n2_n2o_factor(erw.baseline_soil_ph_pw[0].max(5.0))
    );
    assert!(bgc.patch_flux.pot_f_nit_vr[0] > 0.0);
    assert!(bgc.patch_flux.pot_f_denit_vr[0] > 0.0);
}

#[test]
fn p3_river_erw_routing_degassing_precip_and_terminal_accounting() {
    use crate::river::material::RiverMaterials;
    use crate::river::network::{
        FloodplainCurve, RiverNetwork, RiverSystem, RunoffRouting, INLAND_DEPRESSION, RIVER_MOUTH,
    };
    use crate::river::{RiverModel, RiverState};
    use colm_core::cdr::{
        ocean_capture_efficiency, RiverBackgroundMode, RiverCdrConfig, IDX_CDR_CA, IDX_CDR_DIC,
        IDX_CDR_MG, IDX_CDR_NAK,
    };

    let mut set = MaterialSet::default();
    let indices = set.append_cdr_solutes().unwrap();
    let idx_ca = indices[IDX_CDR_CA];
    let idx_mg = indices[IDX_CDR_MG];
    let idx_nak = indices[IDX_CDR_NAK];
    let idx_dic = indices[IDX_CDR_DIC];

    // 5-cell network:
    // System 0: 0 -> 1 -> 2 (RIVER_MOUTH = -9)
    // System 1: 3 -> 4 (INLAND_DEPRESSION = -10)
    let n = 5;
    let next = vec![1, 2, RIVER_MOUTH, 4, INLAND_DEPRESSION];
    let upstream = vec![vec![], vec![0], vec![1], vec![], vec![3]];
    let systems = vec![
        RiverSystem {
            cells: vec![0, 1, 2],
            next: vec![1, 2, RIVER_MOUTH],
            upstream_start: vec![0, 0, 1, 2],
            upstream: vec![0, 1],
        },
        RiverSystem {
            cells: vec![3, 4],
            next: vec![1, INLAND_DEPRESSION],
            upstream_start: vec![0, 0, 1],
            upstream: vec![0],
        },
    ];
    let rivhgt = vec![2.0; n];
    let rivlen = vec![10_000.0; n];
    let rivwth = vec![50.0; n];
    let rivstomax: Vec<f64> = (0..n).map(|i| rivhgt[i] * rivwth[i] * rivlen[i]).collect();
    let area = vec![2.0e7; n];
    let fldhgt: Vec<f64> = (1..=10).map(|j| 0.5 * j as f64).collect();
    let curves: Vec<FloodplainCurve> = (0..n)
        .map(|i| FloodplainCurve::new(rivhgt[i], rivstomax[i], area[i], &fldhgt))
        .collect();
    let rivare: Vec<f64> = curves.iter().map(|c| c.rivare).collect();
    let rivelv = vec![10.0, 5.0, 1.0, 8.0, 2.0];
    let bedelv_next = vec![5.0, 1.0, colm_core::MISSING, 2.0, colm_core::MISSING];

    let network = RiverNetwork {
        x: (1..=n as i32).collect(),
        y: vec![1; n],
        next,
        upstream,
        river_system: vec![0, 0, 0, 1, 1],
        river_systems: 2,
        systems,
        rivelv,
        rivhgt,
        rivlen,
        topo_distance: None,
        rivman: vec![0.03; n],
        rivwth: rivwth.clone(),
        rivare,
        rivstomax,
        area: area.clone(),
        curves,
        bedelv_next,
        outletwth: rivwth,
        nlon: n,
        nlat: 1,
        inpmat: (0..n).map(|i| vec![((i + 1) as i64, area[i])]).collect(),
    };

    let routing = RunoffRouting {
        grids: (1..=n as i64).collect(),
        patch_parts: (0..n).map(|i| vec![(i, area[i])]).collect(),
        grid_area: area.clone(),
        catchments: (0..n).map(|i| (i, vec![(Some(i), area[i])])).collect(),
        grid_catchments: (0..n).map(|i| vec![(i, area[i])]).collect(),
        ucat_at_grid: (0..n).map(Some).collect(),
        catchment_area: area.clone(),
    };

    let wdsrf = vec![1.5; n];
    let volwater: Vec<f64> = (0..n).map(|i| network.curves[i].volume(wdsrf[i])).collect();
    let rstate = RiverState {
        wdsrf,
        veloc: vec![0.6; n],
        volwater: volwater.clone(),
        acc_rnof: vec![0.0; n],
        acctime_rnof: 0.0,
        levsto: None,
        levdph: None,
        bifurcation: None,
        volresv: None,
        qresv_ups_prev: None,
    };

    // Baseline RiverModel WITHOUT CDR vs RiverModel WITH CDR
    let make_model = |with_cdr: bool| -> RiverModel {
        let mut mats = RiverMaterials::new(set.clone(), n);
        // Seed initial ERW dissolved concentrations [kmol = mol/L * vol_m3]
        // Supersaturated headwaters on cells 0 and 3 (high Ca, TA, DIC) to trigger both degassing & calcite precip
        for (i, &v) in volwater.iter().enumerate() {
            mats.mass[idx_ca][i] = 4.5e-3 * v;
            mats.mass[idx_mg][i] = 0.5e-3 * v;
            mats.mass[idx_nak][i] = 0.2e-3 * v;
            // TA = 2*4.5 + 2*0.5 + 0.2 = 10.2 mmol/L; DIC = 10.3 mmol/L (high pCO2 & high Omega)
            mats.mass[idx_dic][i] = 10.3e-3 * v;
            mats.conc[idx_ca][i] = 4.5e-3;
            mats.conc[idx_mg][i] = 0.5e-3;
            mats.conc[idx_nak][i] = 0.2e-3;
            mats.conc[idx_dic][i] = 10.3e-3;
        }
        let m = RiverModel::new(
            network.clone(),
            routing.clone(),
            rstate.clone(),
            3600.0,
            None,
            None,
            None,
        )
        .unwrap()
        .with_materials(mats)
        .unwrap();
        if with_cdr {
            let cfg = RiverCdrConfig {
                background_mode: RiverBackgroundMode::PerturbationPlusBackground,
                enable_degassing: true,
                allow_river_ingassing: false,
                enable_calcite_precip: true,
                omega_crit: 5.0,
                k_calcite_mol_m2_s: 2.0e-7,
                ..RiverCdrConfig::default()
            };
            m.with_cdr(cfg, indices).unwrap()
        } else {
            m
        }
    };

    let mut m_off = make_model(false);
    let mut m_on = make_model(true);
    let mut m_off2 = make_model(false);

    // Runoff forcing over 6 hourly steps (6 * 3600 s = 21,600 s)
    let runoff_mm_s = vec![2.0e-5; n];
    let included = vec![true; n];
    let mut mat_runoff = vec![vec![0.0; n]; set.len()];
    // Land ERW runoff [mol m-2 per step = R * mm]: Ca=0.05, Mg=0.01, DIC=0.12 mol m-2/step
    mat_runoff[idx_ca] = vec![0.05; n];
    mat_runoff[idx_mg] = vec![0.01; n];
    mat_runoff[idx_dic] = vec![0.12; n];
    let air_temp_k = vec![298.15; n];

    let sum_pool_kmol = |m: &RiverModel, itrc: usize| -> f64 {
        let mats = m.materials.as_ref().unwrap();
        mats.mass[itrc].iter().sum::<f64>()
            + mats.inp_buf[itrc].iter().sum::<f64>()
            + mats.acc_inp[itrc].iter().sum::<f64>()
            + mats.dry_pending[itrc].iter().sum::<f64>()
    };
    let mut added_kmol = [0.0_f64; 6];
    let init_ca_kmol = sum_pool_kmol(&m_on, idx_ca);
    let init_mg_kmol = sum_pool_kmol(&m_on, idx_mg);
    let init_dic_kmol = sum_pool_kmol(&m_on, idx_dic);

    for _ in 0..6 {
        m_on.update_cdr_forcing(&air_temp_k, &included, 400.0e-6);
        let r1 = m_on
            .step(
                &runoff_mm_s,
                Some(&mat_runoff),
                None,
                &included,
                3600.0,
                2020,
            )
            .unwrap();
        let r2 = m_off
            .step(
                &runoff_mm_s,
                Some(&mat_runoff),
                None,
                &included,
                3600.0,
                2020,
            )
            .unwrap();
        let r3 = m_off2
            .step(
                &runoff_mm_s,
                Some(&mat_runoff),
                None,
                &included,
                3600.0,
                2020,
            )
            .unwrap();
        assert!(r1 && r2 && r3);
        for (k, &itrc) in indices.iter().enumerate() {
            // remap_to_catchments on 1-to-1 grid gives mat_runoff[itrc][i], * area[i] * 1e-3 = kmol added
            // wait: remap_to_catchments returns mean per unit area? No! Let's check: grid = sum(v*area)/grid_area = v,
            // out[i] = sum(v * area_i) = v * area[i]. Then trc = uc * 1e-3 -> v * area * 1e-3 kmol.
            added_kmol[k] += mat_runoff[itrc]
                .iter()
                .zip(&area)
                .map(|(v, a)| v * a * 1.0e-3)
                .sum::<f64>();
        }
    }

    // 1. Two CDR-off runs are bit-identical everywhere
    let mats_off = m_off.materials.as_ref().unwrap();
    let mats_off2 = m_off2.materials.as_ref().unwrap();
    assert_eq!(mats_off.mass, mats_off2.mass);
    assert_eq!(mats_off.history.out, mats_off2.history.out);

    // 2. CDR reactions occurred on the coupled run
    let cdr = m_on.cdr.as_ref().unwrap();
    assert!(
        cdr.state.degas_cum_mol_c > 0.0,
        "expected river CO2 degassing"
    );
    assert!(
        cdr.state.precip_cum_mol_c > 0.0,
        "expected secondary calcite precip above Omega_crit=5"
    );
    assert!(
        cdr.state.ocean_export_ta_cum_molc > 0.0,
        "expected RIVER_MOUTH TA export"
    );
    assert!(
        cdr.state.inland_sink_ta_cum_molc > 0.0,
        "expected INLAND_DEPRESSION TA sink"
    );

    // 3. Ocean capture efficiency accounting excludes inland depression
    let eta = ocean_capture_efficiency(
        400.0,
        cdr.config.ocean_salinity_psu,
        cdr.config.ocean_temp_c,
    );
    assert!(
        (cdr.state.ocean_cdr_cum_mol_c - eta * cdr.state.ocean_export_ta_cum_molc).abs() < 1.0e-6
    );

    // 4. Exact global mass conservation across advection + degassing + calcite precip + ocean + inland
    let ca_total_in_mol = (init_ca_kmol + added_kmol[IDX_CDR_CA]) * 1000.0;
    let mg_total_in_mol = (init_mg_kmol + added_kmol[IDX_CDR_MG]) * 1000.0;
    let dic_total_in_mol = (init_dic_kmol + added_kmol[IDX_CDR_DIC]) * 1000.0;

    let ca_out_mol = sum_pool_kmol(&m_on, idx_ca) * 1000.0
        + cdr.state.precip_cum_mol_c
        + cdr.state.ocean_export_ca_cum_mol
        + cdr.state.inland_sink_ca_cum_mol;
    let mg_out_mol = sum_pool_kmol(&m_on, idx_mg) * 1000.0
        + cdr.state.ocean_export_mg_cum_mol
        + cdr.state.inland_sink_mg_cum_mol;
    let dic_out_mol = sum_pool_kmol(&m_on, idx_dic) * 1000.0
        + cdr.state.degas_cum_mol_c
        + cdr.state.precip_cum_mol_c
        + cdr.state.ocean_export_dic_cum_mol
        + cdr.state.inland_sink_dic_cum_mol;

    assert!(
        (mg_total_in_mol - mg_out_mol).abs() <= 1.0e-9 * mg_total_in_mol,
        "conservative Mg mass mismatch: in={mg_total_in_mol}, out={mg_out_mol}"
    );
    assert!(
        (ca_total_in_mol - ca_out_mol).abs() <= 1.0e-9 * ca_total_in_mol,
        "Ca mass closure mismatch: in={ca_total_in_mol}, out={ca_out_mol}"
    );
    assert!(
        (dic_total_in_mol - dic_out_mol).abs() <= 1.0e-9 * dic_total_in_mol,
        "DIC mass closure mismatch: in={dic_total_in_mol}, out={dic_out_mol}"
    );

    // 5. kmol <-> mol/L concentration round-trip check
    let mats_on = m_on.materials.as_ref().unwrap();
    let vol0 = m_on.state.volwater[0];
    assert!((mats_on.conc[idx_ca][0] - mats_on.mass[idx_ca][0] / vol0).abs() < 1.0e-12);
}

#[test]
fn p4_cdr_restart_sidecar_roundtrip_is_bitwise_identical() {
    use crate::cdr_io::{
        cdr_restart_sidecar_path, cdr_river_restart_sidecar_path, read_cdr_restart,
        write_cdr_restart, CdrRiverRestartState, CDR_RESTART_SCHEMA_VERSION,
    };
    use colm_core::cdr::{
        BgcCdrDiagnostics, ErwLayerState, ErwPatchState, ErwStepFluxes, PsdBinState, RiverCdrState,
        SOIL_LAYERS,
    };

    let tmp_dir = std::env::temp_dir().join(format!("colm_p4_cdr_restart_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();

    // 1. Path derivation checks
    let land_rst = tmp_dir.join("case_restart_2025-001-00000_lc2020_b01.nc");
    let land_sidecar = cdr_restart_sidecar_path(&land_rst).unwrap();
    assert_eq!(
        land_sidecar.file_name().unwrap().to_str().unwrap(),
        "case_cdr_restart_2025-001-00000_lc2020_b01.nc"
    );

    let riv_rst = tmp_dir.join("case_restart_gridriver_2025-001-00000_lc2020.nc");
    let riv_sidecar = cdr_river_restart_sidecar_path(&riv_rst).unwrap();
    assert_eq!(
        riv_sidecar.file_name().unwrap().to_str().unwrap(),
        "case_cdr_restart_gridriver_2025-001-00000_lc2020.nc"
    );

    // 2. Non-trivial mixed active/inactive land patches + river CDR state
    let make_patch = |offset: f64| -> ErwPatchState {
        let mut diag = BgcCdrDiagnostics::new(SOIL_LAYERS);
        for j in 0..SOIL_LAYERS {
            diag.k_nitr_ph_vr[j] = 0.8 + 0.01 * j as f64 + offset;
            diag.fr_ph_denit_vr[j] = 0.7 + 0.02 * j as f64;
            diag.fr_ph_n2_n2o_vr[j] = 1.1 + 0.03 * j as f64;
            diag.nox_n2o_ratio_vr[j] = 0.25 + 0.01 * j as f64;
            diag.f_nox_vr[j] = 1.5e-7 * (1.0 + j as f64);
            diag.nh3_volat_frac_vr[j] = 0.02 + 0.005 * j as f64;
            diag.decomp_ph_scalar_vr[j] = 0.95 + 0.005 * j as f64;
            diag.decomp_ca_stab_scalar_vr[j] = 0.98 - 0.01 * j as f64;
        }
        let layers = (0..SOIL_LAYERS)
            .map(|j| ErwLayerState {
                soil_ph_pw: 5.5 + 0.1 * j as f64 + offset,
                soil_ph_lab: 5.2 + 0.1 * j as f64 + offset,
                pco2_atm: 0.004 + 0.001 * j as f64,
                cec_molc_m2: 12.0 + j as f64,
                appelo_alpha: 3.4,
                exch_ca_molc_m2: 6.1 + 0.1 * j as f64,
                exch_mg_molc_m2: 2.2 + 0.05 * j as f64,
                exch_nak_molc_m2: 0.8 + 0.02 * j as f64,
                exch_al_molc_m2: 0.3,
                exch_h_molc_m2: 2.6,
                soil_sic_mol_m2: 0.15 * j as f64,
                soil_amsi_mol_m2: 0.04 * j as f64,
                beerling_ta_offset_mol_l: 1.2e-4,
                bins: vec![
                    PsdBinState {
                        radius_m: 1.5e-5,
                        count_per_m2: 1.0e8 * (1.0 + offset),
                        mass_kg_m2: 0.25 / (1.0 + j as f64),
                    },
                    PsdBinState {
                        radius_m: 4.5e-5,
                        count_per_m2: 2.5e7,
                        mass_kg_m2: 0.75 / (1.0 + j as f64),
                    },
                ],
            })
            .collect();
        ErwPatchState {
            layers,
            applied_rock_cum_kg_m2: 4.0 + offset,
            dissolved_rock_cum_kg_m2: 1.2345678901234567,
            cdr_soil_cum_mol_m2: 8.765432109876543,
            baseline_soil_ph_pw: [5.4; SOIL_LAYERS],
            baseline_divalent_mol_l: [1.2e-3; SOIL_LAYERS],
            baseline_aq_conc_mol_l: [1.0e-4, 5.0e-5, 2.0e-5, 0.0, 2.5e-4, 1.0e-5],
            last_bgc_diag: diag,
            last_fluxes: ErwStepFluxes {
                dissolution_kg_m2_s: 1.23e-8,
                cdr_soil_mol_m2_s: 4.56e-7,
                sic_precip_mol_m2_s: 1.11e-9,
                amsi_precip_mol_m2_s: 2.22e-10,
                nitrif_acid_molc_m2_s: 3.33e-9,
                mass_balance_err_kg_m2: 1.0e-15,
                cation_balance_err_molc_m2: 2.0e-15,
            },
        }
    };

    let land_expected = vec![Some(make_patch(0.0)), None, Some(make_patch(0.125))];
    let river_expected = CdrRiverRestartState {
        state: RiverCdrState {
            river_caco3_bed_mol: vec![12.3, 45.6, 0.0],
            last_ph: vec![7.42, 7.85, 7.01],
            last_omega_calcite: vec![0.85, 2.34, 0.12],
            last_pco2_atm: vec![8.2e-4, 4.1e-4, 5.5e-4],
            degas_cum_mol_c: 1234.5678901234567,
            precip_cum_mol_c: 98.76543210987654,
            ocean_export_ta_cum_molc: 5000.25,
            ocean_export_dic_cum_mol: 4800.5,
            ocean_export_ca_cum_mol: 2100.75,
            ocean_export_mg_cum_mol: 400.125,
            ocean_cdr_cum_mol_c: 4250.2125,
            inland_sink_ta_cum_molc: 310.5,
            inland_sink_dic_cum_mol: 290.25,
            inland_sink_ca_cum_mol: 120.0,
            inland_sink_mg_cum_mol: 35.0,
            omega_exceed_vol_s: [1.0e6, 2.0e5, 3.0e4, 4.0e3, 5.0e2, 6.0e1],
            active_vol_s: 9.87654321e7,
        },
        air_temp_k: vec![289.15, 291.5, 284.0],
        atm_pco2_atm: 418.2e-6,
    };

    let meta = crate::cdr_io::CdrRestartMeta {
        mineral_names: vec!["Labradorite".into(), "Olivine".into()],
        n_bins: 2,
        psd_radii_m: vec![1.0e-5, 4.5e-5],
        psd_fractions: vec![0.25, 0.75],
    };
    write_cdr_restart(
        &land_sidecar,
        Some(&land_expected),
        None,
        Some(&meta),
        Some("ckpt-land-1"),
    )
    .unwrap();
    let land_read = read_cdr_restart(&land_sidecar).unwrap();
    assert_eq!(land_read.land.as_ref(), Some(&land_expected));
    assert_eq!(land_read.meta.as_ref(), Some(&meta));
    assert_eq!(land_read.checkpoint_id.as_deref(), Some("ckpt-land-1"));
    assert!(land_read.river.is_none());

    write_cdr_restart(
        &riv_sidecar,
        None,
        Some(&river_expected),
        None,
        Some("ckpt-riv-1"),
    )
    .unwrap();
    let riv_read = read_cdr_restart(&riv_sidecar).unwrap();
    assert!(riv_read.land.is_none());
    assert_eq!(riv_read.river.as_ref(), Some(&river_expected));
    assert_eq!(riv_read.checkpoint_id.as_deref(), Some("ckpt-riv-1"));

    let nc = netcdf::open(&land_sidecar).unwrap();
    let schema = nc
        .attribute("cdr_restart_schema_version")
        .unwrap()
        .value()
        .unwrap();
    assert_eq!(
        schema,
        netcdf::AttributeValue::Int(CDR_RESTART_SCHEMA_VERSION)
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn p4_cdr_history_companion_writes_all_spec_variables() {
    use crate::cdr_io::{cdr_history_path, CdrHistoryAccumulator, CdrPatchHistorySnapshot};
    use colm_core::cdr::{
        BgcCdrDiagnostics, ErwLayerState, ErwPatchState, ErwStepFluxes, PsdBinState, RiverCdrState,
        CDR_SOLUTE_NAMES, SOIL_LAYERS,
    };
    use colm_core::material::step::PatchMaterialTrack;
    use colm_core::material::{MaterialSet, PatchMaterialState};
    use colm_core::CalendarTime;
    use colm_hist::schedule::ScheduledRecord;

    let tmp_dir = std::env::temp_dir().join(format!("colm_p4_cdr_hist_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();

    let (set, indices) = {
        let mut s = MaterialSet::default();
        s.append_cdr_solutes().unwrap();
        let idx = [0, 1, 2, 3, 4, 5];
        for (k, &name) in CDR_SOLUTE_NAMES.iter().enumerate() {
            assert_eq!(s.materials[k].name, name);
        }
        (s, idx)
    };
    let mut track = PatchMaterialTrack::new(PatchMaterialState::allocated(&set));
    track.state.step[indices[0]].rnof_step = 0.018; // mol Ca m-2 per 1800 s
    track.state.step[indices[4]].rnof_step = 0.036; // mol DIC m-2 per 1800 s
    let erw = ErwPatchState {
        layers: (0..SOIL_LAYERS)
            .map(|j| ErwLayerState {
                soil_ph_pw: 6.2 + 0.05 * j as f64,
                soil_ph_lab: 5.9 + 0.05 * j as f64,
                pco2_atm: 0.005,
                cec_molc_m2: 10.0,
                appelo_alpha: 3.4,
                exch_ca_molc_m2: 5.0,
                exch_mg_molc_m2: 1.5,
                exch_nak_molc_m2: 0.5,
                exch_al_molc_m2: 0.1,
                exch_h_molc_m2: 2.9,
                soil_sic_mol_m2: 0.1,
                soil_amsi_mol_m2: 0.05,
                beerling_ta_offset_mol_l: 0.0,
                bins: vec![PsdBinState {
                    radius_m: 2.0e-5,
                    count_per_m2: 1.0e7,
                    mass_kg_m2: 0.4,
                }],
            })
            .collect(),
        applied_rock_cum_kg_m2: 4.0,
        dissolved_rock_cum_kg_m2: 0.2,
        cdr_soil_cum_mol_m2: 1.0,
        baseline_soil_ph_pw: [5.5; SOIL_LAYERS],
        baseline_divalent_mol_l: [1.0e-3; SOIL_LAYERS],
        baseline_aq_conc_mol_l: [0.0; 6],
        last_bgc_diag: BgcCdrDiagnostics {
            f_nox_vr: vec![2.0e-7; SOIL_LAYERS],
            nh3_volat_frac_vr: vec![0.04; SOIL_LAYERS],
            ..BgcCdrDiagnostics::new(SOIL_LAYERS)
        },
        last_fluxes: ErwStepFluxes {
            dissolution_kg_m2_s: 1.0e-7,
            cdr_soil_mol_m2_s: 5.0e-7,
            ..ErwStepFluxes::default()
        },
    };

    let soil_dz_m = [0.05, 0.05, 0.1, 0.1, 0.2, 0.2, 0.3, 0.5, 0.5, 1.0];
    let patches = vec![
        CdrPatchHistorySnapshot {
            soil_dz_m,
            erw: Some(&erw),
            material_step: Some(track.state.step.as_slice()),
        },
        CdrPatchHistorySnapshot {
            soil_dz_m,
            erw: None,
            material_step: None,
        },
    ];
    let mut riv = RiverCdrState::new(2);
    riv.last_ph = vec![7.5, 8.0];
    riv.last_omega_calcite = vec![1.2, 2.4];

    let write_tick = colm_hist::schedule::tick_seconds(2025, 1, 3600).unwrap();
    let records = vec![ScheduledRecord {
        suffix: "2025-01".to_owned(),
        record: 0,
        write_at_tick: write_tick,
        label_minutes: 65_743_200,
        natural_boundary: true,
    }];

    for (tag, layered) in [("layered", true), ("column", false)] {
        let out_dir = tmp_dir.join(tag);
        let mut acc = CdrHistoryAccumulator::new_with_records(
            out_dir.clone(),
            "test_case".to_owned(),
            records.clone(),
            indices,
            layered,
            Some(&riv),
        );
        // Step 1 (spinup) should not accumulate
        assert!(acc
            .push_snapshots(
                CalendarTime {
                    year: 2025,
                    julian_day: 1,
                    seconds: 1800,
                },
                1800.0,
                true,
                &patches,
                Some(&riv),
            )
            .unwrap()
            .is_none());

        // Step 2: accumulate 1800 s
        assert!(acc
            .push_snapshots(
                CalendarTime {
                    year: 2025,
                    julian_day: 1,
                    seconds: 1800,
                },
                1800.0,
                false,
                &patches,
                Some(&riv),
            )
            .unwrap()
            .is_none());

        // Step 3: reach record tick at 3600 s
        riv.degas_cum_mol_c = 18.0;
        riv.precip_cum_mol_c = 9.0;
        riv.ocean_export_ta_cum_molc = 360.0;
        riv.ocean_cdr_cum_mol_c = 306.0;
        let written = acc
            .push_snapshots(
                CalendarTime {
                    year: 2025,
                    julian_day: 1,
                    seconds: 3600,
                },
                1800.0,
                false,
                &patches,
                Some(&riv),
            )
            .unwrap()
            .expect("expected CDR history write at scheduled tick");

        assert_eq!(written, cdr_history_path(&out_dir, "test_case", "2025-01"));
        let file = netcdf::open(&written).unwrap();
        let expected_vars = [
            "CDR_SOIL_PH_PW",
            "CDR_SOIL_PH_LAB",
            "CDR_SOIL_PCO2",
            "CDR_ROCK_MASS",
            "CDR_DISS_RATE",
            "CDR_SOIL_SIC",
            "CDR_SOIL_AMSI",
            "CDR_NET_SOIL_CO2",
            "CDR_LEACH_TA",
            "CDR_LEACH_DIC",
            "CDR_NOX_FLUX",
            "CDR_NH3_FRAC",
            "CDR_RIV_PH",
            "CDR_RIV_OMEGA_CAL",
            "CDR_RIV_DEGAS_CO2",
            "CDR_RIV_CACO3_PRECIP",
            "CDR_OCEAN_EXPORT_TA",
            "CDR_OCEAN_NET_CDR",
        ];
        for name in expected_vars {
            let var = file
                .variable(name)
                .unwrap_or_else(|| panic!("missing variable {name}"));
            assert!(var.attribute("units").is_some(), "{name} missing units");
            assert!(
                var.attribute("long_name").is_some(),
                "{name} missing long_name"
            );
        }
        let leach_ta = file
            .variable("CDR_LEACH_TA")
            .unwrap()
            .get_values::<f64, _>(..)
            .unwrap();
        assert!((leach_ta[0] - (2.0 * 0.018 / 1800.0)).abs() < 1.0e-12);
        assert_eq!(leach_ta[1], colm_core::MISSING);
        let ocean_cdr = file
            .variable("CDR_OCEAN_NET_CDR")
            .unwrap()
            .get_values::<f64, _>(..)
            .unwrap();
        assert!((ocean_cdr[0] - (306.0 / 3600.0)).abs() < 1.0e-12);

        riv.degas_cum_mol_c = 0.0;
        riv.precip_cum_mol_c = 0.0;
        riv.ocean_export_ta_cum_molc = 0.0;
        riv.ocean_cdr_cum_mol_c = 0.0;
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn p5_spatial_soil_chem_reader_supports_250m_tiles_and_3d_grids() {
    use crate::cdr_data::SpatialSoilChemReader;

    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_dir =
        std::env::temp_dir().join(format!("colm_cdr_p5_soil_{}_{}", std::process::id(), seq));
    let dir_250m = tmp_dir.join("250m");
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&dir_250m).unwrap();

    // 1. Write synthetic SoilGrids 250 m Band1 int16 tiles (0-5 cm and 5-15 cm).
    let lats = [35.0_f64, 40.0];
    let lons = [-95.0_f64, -88.0];
    for (tag, ph_i16, cec_i16) in [
        ("05cm", [45_i16, 62, 55, 72], [120_i16, 240, 150, 280]),
        ("515cm", [48_i16, 65, 58, 74], [110_i16, 220, 140, 260]),
    ] {
        let mut f_ph = netcdf::create(dir_250m.join(format!("phh2o_{tag}_mean_250m.nc"))).unwrap();
        f_ph.add_dimension("lat", 2).unwrap();
        f_ph.add_dimension("lon", 2).unwrap();
        f_ph.add_variable::<f64>("lat", &["lat"])
            .unwrap()
            .put_values(&lats, ..)
            .unwrap();
        f_ph.add_variable::<f64>("lon", &["lon"])
            .unwrap()
            .put_values(&lons, ..)
            .unwrap();
        let mut v_ph = f_ph.add_variable::<i16>("Band1", &["lat", "lon"]).unwrap();
        v_ph.put_attribute("_FillValue", -32768_i16).unwrap();
        v_ph.put_values(&ph_i16, ..).unwrap();

        let mut f_cec = netcdf::create(dir_250m.join(format!("cec_{tag}_mean_250m.nc"))).unwrap();
        f_cec.add_dimension("lat", 2).unwrap();
        f_cec.add_dimension("lon", 2).unwrap();
        f_cec
            .add_variable::<f64>("lat", &["lat"])
            .unwrap()
            .put_values(&lats, ..)
            .unwrap();
        f_cec
            .add_variable::<f64>("lon", &["lon"])
            .unwrap()
            .put_values(&lons, ..)
            .unwrap();
        let mut v_cec = f_cec.add_variable::<i16>("Band1", &["lat", "lon"]).unwrap();
        v_cec.put_attribute("_FillValue", -32768_i16).unwrap();
        v_cec.put_values(&cec_i16, ..).unwrap();
    }

    let reader_250m = SpatialSoilChemReader::open(Some(&dir_250m), None, None)
        .unwrap()
        .expect("250m reader should load");
    let dz = colm_layer_grid_dz();
    let bd = [1350.0_f64; SOIL_LAYERS];

    // Query near (lon=-88.0, lat=35.0) => index (lat=0, lon=1): ph(0-5)=6.2, ph(5-15)=6.5, cec=240 mmol_c/kg
    let (ph_prof, cec_prof) = reader_250m.sample_patch(-88.0, 35.0, &dz, &bd).unwrap();
    let ph_arr = ph_prof.expect("250m pH sampled");
    let cec_arr = cec_prof.expect("250m CEC sampled");
    assert!((ph_arr[0] - 6.2).abs() < 1.0e-6);
    assert!((ph_arr[3] - 6.5).abs() < 0.05);
    // Expected CEC layer 0 [mol_c m-2] = 240 mmol_c/kg * 1e-3 * 1350 kg/m3 * dz[0]
    let expected_cec0 = 0.240 * 1350.0 * dz[0];
    assert!((cec_arr[0] - expected_cec0).abs() < 1.0e-6);

    // 2. Write synthetic 3D gridded NetCDF overriding both pH and CEC with depth_top_cm / depth_bot_cm.
    let grid_nc = tmp_dir.join("soilgrids_3d.nc");
    {
        let mut f = netcdf::create(&grid_nc).unwrap();
        f.add_dimension("depth", 2).unwrap();
        f.add_dimension("lat", 2).unwrap();
        f.add_dimension("lon", 2).unwrap();
        f.add_variable::<f64>("depth_top_cm", &["depth"])
            .unwrap()
            .put_values(&[0.0, 10.0], ..)
            .unwrap();
        f.add_variable::<f64>("depth_bot_cm", &["depth"])
            .unwrap()
            .put_values(&[10.0, 400.0], ..)
            .unwrap();
        f.add_variable::<f64>("lat", &["lat"])
            .unwrap()
            .put_values(&lats, ..)
            .unwrap();
        f.add_variable::<f64>("lon", &["lon"])
            .unwrap()
            .put_values(&lons, ..)
            .unwrap();
        // Shape [2, 2, 2]: depth=0 => 5.1 everywhere at [0,1]; depth=1 => 6.9 everywhere at [0,1]
        f.add_variable::<f64>("phh2o", &["depth", "lat", "lon"])
            .unwrap()
            .put_values(&[5.0, 5.1, 5.2, 5.3, 6.8, 6.9, 7.0, 7.1], ..)
            .unwrap();
        f.add_variable::<f64>("cec", &["depth", "lat", "lon"])
            .unwrap()
            .put_values(
                &[100.0, 180.0, 120.0, 200.0, 100.0, 180.0, 120.0, 200.0],
                ..,
            )
            .unwrap();
    }

    let reader_grid = SpatialSoilChemReader::open(Some(&dir_250m), Some(&grid_nc), Some(&grid_nc))
        .unwrap()
        .expect("3D grid reader should load");
    let (ph3, cec3) = reader_grid.sample_patch(272.0, 35.0, &dz, &bd).unwrap(); // wraps 272 -> -88
    let ph3_arr = ph3.unwrap();
    let cec3_arr = cec3.unwrap();
    assert!((ph3_arr[0] - 5.1).abs() < 1.0e-6);
    assert!((ph3_arr[6] - 6.9).abs() < 1.0e-6);

    let cfg = CdrConfig::default();
    let wliq = std::array::from_fn(|j| dz[j] * 280.0);
    let forcing = coupled_soil_forcing(&dz, 288.15, &wliq, 1350.0, 25.0, 0.0, 86_400.0, 0.0);
    let (erw, _aq) = ErwPatchState::initialize_cold_start_with_cec(
        &cfg,
        1,
        &ph3_arr,
        &[400.0e-6; SOIL_LAYERS],
        &forcing,
        Some(&cec3_arr),
    )
    .unwrap();
    assert!((erw.layers[0].soil_ph_pw - 5.1).abs() < 1.0e-6);
    assert!((erw.layers[0].cec_molc_m2 - cec3_arr[0]).abs() < 1.0e-6);

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn p5_application_map_cropland_mask_and_max_ph_filter_rock_doses() {
    use crate::assembly::{
        assemble_standard_lct_template, LandPhysicsParameters, RestartStateFiles,
        StandardLctRunoffScheme,
    };
    use crate::cdr_data::SpatialApplicationMapReader;
    use colm_core::material::step::PatchMaterialTrack;
    use colm_core::{
        HydraulicModel, LandCoverScheme, ObservationHeightMode, PlantHydraulicParameters,
        PrecipitationPhaseScheme, RootFractionScheme, StomataOptions, SurfaceLayerScheme,
        ThermalConductivityScheme,
    };
    use colm_init::fixtures::SyntheticRestart;

    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_dir =
        std::env::temp_dir().join(format!("colm_cdr_p5_mask_{}_{}", std::process::id(), seq));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();

    // Build a synthetic StandardLctRestartTemplate via SyntheticRestart fixture
    let fixture = SyntheticRestart::write(tmp_dir.join("restart")).unwrap();
    let physics = LandPhysicsParameters {
        use_pft: false,
        use_pc: false,
        bgc: None,
        irrigation: None,
        land_class_overrides: colm_core::LandClassOverrideTable::new(),
        pft_overrides: Vec::new(),
        soil_stress: None,
        dynamic_wetland: false,
        dynamic_lake: false,
        snicar: false,
        aerosol_readin: false,
        aerosol_climatology: false,
        satellite_emissivity: false,
        hydraulic_model: HydraulicModel::VanGenuchten,
        variably_saturated_flow: false,
        plant_hydraulics: false,
        urban_run: false,
        river_lake_flow_build: false,
        catch_lateral: false,
        plant_hydraulic_parameters: PlantHydraulicParameters::default(),
        plant_hydraulic_overrides: colm_core::PlantHydraulicOverrideTable::new(),
        ozone: None,
        vegetation_snow: false,
        split_soil_snow: false,
        interception_scheme: colm_core::InterceptionScheme::CoLM2014,
        land_cover_scheme: LandCoverScheme::Igbp,
        root_fraction_scheme: RootFractionScheme::SchenkJackson,
        timestep_seconds: 1800.0,
        precipitation_scheme: PrecipitationPhaseScheme::AirTemperature,
        surface_resistance_scheme: 1,
        stress_scheme: 1,
        surface_layer_scheme: SurfaceLayerScheme::Standard,
        thermal_conductivity_scheme: ThermalConductivityScheme::Johansen,
        observation_height_mode: ObservationHeightMode::Absolute,
        stomata: StomataOptions {
            use_medlyn: true,
            use_wue: false,
            medlyn_g1_override: None,
            medlyn_g0_override: None,
            wue_lambda_override: None,
            ball_berry_slope_override: None,
            ball_berry_intercept_override: None,
        },
        soil_ice_impedance: 6.0,
        snow_irreducible_saturation: 0.033,
        impermeable_porosity: 0.05,
        ponding_limit_mm: 5.0,
        wetland_water_capacity_mm: 200.0,
        minimum_soil_potential_mm: -1.0e8,
        maximum_dew_mm: 0.1,
        maximum_transpiration_mm_s: 0.001,
        surface_temperature_factor: 0.5,
        crank_nicolson_factor: 0.5,
        soil_roughness_m: 0.01,
        snow_cover_exponent: 1.0,
        supercool_water: true,
        snow_roughness_m: 0.0024,
        wind_height_m: 30.0,
        temperature_height_m: 30.0,
        humidity_height_m: 30.0,
        vaporization_heat_j_kg: 2.5104e6,
        sprinkler_irrigation_kg_m2_s: 0.0,
        runoff_scheme: StandardLctRunoffScheme::Topmodel,
        topmodel_decay_tuning: 0.1,
        topmodel_method: 0,
    };
    let mut template = assemble_standard_lct_template(
        &RestartStateFiles {
            constant: fixture.constant.block.clone(),
            time: fixture.time.block.clone(),
        },
        1,
        physics,
    )
    .unwrap();

    // Create spatial dose map [lat, lon] = [[0.0, 25.0], [50.0, 10.0]]
    let map_path = tmp_dir.join("dose_map.nc");
    {
        let mut f = netcdf::create(&map_path).unwrap();
        f.add_dimension("lat", 2).unwrap();
        f.add_dimension("lon", 2).unwrap();
        f.add_variable::<f64>("lat", &["lat"])
            .unwrap()
            .put_values(&[30.0, 45.0], ..)
            .unwrap();
        f.add_variable::<f64>("lon", &["lon"])
            .unwrap()
            .put_values(&[-100.0, -85.0], ..)
            .unwrap();
        f.add_variable::<f64>("rate_t_ha", &["lat", "lon"])
            .unwrap()
            .put_values(&[0.0, 25.0, 50.0, 10.0], ..)
            .unwrap();
    }
    let map_reader = SpatialApplicationMapReader::open(&map_path).unwrap();
    assert!((map_reader.sample_rate_t_ha(-85.0, 30.0) - 25.0).abs() < 1.0e-9);
    assert!((map_reader.sample_rate_t_ha(-100.0, 45.0) - 50.0).abs() < 1.0e-9);
    assert_eq!(map_reader.sample_rate_t_ha(-100.0, 30.0), 0.0);

    let cfg_toml = format!(
        r#"
[cdr]
enabled = true
pathways = ["erw"]

[erw.application]
mode = "annual"
rate_t_ha = 30.0
apply_day_of_year = 120
cropland_only = true
max_initial_ph = 7.0
application_map_file = {:?}
"#,
        map_path.display().to_string()
    );
    let loaded = parse_cdr_toml(&cfg_toml, None, tmp_dir.join("cdr.toml")).unwrap();
    let mut set = MaterialSet::default();
    let idx = set.append_cdr_solutes().unwrap();
    let mut rt = CdrRuntime::from_loaded(&loaded, idx).unwrap();

    let dz = colm_layer_grid_dz();
    let wliq = std::array::from_fn(|j| dz[j] * 280.0);
    let forcing = coupled_soil_forcing(&dz, 288.15, &wliq, 1350.0, 25.0, 0.0, 86_400.0, 0.0);
    let (erw_acidic, _) = ErwPatchState::initialize_cold_start(
        &loaded.config,
        1,
        &[5.8; SOIL_LAYERS],
        &[400.0e-6; SOIL_LAYERS],
        &forcing,
    )
    .unwrap();
    let (erw_alkaline, _) = ErwPatchState::initialize_cold_start(
        &loaded.config,
        1,
        &[7.6; SOIL_LAYERS],
        &[400.0e-6; SOIL_LAYERS],
        &forcing,
    )
    .unwrap();

    // Non-cropland (IGBP 1 = evergreen needleleaf forest) is ineligible even with acidic pH
    template.patch_type = 0;
    template.land_class = 1;
    assert!(!rt.patch_eligible_for_application(&template, None, &erw_acidic));

    // Cropland (IGBP 12) + acidic pH <= 7.0 is eligible and applies spatially sampled rate 25 t/ha = 2.5 kg/m2
    template.land_class = 12;
    assert!(rt.patch_eligible_for_application(&template, None, &erw_acidic));
    // Cropland with alkaline pH 7.6 > 7.0 is skipped
    assert!(!rt.patch_eligible_for_application(&template, None, &erw_alkaline));

    // In PFT/PC subgrid mode, natural vegetation and crops share `land_class = 1`; eligibility and
    // fraction weighting must derive from crop PFTs (`pftclass >= 15`).
    let class_consts = colm_core::ClassConstants::new(LandCoverScheme::Igbp, 1).unwrap();
    let mk_pft = |class: i32, fraction: f64| colm_core::PftParameters {
        class,
        fraction,
        canopy_top_m: 1.0,
        canopy_bottom_m: 0.1,
        crown_aspect_ratio: 1.0,
        optics: colm_core::LeafOptics {
            chil: 0.1,
            reflectance: [[0.1; 2]; 2],
            transmittance: [[0.1; 2]; 2],
        },
        biochemistry: class_consts.biochemistry(),
        inverse_sqrt_leaf_dimension_m_neg_half: 5.0,
        wue_lambda: 0.0,
        root_fraction: vec![0.1; SOIL_LAYERS],
        plant_hydraulic_traits: class_consts
            .plant_hydraulic_traits(colm_core::PlantHydraulicOverrides::default()),
        canopy_layer: 1,
        evergreen: false,
        leaf_longevity_years: 1.0,
        crown_m: None,
    };
    let mk_col = || colm_core::PftColumn {
        leaf: template.leaf,
        wet_snow_fraction: 0.0,
        vegetation_free_fraction: 1.0,
        temporal_leaf_area_index: 1.0,
        temporal_stem_area_index: 0.2,
        leaf_area_index: 1.0,
        stem_area_index: 0.2,
        sunlit_absorption: [[0.0; 2]; 2],
        shaded_absorption: [[0.0; 2]; 2],
        thermal_gap_fraction: 0.0,
        shade_fraction: 0.0,
        direct_extinction: 0.0,
        diffuse_extinction: 0.0,
        reference_temperature_k: 290.0,
        reference_humidity: 0.01,
        stomatal_resistance_s_m: 100.0,
        momentum_roughness_m: 0.1,
        maximum_sunlit_leaf_conductance: 0.0,
        maximum_shaded_leaf_conductance: 0.0,
        sunlit_leaf_area_index: 0.5,
        shaded_leaf_area_index: 0.5,
        assimilation_mol_m2_s: 0.0,
        respiration_mol_m2_s: 0.0,
    };
    template.land_class = 1;
    let pft_mixed_crop = colm_core::PftPatch::new(
        vec![mk_pft(1, 0.65), mk_pft(15, 0.35)],
        vec![mk_col(), mk_col()],
        SOIL_LAYERS,
    )
    .unwrap();
    let pft_forest_only =
        colm_core::PftPatch::new(vec![mk_pft(1, 1.0)], vec![mk_col()], SOIL_LAYERS).unwrap();
    assert!(rt.patch_eligible_for_application(&template, Some(&pft_mixed_crop), &erw_acidic));
    assert!((cropland_application_fraction(&template, Some(&pft_mixed_crop)) - 0.35).abs() < 1e-12);
    assert!(!rt.patch_eligible_for_application(&template, Some(&pft_forest_only), &erw_acidic));

    // Apply 25 t per cropped hectare and read the mass actually added to a 1 ha patch.
    let pft_crop_only =
        colm_core::PftPatch::new(vec![mk_pft(15, 1.0)], vec![mk_col()], SOIL_LAYERS).unwrap();
    template.longitude_deg = -85.0;
    template.latitude_deg = 30.0;
    let mut initial = template.snow_state();
    let mut material = PatchMaterialState::allocated(&set);
    let erw =
        init_patch_cdr_and_seed_material(&rt, &template, &mut material, 400e-6, true).unwrap();
    initial.cdr = Some(Box::new(erw));
    initial.material = Some(Box::new(PatchMaterialTrack::new(material)));
    let check_mass = |rt: &CdrRuntime, expected_t: [f64; 3]| {
        let idate = [2024, 120, 1800];
        let applied_t = [&pft_forest_only, &pft_mixed_crop, &pft_crop_only].map(|pft| {
            let mut state = initial.clone();
            state.energy.pft = Some(Box::new(pft.clone()));
            step_patch_cdr(rt, &template, &mut state, idate, 1800.0, 400e-6).unwrap();
            state.cdr.unwrap().applied_rock_cum_kg_m2 * 10.0
        });
        let mode = rt.config.application.mode;
        for (actual, expected) in applied_t.into_iter().zip(expected_t) {
            assert!(
                (actual - expected).abs() < 1e-12,
                "{mode:?}: {applied_t:?} vs {expected_t:?}"
            );
        }
    };
    let cropped_t = [0.0, 8.75, 25.0];
    check_mass(&rt, cropped_t); // Annual, using the map instead of the default 30 t/ha.
    rt.config.application.mode = ApplicationMode::Once;
    check_mass(&rt, cropped_t);
    rt.app_map = None;
    rt.config.application.mode = ApplicationMode::Schedule;
    rt.config.application.schedule = vec![(120, 25.0)];
    check_mass(&rt, cropped_t);
    rt.config.application.cropland_only = false;
    check_mass(&rt, [25.0; 3]);

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn p5_spatial_river_background_chemistry_loads_glorich_grid() {
    use crate::river::material::RiverMaterials;
    use crate::river::network::{
        FloodplainCurve, RiverNetwork, RiverSystem, RunoffRouting, RIVER_MOUTH,
    };
    use crate::river::{RiverModel, RiverState};
    use colm_core::cdr::{RiverBackgroundMode, RiverCdrConfig};

    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_dir = std::env::temp_dir().join(format!(
        "colm_cdr_p5_glorich_{}_{}",
        std::process::id(),
        seq
    ));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();

    // Two river cells at W->E (x=1 => lon=-90 deg, x=2 => lon=+90 deg, y=1 => lat=0 deg on 2x1 global grid)
    let bg_file = tmp_dir.join("glorich_bg.nc");
    {
        let mut f = netcdf::create(&bg_file).unwrap();
        f.add_dimension("lat", 1).unwrap();
        f.add_dimension("lon", 2).unwrap();
        f.add_variable::<f64>("lat", &["lat"])
            .unwrap()
            .put_values(&[0.0], ..)
            .unwrap();
        f.add_variable::<f64>("lon", &["lon"])
            .unwrap()
            .put_values(&[-90.0, 90.0], ..)
            .unwrap();
        f.add_variable::<f64>("bg_alk_mol_l", &["lat", "lon"])
            .unwrap()
            .put_values(&[0.0004, 0.0042], ..)
            .unwrap();
        f.add_variable::<f64>("bg_dic_mol_l", &["lat", "lon"])
            .unwrap()
            .put_values(&[0.0005, 0.0044], ..)
            .unwrap();
        f.add_variable::<f64>("bg_ca_mol_l", &["lat", "lon"])
            .unwrap()
            .put_values(&[0.00015, 0.0016], ..)
            .unwrap();
        f.add_variable::<f64>("bg_mg_mol_l", &["lat", "lon"])
            .unwrap()
            .put_values(&[0.00005, 0.0005], ..)
            .unwrap();
    }

    let n = 2;
    let rivhgt = vec![2.0; n];
    let rivlen = vec![10_000.0; n];
    let rivwth = vec![50.0; n];
    let rivstomax: Vec<f64> = (0..n).map(|i| rivhgt[i] * rivwth[i] * rivlen[i]).collect();
    let area = vec![2.0e7; n];
    let fldhgt: Vec<f64> = (1..=10).map(|j| 0.5 * j as f64).collect();
    let curves: Vec<FloodplainCurve> = (0..n)
        .map(|i| FloodplainCurve::new(rivhgt[i], rivstomax[i], area[i], &fldhgt))
        .collect();
    let rivare: Vec<f64> = curves.iter().map(|c| c.rivare).collect();

    let network = RiverNetwork {
        x: vec![1, 2],
        y: vec![1, 1],
        next: vec![1, RIVER_MOUTH],
        upstream: vec![vec![], vec![0]],
        river_system: vec![0, 0],
        river_systems: 1,
        systems: vec![RiverSystem {
            cells: vec![0, 1],
            next: vec![1, RIVER_MOUTH],
            upstream_start: vec![0, 0, 1],
            upstream: vec![0],
        }],
        rivelv: vec![5.0, 1.0],
        rivhgt,
        rivlen,
        topo_distance: None,
        rivman: vec![0.03; n],
        rivwth: rivwth.clone(),
        rivare,
        rivstomax,
        area: area.clone(),
        curves,
        bedelv_next: vec![1.0, colm_core::MISSING],
        outletwth: rivwth,
        nlon: 2,
        nlat: 1,
        inpmat: (0..n).map(|i| vec![((i + 1) as i64, area[i])]).collect(),
    };
    let routing = RunoffRouting {
        grids: (1..=n as i64).collect(),
        patch_parts: (0..n).map(|i| vec![(i, area[i])]).collect(),
        grid_area: area.clone(),
        catchments: (0..n).map(|i| (i, vec![(Some(i), area[i])])).collect(),
        grid_catchments: (0..n).map(|i| vec![(i, area[i])]).collect(),
        ucat_at_grid: (0..n).map(Some).collect(),
        catchment_area: area,
    };
    let wdsrf = vec![1.0; n];
    let volwater: Vec<f64> = (0..n).map(|i| network.curves[i].volume(wdsrf[i])).collect();
    let rstate = RiverState {
        wdsrf,
        veloc: vec![0.5; n],
        volwater,
        acc_rnof: vec![0.0; n],
        acctime_rnof: 0.0,
        levsto: None,
        levdph: None,
        bifurcation: None,
        volresv: None,
        qresv_ups_prev: None,
    };

    let mut set = MaterialSet::default();
    let indices = set.append_cdr_solutes().unwrap();
    let n_mat = set.len();
    let mats = RiverMaterials::new(set, n);
    let cfg = RiverCdrConfig {
        background_mode: RiverBackgroundMode::PerturbationPlusBackground,
        ..RiverCdrConfig::default()
    };

    let mut model = RiverModel::new(
        network.clone(),
        routing.clone(),
        rstate.clone(),
        3600.0,
        None,
        None,
        None,
    )
    .unwrap()
    .with_materials(mats)
    .unwrap()
    .with_cdr(cfg, indices)
    .unwrap()
    .with_cdr_background(&bg_file, true)
    .unwrap();

    let bg = model
        .cdr
        .as_ref()
        .unwrap()
        .cell_background
        .as_ref()
        .unwrap();
    assert!((bg[0].alk_mol_l - 0.0004).abs() < 1.0e-9);
    assert!((bg[1].alk_mol_l - 0.0042).abs() < 1.0e-9);

    let zero_mat_runoff = vec![vec![0.0; n]; n_mat];
    model.update_cdr_forcing(&[295.0, 295.0], &[true, true], 400.0e-6);
    model
        .step(
            &[1.0e-5, 1.0e-5],
            Some(&zero_mat_runoff),
            None,
            &[true, true],
            3600.0,
            2024,
        )
        .unwrap();
    let cdr = model.cdr.as_ref().unwrap();
    // High-alkalinity carbonate cell 1 should have noticeably higher pH & Omega than soft-water cell 0.
    assert!(cdr.state.last_ph[1] > cdr.state.last_ph[0] + 0.5);
    assert!(cdr.state.last_omega_calcite[1] > cdr.state.last_omega_calcite[0]);

    // Also verify default FullSolute cold start seeds river pools from GLORICH background_file,
    // measurably raising alkalinity/pH/Omega vs an unseeded FullSolute run, and verify
    // `parse_cdr_toml` rejects `perturbation_plus_background` for online coupled land-river runs.
    let mut set_fs = MaterialSet::default();
    let idx_fs = set_fs.append_cdr_solutes().unwrap();
    let make_fs_model = || {
        let mats_fs = RiverMaterials::new(set_fs.clone(), n);
        RiverModel::new(
            network.clone(),
            routing.clone(),
            rstate.clone(),
            3600.0,
            None,
            None,
            None,
        )
        .unwrap()
        .with_materials(mats_fs)
        .unwrap()
        .with_cdr(RiverCdrConfig::default(), idx_fs)
        .unwrap()
    };

    let mut fs_no_bg = make_fs_model();
    let mut fs_with_bg = make_fs_model().with_cdr_background(&bg_file, true).unwrap();
    fs_no_bg.update_cdr_forcing(&[295.0, 295.0], &[true, true], 400.0e-6);
    fs_with_bg.update_cdr_forcing(&[295.0, 295.0], &[true, true], 400.0e-6);
    fs_no_bg
        .step(
            &[1.0e-5, 1.0e-5],
            Some(&zero_mat_runoff),
            None,
            &[true, true],
            3600.0,
            2024,
        )
        .unwrap();
    fs_with_bg
        .step(
            &[1.0e-5, 1.0e-5],
            Some(&zero_mat_runoff),
            None,
            &[true, true],
            3600.0,
            2024,
        )
        .unwrap();

    let ta_no_bg = fs_no_bg
        .cdr
        .as_ref()
        .unwrap()
        .state
        .ocean_export_ta_cum_molc;
    let ta_with_bg = fs_with_bg
        .cdr
        .as_ref()
        .unwrap()
        .state
        .ocean_export_ta_cum_molc;
    assert!(
        ta_with_bg > ta_no_bg + 1.0,
        "FullSolute GLORICH cold-start seeding must raise exported river TA ({ta_with_bg}) above unseeded ({ta_no_bg})"
    );
    assert!(
        fs_with_bg.cdr.as_ref().unwrap().state.last_ph[1]
            > fs_no_bg.cdr.as_ref().unwrap().state.last_ph[1] + 0.5,
        "FullSolute GLORICH cold-start seeding must raise hardwater cell pH"
    );

    let coupled_pert_toml = "[cdr]\nenabled = true\n[erw.river]\nenabled = true\nbackground_mode = \"perturbation_plus_background\"\n";
    let err = parse_cdr_toml(coupled_pert_toml, None, PathBuf::from("cdr.toml")).unwrap_err();
    assert!(err.to_string().contains("full_solute"));

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn p5_single_point_field_control_vs_erw_experiment() {
    // Load the real bundled field kit (examples/Cdr/us_ne3_{erw,control}_cdr.toml + energy_farm_psd.csv)
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let erw_toml_path = manifest_dir
        .join("../../examples/Cdr/us_ne3_erw_cdr.toml")
        .canonicalize()
        .expect("examples/Cdr/us_ne3_erw_cdr.toml must exist");
    let ctrl_toml_path = manifest_dir
        .join("../../examples/Cdr/us_ne3_control_cdr.toml")
        .canonicalize()
        .expect("examples/Cdr/us_ne3_control_cdr.toml must exist");

    let loaded_erw = load_cdr_config(&erw_toml_path).unwrap();
    let loaded_ctrl = load_cdr_config(&ctrl_toml_path).unwrap();
    assert!(loaded_erw.config.enabled);
    assert!(loaded_ctrl.config.enabled);
    assert_eq!(loaded_ctrl.config.application.rate_t_ha, 0.0);

    let mut set_erw = MaterialSet::default();
    let idx = set_erw.append_cdr_solutes().unwrap();
    let rt_erw = CdrRuntime::from_loaded(&loaded_erw, idx).unwrap();
    let rt_ctrl = CdrRuntime::from_loaded(&loaded_ctrl, idx).unwrap();

    let mut sim_erw = CoupledColumnSim::new(rt_erw.config.clone(), 1200.0, 40.0);
    sim_erw.psd = rt_erw.psd_template.clone();
    let mut pure_cfg = rt_erw.config.clone();
    pure_cfg.feedstock.preset = Some("Blue_Ridge_2".to_owned());
    let mut sim_pure = CoupledColumnSim::new(pure_cfg, 1200.0, 40.0);
    sim_pure.psd = rt_erw.psd_template.clone();
    let mut sim_ctrl = CoupledColumnSim::new(rt_ctrl.config.clone(), 1200.0, 40.0);
    sim_ctrl.psd = rt_ctrl.psd_template.clone();

    let f_nit_yr_avg = (10.0 / 0.2892) / (365.0 * 86_400.0);
    for year in [2021_i32, 2022_i32, 2023_i32] {
        for doy in 1..=365_i32 {
            let phase = 2.0 * std::f64::consts::PI * ((doy as f64 - 20.0) / 365.0);
            let temp_k = 275.15 + 10.5 * (1.0 - phase.cos());
            let f_nit = if (110..=260).contains(&doy) {
                f_nit_yr_avg * (365.0 / 150.0)
            } else {
                0.0
            };
            let rock_apply = rt_erw.rock_application_kg_m2(
                [year, doy, 1800],
                1800.0,
                sim_erw.erw.applied_rock_cum_kg_m2,
            );
            let ctrl_apply = rt_ctrl.rock_application_kg_m2(
                [year, doy, 1800],
                1800.0,
                sim_ctrl.erw.applied_rock_cum_kg_m2,
            );
            let _ = sim_erw.step(86_400.0, temp_k, 2.74, f_nit, rock_apply);
            let _ = sim_pure.step(86_400.0, temp_k, 2.74, f_nit, rock_apply);
            let _ = sim_ctrl.step(86_400.0, temp_k, 2.74, f_nit, ctrl_apply);
        }
    }

    assert!(sim_erw.erw.applied_rock_cum_kg_m2 >= 15.0 - 1.0e-9);
    assert_eq!(sim_ctrl.erw.applied_rock_cum_kg_m2, 0.0);
    assert!(sim_erw.erw.dissolved_rock_cum_kg_m2 > 0.3);
    assert!(sim_pure.erw.dissolved_rock_cum_kg_m2 > 0.1);
    assert!(
        sim_erw.erw.layers[0].soil_ph_pw > sim_ctrl.erw.layers[0].soil_ph_pw + 0.1,
        "ERW surface pH ({:.3}) should exceed Control ({:.3}) + 0.1",
        sim_erw.erw.layers[0].soil_ph_pw,
        sim_ctrl.erw.layers[0].soil_ph_pw,
    );
    assert!(sim_pure.erw.layers[0].soil_ph_pw > sim_ctrl.erw.layers[0].soil_ph_pw);
    assert!(
        sim_erw.erw.layers[0].exch_ca_molc_m2 > sim_ctrl.erw.layers[0].exch_ca_molc_m2,
        "ERW topsoil exchangeable Ca ({:.4}) should exceed Control ({:.4})",
        sim_erw.erw.layers[0].exch_ca_molc_m2,
        sim_ctrl.erw.layers[0].exch_ca_molc_m2,
    );
    assert!(
        sim_pure.erw.cdr_soil_cum_mol_m2 > sim_ctrl.erw.cdr_soil_cum_mol_m2 + 0.1,
        "Pure-silicate ERW net soil CO2 ({:.4} mol C/m2) should exceed Control ({:.4} mol C/m2)",
        sim_pure.erw.cdr_soil_cum_mol_m2,
        sim_ctrl.erw.cdr_soil_cum_mol_m2,
    );
}

#[test]
fn p5_cdr_toml_expands_tilde_paths_against_home() {
    if let Some(home) = std::env::var_os("HOME") {
        let toml = r#"
[cdr]
enabled = true
[erw.soil]
soil_ph_file = "~/.colm-desktop/cdr-data/soilgrids_v2_phh2o_cec_0p5deg.nc"
[erw.river]
background_file = "~/.colm-desktop/cdr-data/glorich_river_bg_0p5deg.nc"
"#;
        let loaded = parse_cdr_toml(
            toml,
            Some(Path::new("/tmp/some_case")),
            PathBuf::from("/tmp/some_case/cdr.toml"),
        )
        .unwrap();
        let expected_soil =
            PathBuf::from(&home).join(".colm-desktop/cdr-data/soilgrids_v2_phh2o_cec_0p5deg.nc");
        let expected_riv =
            PathBuf::from(&home).join(".colm-desktop/cdr-data/glorich_river_bg_0p5deg.nc");
        assert_eq!(loaded.soil_ph_file.as_ref(), Some(&expected_soil));
        assert_eq!(loaded.river_background_file.as_ref(), Some(&expected_riv));
    }
}

#[test]
fn cdr_toml_omitting_enabled_defaults_to_disabled() {
    let no_enabled = "[cdr]\npathways = [\"erw\"]\n";
    let loaded = parse_cdr_toml(no_enabled, None, PathBuf::from("cdr.toml")).unwrap();
    assert!(!loaded.config.enabled);
}

#[test]
fn cdr_restart_metadata_rejects_mineral_or_bin_mismatch() {
    let mut set = MaterialSet::default();
    let idx = set.append_cdr_solutes().unwrap();
    let toml_a = r#"
[cdr]
enabled = true
[erw.feedstock]
mineral_fractions = { Labradorite = 0.5, Olivine = 0.5 }
n_bins = 6
"#;
    let toml_b = r#"
[cdr]
enabled = true
[erw.feedstock]
mineral_fractions = { Wollastonite = 0.5, Calcite = 0.5 }
n_bins = 6
"#;
    let toml_c = r#"
[cdr]
enabled = true
[erw.feedstock]
mineral_fractions = { Labradorite = 0.5, Olivine = 0.5 }
n_bins = 8
"#;
    let rt_a = CdrRuntime::from_loaded(
        &parse_cdr_toml(toml_a, None, PathBuf::from("a.toml")).unwrap(),
        idx,
    )
    .unwrap();
    let rt_b = CdrRuntime::from_loaded(
        &parse_cdr_toml(toml_b, None, PathBuf::from("b.toml")).unwrap(),
        idx,
    )
    .unwrap();
    let rt_c = CdrRuntime::from_loaded(
        &parse_cdr_toml(toml_c, None, PathBuf::from("c.toml")).unwrap(),
        idx,
    )
    .unwrap();

    let meta_a = rt_a.restart_metadata();
    assert!(rt_a.validate_restart_meta(&meta_a).is_ok());
    assert!(
        rt_b.validate_restart_meta(&meta_a).is_err(),
        "swapped 2-mineral feedstock must fail validation"
    );
    assert!(
        rt_c.validate_restart_meta(&meta_a).is_err(),
        "changed bin count must fail validation"
    );
}

#[test]
fn cdr_history_resumes_within_same_month_and_tracks_exact_interval_seconds() {
    use crate::cdr_io::{
        cdr_history_path, read_cdr_hist_window, write_cdr_hist_window, CdrHistoryAccumulator,
        CdrPatchHistorySnapshot,
    };
    use colm_core::cdr::{
        BgcCdrDiagnostics, ErwLayerState, ErwPatchState, ErwStepFluxes, PsdBinState, SOIL_LAYERS,
    };
    use colm_core::CalendarTime;
    use colm_hist::schedule::ScheduledRecord;

    let tmp_dir =
        std::env::temp_dir().join(format!("colm_cdr_same_month_resume_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let out_dir = tmp_dir.join("hist");
    std::fs::create_dir_all(&out_dir).unwrap();
    let win_sidecar = tmp_dir.join("case_cdr_hist_restart_2025-01-01-03600.nc");

    let mut erw = ErwPatchState {
        layers: (0..SOIL_LAYERS)
            .map(|_| ErwLayerState {
                soil_ph_pw: 6.2,
                soil_ph_lab: 6.0,
                pco2_atm: 0.004,
                cec_molc_m2: 10.0,
                appelo_alpha: 3.4,
                exch_ca_molc_m2: 5.0,
                exch_mg_molc_m2: 1.5,
                exch_nak_molc_m2: 0.5,
                exch_al_molc_m2: 0.1,
                exch_h_molc_m2: 2.9,
                soil_sic_mol_m2: 0.0,
                soil_amsi_mol_m2: 0.0,
                beerling_ta_offset_mol_l: 0.0,
                bins: vec![PsdBinState::default()],
            })
            .collect(),
        applied_rock_cum_kg_m2: 4.0,
        dissolved_rock_cum_kg_m2: 0.1,
        cdr_soil_cum_mol_m2: 0.2,
        baseline_soil_ph_pw: [6.0; SOIL_LAYERS],
        baseline_divalent_mol_l: [1.0e-3; SOIL_LAYERS],
        baseline_aq_conc_mol_l: [0.0; 6],
        last_bgc_diag: BgcCdrDiagnostics::new(SOIL_LAYERS),
        last_fluxes: ErwStepFluxes {
            dissolution_kg_m2_s: 1.0e-7,
            cdr_soil_mol_m2_s: 2.0e-7,
            ..ErwStepFluxes::default()
        },
    };
    let dz = [0.1; SOIL_LAYERS];

    // Segment 1: flushes hourly record 0 (label 1000) and accumulates first half (1800 s) of hourly record 1 (label 1060).
    let rec0 = ScheduledRecord {
        record: 0,
        suffix: "2025-01".to_owned(),
        write_at_tick: colm_hist::schedule::tick_seconds(2025, 1, 1800).unwrap(),
        label_minutes: 1000,
        natural_boundary: true,
    };
    let rec1 = ScheduledRecord {
        record: 0, // restarted segment always indexes records starting from 0!
        suffix: "2025-01".to_owned(),
        write_at_tick: colm_hist::schedule::tick_seconds(2025, 1, 5400).unwrap(),
        label_minutes: 1060,
        natural_boundary: true,
    };
    let mut acc1 = CdrHistoryAccumulator::new_with_records(
        out_dir.clone(),
        "demo".to_owned(),
        vec![
            rec0,
            ScheduledRecord {
                record: 1,
                ..rec1.clone()
            },
        ],
        [0, 1, 2, 3, 4, 5],
        false,
        None,
    );
    let snap_a = [CdrPatchHistorySnapshot {
        soil_dz_m: dz,
        erw: Some(&erw),
        material_step: None,
    }];
    assert!(acc1
        .push_snapshots(
            CalendarTime {
                year: 2025,
                julian_day: 1,
                seconds: 1800
            },
            1800.0,
            false,
            &snap_a,
            None
        )
        .unwrap()
        .is_some());
    erw.last_fluxes.dissolution_kg_m2_s = 3.0e-7;
    let snap_b = [CdrPatchHistorySnapshot {
        soil_dz_m: dz,
        erw: Some(&erw),
        material_step: None,
    }];
    assert!(acc1
        .push_snapshots(
            CalendarTime {
                year: 2025,
                julian_day: 1,
                seconds: 3600
            },
            1800.0,
            false,
            &snap_b,
            None
        )
        .unwrap()
        .is_none());
    write_cdr_hist_window(&win_sidecar, acc1.snapshot_window().as_ref(), None).unwrap();

    // Segment 2: resumes mid-window inside the same month and writes record 1.
    let mut acc2 = CdrHistoryAccumulator::new_with_records(
        out_dir.clone(),
        "demo".to_owned(),
        vec![rec1],
        [0, 1, 2, 3, 4, 5],
        false,
        None,
    );
    let restored_win = read_cdr_hist_window(&win_sidecar)
        .unwrap()
        .expect("expected open window");
    acc2.restore_window(restored_win).unwrap();
    erw.last_fluxes.dissolution_kg_m2_s = 5.0e-7;
    let snap_c = [CdrPatchHistorySnapshot {
        soil_dz_m: dz,
        erw: Some(&erw),
        material_step: None,
    }];
    let path = acc2
        .push_snapshots(
            CalendarTime {
                year: 2025,
                julian_day: 1,
                seconds: 5400,
            },
            1800.0,
            false,
            &snap_c,
            None,
        )
        .unwrap()
        .expect("expected second hourly record in same month file");

    assert_eq!(path, cdr_history_path(&out_dir, "demo", "2025-01"));
    let nc = netcdf::open(&path).unwrap();
    let times = nc
        .variable("time")
        .unwrap()
        .get_values::<i32, _>(..)
        .unwrap();
    assert_eq!(
        times,
        vec![1000, 1060],
        "both hourly records must remain in same-month file"
    );
    let intervals = nc
        .variable("CDR_INTERVAL_SECONDS")
        .unwrap()
        .get_values::<f64, _>(..)
        .unwrap();
    assert_eq!(intervals, vec![1800.0, 3600.0]);
    let diss = nc
        .variable("CDR_DISS_RATE")
        .unwrap()
        .get_values::<f64, _>(..)
        .unwrap();
    assert!((diss[0] - 1.0e-7).abs() < 1.0e-15);
    assert!(
        (diss[1] - 4.0e-7).abs() < 1.0e-15,
        "mid-window mean across restart must equal (3e-7+5e-7)/2"
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn regional_application_map_returns_zero_outside_bounds() {
    use crate::cdr_data::SpatialApplicationMapReader;

    let tmp_dir = std::env::temp_dir().join(format!("colm_app_bounds_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let map_path = tmp_dir.join("regional_app.nc");
    {
        let mut f = netcdf::create(&map_path).unwrap();
        f.add_dimension("lat", 2).unwrap();
        f.add_dimension("lon", 2).unwrap();
        f.add_variable::<f64>("lat", &["lat"])
            .unwrap()
            .put_values(&[40.0, 41.0], ..)
            .unwrap();
        f.add_variable::<f64>("lon", &["lon"])
            .unwrap()
            .put_values(&[-90.0, -89.0], ..)
            .unwrap();
        f.add_variable::<f64>("rate_t_ha", &["lat", "lon"])
            .unwrap()
            .put_values(&[50.0, 50.0, 50.0, 50.0], ..)
            .unwrap();
    }
    let reader = SpatialApplicationMapReader::open(&map_path).unwrap();
    assert_eq!(reader.sample_rate_t_ha(-89.5, 40.5), 50.0);
    assert_eq!(
        reader.sample_rate_t_ha(-100.0, 40.5),
        0.0,
        "west of regional grid must be 0"
    );
    assert_eq!(
        reader.sample_rate_t_ha(-89.5, 10.0),
        0.0,
        "south of regional grid must be 0"
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn cdr_history_legacy_append_fills_old_interval_seconds_with_missing_sentinel() {
    use crate::cdr_io::{cdr_history_path, CdrHistoryAccumulator, CdrPatchHistorySnapshot};
    use colm_core::cdr::{
        BgcCdrDiagnostics, ErwLayerState, ErwPatchState, ErwStepFluxes, PsdBinState,
    };
    use colm_hist::schedule::ScheduledRecord;

    let tmp_dir = std::env::temp_dir().join(format!("colm_cdr_legfill_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let out_dir = tmp_dir.join("history");
    std::fs::create_dir_all(&out_dir).unwrap();

    // Seed a legacy file with time=[1000] and CDR_DISS_RATE=[1e-7], lacking CDR_INTERVAL_SECONDS & CDR_APPLIED_ROCK_CUM
    let path = cdr_history_path(&out_dir, "demo", "2025-01");
    {
        let mut f = netcdf::create(&path).unwrap();
        f.add_unlimited_dimension("time").unwrap();
        f.add_dimension("patch", 1).unwrap();
        f.add_variable::<i32>("time", &["time"])
            .unwrap()
            .put_values(&[1000_i32], 0..1)
            .unwrap();
        let mut diss = f
            .add_variable::<f64>("CDR_DISS_RATE", &["time", "patch"])
            .unwrap();
        diss.put_attribute("_FillValue", colm_core::MISSING)
            .unwrap();
        diss.put_values(&[1.0e-7_f64], (0..1, ..)).unwrap();
    }

    let erw = ErwPatchState {
        layers: (0..SOIL_LAYERS)
            .map(|_| ErwLayerState {
                soil_ph_pw: 6.2,
                soil_ph_lab: 6.0,
                pco2_atm: 0.004,
                cec_molc_m2: 10.0,
                appelo_alpha: 3.4,
                exch_ca_molc_m2: 5.0,
                exch_mg_molc_m2: 1.5,
                exch_nak_molc_m2: 0.5,
                exch_al_molc_m2: 0.1,
                exch_h_molc_m2: 2.9,
                soil_sic_mol_m2: 0.0,
                soil_amsi_mol_m2: 0.0,
                beerling_ta_offset_mol_l: 0.0,
                bins: vec![PsdBinState::default()],
            })
            .collect(),
        applied_rock_cum_kg_m2: 10.0,
        dissolved_rock_cum_kg_m2: 0.2,
        cdr_soil_cum_mol_m2: 0.2,
        baseline_soil_ph_pw: [6.0; SOIL_LAYERS],
        baseline_divalent_mol_l: [1.0e-3; SOIL_LAYERS],
        baseline_aq_conc_mol_l: [0.0; 6],
        last_bgc_diag: BgcCdrDiagnostics::new(SOIL_LAYERS),
        last_fluxes: ErwStepFluxes {
            dissolution_kg_m2_s: 1.0e-7,
            cdr_soil_mol_m2_s: 2.0e-7,
            ..ErwStepFluxes::default()
        },
    };
    let mut acc = CdrHistoryAccumulator::new_with_records(
        out_dir.clone(),
        "demo".to_owned(),
        vec![ScheduledRecord {
            record: 0,
            suffix: "2025-01".to_owned(),
            write_at_tick: colm_hist::schedule::tick_seconds(2025, 1, 1800).unwrap(),
            label_minutes: 1030,
            natural_boundary: true,
        }],
        [0, 1, 2, 3, 4, 5],
        false,
        None,
    );
    let dz = [0.1; SOIL_LAYERS];
    let snap = [CdrPatchHistorySnapshot {
        soil_dz_m: dz,
        erw: Some(&erw),
        material_step: None,
    }];
    acc.push_snapshots(
        colm_core::CalendarTime {
            year: 2025,
            julian_day: 1,
            seconds: 1800,
        },
        1800.0,
        false,
        &snap,
        None,
    )
    .unwrap()
    .unwrap();

    let nc = netcdf::open(&path).unwrap();
    let intervals = nc
        .variable("CDR_INTERVAL_SECONDS")
        .unwrap()
        .get_values::<f64, _>(..)
        .unwrap();
    assert_eq!(intervals.len(), 2);
    assert_eq!(
        intervals[0],
        colm_core::MISSING,
        "legacy slot must receive explicit sentinel fill, not NC_FILL_DOUBLE"
    );
    assert_eq!(intervals[1], 1800.0);

    let applied = nc
        .variable("CDR_APPLIED_ROCK_CUM")
        .unwrap()
        .get_values::<f64, _>(..)
        .unwrap();
    assert_eq!(applied, vec![colm_core::MISSING, 10.0]);

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn cdr_history_mid_hour_stop_and_resume_replaces_provisional_record_with_full_hour() {
    use crate::cdr_io::{
        cdr_hist_restart_sidecar_path, cdr_history_path, read_cdr_hist_window,
        write_cdr_hist_window, CdrHistoryAccumulator, CdrPatchHistorySnapshot,
    };
    use colm_core::cdr::{
        BgcCdrDiagnostics, ErwLayerState, ErwPatchState, ErwStepFluxes, PsdBinState,
    };
    use colm_hist::schedule::ScheduledRecord;

    let tmp_dir = std::env::temp_dir().join(format!("colm_cdr_midhr_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let out_dir = tmp_dir.join("history");
    let restart_out = tmp_dir.join("restart.nc");
    let win_sidecar = cdr_hist_restart_sidecar_path(&restart_out).unwrap();
    let dz = [0.1; SOIL_LAYERS];

    let mut erw = ErwPatchState {
        layers: (0..SOIL_LAYERS)
            .map(|_| ErwLayerState {
                soil_ph_pw: 6.2,
                soil_ph_lab: 6.0,
                pco2_atm: 0.004,
                cec_molc_m2: 10.0,
                appelo_alpha: 3.4,
                exch_ca_molc_m2: 5.0,
                exch_mg_molc_m2: 1.5,
                exch_nak_molc_m2: 0.5,
                exch_al_molc_m2: 0.1,
                exch_h_molc_m2: 2.9,
                soil_sic_mol_m2: 0.0,
                soil_amsi_mol_m2: 0.0,
                beerling_ta_offset_mol_l: 0.0,
                bins: vec![PsdBinState {
                    radius_m: 1e-5,
                    count_per_m2: 1.0,
                    mass_kg_m2: 0.5, // column sum = 5.0 kg/m2 at t=1800s
                }],
            })
            .collect(),
        applied_rock_cum_kg_m2: 10.0,
        dissolved_rock_cum_kg_m2: 5.0,
        cdr_soil_cum_mol_m2: 0.2,
        baseline_soil_ph_pw: [6.0; SOIL_LAYERS],
        baseline_divalent_mol_l: [1.0e-3; SOIL_LAYERS],
        baseline_aq_conc_mol_l: [0.0; 6],
        last_bgc_diag: BgcCdrDiagnostics::new(SOIL_LAYERS),
        last_fluxes: ErwStepFluxes {
            dissolution_kg_m2_s: 1.0e-7,
            cdr_soil_mol_m2_s: 2.0e-7,
            ..ErwStepFluxes::default()
        },
    };

    // Segment 1: stops at 00:30 (provisional boundary: natural_boundary = false)
    let mut acc1 = CdrHistoryAccumulator::new_with_records(
        out_dir.clone(),
        "demo".to_owned(),
        vec![ScheduledRecord {
            record: 0,
            suffix: "2025-01".to_owned(),
            write_at_tick: colm_hist::schedule::tick_seconds(2025, 1, 1800).unwrap(),
            label_minutes: 1030,
            natural_boundary: false,
        }],
        [0, 1, 2, 3, 4, 5],
        false,
        None,
    );
    let snap1 = [CdrPatchHistorySnapshot {
        soil_dz_m: dz,
        erw: Some(&erw),
        material_step: None,
    }];
    acc1.push_snapshots(
        colm_core::CalendarTime {
            year: 2025,
            julian_day: 1,
            seconds: 1800,
        },
        1800.0,
        false,
        &snap1,
        None,
    )
    .unwrap()
    .unwrap();
    write_cdr_hist_window(&win_sidecar, acc1.snapshot_window().as_ref(), None).unwrap();

    // Segment 2: resumes at 00:30 -> 01:00 and hits natural hourly boundary (label 1060)
    let mut acc2 = CdrHistoryAccumulator::new_with_records(
        out_dir.clone(),
        "demo".to_owned(),
        vec![ScheduledRecord {
            record: 0,
            suffix: "2025-01".to_owned(),
            write_at_tick: colm_hist::schedule::tick_seconds(2025, 1, 3600).unwrap(),
            label_minutes: 1060,
            natural_boundary: true,
        }],
        [0, 1, 2, 3, 4, 5],
        false,
        None,
    );
    let restored = read_cdr_hist_window(&win_sidecar)
        .unwrap()
        .expect("provisional window must stay open across non-natural stop");
    acc2.restore_window(restored).unwrap();

    erw.last_fluxes.dissolution_kg_m2_s = 3.0e-7;
    for layer in &mut erw.layers {
        layer.bins[0].mass_kg_m2 = 0.0; // all dissolved by 01:00!
    }
    let snap2 = [CdrPatchHistorySnapshot {
        soil_dz_m: dz,
        erw: Some(&erw),
        material_step: None,
    }];
    let path = acc2
        .push_snapshots(
            colm_core::CalendarTime {
                year: 2025,
                julian_day: 1,
                seconds: 3600,
            },
            1800.0,
            false,
            &snap2,
            None,
        )
        .unwrap()
        .unwrap();

    assert_eq!(path, cdr_history_path(&out_dir, "demo", "2025-01"));
    let nc = netcdf::open(&path).unwrap();
    let times = nc
        .variable("time")
        .unwrap()
        .get_values::<i32, _>(..)
        .unwrap();
    assert_eq!(
        times,
        vec![1060],
        "provisional 00:30 slice must be replaced by full 01:00 slice"
    );
    let intervals = nc
        .variable("CDR_INTERVAL_SECONDS")
        .unwrap()
        .get_values::<f64, _>(..)
        .unwrap();
    assert_eq!(intervals, vec![3600.0]);
    let diss = nc
        .variable("CDR_DISS_RATE")
        .unwrap()
        .get_values::<f64, _>(..)
        .unwrap();
    assert!((diss[0] - 2.0e-7).abs() < 1.0e-15);
    let rock_end = nc
        .variable("CDR_ROCK_MASS")
        .unwrap()
        .get_values::<f64, _>(..)
        .unwrap();
    assert!(
        (rock_end[0] - 0.0).abs() < 1.0e-15,
        "CDR_ROCK_MASS must reflect end-of-window inventory (0.0), not mean (2.5)"
    );
    let applied_cum = nc
        .variable("CDR_APPLIED_ROCK_CUM")
        .unwrap()
        .get_values::<f64, _>(..)
        .unwrap();
    assert!((applied_cum[0] - 10.0).abs() < 1.0e-15);

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn cdr_history_cross_file_yearly_resume_removes_prior_provisional_slice_without_double_counting() {
    use crate::cdr_io::{
        cdr_hist_restart_sidecar_path, cdr_history_path, read_cdr_hist_window,
        write_cdr_hist_window, CdrHistoryAccumulator, CdrPatchHistorySnapshot,
    };
    use colm_core::cdr::{
        BgcCdrDiagnostics, ErwLayerState, ErwPatchState, ErwStepFluxes, PsdBinState,
    };
    use colm_hist::schedule::ScheduledRecord;

    let tmp_dir = std::env::temp_dir().join(format!("colm_cdr_xfile_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let out_dir = tmp_dir.join("history");
    let win_sidecar = cdr_hist_restart_sidecar_path(&tmp_dir.join("restart.nc")).unwrap();
    let dz = [0.1; SOIL_LAYERS];

    let make_erw = |diss_rate: f64| ErwPatchState {
        layers: (0..SOIL_LAYERS)
            .map(|_| ErwLayerState {
                soil_ph_pw: 6.2,
                soil_ph_lab: 6.0,
                pco2_atm: 0.004,
                cec_molc_m2: 10.0,
                appelo_alpha: 3.4,
                exch_ca_molc_m2: 5.0,
                exch_mg_molc_m2: 1.5,
                exch_nak_molc_m2: 0.5,
                exch_al_molc_m2: 0.1,
                exch_h_molc_m2: 2.9,
                soil_sic_mol_m2: 0.0,
                soil_amsi_mol_m2: 0.0,
                beerling_ta_offset_mol_l: 0.0,
                bins: vec![PsdBinState {
                    radius_m: 1e-5,
                    count_per_m2: 1.0,
                    mass_kg_m2: 0.5,
                }],
            })
            .collect(),
        applied_rock_cum_kg_m2: 4.0,
        dissolved_rock_cum_kg_m2: 1.0,
        cdr_soil_cum_mol_m2: 0.1,
        baseline_soil_ph_pw: [6.0; SOIL_LAYERS],
        baseline_divalent_mol_l: [1.0e-3; SOIL_LAYERS],
        baseline_aq_conc_mol_l: [0.0; 6],
        last_bgc_diag: BgcCdrDiagnostics::new(SOIL_LAYERS),
        last_fluxes: ErwStepFluxes {
            dissolution_kg_m2_s: diss_rate,
            cdr_soil_mol_m2_s: 2.0e-7,
            ..ErwStepFluxes::default()
        },
    };

    // Case A: Prior file (2025-01) has BOTH a finalized record and a provisional record; when the
    // full window later lands in 2025-12, ONLY the provisional slice in 2025-01 is stripped.
    let mut acc1 = CdrHistoryAccumulator::new_with_records(
        out_dir.clone(),
        "demo".to_owned(),
        vec![
            ScheduledRecord {
                record: 0,
                suffix: "2025-01".to_owned(),
                write_at_tick: colm_hist::schedule::tick_seconds(2025, 1, 1800).unwrap(),
                label_minutes: 1030,
                natural_boundary: true,
            },
            ScheduledRecord {
                record: 1,
                suffix: "2025-01".to_owned(),
                write_at_tick: colm_hist::schedule::tick_seconds(2025, 2, 1800).unwrap(),
                label_minutes: 2470,
                natural_boundary: false,
            },
        ],
        [0, 1, 2, 3, 4, 5],
        false,
        None,
    );
    let e_fin = make_erw(1.0e-7);
    acc1.push_snapshots(
        colm_core::CalendarTime {
            year: 2025,
            julian_day: 1,
            seconds: 1800,
        },
        1800.0,
        false,
        &[CdrPatchHistorySnapshot {
            soil_dz_m: dz,
            erw: Some(&e_fin),
            material_step: None,
        }],
        None,
    )
    .unwrap()
    .unwrap();
    let e_mid = make_erw(2.0e-7);
    acc1.push_snapshots(
        colm_core::CalendarTime {
            year: 2025,
            julian_day: 2,
            seconds: 1800,
        },
        1800.0,
        false,
        &[CdrPatchHistorySnapshot {
            soil_dz_m: dz,
            erw: Some(&e_mid),
            material_step: None,
        }],
        None,
    )
    .unwrap()
    .unwrap();
    write_cdr_hist_window(&win_sidecar, acc1.snapshot_window().as_ref(), None).unwrap();

    // Resume into next file suffix (2025-12) completing the yearly record.
    let mut acc2 = CdrHistoryAccumulator::new_with_records(
        out_dir.clone(),
        "demo".to_owned(),
        vec![ScheduledRecord {
            record: 0,
            suffix: "2025-12".to_owned(),
            write_at_tick: colm_hist::schedule::tick_seconds(2025, 35, 3600).unwrap(),
            label_minutes: 50000,
            natural_boundary: true,
        }],
        [0, 1, 2, 3, 4, 5],
        false,
        None,
    );
    acc2.restore_window(read_cdr_hist_window(&win_sidecar).unwrap().unwrap())
        .unwrap();
    let e_end = make_erw(4.0e-7);
    acc2.push_snapshots(
        colm_core::CalendarTime {
            year: 2025,
            julian_day: 35,
            seconds: 3600,
        },
        1800.0,
        false,
        &[CdrPatchHistorySnapshot {
            soil_dz_m: dz,
            erw: Some(&e_end),
            material_step: None,
        }],
        None,
    )
    .unwrap()
    .unwrap();

    let p_jan = cdr_history_path(&out_dir, "demo", "2025-01");
    let p_dec = cdr_history_path(&out_dir, "demo", "2025-12");
    assert!(p_jan.is_file());
    assert!(p_dec.is_file());

    let nc_jan = netcdf::open(&p_jan).unwrap();
    let t_jan = nc_jan
        .variable("time")
        .unwrap()
        .get_values::<i32, _>(..)
        .unwrap();
    assert_eq!(
        t_jan,
        vec![1030],
        "provisional slice 2470 must be stripped from 2025-01"
    );
    drop(nc_jan);

    // Case B: If the prior file only held a single provisional slice, that file must be deleted.
    let mut acc3 = CdrHistoryAccumulator::new_with_records(
        out_dir.clone(),
        "solo".to_owned(),
        vec![ScheduledRecord {
            record: 0,
            suffix: "2025-02".to_owned(),
            write_at_tick: colm_hist::schedule::tick_seconds(2025, 40, 1800).unwrap(),
            label_minutes: 60000,
            natural_boundary: false,
        }],
        [0, 1, 2, 3, 4, 5],
        false,
        None,
    );
    acc3.push_snapshots(
        colm_core::CalendarTime {
            year: 2025,
            julian_day: 40,
            seconds: 1800,
        },
        1800.0,
        false,
        &[CdrPatchHistorySnapshot {
            soil_dz_m: dz,
            erw: Some(&e_mid),
            material_step: None,
        }],
        None,
    )
    .unwrap()
    .unwrap();
    write_cdr_hist_window(&win_sidecar, acc3.snapshot_window().as_ref(), None).unwrap();

    let mut acc4 = CdrHistoryAccumulator::new_with_records(
        out_dir.clone(),
        "solo".to_owned(),
        vec![ScheduledRecord {
            record: 0,
            suffix: "2025-12".to_owned(),
            write_at_tick: colm_hist::schedule::tick_seconds(2025, 365, 86400).unwrap(),
            label_minutes: 525600,
            natural_boundary: true,
        }],
        [0, 1, 2, 3, 4, 5],
        false,
        None,
    );
    acc4.restore_window(read_cdr_hist_window(&win_sidecar).unwrap().unwrap())
        .unwrap();
    acc4.push_snapshots(
        colm_core::CalendarTime {
            year: 2025,
            julian_day: 365,
            seconds: 86400,
        },
        1800.0,
        false,
        &[CdrPatchHistorySnapshot {
            soil_dz_m: dz,
            erw: Some(&e_end),
            material_step: None,
        }],
        None,
    )
    .unwrap()
    .unwrap();

    assert!(
        !cdr_history_path(&out_dir, "solo", "2025-02").exists(),
        "single-record provisional file 2025-02 must be removed when superseded by 2025-12"
    );
    let nc_solo_dec = netcdf::open(cdr_history_path(&out_dir, "solo", "2025-12")).unwrap();
    let intervals = nc_solo_dec
        .variable("CDR_INTERVAL_SECONDS")
        .unwrap()
        .get_values::<f64, _>(..)
        .unwrap();
    assert_eq!(intervals, vec![3600.0]);
    let diss = nc_solo_dec
        .variable("CDR_DISS_RATE")
        .unwrap()
        .get_values::<f64, _>(..)
        .unwrap();
    assert!((diss[0] - 3.0e-7).abs() < 1.0e-15);

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn cdr_restart_rejects_v1_sidecar_without_metadata() {
    use crate::cdr_io::read_cdr_restart;

    let tmp_dir = std::env::temp_dir().join(format!("colm_cdr_v1_reject_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let v1_path = tmp_dir.join("legacy_v1_cdr_restart.nc");
    {
        let mut f = netcdf::create(&v1_path).unwrap();
        f.add_attribute("cdr_restart_schema_version", 1_i32)
            .unwrap();
        f.add_variable::<i32>("has_land", &[])
            .unwrap()
            .put_values(&[1_i32], ..)
            .unwrap();
        f.add_variable::<i32>("has_river", &[])
            .unwrap()
            .put_values(&[0_i32], ..)
            .unwrap();
    }
    let err = read_cdr_restart(&v1_path).unwrap_err();
    assert!(
        format!("{err:#}").contains("schema version 1"),
        "expected v1 schema rejection, got: {err:#}"
    );
    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn regional_application_map_handles_dateline_crossing_grids() {
    use crate::cdr_data::SpatialApplicationMapReader;

    let tmp_dir = std::env::temp_dir().join(format!("colm_app_dateline_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();

    // Case 1: non-monotonic seam across +180 / -180: [170, 175, 180, -175, -170]
    let p1 = tmp_dir.join("seam.nc");
    {
        let mut f = netcdf::create(&p1).unwrap();
        f.add_dimension("lat", 2).unwrap();
        f.add_dimension("lon", 5).unwrap();
        f.add_variable::<f64>("lat", &["lat"])
            .unwrap()
            .put_values(&[-18.0, -17.0], ..)
            .unwrap();
        f.add_variable::<f64>("lon", &["lon"])
            .unwrap()
            .put_values(&[170.0, 175.0, 180.0, -175.0, -170.0], ..)
            .unwrap();
        f.add_variable::<f64>("rate_t_ha", &["lat", "lon"])
            .unwrap()
            .put_values(&[40.0; 10], ..)
            .unwrap();
    }
    let r1 = SpatialApplicationMapReader::open(&p1).unwrap();
    assert_eq!(
        r1.sample_rate_t_ha(-179.0, -17.5),
        40.0,
        "inside Fiji/dateline cell at 180 deg"
    );
    assert_eq!(r1.sample_rate_t_ha(178.0, -17.5), 40.0);
    assert_eq!(
        r1.sample_rate_t_ha(0.0, -17.5),
        0.0,
        "prime meridian must be outside"
    );

    // Case 2: unwrapped Pacific grid [-190, -185, -180, -175, -170]
    let p2 = tmp_dir.join("unwrapped.nc");
    {
        let mut f = netcdf::create(&p2).unwrap();
        f.add_dimension("lat", 2).unwrap();
        f.add_dimension("lon", 5).unwrap();
        f.add_variable::<f64>("lat", &["lat"])
            .unwrap()
            .put_values(&[-18.0, -17.0], ..)
            .unwrap();
        f.add_variable::<f64>("lon", &["lon"])
            .unwrap()
            .put_values(&[-190.0, -185.0, -180.0, -175.0, -170.0], ..)
            .unwrap();
        f.add_variable::<f64>("rate_t_ha", &["lat", "lon"])
            .unwrap()
            .put_values(&[30.0; 10], ..)
            .unwrap();
    }
    let r2 = SpatialApplicationMapReader::open(&p2).unwrap();
    assert_eq!(
        r2.sample_rate_t_ha(175.0, -17.5),
        30.0,
        "175E == -185 must hit regional grid"
    );
    assert_eq!(r2.sample_rate_t_ha(0.0, -17.5), 0.0);

    // Case 3: edge crossing dateline [170, 175, 180] queried at -179.5
    let p3 = tmp_dir.join("edge_dl.nc");
    {
        let mut f = netcdf::create(&p3).unwrap();
        f.add_dimension("lat", 2).unwrap();
        f.add_dimension("lon", 3).unwrap();
        f.add_variable::<f64>("lat", &["lat"])
            .unwrap()
            .put_values(&[-18.0, -17.0], ..)
            .unwrap();
        f.add_variable::<f64>("lon", &["lon"])
            .unwrap()
            .put_values(&[170.0, 175.0, 180.0], ..)
            .unwrap();
        f.add_variable::<f64>("rate_t_ha", &["lat", "lon"])
            .unwrap()
            .put_values(&[25.0; 6], ..)
            .unwrap();
    }
    let r3 = SpatialApplicationMapReader::open(&p3).unwrap();
    assert_eq!(r3.sample_rate_t_ha(-179.5, -17.5), 25.0);
    assert_eq!(r3.sample_rate_t_ha(160.0, -17.5), 0.0);

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn cdr_history_rollback_to_earlier_checkpoint_removes_orphaned_later_slices_across_files() {
    use crate::cdr_io::{cdr_history_path, CdrHistoryAccumulator, CdrPatchHistorySnapshot};
    use colm_core::cdr::{
        BgcCdrDiagnostics, ErwLayerState, ErwPatchState, ErwStepFluxes, PsdBinState,
    };
    use colm_hist::schedule::ScheduledRecord;

    let tmp_dir = std::env::temp_dir().join(format!("colm_cdr_rollback_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let out_dir = tmp_dir.join("history");
    std::fs::create_dir_all(&out_dir).unwrap();
    let dz = [0.1; SOIL_LAYERS];
    let erw = ErwPatchState {
        layers: (0..SOIL_LAYERS)
            .map(|_| ErwLayerState {
                soil_ph_pw: 6.2,
                soil_ph_lab: 6.0,
                pco2_atm: 0.004,
                cec_molc_m2: 10.0,
                appelo_alpha: 3.4,
                exch_ca_molc_m2: 5.0,
                exch_mg_molc_m2: 1.5,
                exch_nak_molc_m2: 0.5,
                exch_al_molc_m2: 0.1,
                exch_h_molc_m2: 2.9,
                soil_sic_mol_m2: 0.0,
                soil_amsi_mol_m2: 0.0,
                beerling_ta_offset_mol_l: 0.0,
                bins: vec![PsdBinState::default()],
            })
            .collect(),
        applied_rock_cum_kg_m2: 4.0,
        dissolved_rock_cum_kg_m2: 0.1,
        cdr_soil_cum_mol_m2: 0.2,
        baseline_soil_ph_pw: [6.0; SOIL_LAYERS],
        baseline_divalent_mol_l: [1.0e-3; SOIL_LAYERS],
        baseline_aq_conc_mol_l: [0.0; 6],
        last_bgc_diag: BgcCdrDiagnostics::new(SOIL_LAYERS),
        last_fluxes: ErwStepFluxes {
            dissolution_kg_m2_s: 1.0e-7,
            cdr_soil_mol_m2_s: 2.0e-7,
            ..ErwStepFluxes::default()
        },
    };
    let patch_snap = [CdrPatchHistorySnapshot {
        soil_dz_m: dz,
        erw: Some(&erw),
        material_step: None,
    }];

    // Pre-existing timeline: checkpointed finalized record ending at 1030 min, plus orphaned
    // post-checkpoint records at 1060 min (same file) and 1120 min (2025-02 file) from an
    // interrupted later run that never saved a new checkpoint.
    let mut prior = CdrHistoryAccumulator::new_with_records(
        out_dir.clone(),
        "demo".to_owned(),
        vec![
            ScheduledRecord {
                record: 0,
                suffix: "2025-01".to_owned(),
                write_at_tick: colm_hist::schedule::tick_seconds(2025, 1, 1800).unwrap(),
                label_minutes: 1030,
                natural_boundary: true,
            },
            ScheduledRecord {
                record: 1,
                suffix: "2025-01".to_owned(),
                write_at_tick: colm_hist::schedule::tick_seconds(2025, 1, 3600).unwrap(),
                label_minutes: 1060,
                natural_boundary: true,
            },
            ScheduledRecord {
                record: 2,
                suffix: "2025-02".to_owned(),
                write_at_tick: colm_hist::schedule::tick_seconds(2025, 1, 7200).unwrap(),
                label_minutes: 1120,
                natural_boundary: false,
            },
        ],
        [0, 1, 2, 3, 4, 5],
        false,
        None,
    );
    prior
        .push_snapshots(
            colm_core::CalendarTime {
                year: 2025,
                julian_day: 1,
                seconds: 1800,
            },
            1800.0,
            false,
            &patch_snap,
            None,
        )
        .unwrap()
        .unwrap();
    prior
        .push_snapshots(
            colm_core::CalendarTime {
                year: 2025,
                julian_day: 1,
                seconds: 3600,
            },
            1800.0,
            false,
            &patch_snap,
            None,
        )
        .unwrap()
        .unwrap();
    prior
        .push_snapshots(
            colm_core::CalendarTime {
                year: 2025,
                julian_day: 1,
                seconds: 7200,
            },
            1800.0,
            false,
            &patch_snap,
            None,
        )
        .unwrap()
        .unwrap();

    // User rolls back to checkpoint at 1030 min (no provisional_record stored in that checkpoint!)
    // and reruns window (1030, 1060] -> 30 min = 1800 s ending at label 1060.
    let mut resumed = CdrHistoryAccumulator::new_with_records(
        out_dir.clone(),
        "demo".to_owned(),
        vec![ScheduledRecord {
            record: 0,
            suffix: "2025-01".to_owned(),
            write_at_tick: colm_hist::schedule::tick_seconds(2025, 1, 3600).unwrap(),
            label_minutes: 1060,
            natural_boundary: true,
        }],
        [0, 1, 2, 3, 4, 5],
        false,
        None,
    );
    resumed
        .push_snapshots(
            colm_core::CalendarTime {
                year: 2025,
                julian_day: 1,
                seconds: 3600,
            },
            1800.0,
            false,
            &patch_snap,
            None,
        )
        .unwrap()
        .unwrap();

    let p_jan = cdr_history_path(&out_dir, "demo", "2025-01");
    let p_feb = cdr_history_path(&out_dir, "demo", "2025-02");
    assert!(p_jan.is_file());
    assert!(
        !p_feb.exists(),
        "orphaned post-checkpoint file 2025-02 must be removed on rollback rerun"
    );
    let nc = netcdf::open(&p_jan).unwrap();
    let times = nc
        .variable("time")
        .unwrap()
        .get_values::<i32, _>(..)
        .unwrap();
    assert_eq!(times, vec![1030, 1060]);
    let intervals = nc
        .variable("CDR_INTERVAL_SECONDS")
        .unwrap()
        .get_values::<f64, _>(..)
        .unwrap();
    assert_eq!(intervals, vec![1800.0, 1800.0]);

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn cdr_history_switching_daily_to_monthly_preserves_completed_daily_record_and_atomic_write_keeps_history_on_error(
) {
    use crate::cdr_io::{cdr_history_path, CdrHistoryAccumulator, CdrPatchHistorySnapshot};
    use colm_core::cdr::{
        BgcCdrDiagnostics, ErwLayerState, ErwPatchState, ErwStepFluxes, PsdBinState,
    };
    use colm_core::CalendarTime;
    use colm_hist::schedule::{tick_seconds, ScheduledRecord};

    let tmp_dir = std::env::temp_dir().join(format!("colm_cdr_freq_swap_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let out_dir = tmp_dir.join("history");
    std::fs::create_dir_all(&out_dir).unwrap();
    let dz = [0.1; SOIL_LAYERS];
    let erw = ErwPatchState {
        layers: (0..SOIL_LAYERS)
            .map(|_| ErwLayerState {
                soil_ph_pw: 6.2,
                soil_ph_lab: 6.0,
                pco2_atm: 0.004,
                cec_molc_m2: 10.0,
                appelo_alpha: 3.4,
                exch_ca_molc_m2: 5.0,
                exch_mg_molc_m2: 1.5,
                exch_nak_molc_m2: 0.5,
                exch_al_molc_m2: 0.1,
                exch_h_molc_m2: 2.9,
                soil_sic_mol_m2: 0.0,
                soil_amsi_mol_m2: 0.0,
                beerling_ta_offset_mol_l: 0.0,
                bins: vec![PsdBinState::default()],
            })
            .collect(),
        applied_rock_cum_kg_m2: 4.0,
        dissolved_rock_cum_kg_m2: 0.1,
        cdr_soil_cum_mol_m2: 0.2,
        baseline_soil_ph_pw: [6.0; SOIL_LAYERS],
        baseline_divalent_mol_l: [1.0e-3; SOIL_LAYERS],
        baseline_aq_conc_mol_l: [0.0; 6],
        last_bgc_diag: BgcCdrDiagnostics::new(SOIL_LAYERS),
        last_fluxes: ErwStepFluxes {
            dissolution_kg_m2_s: 1.0e-7,
            cdr_soil_mol_m2_s: 2.0e-7,
            ..ErwStepFluxes::default()
        },
    };
    let snap = [CdrPatchHistorySnapshot {
        soil_dz_m: dz,
        erw: Some(&erw),
        material_step: None,
    }];

    // Segment 1: DAILY frequency writes Day 1 [Jan 1 00:00, Jan 2 00:00], whose shifted display
    // label is Jan 1 12:00 (minutes = end_tick/60 - 720).
    let t_day1_end = tick_seconds(2025, 2, 0).unwrap();
    let t_month_end = tick_seconds(2025, 32, 0).unwrap();
    let mut daily_acc = CdrHistoryAccumulator::new_with_records(
        out_dir.clone(),
        "demo".to_owned(),
        vec![ScheduledRecord {
            record: 0,
            suffix: "2025-01".to_owned(),
            write_at_tick: t_day1_end,
            label_minutes: t_day1_end / 60 - 720,
            natural_boundary: true,
        }],
        [0, 1, 2, 3, 4, 5],
        false,
        None,
    )
    .with_patch_coordinates(vec![(-88.2, 40.0)]);
    daily_acc
        .push_snapshots(
            CalendarTime {
                year: 2025,
                julian_day: 2,
                seconds: 0,
            },
            86_400.0,
            false,
            &snap,
            None,
        )
        .unwrap()
        .unwrap();

    // Segment 2: resume from Jan 2 00:00 with MONTHLY frequency ending Feb 1 00:00 (2_592_000 s).
    // MONTHLY shifts label by -21600 min (-15 days -> Jan 17), while true bounds are [Jan 2, Feb 1].
    let mut monthly_acc = CdrHistoryAccumulator::new_with_records(
        out_dir.clone(),
        "demo".to_owned(),
        vec![ScheduledRecord {
            record: 0,
            suffix: "2025-01".to_owned(),
            write_at_tick: t_month_end,
            label_minutes: t_month_end / 60 - 21_600,
            natural_boundary: true,
        }],
        [0, 1, 2, 3, 4, 5],
        false,
        None,
    )
    .with_patch_coordinates(vec![(-88.2, 40.0)]);
    monthly_acc
        .push_snapshots(
            CalendarTime {
                year: 2025,
                julian_day: 32,
                seconds: 0,
            },
            2_592_000.0,
            false,
            &snap,
            None,
        )
        .unwrap()
        .unwrap();

    let p_jan = cdr_history_path(&out_dir, "demo", "2025-01");
    let nc = netcdf::open(&p_jan).unwrap();
    let starts = nc
        .variable("CDR_WINDOW_START_SECONDS")
        .unwrap()
        .get_values::<f64, _>(..)
        .unwrap();
    let ends = nc
        .variable("CDR_WINDOW_END_SECONDS")
        .unwrap()
        .get_values::<f64, _>(..)
        .unwrap();
    assert_eq!(starts.len(), 2, "Day 1 daily record must NOT be deleted");
    assert_eq!(
        ends,
        vec![t_day1_end as f64, t_month_end as f64],
        "true interval end bounds must preserve both DAILY and MONTHLY records cleanly"
    );
    drop(nc);

    // Part B: Failing write on a later target file (replacing 2025-02.nc with a non-empty dir so
    // atomic rename fails) must NOT delete or mutate pre-existing records in 2025-01.nc!
    let p_feb = cdr_history_path(&out_dir, "demo", "2025-02");
    std::fs::create_dir_all(p_feb.join("blocker")).unwrap();
    std::fs::write(p_feb.join("blocker/keep"), b"x").unwrap();
    let mut fail_acc = CdrHistoryAccumulator::new_with_records(
        out_dir.clone(),
        "demo".to_owned(),
        vec![ScheduledRecord {
            record: 0,
            suffix: "2025-02".to_owned(),
            write_at_tick: t_month_end + 86_400,
            label_minutes: t_month_end / 60 - 21_600, // Note: elapsed covers Jan 2..Feb 2 so Jan 31 would overlap
            natural_boundary: true,
        }],
        [0, 1, 2, 3, 4, 5],
        false,
        None,
    );
    let err = fail_acc
        .push_snapshots(
            CalendarTime {
                year: 2025,
                julian_day: 33,
                seconds: 0,
            },
            (t_month_end - t_day1_end + 86_400) as f64,
            false,
            &snap,
            None,
        )
        .unwrap_err();
    assert!(!err.to_string().is_empty());
    let nc_after = netcdf::open(&p_jan).unwrap();
    assert_eq!(
        nc_after.variable("CDR_WINDOW_END_SECONDS").unwrap().len(),
        2,
        "pre-existing 2025-01 records must stay untouched when writing 2025-02 fails"
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[test]
fn cdr_history_soil_only_overwrite_and_append_clears_stale_river_fluxes_with_fill() {
    use crate::cdr_io::{cdr_history_path, CdrHistoryAccumulator, CdrPatchHistorySnapshot};
    use colm_core::cdr::{
        BgcCdrDiagnostics, ErwLayerState, ErwPatchState, ErwStepFluxes, PsdBinState, RiverCdrState,
    };
    use colm_core::CalendarTime;
    use colm_hist::schedule::{tick_seconds, ScheduledRecord};

    let dir = std::env::temp_dir().join(format!("colm_cdr_hist_noriv_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let t1_tick = tick_seconds(2020, 2, 0).unwrap();
    let t2_tick = tick_seconds(2020, 3, 0).unwrap();
    let t3_tick = tick_seconds(2020, 4, 0).unwrap();
    let t1 = CalendarTime {
        year: 2020,
        julian_day: 2,
        seconds: 0,
    };
    let t2 = CalendarTime {
        year: 2020,
        julian_day: 3,
        seconds: 0,
    };
    let t3 = CalendarTime {
        year: 2020,
        julian_day: 4,
        seconds: 0,
    };
    let records = vec![
        ScheduledRecord {
            record: 0,
            suffix: "2020-01".to_owned(),
            write_at_tick: t1_tick,
            label_minutes: t1_tick / 60 - 720,
            natural_boundary: true,
        },
        ScheduledRecord {
            record: 1,
            suffix: "2020-01".to_owned(),
            write_at_tick: t2_tick,
            label_minutes: t2_tick / 60 - 720,
            natural_boundary: true,
        },
        ScheduledRecord {
            record: 2,
            suffix: "2020-01".to_owned(),
            write_at_tick: t3_tick,
            label_minutes: t3_tick / 60 - 720,
            natural_boundary: true,
        },
    ];
    let dz = [0.1; SOIL_LAYERS];
    let erw = ErwPatchState {
        layers: (0..SOIL_LAYERS)
            .map(|_| ErwLayerState {
                soil_ph_pw: 6.2,
                soil_ph_lab: 6.0,
                pco2_atm: 0.004,
                cec_molc_m2: 10.0,
                appelo_alpha: 3.4,
                exch_ca_molc_m2: 5.0,
                exch_mg_molc_m2: 1.5,
                exch_nak_molc_m2: 0.5,
                exch_al_molc_m2: 0.1,
                exch_h_molc_m2: 2.9,
                soil_sic_mol_m2: 0.0,
                soil_amsi_mol_m2: 0.0,
                beerling_ta_offset_mol_l: 0.0,
                bins: vec![PsdBinState::default()],
            })
            .collect(),
        applied_rock_cum_kg_m2: 5.0,
        dissolved_rock_cum_kg_m2: 0.2,
        cdr_soil_cum_mol_m2: 0.3,
        baseline_soil_ph_pw: [6.0; SOIL_LAYERS],
        baseline_divalent_mol_l: [1.0e-3; SOIL_LAYERS],
        baseline_aq_conc_mol_l: [0.0; 6],
        last_bgc_diag: BgcCdrDiagnostics::new(SOIL_LAYERS),
        last_fluxes: ErwStepFluxes {
            dissolution_kg_m2_s: 1.0e-7,
            cdr_soil_mol_m2_s: 2.0e-7,
            ..ErwStepFluxes::default()
        },
    };
    let snap = [CdrPatchHistorySnapshot {
        soil_dz_m: dz,
        erw: Some(&erw),
        material_step: None,
    }];
    let riv0 = RiverCdrState::new(2);
    let mut riv1 = RiverCdrState::new(2);
    riv1.degas_cum_mol_c = 10.0;
    riv1.precip_cum_mol_c = 5.0;
    riv1.ocean_export_ta_cum_molc = 80.0;
    riv1.ocean_cdr_cum_mol_c = 60.0;
    riv1.last_ph = vec![7.8, 7.9];
    riv1.last_omega_calcite = vec![1.5, 1.6];
    let mut riv2 = riv1.clone();
    riv2.degas_cum_mol_c = 25.0;
    riv2.precip_cum_mol_c = 12.0;
    riv2.ocean_export_ta_cum_molc = 160.0;
    riv2.ocean_cdr_cum_mol_c = 120.0;
    riv2.last_ph = vec![8.0, 8.1];
    riv2.last_omega_calcite = vec![1.7, 1.8];

    // 1. Initial coupled land+river run writes slot 0 and slot 1 with non-zero river fluxes.
    let mut acc_riv = CdrHistoryAccumulator::new_with_records(
        dir.clone(),
        "demo".to_owned(),
        records.clone(),
        [0, 1, 2, 3, 4, 5],
        false,
        Some(&riv0),
    );
    acc_riv
        .push_snapshots(t1, 86_400.0, false, &snap, Some(&riv1))
        .unwrap()
        .unwrap();
    acc_riv
        .push_snapshots(t2, 86_400.0, false, &snap, Some(&riv2))
        .unwrap()
        .unwrap();

    // 2. Soil-only resume (river = None) overwrites slot 1 (via overwrite_slot=Some(1)) and appends slot 2.
    let mut acc_soil = CdrHistoryAccumulator::new_with_records(
        dir.clone(),
        "demo".to_owned(),
        records[1..].to_vec(),
        [0, 1, 2, 3, 4, 5],
        false,
        None,
    );
    acc_soil
        .push_snapshots(t2, 86_400.0, false, &snap, None)
        .unwrap()
        .unwrap();
    acc_soil
        .push_snapshots(t3, 86_400.0, false, &snap, None)
        .unwrap()
        .unwrap();

    let nc = netcdf::open(cdr_history_path(&dir, "demo", "2020-01")).unwrap();
    for var_name in [
        "CDR_RIV_DEGAS_CO2",
        "CDR_RIV_CACO3_PRECIP",
        "CDR_OCEAN_EXPORT_TA",
        "CDR_OCEAN_NET_CDR",
    ] {
        let vals = nc
            .variable(var_name)
            .unwrap()
            .get_values::<f64, _>(..)
            .unwrap();
        assert_eq!(vals.len(), 3);
        assert!(
            vals[0] != colm_core::MISSING && vals[0] > 0.0,
            "{var_name}[0] must keep day 1 river flux"
        );
        assert_eq!(
            vals[1],
            colm_core::MISSING,
            "{var_name}[1] must be filled with MISSING after soil-only overwrite"
        );
        assert_eq!(
            vals[2],
            colm_core::MISSING,
            "{var_name}[2] must be filled with MISSING on soil-only append"
        );
    }
    for var_name in ["CDR_RIV_PH", "CDR_RIV_OMEGA_CAL"] {
        let vals = nc
            .variable(var_name)
            .unwrap()
            .get_values::<f64, _>(..)
            .unwrap();
        assert_eq!(vals.len(), 6);
        assert!(vals[0..2].iter().all(|&v| v != colm_core::MISSING));
        assert!(
            vals[2..6].iter().all(|&v| v == colm_core::MISSING),
            "{var_name} slots 1 & 2 must be filled with MISSING, got {vals:?}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cdr_restore_window_clears_stale_river_state_when_resuming_without_river_cdr() {
    use crate::cdr_io::{cdr_history_path, CdrHistoryAccumulator, CdrPatchHistorySnapshot};
    use colm_core::cdr::{
        BgcCdrDiagnostics, ErwLayerState, ErwPatchState, ErwStepFluxes, PsdBinState, RiverCdrState,
    };
    use colm_core::CalendarTime;
    use colm_hist::schedule::{tick_seconds, ScheduledRecord};

    let dir = std::env::temp_dir().join(format!("colm_cdr_restore_noriv_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let t_half_end = CalendarTime {
        year: 2020,
        julian_day: 1,
        seconds: 43_200,
    };
    let t_full_tick = tick_seconds(2020, 2, 0).unwrap();
    let t_full_end = CalendarTime {
        year: 2020,
        julian_day: 2,
        seconds: 0,
    };
    let records = vec![ScheduledRecord {
        record: 0,
        suffix: "2020-01".to_owned(),
        write_at_tick: t_full_tick,
        label_minutes: t_full_tick / 60 - 720,
        natural_boundary: true,
    }];
    let erw = ErwPatchState {
        layers: (0..SOIL_LAYERS)
            .map(|_| ErwLayerState {
                soil_ph_pw: 6.2,
                soil_ph_lab: 6.0,
                pco2_atm: 0.004,
                cec_molc_m2: 10.0,
                appelo_alpha: 3.4,
                exch_ca_molc_m2: 5.0,
                exch_mg_molc_m2: 1.5,
                exch_nak_molc_m2: 0.5,
                exch_al_molc_m2: 0.1,
                exch_h_molc_m2: 2.9,
                soil_sic_mol_m2: 0.0,
                soil_amsi_mol_m2: 0.0,
                beerling_ta_offset_mol_l: 0.0,
                bins: vec![PsdBinState::default()],
            })
            .collect(),
        applied_rock_cum_kg_m2: 5.0,
        dissolved_rock_cum_kg_m2: 0.2,
        cdr_soil_cum_mol_m2: 0.3,
        baseline_soil_ph_pw: [6.0; SOIL_LAYERS],
        baseline_divalent_mol_l: [1.0e-3; SOIL_LAYERS],
        baseline_aq_conc_mol_l: [0.0; 6],
        last_bgc_diag: BgcCdrDiagnostics::new(SOIL_LAYERS),
        last_fluxes: ErwStepFluxes {
            dissolution_kg_m2_s: 1.0e-7,
            cdr_soil_mol_m2_s: 2.0e-7,
            ..ErwStepFluxes::default()
        },
    };
    let snap = [CdrPatchHistorySnapshot {
        soil_dz_m: [0.1; SOIL_LAYERS],
        erw: Some(&erw),
        material_step: None,
    }];
    let riv0 = RiverCdrState::new(2);
    let mut riv_mid = RiverCdrState::new(2);
    riv_mid.degas_cum_mol_c = 15.0;
    riv_mid.ocean_export_ta_cum_molc = 90.0;
    riv_mid.ocean_cdr_cum_mol_c = 70.0;
    riv_mid.last_ph = vec![7.8, 7.9];
    riv_mid.last_omega_calcite = vec![1.5, 1.6];

    // Segment 1: open window with river CDR enabled, interrupted mid-window.
    let mut acc1 = CdrHistoryAccumulator::new_with_records(
        dir.clone(),
        "demo".to_owned(),
        records.clone(),
        [0, 1, 2, 3, 4, 5],
        false,
        Some(&riv0),
    );
    acc1.push_snapshots(t_half_end, 43_200.0, false, &snap, Some(&riv_mid))
        .unwrap();
    let open_snap = acc1
        .snapshot_window()
        .expect("mid-window snapshot must exist");
    assert_eq!(open_snap.riv_steps, 1);

    // Segment 2a: resuming mid-window (`riv_steps == 1`) with river CDR disabled MUST fail rather
    //             than silently discarding already-recorded river fluxes.
    let mut acc_mid = CdrHistoryAccumulator::new_with_records(
        dir.clone(),
        "demo".to_owned(),
        records.clone(),
        [0, 1, 2, 3, 4, 5],
        false,
        None,
    );
    let mid_err = acc_mid.restore_window(open_snap.clone()).unwrap_err();
    assert!(
        format!("{mid_err:#}").contains("mid-history-window"),
        "expected mid-window rejection, got: {mid_err:#}"
    );

    // Segment 2b: at a clean window boundary (`riv_steps == 0`), residual river baseline/cell
    //             fields in the snapshot are cleared safely and output omits river variables.
    let mut boundary_snap = open_snap;
    boundary_snap.riv_steps = 0;
    let mut acc2 = CdrHistoryAccumulator::new_with_records(
        dir.clone(),
        "demo".to_owned(),
        records,
        [0, 1, 2, 3, 4, 5],
        false,
        None,
    );
    acc2.restore_window(boundary_snap).unwrap();
    let written = acc2
        .push_snapshots(t_full_end, 43_200.0, false, &snap, None)
        .unwrap()
        .expect("end of window must flush history file");

    let nc = netcdf::open(cdr_history_path(&dir, "demo", "2020-01")).unwrap();
    assert_eq!(written, cdr_history_path(&dir, "demo", "2020-01"));
    for stale_riv in [
        "CDR_RIV_DEGAS_CO2",
        "CDR_RIV_CACO3_PRECIP",
        "CDR_OCEAN_EXPORT_TA",
        "CDR_OCEAN_NET_CDR",
        "CDR_RIV_PH",
        "CDR_RIV_OMEGA_CAL",
    ] {
        assert!(
            nc.variable(stale_riv).is_none(),
            "resuming with river CDR disabled must not emit {stale_riv}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}
