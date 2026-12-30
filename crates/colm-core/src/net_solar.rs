//! Broadband surface shortwave fluxes from MOD_NetSolar.F90.
//!
//! This is the common non-SNICAR path. SNICAR layer absorption remains a separate
//! kernel because its optical state is not part of the broadband restart state.

use anyhow::{ensure, Result};
use colm_numeric::Contract;

use crate::{ColdStartRadiation, MISSING};

const BANDS: usize = 2;
const RADIATION_TYPES: usize = 2;

/// Direct and diffuse visible/near-infrared forcing in W m-2.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShortwaveForcing {
    pub direct_visible_w_m2: f64,
    pub direct_near_infrared_w_m2: f64,
    pub diffuse_visible_w_m2: f64,
    pub diffuse_near_infrared_w_m2: f64,
}

impl ShortwaveForcing {
    pub(crate) fn total(self) -> f64 {
        self.direct_visible_w_m2
            + self.direct_near_infrared_w_m2
            + self.diffuse_visible_w_m2
            + self.diffuse_near_infrared_w_m2
    }
}

/// Timestep metadata consumed by the local-noon output branch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NetSolarInput {
    pub patch_type: i32,
    pub forcing: ShortwaveForcing,
    pub leaf_area_index: f64,
    pub stem_area_index: f64,
    pub snow_fraction: f64,
    pub greenwich_time: bool,
    pub seconds_of_day: i32,
    pub time_step_seconds: i32,
    pub longitude_radians: f64,
}

/// Local-noon radiation diagnostics. CoLM writes MISSING away from local noon.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalNoonShortwave {
    pub direct_visible_w_m2: f64,
    pub diffuse_visible_w_m2: f64,
    pub direct_near_infrared_w_m2: f64,
    pub diffuse_near_infrared_w_m2: f64,
    pub reflected_direct_visible_w_m2: f64,
    pub reflected_diffuse_visible_w_m2: f64,
    pub reflected_direct_near_infrared_w_m2: f64,
    pub reflected_diffuse_near_infrared_w_m2: f64,
}

/// Broadband diagnostics produced by one netsolar call.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NetSolarFluxes {
    pub par_sunlit_w_m2: f64,
    pub par_shaded_w_m2: f64,
    pub sunlit_absorbed_w_m2: f64,
    pub shaded_absorbed_w_m2: f64,
    pub ground_absorbed_w_m2: f64,
    pub soil_absorbed_w_m2: f64,
    pub snow_absorbed_w_m2: f64,
    pub reflected_w_m2: f64,
    pub direct_visible_w_m2: f64,
    pub diffuse_visible_w_m2: f64,
    pub direct_near_infrared_w_m2: f64,
    pub diffuse_near_infrared_w_m2: f64,
    pub reflected_direct_visible_w_m2: f64,
    pub reflected_diffuse_visible_w_m2: f64,
    pub reflected_direct_near_infrared_w_m2: f64,
    pub reflected_diffuse_near_infrared_w_m2: f64,
    pub local_noon: LocalNoonShortwave,
}

/// Port of MOD_NetSolar.F90:netsolar excluding its SNICAR-only layer branch.
///
/// Radiation is updated in place when CoLM's soil/snow balance correction rescales
/// its absorption coefficients. The stored coefficients are then ready for the next step.
pub fn net_solar(
    input: NetSolarInput,
    radiation: &mut ColdStartRadiation,
) -> Result<NetSolarFluxes> {
    validate(input, radiation)?;
    if input.leaf_area_index + input.stem_area_index <= 1.0e-6 {
        radiation.sunlit_absorption = [[0.0; RADIATION_TYPES]; BANDS];
        radiation.shaded_absorption = [[0.0; RADIATION_TYPES]; BANDS];
    }

    let forcing = input.forcing;
    let mut par_sunlit_w_m2 = 0.0;
    let mut par_shaded_w_m2 = 0.0;
    let mut sunlit_absorbed_w_m2 = 0.0;
    let mut shaded_absorbed_w_m2 = 0.0;
    let mut ground_absorbed_w_m2 = 0.0;
    let mut soil_absorbed_w_m2 = 0.0;
    let mut snow_absorbed_w_m2 = 0.0;

    if forcing.total() > 0.0 {
        if input.patch_type < 4 {
            par_sunlit_w_m2 = visible_absorption(forcing, radiation.sunlit_absorption);
            par_shaded_w_m2 = visible_absorption(forcing, radiation.shaded_absorption);
            sunlit_absorbed_w_m2 = absorption(forcing, radiation.sunlit_absorption);
            shaded_absorbed_w_m2 = absorption(forcing, radiation.shaded_absorption);
            let absorbed_without_vegetation = absorbed_by_surface(forcing, radiation.albedo);
            ground_absorbed_w_m2 =
                absorbed_without_vegetation - sunlit_absorbed_w_m2 - shaded_absorbed_w_m2;
        } else {
            // 湖/海（`MOD_NetSolar.F90:199-201`）另有一种项序：`sols, soll, solsd, solld`，
            // 而且四个乘积与陆地支共享（PRE 提到分支前），所以**一个都不融合**，纯左结合相加。
            let albedo = radiation.albedo;
            ground_absorbed_w_m2 = ((forcing.direct_visible_w_m2 * (1.0 - albedo[0][0])
                + forcing.direct_near_infrared_w_m2 * (1.0 - albedo[1][0]))
                + forcing.diffuse_visible_w_m2 * (1.0 - albedo[0][1]))
                + forcing.diffuse_near_infrared_w_m2 * (1.0 - albedo[1][1]);
        }

        soil_absorbed_w_m2 =
            absorption(forcing, radiation.soil_absorption) * (1.0 - input.snow_fraction);
        snow_absorbed_w_m2 = absorption(forcing, radiation.snow_absorption) * input.snow_fraction;

        let unadjusted_ground = soil_absorbed_w_m2 + snow_absorbed_w_m2;
        if (unadjusted_ground - ground_absorbed_w_m2).abs() > 1.0e-6 && unadjusted_ground > 0.0 {
            let adjustment = ground_absorbed_w_m2 / unadjusted_ground;
            soil_absorbed_w_m2 *= adjustment;
            snow_absorbed_w_m2 *= adjustment;
            scale(&mut radiation.soil_absorption, adjustment);
            scale(&mut radiation.snow_absorption, adjustment);
        }
    }

    let reflected_direct_visible_w_m2 = forcing.direct_visible_w_m2 * radiation.albedo[0][0];
    let reflected_diffuse_visible_w_m2 = forcing.diffuse_visible_w_m2 * radiation.albedo[0][1];
    let reflected_direct_near_infrared_w_m2 =
        forcing.direct_near_infrared_w_m2 * radiation.albedo[1][0];
    let reflected_diffuse_near_infrared_w_m2 =
        forcing.diffuse_near_infrared_w_m2 * radiation.albedo[1][1];
    let reflected_w_m2 = reflected_direct_visible_w_m2
        + reflected_diffuse_visible_w_m2
        + reflected_direct_near_infrared_w_m2
        + reflected_diffuse_near_infrared_w_m2;
    let local_noon = local_noon(input, radiation.albedo);

    Ok(NetSolarFluxes {
        par_sunlit_w_m2,
        par_shaded_w_m2,
        sunlit_absorbed_w_m2,
        shaded_absorbed_w_m2,
        ground_absorbed_w_m2,
        soil_absorbed_w_m2,
        snow_absorbed_w_m2,
        reflected_w_m2,
        direct_visible_w_m2: forcing.direct_visible_w_m2,
        diffuse_visible_w_m2: forcing.diffuse_visible_w_m2,
        direct_near_infrared_w_m2: forcing.direct_near_infrared_w_m2,
        diffuse_near_infrared_w_m2: forcing.diffuse_near_infrared_w_m2,
        reflected_direct_visible_w_m2,
        reflected_diffuse_visible_w_m2,
        reflected_direct_near_infrared_w_m2,
        reflected_diffuse_near_infrared_w_m2,
        local_noon,
    })
}

fn validate(input: NetSolarInput, radiation: &ColdStartRadiation) -> Result<()> {
    ensure!(
        input.patch_type >= 0
            && input.leaf_area_index.is_finite()
            && input.stem_area_index.is_finite()
            && input.snow_fraction.is_finite()
            && (0.0..=1.0).contains(&input.snow_fraction)
            && input.time_step_seconds > 0
            && (0..86_400).contains(&input.seconds_of_day)
            && input.longitude_radians.is_finite()
            && input.longitude_radians.abs() <= std::f64::consts::PI,
        "net-solar state is invalid"
    );
    for value in [
        input.forcing.direct_visible_w_m2,
        input.forcing.direct_near_infrared_w_m2,
        input.forcing.diffuse_visible_w_m2,
        input.forcing.diffuse_near_infrared_w_m2,
    ] {
        ensure!(
            value.is_finite() && value >= 0.0,
            "shortwave forcing must be finite and non-negative"
        );
    }
    for matrix in [
        radiation.albedo,
        radiation.sunlit_absorption,
        radiation.shaded_absorption,
        radiation.soil_absorption,
        radiation.snow_absorption,
    ] {
        ensure!(
            matrix.into_iter().flatten().all(f64::is_finite),
            "radiation coefficients must be finite"
        );
    }
    Ok(())
}

pub(crate) fn visible_absorption(
    forcing: ShortwaveForcing,
    coefficient: [[f64; RADIATION_TYPES]; BANDS],
) -> f64 {
    // 标量复刻件（`-fno-tree-vectorize`，`/tmp/gf/r114/ns.f90`）量出来的方向：
    // `a1*b1 + a2*b2` ⇒ `FMA(a1, b1, a2*b2)` —— **最左**的乘积被吸收，
    // **最右**的是那个已经舍入的加数。（向量化的 dump 看不出这个方向。）
    forcing.direct_visible_w_m2.contract(
        coefficient[0][0],
        forcing.diffuse_visible_w_m2 * coefficient[0][1],
    )
}

pub(crate) fn absorption(
    forcing: ShortwaveForcing,
    coefficient: [[f64; RADIATION_TYPES]; BANDS],
) -> f64 {
    // 上游 `sabvsun = forc_sols*ssun(1,1) + forc_solsd*ssun(1,2)
    // + forc_solnir*ssun(2,1) + forc_solnird*ssun(2,2)` 是**一条**平铺的四项和
    // （`MOD_NetSolar.F90:178`），不是"先算 visible 再加两项"，所以这里不能再调
    // `visible_absorption`：那个调用会把 visible 那一对先舍入成一次结果。
    forcing.diffuse_near_infrared_w_m2.contract(
        coefficient[1][1],
        forcing.direct_near_infrared_w_m2.contract(
            coefficient[1][0],
            forcing.direct_visible_w_m2.contract(
                coefficient[0][0],
                forcing.diffuse_visible_w_m2 * coefficient[0][1],
            ),
        ),
    )
}

fn absorbed_by_surface(forcing: ShortwaveForcing, albedo: [[f64; RADIATION_TYPES]; BANDS]) -> f64 {
    // 四级同型：外层是最右一项，最内层的加数是第二项（复刻件 `_15/_11/_7`）。
    forcing.diffuse_near_infrared_w_m2.contract(
        1.0 - albedo[1][1],
        forcing.direct_near_infrared_w_m2.contract(
            1.0 - albedo[1][0],
            forcing.direct_visible_w_m2.contract(
                1.0 - albedo[0][0],
                forcing.diffuse_visible_w_m2 * (1.0 - albedo[0][1]),
            ),
        ),
    )
}

fn scale(matrix: &mut [[f64; RADIATION_TYPES]; BANDS], factor: f64) {
    for row in matrix {
        for value in row {
            *value *= factor;
        }
    }
}

fn local_noon(input: NetSolarInput, albedo: [[f64; RADIATION_TYPES]; BANDS]) -> LocalNoonShortwave {
    local_noon_shortwave(
        input.greenwich_time,
        input.seconds_of_day,
        input.time_step_seconds,
        input.longitude_radians,
        input.forcing,
        albedo,
    )
}

pub(crate) fn local_noon_shortwave(
    greenwich_time: bool,
    seconds_of_day: i32,
    time_step_seconds: i32,
    longitude_radians: f64,
    forcing: ShortwaveForcing,
    albedo: [[f64; RADIATION_TYPES]; BANDS],
) -> LocalNoonShortwave {
    let local_seconds = if greenwich_time {
        let source_pi = f64::from(4.0_f32 * 1.0_f32.atan());
        let radians_per_second = source_pi / 12.0 / 3600.0;
        let offset_steps =
            fortran_nint((longitude_radians / radians_per_second) / f64::from(time_step_seconds));
        (i64::from(seconds_of_day) + offset_steps * i64::from(time_step_seconds)).rem_euclid(86_400)
    } else {
        i64::from(seconds_of_day)
    };
    if local_seconds == 43_200 {
        LocalNoonShortwave {
            direct_visible_w_m2: forcing.direct_visible_w_m2,
            diffuse_visible_w_m2: forcing.diffuse_visible_w_m2,
            direct_near_infrared_w_m2: forcing.direct_near_infrared_w_m2,
            diffuse_near_infrared_w_m2: forcing.diffuse_near_infrared_w_m2,
            reflected_direct_visible_w_m2: forcing.direct_visible_w_m2 * albedo[0][0],
            reflected_diffuse_visible_w_m2: forcing.diffuse_visible_w_m2 * albedo[0][1],
            reflected_direct_near_infrared_w_m2: forcing.direct_near_infrared_w_m2 * albedo[1][0],
            reflected_diffuse_near_infrared_w_m2: forcing.diffuse_near_infrared_w_m2 * albedo[1][1],
        }
    } else {
        LocalNoonShortwave {
            direct_visible_w_m2: MISSING,
            diffuse_visible_w_m2: MISSING,
            direct_near_infrared_w_m2: MISSING,
            diffuse_near_infrared_w_m2: MISSING,
            reflected_direct_visible_w_m2: MISSING,
            reflected_diffuse_visible_w_m2: MISSING,
            reflected_direct_near_infrared_w_m2: MISSING,
            reflected_diffuse_near_infrared_w_m2: MISSING,
        }
    }
}

fn fortran_nint(value: f64) -> i64 {
    if value >= 0.0 {
        (value + 0.5).floor() as i64
    } else {
        (value - 0.5).ceil() as i64
    }
}

#[cfg(test)]
#[path = "net_solar_tests.rs"]
mod net_solar_tests;
