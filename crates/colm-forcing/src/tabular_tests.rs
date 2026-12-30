use std::path::{Path, PathBuf};

fn temp(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("colm-tabular-{name}-{}", std::process::id()))
}

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, text).unwrap();
}

fn plan() -> super::TabularPlan {
    super::TabularPlan {
        time_column: "time".into(),
        site_column: Some("site".into()),
        latitude_column: Some("lat".into()),
        longitude_column: Some("lon".into()),
        landtype_column: Some("landtype".into()),
        utc_offset_column: None,
        manual_utc_offset: None,
        latitude: None,
        longitude: None,
        step_seconds: Some(3600),
        land_cover_scheme: Some(super::LandCoverScheme::Igbp),
        heights: Some(crate::convert::Heights {
            v: 10.0,
            t: 2.0,
            q: 2.0,
        }),
        slots: vec![
            super::TabularSlot::new(1, "Tair", "K"),
            super::TabularSlot::new(2, "Qair", "kg/kg"),
            super::TabularSlot::new(3, "Psurf", "Pa"),
            super::TabularSlot::new(4, "Precip", "mm/hr"),
            super::TabularSlot::new(6, "Wind", "m/s"),
            super::TabularSlot::new(7, "SWdown", "W/m2"),
            super::TabularSlot::new(8, "LWdown", "W/m2"),
        ],
    }
}

#[test]
fn one_second_timestamp_jitter_is_rejected_instead_of_inferred_as_one_second_data() {
    let root = temp("jitter");
    let src = root.join("jitter.csv");
    write(
        &src,
        "site,time,lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
         A,2020-01-01 00:00:00,50,10,10,280,.005,100000,0,2,0,300\n\
         A,2020-01-01 00:30:00,50,10,10,281,.006,100010,0,2,20,301\n\
         A,2020-01-01 01:00:01,50,10,10,282,.007,100020,0,2,30,302\n",
    );
    let error = super::probe_table(&src).unwrap_err();
    assert!(format!("{error:#}").contains("lines 3 and 4 are off the inferred 1800s cadence"));

    let mut p = plan();
    p.step_seconds = None;
    let error = super::import_table(&src, &root.join("Forcing"), &p).unwrap_err();
    assert!(format!("{error:#}").contains("off the inferred 1800s cadence"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn land_cover_class_is_validated_for_the_selected_scheme() {
    let root = temp("land-cover-scheme");
    let src = root.join("site.csv");
    write(
        &src,
        "site,time,lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
         A,2020-01-01 00:00,50,10,20,280,.005,100000,0,2,0,300\n\
         A,2020-01-01 01:00,50,10,20,281,.006,100010,0,2,20,301\n",
    );
    let error = super::import_table(&src, &root.join("Forcing"), &plan()).unwrap_err();
    assert!(format!("{error:#}").contains("IGBP"));

    let mut usgs = plan();
    usgs.land_cover_scheme = Some(super::LandCoverScheme::Usgs);
    assert!(super::import_table(&src, &root.join("Forcing-usgs"), &usgs).is_ok());

    let mut urban = plan();
    urban.land_cover_scheme = Some(super::LandCoverScheme::Urban);
    assert!(super::import_table(&src, &root.join("Forcing-lcz"), &urban).is_err());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn land_cover_class_must_fit_before_scheme_validation() {
    let root = temp("land-cover-i32");
    let src = root.join("site.csv");
    write(
        &src,
        "site,time,lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
         A,2020-01-01 00:00,50,10,3000000000,280,.005,100000,0,2,0,300\n\
         A,2020-01-01 01:00,50,10,3000000000,281,.006,100010,0,2,20,301\n",
    );
    let err = super::probe_table(&src).unwrap_err();
    assert!(format!("{err:#}").contains("i32"), "{err:#}");

    let err = super::import_table(&src, &root.join("Forcing"), &plan()).unwrap_err();
    assert!(format!("{err:#}").contains("i32"), "{err:#}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn import_rejects_cadences_the_model_cannot_run() {
    let root = temp("bad-cadence");
    let src = root.join("site.csv");
    write(
        &src,
        "site,time,lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
         A,2020-01-01 00:00,50,10,10,280,.005,100000,0,2,0,300\n\
         A,2020-01-01 02:00,50,10,10,281,.006,100010,0,2,20,301\n",
    );

    let mut p = plan();
    p.step_seconds = Some(7200);
    let explicit = super::import_table(&src, &root.join("explicit"), &p).unwrap_err();
    assert!(format!("{explicit:#}").contains("maximum supported"));

    p.step_seconds = None;
    let inferred = super::import_table(&src, &root.join("inferred"), &p).unwrap_err();
    assert!(format!("{inferred:#}").contains("maximum supported"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn split_precipitation_columns_are_converted_before_summing() {
    let root = temp("mixed-extra-units");
    let src = root.join("site.csv");
    write(
        &src,
        "site,time,lat,lon,landtype,Tair,Qair,Psurf,Rainf[kg/m2/s],Snowf[mm/hr],Wind,SWdown,LWdown\n\
         A,2020-01-01 00:00Z,50,10,10,280,.005,100000,1,3600,2,0,300\n\
         A,2020-01-01 01:00Z,50,10,10,281,.006,100010,1,1800,2,20,301\n",
    );
    let mut import = plan();
    let precipitation = import
        .slots
        .iter_mut()
        .find(|slot| slot.index == 4)
        .unwrap();
    precipitation.column = "Rainf".into();
    precipitation.source_units = "kg/m2/s".into();
    precipitation.also_add = vec!["Snowf".into()];
    let sites = super::import_table(&src, &root.join("Forcing"), &import).unwrap();
    let file = netcdf::open(&sites[0].staged_path).unwrap();
    let values: Vec<f64> = file.variable("Precip").unwrap().get_values(..).unwrap();
    assert_eq!(values, vec![2.0, 1.5]);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn relative_humidity_column_can_supply_specific_humidity() {
    let root = temp("relative-humidity");
    let src = root.join("site.csv");
    write(
        &src,
        "site,time,lat,lon,landtype,Tair[K],RH[%],Psurf[Pa],Precip[mm/hr],Wind[m/s],SWdown[W/m2],LWdown[W/m2]\n\
         A,2020-01-01 00:00Z,50,10,10,293.15,50,100000,0,2,0,300\n\
         A,2020-01-01 01:00Z,50,10,10,293.15,60,100000,0,2,20,301\n",
    );
    let mut import = plan();
    let humidity = import
        .slots
        .iter_mut()
        .find(|slot| slot.index == 2)
        .unwrap();
    humidity.column = "RH".into();
    humidity.source_units = "%".into();
    let sites = super::import_table(&src, &root.join("Forcing"), &import).unwrap();
    let file = netcdf::open(&sites[0].staged_path).unwrap();
    let values: Vec<f64> = file.variable("Qair").unwrap().get_values(..).unwrap();
    assert!(values[0] > 0.0 && values[0] < values[1]);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_per_row_offset_column_can_represent_daylight_saving_changes() {
    let root = temp("varying-offsets");
    let src = root.join("site.csv");
    write(
        &src,
        "site,time,utc_offset,lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
         A,2020-03-29 01:00,1,50,10,10,280,.005,100000,0,2,0,300\n\
         A,2020-03-29 03:00,2,50,10,10,281,.006,100010,0,2,20,301\n",
    );
    let mut p = plan();
    p.manual_utc_offset = Some(8.);
    p.utc_offset_column = Some("utc_offset".into());
    let imported = super::import_table(&src, &root.join("Forcing"), &p).unwrap();
    assert_eq!(imported[0].timezone_offset_hours, None);
    assert_eq!(imported[0].timezone_source, "table_offset_column");
    assert_eq!(imported[0].end_utc - imported[0].start_utc, 3600);
    assert!(netcdf::open(&imported[0].staged_path)
        .unwrap()
        .attribute("tabular_source_utc_offset_hours")
        .is_none());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn numeric_utc_offsets_must_be_whole_minutes_but_keep_half_and_quarter_hours() {
    let root = temp("numeric-offset-minutes");
    let src = root.join("site.csv");
    write(
        &src,
        "site,time,utc_offset,lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
         A,2020-01-01 00:00,5.75,50,10,10,280,.005,100000,0,2,0,300\n\
         A,2020-01-01 01:00,5.75,50,10,10,281,.006,100010,0,2,20,301\n",
    );
    let mut p = plan();
    p.utc_offset_column = Some("utc_offset".into());
    let imported = super::import_table(&src, &root.join("ok"), &p).unwrap();
    assert_eq!(imported[0].timezone_offset_hours, Some(5.75));

    write(
        &src,
        "site,time,utc_offset,lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
         A,2020-01-01 00:00,0.0002777777777777778,50,10,10,280,.005,100000,0,2,0,300\n\
         A,2020-01-01 01:00,0.0002777777777777778,50,10,10,281,.006,100010,0,2,20,301\n",
    );
    let err = super::import_table(&src, &root.join("bad"), &p).unwrap_err();
    assert!(format!("{err:#}").contains("whole minutes"), "{err:#}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn probe_uses_explicit_offsets_before_inferring_cadence() {
    let root = temp("probe-varying-offsets");
    let src = root.join("site.csv");
    write(
        &src,
        "site,time,utc_offset,lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
         A,2020-03-29 01:00,1,50,10,10,280,.005,100000,0,2,0,300\n\
         A,2020-03-29 03:00,2,50,10,10,281,.006,100010,0,2,20,301\n",
    );
    let probe = super::probe_table(&src).unwrap();
    assert_eq!(probe.utc_offset_column.as_deref(), Some("utc_offset"));
    assert_eq!(probe.sites[0].step_seconds, Some(3600));
    assert_eq!(probe.sites[0].inserted_steps, 0);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn empty_site_identifier_is_rejected_during_probe_too() {
    let root = temp("empty-site-probe");
    let src = root.join("bad.csv");
    write(
        &src,
        "site,time,lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
         ,2020-01-01T00:00Z,50,10,10,280,.005,100000,0,2,0,300\n\
         A,2020-01-01T01:00Z,50,10,10,281,.006,100010,0,2,20,301\n",
    );
    let err = super::probe_table(&src).unwrap_err();
    assert!(
        format!("{err:#}").contains("empty site identifier"),
        "{err:#}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn malformed_non_ascii_timestamps_error_instead_of_panicking() {
    let result = std::panic::catch_unwind(|| super::parse_timestamp("中a中"));
    assert!(
        result.is_ok(),
        "malformed UTF-8-boundary input must be reported, not panic"
    );
    assert!(result.unwrap().is_err());
}

#[test]
fn nonzero_fractional_timestamp_seconds_are_rejected() {
    let root = temp("fractional-seconds");
    let src = root.join("bad.csv");
    write(
        &src,
        "site,time,lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
         A,2020-01-01T00:00:00.500Z,50,10,10,280,.005,100000,0,2,0,300\n\
         A,2020-01-01T01:00:00Z,50,10,10,281,.006,100010,0,2,20,301\n",
    );
    let err = super::probe_table(&src).unwrap_err();
    assert!(format!("{err:#}").contains("fractional seconds"), "{err:#}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn empty_fractional_timestamp_seconds_are_rejected() {
    let root = temp("empty-fractional-seconds");
    let src = root.join("bad.csv");
    write(
        &src,
        "site,time,lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
         A,2020-01-01T00:00:00.Z,50,10,10,280,.005,100000,0,2,0,300\n\
         A,2020-01-01T01:00:00Z,50,10,10,281,.006,100010,0,2,20,301\n",
    );
    let err = super::probe_table(&src).unwrap_err();
    assert!(format!("{err:#}").contains("fractional seconds"), "{err:#}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn zero_fractional_timestamp_seconds_are_accepted() {
    let root = temp("zero-fractional-seconds");
    let src = root.join("ok.csv");
    write(
        &src,
        "site,time,lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
         A,2020-01-01T00:00:00.000Z,50,10,10,280,.005,100000,0,2,0,300\n\
         A,2020-01-01T01:00:00.000Z,50,10,10,281,.006,100010,0,2,20,301\n",
    );
    let probe = super::probe_table(&src).unwrap();
    assert_eq!(probe.sites[0].step_seconds, Some(3600));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn tabular_also_add_rejects_duplicates_and_empty_columns() {
    let root = temp("tabular-bad-also-add");
    let src = root.join("site.csv");
    write(
        &src,
        "site,time,lat,lon,landtype,Tair,Qair,Psurf,Rainf,Snowf,Wind,SWdown,LWdown\n\
         A,2020-01-01T00:00Z,50,10,10,280,.005,100000,0,0,2,0,300\n\
         A,2020-01-01T01:00Z,50,10,10,281,.006,100010,0,0,2,20,301\n",
    );
    let mut p = plan();
    {
        let precip = p.slots.iter_mut().find(|slot| slot.index == 4).unwrap();
        precip.column = "Rainf".into();
        precip.also_add = vec!["Snowf".into(), "Snowf".into()];
    }
    let duplicate = super::import_table(&src, &root.join("dup"), &p).unwrap_err();
    assert!(
        format!("{duplicate:#}").contains("more than once"),
        "{duplicate:#}"
    );
    p.slots
        .iter_mut()
        .find(|slot| slot.index == 4)
        .unwrap()
        .also_add = vec!["".into()];
    let empty = super::import_table(&src, &root.join("empty"), &p).unwrap_err();
    assert!(format!("{empty:#}").contains("empty also_add"), "{empty:#}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn table_expansion_has_a_hard_safety_limit() {
    let error = super::checked_step_count(0, 20_000_000, 1, 2).unwrap_err();
    assert!(format!("{error:#}").contains("would create"));
}

#[test]
fn csv_probe_finds_two_sites_columns_units_and_slot_candidates() {
    let root = temp("probe");
    let src = root.join("many.csv");
    write(
        &src,
        "site,time,lat,lon,landtype,Tair[K],Qair[kg/kg],Psurf[Pa],Precip[mm/hr],Wind[m/s],SWdown[W/m2],LWdown[W/m2]\n\
         A,2020-01-01 00:00,50,10,10,280,.005,100000,0,2,0,300\n\
         B,2020-01-01 00:00,40,120,12,290,.010,99000,1,3,10,310\n\
         A,2020-01-01 01:00,50,10,10,281,.006,100010,0,2,20,301\n\
         B,2020-01-01 01:00,40,120,12,291,.011,99010,0,3,30,311\n",
    );

    let probe = super::probe_table(&src).unwrap();
    assert_eq!(probe.delimiter, "comma");
    assert_eq!(probe.rows, 4);
    assert_eq!(probe.site_column.as_deref(), Some("site"));
    assert_eq!(probe.time_column.as_deref(), Some("time"));
    assert_eq!(probe.sites.len(), 2);
    assert_eq!(
        probe
            .columns
            .iter()
            .find(|c| c.name == "Tair")
            .unwrap()
            .units
            .as_deref(),
        Some("K")
    );
    assert_eq!(
        probe
            .slots
            .iter()
            .find(|s| s.index == 1)
            .unwrap()
            .column
            .as_deref(),
        Some("Tair")
    );
    assert_eq!(
        probe.slots.iter().find(|s| s.index == 5).unwrap().column,
        None
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn fluxnet_ch4_table_probe_prefers_gap_filled_forcing_columns() {
    let root = temp("probe-fluxnet-ch4");
    let src = root.join("FLX_AT-Neu_FLUXNET-CH4_HH_2010-2012_1-1.csv");
    write(
        &src,
        "TIMESTAMP_START,FCH4,TA,TA_F,RH_F,VPD,VPD_F,PA_F,P,P_F,WS,WS_F,SW_IN,SW_IN_F,LW_IN,LW_IN_F\n\
         201001010000,1,1,2,80,3,4,90,0,1,2,3,4,5,6,7\n\
         201001010030,1,1,2,80,3,4,90,0,1,2,3,4,5,6,7\n",
    );

    let probe = super::probe_table(&src).unwrap();
    assert_eq!(probe.time_column.as_deref(), Some("TIMESTAMP_START"));
    assert_eq!(probe.sites[0].id, "AT-Neu");
    assert_eq!(probe.sites[0].step_seconds, Some(1800));
    let slot = |index| {
        probe
            .slots
            .iter()
            .find(|s| s.index == index)
            .unwrap()
            .column
            .as_deref()
    };
    assert_eq!(slot(1), Some("TA_F"));
    assert_eq!(slot(2), Some("VPD_F"));
    assert_eq!(slot(3), Some("PA_F"));
    assert_eq!(slot(4), Some("P_F"));
    assert_eq!(slot(6), Some("WS_F"));
    assert_eq!(slot(7), Some("SW_IN_F"));
    assert_eq!(slot(8), Some("LW_IN_F"));
    assert_eq!(
        probe
            .slots
            .iter()
            .find(|s| s.index == 2)
            .unwrap()
            .units
            .as_deref(),
        Some("hPa")
    );
    assert_eq!(
        probe
            .slots
            .iter()
            .find(|s| s.index == 4)
            .unwrap()
            .units
            .as_deref(),
        Some("mm")
    );
    let plan = super::TabularPlan {
        time_column: "TIMESTAMP_START".into(),
        site_column: None,
        latitude_column: None,
        longitude_column: None,
        landtype_column: None,
        utc_offset_column: None,
        manual_utc_offset: Some(0.0),
        latitude: Some(47.12),
        longitude: Some(11.32),
        step_seconds: None,
        land_cover_scheme: Some(super::LandCoverScheme::Pft),
        heights: None,
        slots: probe
            .slots
            .iter()
            .filter_map(|slot| {
                Some(super::TabularSlot::new(
                    slot.index,
                    slot.column.as_ref()?,
                    slot.units.as_ref()?,
                ))
            })
            .collect(),
    };
    let imported = super::import_table(&src, &root.join("Forcing"), &plan).unwrap();
    assert_eq!(imported[0].site, "AT-Neu");
    let file = netcdf::open(&imported[0].staged_path).unwrap();
    let temperature: Vec<f64> = file.variable("Tair").unwrap().get_values(..).unwrap();
    let humidity: Vec<f64> = file.variable("Qair").unwrap().get_values(..).unwrap();
    let precipitation: Vec<f64> = file.variable("Precip").unwrap().get_values(..).unwrap();
    assert!((temperature[0] - 275.15).abs() < 1e-12);
    assert!(humidity
        .iter()
        .all(|value| value.is_finite() && *value > 0.0));
    assert!((precipitation[0] - 1.0 / 1800.0).abs() < 1e-12);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn quoted_csv_site_names_keep_commas_and_escaped_quotes() {
    let root = temp("quoted-csv");
    let src = root.join("quoted.csv");
    write(
        &src,
        "site,time,lat,lon,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
         \"Alpha, \"\"Forest\"\"\",202001010000,50,10,280,.005,100000,0,2,0,300\n\
         \"Alpha, \"\"Forest\"\"\",202001010100,50,10,281,.006,100010,0,2,20,301\n",
    );
    let probe = super::probe_table(&src).unwrap();
    assert_eq!(probe.sites[0].id, "Alpha, \"Forest\"");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn tab_and_semicolon_delimiters_are_detected() {
    let root = temp("delimiters");
    for (name, separator, expected) in [("sites.tsv", '\t', "tab"), ("sites.txt", ';', "semicolon")]
    {
        let src = root.join(name);
        let header = [
            "time", "Tair", "Qair", "Psurf", "Precip", "Wind", "SWdown", "LWdown",
        ]
        .join(&separator.to_string());
        let first = [
            "202001010000",
            "280",
            ".005",
            "100000",
            "0",
            "2",
            "0",
            "300",
        ]
        .join(&separator.to_string());
        let second = [
            "202001010100",
            "281",
            ".006",
            "100010",
            "0",
            "2",
            "20",
            "301",
        ]
        .join(&separator.to_string());
        write(&src, &format!("{header}\n{first}\n{second}\n"));
        assert_eq!(super::probe_table(&src).unwrap().delimiter, expected);
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn multisite_import_normalizes_utc_inserts_missing_rows_and_keeps_sites_separate() {
    let root = temp("import");
    let src = root.join("many.csv");
    let out = root.join("Forcing");
    write(
        &src,
        "site,time,lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
         A,2020-01-01 00:00,50,10,10,280,.005,100000,0,2,0,300\n\
         B,2020-01-01T00:00:00Z,40,120,12,290,.010,99000,1,3,10,310\n\
         A,2020-01-01 01:00,50,10,10,281,.006,100010,0,2,20,301\n\
         B,2020-01-01T01:00:00Z,40,120,12,291,.011,99010,0,3,30,311\n\
         A,2020-01-01 03:00,50,10,10,283,.008,100030,3.6,2,40,303\n\
         B,2020-01-01T02:00:00Z,40,120,12,292,.012,99020,0,3,50,312\n",
    );

    let imported = super::import_table(&src, &out, &plan()).unwrap();
    assert_eq!(imported.len(), 2);
    let a = imported.iter().find(|site| site.site == "A").unwrap();
    let b = imported.iter().find(|site| site.site == "B").unwrap();
    assert_eq!(a.rows, 3);
    assert_eq!(a.inserted_steps, 1);
    assert_eq!(a.timezone_offset_hours, Some(0.75));
    assert_eq!(a.timezone_source, "longitude_inferred_offset");
    assert_eq!(b.timezone_offset_hours, Some(0.0));
    assert_eq!(b.timezone_source, "timestamp_offset");
    assert!(a.staged_path.ends_with("A_Met.nc"));
    assert!(a
        .staged_path
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .ends_with(".colm-tabular"));
    assert!(a.final_path.ends_with("Forcing/A_Met.nc"));

    let f = netcdf::open(&a.staged_path).unwrap();
    assert_eq!(
        f.attribute("tabular_interval_label")
            .unwrap()
            .value()
            .unwrap(),
        netcdf::AttributeValue::Str("start".into())
    );
    let time: Vec<f64> = f.variable("time").unwrap().get_values(..).unwrap();
    assert_eq!(time.len(), 4);
    assert_eq!(time[1] - time[0], 3600.0);
    let tair: Vec<f64> = f.variable("Tair").unwrap().get_values(..).unwrap();
    let fill = f
        .variable("Tair")
        .unwrap()
        .fill_value::<f64>()
        .unwrap()
        .unwrap();
    assert_eq!(tair[2], fill, "the absent 02:00 row must remain a real gap");
    let precip: Vec<f64> = f.variable("Precip").unwrap().get_values(..).unwrap();
    assert!(
        (precip[3] - 0.001).abs() < 1e-12,
        "mm/hr must become kg/m2/s"
    );
    assert_eq!(
        f.attribute("time_shown_in").unwrap().value().unwrap(),
        netcdf::AttributeValue::Str("UTC".into())
    );
    let lat: Vec<f64> = f.variable("latitude").unwrap().get_values(..).unwrap();
    assert_eq!(lat, vec![50.0]);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn utc_plus_eight_table_repair_preserves_normalized_times() {
    let root = temp("utc-eight-repair");
    let src = root.join("site.csv");
    write(
        &src,
        "site,time,lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
         A,2020-01-01 08:00,30,120,10,280,.005,100000,0,2,0,300\n\
         A,2020-01-01 10:00,30,120,10,282,.007,100020,0,2,30,302\n",
    );
    let mut import_plan = plan();
    import_plan.manual_utc_offset = Some(8.0);
    let imported = super::import_table(&src, &root.join("Forcing"), &import_plan).unwrap();
    let item = &imported[0];
    assert_eq!(item.timezone_offset_hours, Some(8.0));
    assert_eq!(item.start_utc, 1_577_836_800);
    let repair_plan = crate::gapfill::RepairPlan {
        slots: vec![crate::gapfill::RepairSlot {
            index: 1,
            source_name: "Tair".into(),
            source_units: "K".into(),
            also_add: vec![],
        }],
        short_gap_max: 1,
        manual_utc_offset: None,
        latitude: Some(30.0),
        longitude: Some(120.0),
        era5: None,
        adaptive: false,
        rain_reference: None,
        min_overlap: 1,
    };
    let report =
        crate::gapfill::repair_file(&item.staged_path, &item.final_path, &repair_plan).unwrap();
    assert_eq!(report.timezone.offset_hours, 0.0);
    assert_eq!(
        report.timezone.source,
        crate::gapfill::TimezoneSource::FileMetadata
    );
    assert_eq!(report.start_utc, item.start_utc);
    assert_eq!(report.end_utc, item.end_utc);
    assert_eq!(report.unresolved(), 0);
    let summary = crate::summarize(&item.final_path).unwrap();
    let midnight = crate::Stamp {
        year: 2020,
        month: 1,
        day: 1,
        hour: 0,
        minute: 0,
        second: 0,
    };
    assert_eq!(summary.start, midnight);
    assert_eq!(summary.end(), midnight.plus_seconds(7200));
    assert!(summary.is_greenwich());
    let staged = netcdf::open(&item.staged_path).unwrap();
    let final_file = netcdf::open(&item.final_path).unwrap();
    assert_eq!(final_file.variable("time").unwrap().dimensions().len(), 1);
    for name in [
        "Tair",
        "Qair",
        "Psurf",
        "Precip",
        "Wind_N",
        "SWdown",
        "LWdown",
        "Tair_gapfill_qc",
    ] {
        let field = final_file.variable(name).unwrap();
        let shape: Vec<_> = field.dimensions().iter().map(|d| d.len()).collect();
        assert_eq!(shape, [3, 1, 1], "{name}");
    }
    assert_eq!(
        final_file
            .attribute("time_shown_in")
            .unwrap()
            .value()
            .unwrap(),
        netcdf::AttributeValue::Str("UTC".into())
    );
    let times = |file: &netcdf::File| {
        file.variable("time")
            .unwrap()
            .get_values::<f64, _>(..)
            .unwrap()
    };
    assert_eq!(times(&final_file), times(&staged));
    assert_eq!(
        final_file
            .variable("Tair")
            .unwrap()
            .get_values::<f64, _>(..)
            .unwrap(),
        vec![280.0, 281.0, 282.0]
    );
    drop(staged);
    drop(final_file);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn whitespace_txt_and_compact_timestamps_are_supported() {
    let root = temp("txt");
    let src = root.join("AT-Neu.txt");
    write(
        &src,
        "time Tair Qair Psurf Precip Wind SWdown LWdown\n\
         202001010000 280 .005 100000 0 2 0 300\n\
         202001010100 281 .006 100010 0 2 20 301\n",
    );
    let probe = super::probe_table(&src).unwrap();
    assert_eq!(probe.delimiter, "whitespace");
    assert_eq!(probe.sites[0].id, "AT-Neu");
    let mut p = plan();
    p.site_column = None;
    p.latitude_column = None;
    p.longitude_column = None;
    p.landtype_column = None;
    p.latitude = Some(47.1167);
    p.longitude = Some(11.3175);
    let imported = super::import_table(&src, &root.join("Forcing"), &p).unwrap();
    assert_eq!(imported[0].site, "AT-Neu");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn tabular_local_time_uses_shortwave_solar_noon_before_longitude_fallback() {
    let root = temp("solar-timezone");
    let src = root.join("beijing.csv");
    let mut csv =
        String::from("site,time,lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n");
    for index in 0..96 {
        let day = index / 24 + 1;
        let hour = index % 24;
        let cosine = ((hour as f64 - 12.0) / 12.0 * std::f64::consts::PI).cos();
        let swdown = if cosine > 0.0 {
            900.0 * cosine.powi(2)
        } else {
            0.0
        };
        csv.push_str(&format!(
            "CN-Bej,2020-01-{day:02} {hour:02}:00,39.9,116.4,10,280,.005,100000,0,2,{swdown},300\n"
        ));
    }
    write(&src, &csv);

    let imported = super::import_table(&src, &root.join("Forcing"), &plan()).unwrap();
    assert_eq!(imported[0].timezone_source, "solar_noon_inferred_offset");
    assert_eq!(imported[0].timezone_offset_hours, Some(8.0));
    let file = netcdf::open(&imported[0].staged_path).unwrap();
    assert_eq!(
        file.attribute("tabular_timezone_confidence")
            .unwrap()
            .value()
            .unwrap(),
        netcdf::AttributeValue::Str("medium".into())
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn preview_keeps_multisite_columns_and_prefers_station_codes_over_names() {
    let root = temp("manual-station-column");
    let src = root.join("custom.csv");
    let input = "towerTag,time,lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
         001,2020-01-01T00:00Z,50,10,10,280,.005,100000,0,2,0,300\n\
         002,2020-01-01T00:00Z,50,10,10,281,.006,100010,0,2,20,301\n\
         001,2020-01-01T01:00Z,50,10,10,280,.005,100000,0,2,0,300\n\
         002,2020-01-01T01:00Z,50,10,10,281,.006,100010,0,2,20,301\n";
    write(&src, input);
    assert!(super::probe_table(&src).is_err());
    let preview = super::preview_table(&src).unwrap();
    assert!(preview.sites.is_empty());
    assert!(preview.site_error.unwrap().contains("duplicate"));
    assert_eq!(preview.columns[0].name, "towerTag");
    let mut p = plan();
    p.site_column = Some("towerTag".into());
    let imported = super::import_table(&src, &root.join("Forcing"), &p).unwrap();
    assert_eq!(imported.len(), 2);
    for alias in ["站点编码", "站点代码"] {
        write(
            &src,
            &input
                .replace("towerTag", &format!("站名,{alias}"))
                .replace("001,", "甲,001,")
                .replace("002,", "乙,002,"),
        );
        let probe = super::probe_table(&src).unwrap();
        assert_eq!(probe.site_column.as_deref(), Some(alias));
        assert_eq!(probe.sites[0].id, "001");
        assert_eq!(probe.sites[1].id, "002");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn duplicate_station_timestamps_are_rejected() {
    let root = temp("duplicate");
    let src = root.join("bad.csv");
    write(
        &src,
        "site,time,lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
         A,2020-01-01T00:00Z,50,10,10,280,.005,100000,0,2,0,300\n\
         A,2020-01-01T00:00Z,50,10,10,281,.006,100010,0,2,20,301\n",
    );
    let probe_error = super::probe_table(&src).unwrap_err();
    assert!(format!("{probe_error:#}").contains("duplicate timestamp at lines 2 and 3"));
    let err = super::import_table(&src, &root.join("Forcing"), &plan()).unwrap_err();
    assert!(format!("{err:#}").contains("duplicate"), "{err:#}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn multisite_table_requires_per_site_coordinates_instead_of_reusing_one_fallback() {
    let root = temp("multisite-coordinates");
    let src = root.join("bad.csv");
    write(
        &src,
        "site,time,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
         A,2020-01-01T00:00Z,280,.005,100000,0,2,0,300\n\
         A,2020-01-01T01:00Z,281,.006,100010,0,2,20,301\n\
         B,2020-01-01T00:00Z,290,.010,99000,1,3,10,310\n\
         B,2020-01-01T01:00Z,291,.011,99010,0,3,30,311\n",
    );
    let mut p = plan();
    p.latitude_column = None;
    p.longitude_column = None;
    p.landtype_column = None;
    p.latitude = Some(50.0);
    p.longitude = Some(10.0);
    let err = super::import_table(&src, &root.join("Forcing"), &p).unwrap_err();
    assert!(format!("{err:#}").contains("multiple sites"), "{err:#}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn site_names_cannot_collide_on_case_insensitive_filesystems() {
    let root = temp("case-insensitive-site-collision");
    let src = root.join("bad.csv");
    write(
        &src,
        "site,time,lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
         AT-Neu,2020-01-01T00:00Z,47,11,10,280,.005,100000,0,2,0,300\n\
         AT-Neu,2020-01-01T01:00Z,47,11,10,281,.006,100010,0,2,20,301\n\
         at-neu,2020-01-01T00:00Z,48,12,10,282,.007,100020,0,2,10,302\n\
         at-neu,2020-01-01T01:00Z,48,12,10,283,.008,100030,0,2,30,303\n",
    );
    let err = super::import_table(&src, &root.join("Forcing"), &plan()).unwrap_err();
    assert!(format!("{err:#}").contains("both normalize"), "{err:#}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn chinese_measurements_keep_their_names_and_convert_to_canonical_units() {
    let root = temp("cn-columns");
    let src = root.join("示例.csv");
    write(&src,"站号,观测时间,纬度,经度,地类,UTC偏移,气温（℃）,相对湿度【％】,气压[百帕],降水量[毫米],风速[米/秒],向下短波辐射[瓦/平方米],向下长波辐射[W/m²],备注\n\
        南京,202407010800,32,119,10,8,20,70,1000,1,2,100,300,晴\n\
        南京,202407010830,32,119,10,8,21,75,1001,0,3,150,310,多云\n");
    let probe = super::probe_table(&src).unwrap();
    assert_eq!(probe.preview[0][0], "南京");
    assert_eq!(probe.preview[1][13], "多云");
    assert_eq!(probe.slots[0].units.as_deref(), Some("degC"));
    assert!(probe.slots.iter().all(|slot| !slot.units_inferred));
    let mut p = plan();
    p.time_column = probe.time_column.unwrap();
    p.site_column = probe.site_column;
    p.latitude_column = probe.latitude_column;
    p.longitude_column = probe.longitude_column;
    p.landtype_column = probe.landtype_column;
    p.utc_offset_column = probe.utc_offset_column;
    p.step_seconds = None;
    p.slots = probe
        .slots
        .into_iter()
        .filter(|s| !s.optional)
        .map(|s| super::TabularSlot::new(s.index, s.column.unwrap(), s.units.unwrap()))
        .collect();
    let imported = super::import_table(&src, &root.join("Forcing"), &p).unwrap();
    let item = &imported[0];
    assert_eq!(item.site, "南京");
    assert_eq!(item.start_utc, 1719792000);
    assert_ne!(item.safe_site, super::safe_site_name("南昌").unwrap());
    let file = netcdf::open(&item.staged_path).unwrap();
    let values = |name| {
        file.variable(name)
            .unwrap()
            .get_values::<f64, _>(..)
            .unwrap()
    };
    assert!((values("Tair")[0] - 293.15).abs() < 1e-10);
    assert!((0.009..0.012).contains(&values("Qair")[0]));
    assert!((values("Precip")[0] - 1.0 / 1800.0).abs() < 1e-12);
    drop(file);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn mds_columns_mark_unit_guesses_and_unlabelled_rain_stays_unknown() {
    let root = temp("mds");
    let src = root.join("mds.csv");
    write(&src, "站号,TIMESTAMP_START,TA_F_MDS,VPD_F_MDS,PA_F,雨量,WS_F,SW_IN_F_MDS,LW_IN_F_MDS\n001,202401010000,10,3,98,0,1,0,320\n001,202401010030,11,4,98,0,1,0,322\n");
    let probe = super::probe_table(&src).unwrap();
    assert_eq!(probe.sites[0].id, "001");
    assert_eq!(probe.slots[3].column.as_deref(), Some("雨量"));
    assert_eq!(probe.slots[3].units, None);
    for s in probe.slots {
        assert_eq!(s.units_inferred, !matches!(s.index, 4 | 5));
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn multisite_blank_coordinate_does_not_use_shared_fallback() {
    let root = temp("missing-latitude");
    let src = root.join("sites.csv");
    write(
        &src,
        "site,time,lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
        A,202001010000,NA,115,10,280,.005,100000,0,2,0,300\n\
        A,202001010100,,115,10,281,.006,100010,0,2,20,301\n\
        B,202001010000,42,115,10,280,.005,100000,0,2,0,300\n\
        B,202001010100,42,115,10,281,.006,100010,0,2,20,301\n",
    );
    let mut p = plan();
    p.latitude = Some(42.);
    let error = super::import_table(&src, &root.join("Forcing"), &p).unwrap_err();
    assert!(format!("{error:#}").contains("site \"A\" has no latitude"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn external_slots_are_explicit_canonical_and_preserve_earlier_staging() {
    let root = temp("external");
    let src = root.join("sites.csv");
    write(
        &src,
        "site,time,lat,lon,landtype,Tair,Qair,Precip,SWdown\n\
        A,202001010000Z,42,115,10,280,.005,0,0\n\
        A,202001010100Z,42,115,10,281,.006,0,20\n",
    );
    let mut p = plan();
    p.slots.retain(|s| !matches!(s.index, 3 | 6 | 8));
    let out = root.join("Forcing");
    let stage = |slots: &[usize]| super::import_table_with_external(&src, &out, &p, slots);
    for invalid in [
        &[3, 6][..],
        &[3, 6, 8, 8],
        &[1, 3, 6, 8],
        &[3, 5, 6, 8],
        &[0, 3, 6, 8],
    ] {
        assert!(stage(invalid).is_err(), "{invalid:?}");
    }
    let first = stage(&[3, 6, 8]).unwrap();
    let second = stage(&[3, 6, 8]).unwrap();
    assert_ne!(first[0].staged_path, second[0].staged_path);
    assert_eq!(first[0].final_path, second[0].final_path);
    assert!(!first[0].final_path.exists());
    let file = netcdf::open(&first[0].staged_path).unwrap();
    for name in ["Psurf", "Wind_N", "LWdown"] {
        let data = file
            .variable(name)
            .unwrap()
            .get_values::<f64, _>(..)
            .unwrap();
        assert_eq!(data.len(), 2);
        assert!(data.iter().all(|v| v.is_nan()));
    }
    drop(file);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn humidity_observations_survive_external_pressure_staging() {
    let root = temp("external-pressure");
    let src = root.join("sites.csv");
    write(
        &src,
        "site,time,lat,lon,landtype,Tair,RH,RH_gapfill_qc,Precip,Wind,SWdown,LWdown\n\
        A,202001010000Z,42,115,10,280,82,0,0,2,0,300\n\
        A,202001010100Z,42,115,10,281,88,5,0,2,20,301\n",
    );
    let mut p = plan();
    p.slots.retain(|s| s.index != 3);
    p.slots[1] = super::TabularSlot::new(2, "RH", "%");
    let imported = super::import_table_with_external(&src, &root.join("out"), &p, &[3]).unwrap();
    let file = netcdf::open(&imported[0].staged_path).unwrap();
    let rh = file
        .variable("RH")
        .unwrap()
        .get_values::<f64, _>(..)
        .unwrap();
    assert_eq!(rh[0], 82.);
    assert!(rh[1].is_nan());
    assert_eq!(
        file.variable("RH_gapfill_qc")
            .unwrap()
            .get_values::<i16, _>(..)
            .unwrap(),
        [0, 5]
    );
    let q = file.variable("Qair").unwrap();
    assert_eq!(q.get_values::<f64, _>(..).unwrap(), [-9999., -9999.]);
    assert_eq!(
        q.attribute_value("tabular_humidity_source")
            .unwrap()
            .unwrap(),
        netcdf::AttributeValue::Str("RH".into())
    );
    drop(file);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn paired_qc_follows_timestamps_and_only_known_fluxnet_mds_flags_are_used() {
    let root = temp("paired-qc");
    let src = root.join("sites.csv");
    write(
        &src,
        "site,time,lat,lon,landtype,TA_F_MDS,TA_F_MDS_QC,Qair,Psurf,Precip,Precip_gapfill_qc,Wind,Wind_QC,SW_IN_F_MDS,SW_IN_F_MDS_QC,SW_IN_F_MDS_gapfill_qc,LWdown\n\
         A,202001010300Z,42,115,10,283,3,.005,100000,0,0,2,7,30,1,9,300\n\
         A,202001010000Z,42,115,10,280,0,.005,100000,0,0,2,7,0,1,0,300\n\
         A,202001010100Z,42,115,10,281,2,.005,100000,0,6,2,7,10,0,2,300\n",
    );
    let mut p = plan();
    p.slots[0].column = "TA_F_MDS".into();
    p.slots[5].column = "SW_IN_F_MDS".into();
    let imported = super::import_table(&src, &root.join("out"), &p).unwrap();
    let file = netcdf::open(&imported[0].staged_path).unwrap();
    let rain = file.variable("Precip_gapfill_qc").unwrap();
    assert_eq!(rain.get_values::<i16, _>(..).unwrap(), [0, 6, 9, 0]);
    let flags = file.variable("Tair_gapfill_qc").unwrap();
    assert_eq!(
        flags.vartype(),
        netcdf::types::NcVariableType::Int(netcdf::types::IntType::I16)
    );
    assert_eq!(flags.get_values::<i16, _>(..).unwrap(), [0, 5, 9, 5]);
    assert_eq!(
        file.variable("SWdown_gapfill_qc")
            .unwrap()
            .get_values::<i16, _>(..)
            .unwrap(),
        [0, 2, 9, 9]
    );
    assert_eq!(
        file.variable("SWdown")
            .unwrap()
            .get_values::<f64, _>(..)
            .unwrap(),
        [0., 10., -9999., -9999.]
    );
    assert!(file.variable("Wind_N_gapfill_qc").is_none());
    drop(file);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn invalid_gapfill_codes_are_not_silently_relabelled_as_observations() {
    let root = temp("invalid-qc");
    let src = root.join("sites.csv");
    write(
        &src,
        "site,time,lat,lon,landtype,Tair,Tair_gapfill_qc,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
         A,202001010000Z,42,115,10,280,0,.005,100000,0,2,0,300\n\
         A,202001010100Z,42,115,10,281,1.5,.005,100000,0,2,10,300\n",
    );
    let error = super::import_table(&src, &root.join("out"), &plan()).unwrap_err();
    assert!(format!("{error:#}").contains("line 3 Tair_gapfill_qc"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn daily_observations_can_be_previewed_but_are_not_hourly_forcing() {
    let path = temp("daily-obs.csv");
    write(
        &path,
        "site,time,LE[W/m2]\nA,2024-01-01T00:00Z,1\nA,2024-01-02T00:00Z,2\n",
    );
    let probe = super::probe_table(&path).unwrap();
    assert_eq!(probe.sites[0].step_seconds, Some(86400));
    assert!(super::validate_step(probe.sites[0].step_seconds.unwrap()).is_err());
    let _ = std::fs::remove_file(path);
}

#[test]
fn fluxnet_intervals_detect_missing_records_and_preserve_explicit_end_labels() {
    let root = temp("paired-time");
    let src = root.join("sites.csv");
    let text = "site,TIMESTAMP_START,TIMESTAMP_END,lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
        A,202001010000Z,202001010030Z,42,115,10,280,.005,100000,1,2,0,300\n\
        A,202001010100Z,202001010130Z,42,115,10,281,.005,100000,1,2,10,300\n";
    write(&src, text);
    let probe = super::probe_table(&src).unwrap();
    assert_eq!(probe.sites[0].step_seconds, Some(1800));
    assert_eq!(probe.sites[0].inserted_steps, 1);
    let mut p = plan();
    p.time_column = "TIMESTAMP_START".into();
    p.slots[3].source_units = "mm".into();
    let out = root.join("out");
    assert!(super::import_table(&src, &out, &p)
        .unwrap_err()
        .to_string()
        .contains("1800"));
    p.step_seconds = None;
    let sites = super::import_table(&src, &out, &p).unwrap();
    let nc = netcdf::open(&sites[0].staged_path).unwrap();
    assert_eq!(
        nc.attribute("tabular_interval_label")
            .unwrap()
            .value()
            .unwrap(),
        netcdf::AttributeValue::Str("start".into())
    );
    let rain = nc
        .variable("Precip")
        .unwrap()
        .get_values::<f64, _>(..)
        .unwrap();
    assert_eq!(rain, [1. / 1800., -9999., 1. / 1800.]);
    drop(nc);
    p.time_column = "TIMESTAMP_END".into();
    let ends = super::import_table(&src, &out, &p).unwrap();
    assert_eq!(ends[0].start_utc, sites[0].start_utc + 1800);
    assert_eq!(
        netcdf::open(&ends[0].staged_path)
            .unwrap()
            .attribute("tabular_interval_label")
            .unwrap()
            .value()
            .unwrap(),
        netcdf::AttributeValue::Str("end".into())
    );
    write(
        &src,
        &text
            .replace("TIMESTAMP_START", "unused")
            .replace("Wind", "Wind_N"),
    );
    let only_end = super::probe_table(&src).unwrap();
    assert_eq!(only_end.time_column.as_deref(), Some("TIMESTAMP_END"));
    assert_eq!(only_end.slots[5].column.as_deref(), Some("Wind_N"));
    p.slots[4].column = "Wind_N".into();
    let original = super::import_table(&src, &out, &p).unwrap();
    assert_eq!(original[0].start_utc, ends[0].start_utc);
    assert_eq!(original[0].inserted_steps, 0);
    p.slots[4].column = "Wind".into();
    write(&src, &text.replace("202001010130Z", "202001010200Z"));
    assert!(super::probe_table(&src).is_err());
    assert!(super::import_table(&src, &out, &p).is_err());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn vector_wind_is_paired_and_never_combined_with_speed() {
    let root = temp("wind-vector");
    let src = root.join("sites.csv");
    write(
        &src,
        "site,time,lat,lon,landtype,Tair,Qair,Psurf,Precip,U,V,WS,SWdown,LWdown\n\
        A,202001010000Z,42,115,10,280,.005,100000,1,3,-4,5,0,300\n\
        A,202001010100Z,42,115,10,281,.005,100000,1,3,4,5,10,300\n",
    );
    let probe = super::probe_table(&src).unwrap();
    assert_eq!(probe.slots[4].column.as_deref(), Some("U"));
    assert_eq!(probe.slots[5].column.as_deref(), Some("V"));
    let mut p = plan();
    p.slots[4].column = "WS".into();
    p.slots.push(super::TabularSlot::new(5, "U", "m/s"));
    let out = root.join("out");
    assert!(super::import_table(&src, &out, &p)
        .unwrap_err()
        .to_string()
        .contains("scalar"));
    p.slots[4].column = "V".into();
    let sites = super::import_table(&src, &out, &p).unwrap();
    let nc = netcdf::open(&sites[0].staged_path).unwrap();
    assert_eq!(
        nc.variable("Wind_N")
            .unwrap()
            .get_values::<f64, _>(..)
            .unwrap(),
        [-4., 4.]
    );
    drop(nc);
    p.slots.pop();
    assert!(super::import_table(&src, &out, &p).is_err());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn fullset_hourly_flags_distinguish_measured_mds_and_era_values() {
    let root = temp("fullset-qc");
    let src = root.join("sites.csv");
    let text = "site,time,lat,lon,landtype,TA_F,TA_F_QC,Qair,Psurf,P_F,P_F_QC,Wind,SWdown,LWdown\n\
        A,202001010000Z,42,115,10,280,1,.005,100000,1,0,2,0,300\n\
        A,202001010100Z,42,115,10,281,2,.005,100000,1,2,2,10,300\n\
        A,202001010200Z,42,115,10,-9999.00,-9.999e3,.005,100000,1,0,2,10,300\n";
    write(&src, text);
    let mut p = plan();
    p.slots[0].column = "TA_F".into();
    p.slots[3].column = "P_F".into();
    let out = root.join("out");
    let sites = super::import_table(&src, &out, &p).unwrap();
    let nc = netcdf::open(&sites[0].staged_path).unwrap();
    let flags = |name| nc.variable(name).unwrap().get_values::<i16, _>(..).unwrap();
    assert_eq!(flags("Tair_gapfill_qc"), [5, 5, 9]);
    assert_eq!(flags("Precip_gapfill_qc"), [0, 5, 0]);
    drop(nc);
    write(&src, &text.replace("100000,1,2,2", "100000,1,1,2"));
    assert!(super::import_table(&src, &out, &p)
        .unwrap_err()
        .to_string()
        .contains("P_F_QC"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn station_match_uses_dimensions_before_ambiguous_names_and_retains_preview_rows() {
    let root = temp("smart-units");
    let src = root.join("instrument.txt");
    write(&src, "time,T_2m[degC],Humidity[%],P[hPa],Rain[mm],WS_10m[m/s],Rg[W/m2],LWin[W/m2],SoilTemp[degC]\n202401010000,20,80,1000,1,2,0,310,15\n202401010030,NA,81,1002,0,3,0,314,14\n202401010100,24,82,1001,0,4,0,315,15\n");
    let probe = super::probe_table(&src).unwrap();
    let selected = probe
        .slots
        .iter()
        .map(|s| s.column.as_deref().unwrap_or(""))
        .collect::<Vec<_>>();
    assert_eq!(
        selected,
        ["T_2m", "Humidity", "P", "Rain", "", "WS_10m", "Rg", "LWin"]
    );
    assert_eq!(probe.slots[0].height, Some(2.));
    assert_eq!(probe.slots[5].height, Some(10.));
    assert_eq!(probe.stats[1].samples, [Some(20.), None, Some(24.)]);
    assert_eq!(
        (
            probe.stats[1].min,
            probe.stats[1].median,
            probe.stats[1].max,
            probe.stats[1].count
        ),
        (Some(20.), Some(22.), Some(24.), 2)
    );
    for index in [1, 2, 3] {
        assert!(!probe.slots[index].review.is_empty());
    }
    let mut p = plan();
    p.slots = probe
        .slots
        .into_iter()
        .filter_map(|s| Some(super::TabularSlot::new(s.index, s.column?, s.units?)))
        .collect();
    p.utc_offset_column = None;
    p.step_seconds = Some(1800);
    p.manual_utc_offset = Some(0.);
    p.latitude_column = None;
    p.longitude_column = None;
    p.site_column = None;
    p.landtype_column = None;
    p.latitude = Some(40.);
    p.longitude = Some(115.);
    let files = super::import_table(&src, &root.join("out"), &p).unwrap();
    let nc = netcdf::open(&files[0].staged_path).unwrap();
    let value = |name: &str| nc.variable(name).unwrap().get_values::<f64, _>(..).unwrap()[0];
    assert!((value("Qair") - 0.0117114).abs() < 1e-7);
    assert_eq!(value("Psurf"), 100000.);
    assert!((value("Precip") - 1. / 1800.).abs() < 1e-12);
    drop(nc);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn range_guesses_are_reviewable_and_never_override_declared_units() {
    let root = temp("smart-ambiguous");
    let src = root.join("unknown.csv");
    write(&src,"time,TA,Humidity,P,Rain,WS_10m,Rg,LWin,TA_2m[Pa]\n202401010000,21,75,997,0,2,0,310,20\n202401010030,22,78,998,1,1,0,320,20\n202401010100,20,80,999,0,2,0,315,20\n");
    let p = super::probe_table(&src).unwrap();
    for (i, u) in [(0, "degC"), (1, "%"), (2, "hPa")] {
        assert_eq!(p.slots[i].units.as_deref(), Some(u));
        assert!(p.slots[i].units_inferred && !p.slots[i].review.is_empty());
    }
    assert_eq!(p.slots[3].units, None);
    assert_eq!(p.slots[5].units, None);
    assert!(p.slots[0].review.iter().any(|s| s == "multiple"));
    write(&src,"time,TA_F[K],Tsoil[degC],RH[1],P[mm],PA_F[Pa],Rain[mm]\n202401010000,20,10,80,1,100000,0\n202401010030,21,11,81,0,100000,0\n");
    let p = super::probe_table(&src).unwrap();
    assert_eq!(p.slots[0].units.as_deref(), Some("K"));
    assert!(!p.slots[0].units_inferred);
    for i in [0, 1] {
        assert!(p.slots[i].review.iter().any(|s| s == "range"));
    }
    assert_eq!(p.slots[2].column.as_deref(), Some("PA_F"));
    assert_ne!(p.slots[3].column, p.slots[2].column);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn check_station_temperature_and_nighttime_shortwave_without_changing_units() {
    let root = temp("station-thermal");
    let src = root.join("night.txt");
    let text = "time,lat,lon,气温[k],SWdown[W/m2]\n202401010000Z,0,0,293.15,250\n202401010100Z,0,0,294,230\n202401010200Z,0,0,292,220\n202401010300Z,0,0,290,240\n";
    write(&src, text);
    let p = super::probe_table(&src).unwrap();
    assert!(p.slots[0].review.is_empty(), "{:?}", p.slots[0]);
    assert_eq!(p.slots[0].units.as_deref(), Some("k"));
    assert!(p.slots[6].review.iter().any(|s| s == "night"));
    write(&src, &text.replace("Z,", ",").replace("[k]", "[°C]"));
    let p = super::probe_table(&src).unwrap();
    assert!(p.slots[0].review.iter().any(|s| s == "range"));
    assert!(!p.slots[6].review.iter().any(|s| s == "night"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn one_temperature_sample_suggests_kelvin_only_for_an_air_temperature_column() {
    let root = temp("temperature-suggestion");
    let src = root.join("tower.csv");
    for (name, expected) in [
        ("TA", Some("K")),
        ("气温", Some("K")),
        ("TA_F", Some("K")),
        ("unknown", None),
        ("TA[°C]", Some("degC")),
    ] {
        write(
            &src,
            &format!("time,{name}\n202401010000,287.5\n202401010030,-9999\n"),
        );
        let p = super::probe_table(&src).unwrap();
        let t = &p.slots[0];
        assert_eq!(t.units.as_deref(), expected);
        assert_eq!(p.stats[1].count, 1);
        assert_eq!(t.units_inferred, expected == Some("K"));
        assert_eq!(t.review.iter().any(|s| s == "unit_range"), t.units_inferred);
        assert_eq!(t.review.iter().any(|s| s == "range"), name == "TA[°C]");
        assert_eq!(
            t.review.iter().any(|s| s == "name_conflict"),
            name == "TA_F"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pressure_scales_and_conflicting_network_names_need_review() {
    for (name, unit, value, expected, reason) in [
        ("PA", None, 101325., Some("Pa"), "unit_range"),
        ("PA_F", None, 1013.25, Some("hPa"), "name_conflict"),
        ("气压", None, 101.325, Some("kPa"), "unit_range"),
        ("P", Some("mbar"), 1013., Some("mbar"), "pressure"),
        ("BP", None, 750., Some("hPa"), "pressure_scale"),
        ("P", Some("mmHg"), 750., Some("mmHg"), "pressure"),
        ("Psurf", Some("Pa"), 1013., Some("Pa"), "range"),
        ("Psurf", None, 1., None, ""),
    ] {
        let columns = [super::TabularColumn {
            name: name.into(),
            units: unit.map(String::from),
        }];
        let stats = [super::ColumnStats::from_values([value].into_iter())];
        let p = super::guess_slots(&columns, &stats);
        assert_eq!(p[2].units.as_deref(), expected);
        assert!(!p[2].review.iter().any(|r| r == "unsupported"));
        assert!(reason.is_empty() || p[2].review.iter().any(|r| r == reason));
    }
}

#[test]
fn available_specific_humidity_precedes_rh_and_vpd_even_for_local_labels() {
    for label in ["Qair", "specific_humidity", "比湿", "Q_2m", "Humidity"] {
        let columns = ["RH", "VPD_F", label]
            .into_iter()
            .zip(["%", "hPa", "g kg-1"])
            .map(|(name, u)| super::TabularColumn {
                name: name.into(),
                units: Some(u.into()),
            })
            .collect::<Vec<_>>();
        let mut stats = [80., 3., 10.].map(|v| super::ColumnStats::from_values([v].into_iter()));
        let p = super::guess_slots(&columns, &stats);
        assert_eq!(p[1].column.as_deref(), Some(label));
        assert_eq!(p[1].wants, "kg/kg");
        assert!(p[1].review.iter().any(|r| r == "multiple"));
        assert_eq!(
            crate::units::convert_units(p[1].units.as_deref().unwrap(), p[1].wants, &[10.])
                .unwrap(),
            [0.01]
        );
        stats[2] = super::ColumnStats::default();
        assert_ne!(
            super::guess_slots(&columns, &stats)[1].column.as_deref(),
            Some(label)
        );
    }
}

#[test]
fn table_humidity_fallback_stages_only_observed_values_in_time_order() {
    let root = temp("fallback-staging");
    let src = root.join("a.csv");
    write(&src,"site,time,lat,lon,landtype,Tair,Qair,Qair_gapfill_qc,Psurf,Precip,Wind,SWdown,LWdown,VPD_F_MDS[hPa],VPD_F_MDS_QC,VPD_F_MDS_gapfill_qc,RH[%],RH_gapfill_qc\n\
        A,202401010300Z,42,115,10,290,.01,0,100000,0,2,0,300,4,0,0,50,0\n\
        A,202401010000Z,42,115,10,291,.009,0,100000,0,2,0,300,3,1,0,70,5\n\
        A,202401010100Z,42,115,10,291,NA,9,100000,0,2,0,300,2,0,0,80,0\n");
    let p = plan();
    let stage = |name: &str, units: &str| {
        super::import_table_with_fallback(&src, &root.join("out"), &p, &[], Some((name, units)))
    };
    for (name, units, reserved, samples) in [
        ("RH", "%", "aux_RH", [80., 50.]),
        ("VPD_F_MDS", "hPa", "aux_VPD", [2., 4.]),
    ] {
        let imported = stage(name, units).unwrap();
        let f = netcdf::open(&imported[0].staged_path).unwrap();
        let aux = f.variable(reserved).unwrap();
        assert_eq!(
            aux.attribute_value("source").unwrap().unwrap(),
            netcdf::AttributeValue::Str(name.into())
        );
        let x = aux.get_values::<f64, _>(..).unwrap();
        assert!(x[0].is_nan() && x[2].is_nan());
        assert_eq!([x[1], x[3]], samples);
        let q = f.variable("Qair").unwrap();
        assert_eq!(
            q.attribute_value("gapfill_humidity_fallback")
                .unwrap()
                .unwrap(),
            netcdf::AttributeValue::Str(reserved.into())
        );
        assert!(q.attribute("tabular_humidity_source").is_none());
        assert_eq!(
            q.get_values::<f64, _>(..).unwrap(),
            [0.009, -9999., -9999., 0.01]
        );
        assert_eq!(
            f.variable("Qair_gapfill_qc")
                .unwrap()
                .get_values::<i16, _>(..)
                .unwrap(),
            [0, 9, 9, 0]
        );
    }
    for name in ["time", "Qair", "site", "Tair", "unknown"] {
        assert!(stage(name, "%").is_err());
    }
    let mut rh = plan();
    rh.slots[1] = super::TabularSlot::new(2, "RH", "%");
    assert!(super::import_table_with_fallback(
        &src,
        &root.join("out"),
        &rh,
        &[],
        Some(("VPD_F_MDS", "hPa"))
    )
    .is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn uniform_uncommon_cadences_preserve_rainfall_rates_without_fake_gaps() {
    assert_eq!(super::infer_step(&[0, 2700, 8100]).unwrap(), 2700);
    assert_eq!(super::infer_step(&[0, 30, 90]).unwrap(), 30);
    for (step, second, third) in [(2700, "00:45:00", "01:30:00"), (30, "00:00:30", "00:01:00")] {
        let root = temp(&format!("uniform-{step}"));
        let src = root.join("site.csv");
        write(
            &src,
            &format!(
                "site,time,lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown\n\
                 A,2020-01-01 00:00:00,50,10,10,280,.005,100000,1,2,0,300\n\
                 A,2020-01-01 {second},50,10,10,281,.006,100010,1,2,20,301\n\
                 A,2020-01-01 {third},50,10,10,282,.007,100020,1,2,30,302\n"
            ),
        );
        let probe = super::probe_table(&src).unwrap();
        assert_eq!(probe.sites[0].step_seconds, Some(step));
        assert_eq!(probe.sites[0].inserted_steps, 0);

        let mut p = plan();
        p.step_seconds = None;
        p.slots[3].source_units = "mm".into();
        let sites = super::import_table(&src, &root.join("out"), &p).unwrap();
        let nc = netcdf::open(&sites[0].staged_path).unwrap();
        let rain = nc
            .variable("Precip")
            .unwrap()
            .get_values::<f64, _>(..)
            .unwrap();
        assert_eq!(rain, [1.0 / step as f64; 3]);
        drop(nc);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn a_single_one_second_interval_needs_confirmation() {
    assert!(super::infer_step(&[0, 1]).is_err());
    assert_eq!(super::infer_step(&[0, 1, 2]).unwrap(), 1);
}

#[test]
fn preview_counts_missing_and_invalid_separately_and_checks_late_rows() {
    let root = temp("late-outlier");
    let src = root.join("station.csv");
    let mut text = String::from("TA[K],Psurf[Pa],RH[%]\n");
    text.push_str(&"287.5,101300,-9999\n".repeat(4096));
    text.push_str("14.35,1013,75\nmissing,broken,80\ninf,NA,90\n");
    write(&src, &text);
    let probe = super::preview_table(&src).unwrap();
    let air = &probe.stats[0];
    assert_eq!(
        (air.min, air.min_row, air.median),
        (Some(14.35), Some(4097), Some(287.5))
    );
    assert_eq!(
        (air.count, air.missing, air.invalid, air.first_invalid),
        (4097, 1, 1, Some(4099))
    );
    let pressure = &probe.stats[1];
    assert_eq!(
        (pressure.min_row, pressure.first_invalid),
        (Some(4097), Some(4098))
    );
    for slot in [0, 2] {
        assert!(probe.slots[slot]
            .review
            .iter()
            .any(|reason| reason == "range"));
    }
    assert_eq!(probe.stats[2].median, Some(80.));
    assert_eq!(probe.stats[2].missing, 4096);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn repeated_scales_survive_bad_extremes_and_do_not_change_unit_inference() {
    let root = temp("repeated-scales");
    let src = root.join("station.csv");
    let mut text = String::from("TA[K],Psurf[Pa],Qair[g/kg]\n");
    text.push_str(&"287.5,101300,8\n".repeat(4096));
    text.push_str(
        "-9999,NA,\n-7777,-7777,-7777\n14.35,1013,0.008\n16,1012,0.007\nNA,101.3,0\n,101.4,0\n",
    );
    write(&src, &text);
    let probe = super::preview_table(&src).unwrap();
    let bands = |i: usize| {
        probe.stats[i]
            .scale_groups
            .iter()
            .filter(|g| g.slot == [1, 3, 2][i])
            .map(|g| (g.unit, g.count, g.row, g.value))
            .collect::<Vec<_>>()
    };
    assert_eq!(bands(0), [("K", 4096, 1, 287.5), ("degC", 2, 4099, 14.35)]);
    assert_eq!(
        bands(1),
        [
            ("Pa", 4096, 1, 101300.),
            ("hPa/mmHg", 2, 4099, 1013.),
            ("kPa", 2, 4101, 101.3)
        ]
    );
    assert_eq!(bands(2), [("g/kg", 4096, 1, 8.), ("kg/kg", 2, 4099, 0.008)]);
    assert_eq!(probe.slots[0].units.as_deref(), Some("K"));
    assert_eq!(probe.slots[1].units.as_deref(), Some("g/kg"));
    assert_eq!(probe.slots[2].units.as_deref(), Some("Pa"));
    let normal = super::ColumnStats::from_values([287.5, 290., -9999., 15., f64::NAN].into_iter());
    assert!(normal.scale_groups.is_empty());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn solar_noon_uses_interval_midpoints_and_screened_canonical_flux() {
    for (label, shift) in [
        ("time", 0.5),
        ("TIMESTAMP_START", 0.5),
        ("TIMESTAMP_END", -0.5),
    ] {
        let root = temp(&format!("solar-{label}"));
        let src = root.join("site.csv");
        let mut csv = format!("site,{label},lat,lon,landtype,Tair,Qair,Psurf,Precip,Wind,SWdown,LWdown,SWdown_gapfill_qc\n");
        for i in 0..96 {
            let day = 1 + i / 24;
            let hour = i % 24;
            let cosine = ((hour as f64 + shift - 12.) * std::f64::consts::PI / 12.).cos();
            let sw = match hour {
                1 => 9999.,
                2 => 10.,
                3 => 1.7,
                _ => 0.9 * cosine.max(0.).powi(2),
            };
            let qc = if hour == 3 { 9 } else { 0 };
            csv.push_str(&format!(
                "A,2020-01-{day:02} {hour:02}:00,39,120,10,280,.005,100000,0,2,{sw},300,{qc}\n"
            ));
        }
        write(&src, &csv);
        let mut p = plan();
        p.time_column = label.into();
        p.step_seconds = None;
        p.slots[5].source_units = "kW/m2".into();
        let site = super::import_table(&src, &root.join("Forcing"), &p)
            .unwrap()
            .remove(0);
        assert_eq!(site.timezone_source, "solar_noon_inferred_offset");
        assert_eq!(site.timezone_offset_hours, Some(8.0));
        let _ = std::fs::remove_dir_all(root);
    }
}
