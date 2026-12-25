use crate::{all, find, Default, FieldKind};

#[test]
fn the_table_has_the_measured_number_of_fields() {
    // 实测：297 个顶层标量 + 4 个派生类型共 535 个成员，合计 832。
    // 三个调试宏改成运行时开关后新增了 DEF_USE_CoLMDEBUG /
    // DEF_USE_RangeCheck / DEF_USE_SrfdataDiag，顶层数从 202 变 205；
    // 土壤水力方案改成运行时开关后新增了 DEF_USE_Campbell_SOIL_MODEL
    // （extend_interception 没有对应的开关，见 MOD_Namelist.F90 里的说明），
    // 顶层数从 205 变 206；材料子系统改成运行时开关时新增过
    // @@DEF_USE_MATERIAL@@（上游 7d2fca93 又把它拆成 DEF_USE_ISOTOPE /
    // DEF_USE_METHANE / DEF_USE_NH4_LEACHING），顶层数从 206 变 207；LULC/BGC/CROP/URBAN/LULCC
    // 那组改造新增了 DEF_USE_BGC、DEF_USE_CROP、DEF_USE_LULCC 三个
    // （DEF_USE_USGS/DEF_USE_IGBP/DEF_USE_LCT/DEF_USE_PFT/DEF_USE_PC
    // 早就在 MOD_Namelist.F90 里声明了，不算新增，只是从死代码变成
    // 真正被读/被用），顶层数从 207 变 210；臭氧文件从硬编码运行时目录
    // 改为可选择的 DEF_file_Ozone 后，顶层数从 210 变 211；五个算例级
    // 气孔导度调参覆盖项使顶层数从 211 变 216；随后把原来写死的
    // 水热、植物水力、臭氧与强迫降尺度 28 个核心系数改成专家模式
    // 运行时参数，顶层数从 216 变 244；MOD_Const_LC 的 39 个可调地类
    // 常量新增为稀疏 SinglePoint 覆盖后，顶层数从 244 变 283；冻结土壤、
    // TOPMODEL、Simple VIC、积雪覆盖与灌溉的 13 个运行时系数使其变为 296；
    // CROP 单点播种日覆盖项使其变为 297。PR #504（FIRE）给 `history_var_type` 加了 104 个火诊断开关，
    // 总数到 944（顶层不变）。PR #507 加了 `DEF_HIST_grid_as_model_mesh`，顶层 305 变 306、总数 945。
    // 河湖汇流改成运行时开关（`DEF_USE_GridRiverLakeFlow`），顶层 306 变 307、总数 946。
    // 气孔五张表按地类改（`DEF_LC_GRADM/BINTER/G1/G0/LAMBDA`），顶层 307 变 312、总数 951。
    // 上游 7d2fca93 把 material 子系统改名 MaterialTransport：删除 31 个旧顶层字段
    // （30 个 `@@DEF_MATERIAL_@@*` 加 `@@DEF_USE_MATERIAL@@`，另有 `DEF_URBAN_geom_data` 被上游去掉），
    // 新增 44 个（材料运移的 `DEF_USE_ISOTOPE`/`DEF_SOLUTE_*`/`DEF_MT_*`/`DEF_ISO_*`、
    // rawdata 的 `DEF_rawdata_namelist`/`DEF_USE_GLC30`/`DEF_USE_ESACCI` 等），
    // 顶层 312 变 325、总数 964。
    // 上游 25a324db 新增 `DEF_USE_SatelliteEmissivity`，顶层 325 变 326、总数 965。
    // 新增 `DEF_PC_RAD_1D`，顶层 326 变 327、总数 966。
    // 若这个数再变了，要么上游改了，要么生成器漏了 —— 两种都必须有人看一眼。
    let total = all().len();
    assert!(
        (900..=1000).contains(&total),
        "expected roughly 966 fields, got {total}"
    );
    let top = all().iter().filter(|f| f.owner.is_none()).count();
    assert_eq!(top, 327, "top-level count changed");
}

#[test]
fn a_known_scalar_is_described_correctly() {
    let f = find("DEF_CASE_NAME").expect("DEF_CASE_NAME must be in the schema");
    assert!(matches!(f.kind, FieldKind::Character { .. }));
    assert!(f.owner.is_none());
}

#[test]
fn a_derived_type_member_carries_its_owner() {
    let f = find("DEF_forcing%dataset").expect("must be in the schema");
    assert_eq!(f.owner, Some("nl_forcing_type"));
}

#[test]
fn an_array_field_records_its_arity() {
    // fprefix(8) —— GUI 要知道它有 8 槽，且第 5 槽在 POINT 下是 'NULL'
    let f = find("DEF_forcing%fprefix").expect("must be in the schema");
    assert_eq!(f.arity, Some(8));
}

#[test]
fn defaults_are_recorded_exactly_as_colm_declares_them() {
    // schema 逐字记录内核默认：臭氧必须显式启用；植被积雪则按新版冠层路径开启。
    assert_eq!(
        find("DEF_USE_OZONEDATA").map(|f| f.default),
        Some(Default::Logical(false))
    );
    assert_eq!(
        find("DEF_VEG_SNOW").map(|f| f.default),
        Some(Default::Logical(true))
    );
    assert_eq!(
        find("DEF_Runoff_SCHEME").map(|f| f.default),
        Some(Default::Integer(3))
    );
}

#[test]
fn no_local_variable_leaked_into_the_schema() {
    // MOD_Namelist.F90 里有 8 个不含 '=' 的声明（7 个不同名字），
    // 它们是子程序局部变量与哑元
    // （nlfile / fexists / ivar / ierr / iomesg / set_defaults / onoff），
    // 不是配置字段。生成器必须靠作用域排除它们 —— 靠 intent(...) 属性过滤
    // 是不够的，因为 fexists / ivar / ierr / iomesg 都没有 intent。
    for leaked in [
        "nlfile",
        "fexists",
        "ivar",
        "ierr",
        "iomesg",
        "set_defaults",
        "onoff",
    ] {
        assert!(
            find(leaked).is_none(),
            "{leaked} is a subroutine local, not a config field"
        );
    }
}

#[test]
fn the_history_type_contributes_the_bulk_of_the_table() {
    let n = all()
        .iter()
        .filter(|f| f.owner == Some("history_var_type"))
        .count();
    // 482 + PR #504 的 104 个火诊断量。
    assert_eq!(n, 482 + 104, "history_var_type member count changed");
}

#[test]
fn lookup_ignores_case_the_way_fortran_does() {
    // MOD_Namelist.F90 声明的是 DEF_HIST_vars_out_default，而 CoLM 自己入库的
    // 算例文件多数写成 DEF_hist_vars_out_default —— 两种写法它都能跑。
    let want = find("DEF_HIST_vars_out_default").expect("declared in MOD_Namelist.F90");
    for probe in [
        "DEF_hist_vars_out_default",
        "def_hist_vars_out_default",
        "DEF_HIST_VARS_OUT_DEFAULT",
    ] {
        assert_eq!(
            find(probe).map(|f| f.name),
            Some(want.name),
            "{probe} should resolve to the same field"
        );
    }
}

#[test]
fn no_two_fields_differ_only_in_case() {
    // 大小写不敏感的查找只有在名字集合本身无歧义时才是对的。
    // 这条守住那个前提：上游哪天加一个只差大小写的重名字段，
    // find 会静默地只返回其中一个，而这里会先炸。
    let mut seen = std::collections::HashMap::new();
    let mut clashes = Vec::new();
    for f in all() {
        if let Some(prev) = seen.insert(f.name.to_ascii_lowercase(), f.name) {
            clashes.push(format!("{prev} vs {}", f.name));
        }
    }
    assert!(clashes.is_empty(), "names collide once folded: {clashes:?}");
}

#[test]
fn the_single_point_section_is_in_the_table() {
    // MOD_Namelist.F90 的 Part 3 用 SITE_ / USE_SITE_ 前缀，而生成器原先
    // 按 `DEF_` 白名单收字段，于是把整个单点段滤掉了 —— 在一个专做单点的
    // 项目里。这 21 个是那一段的全部。
    let want = [
        "SITE_fsitedata",
        "SITE_lon_location",
        "SITE_lat_location",
        "SITE_landtype",
        "USE_SITE_landtype",
        "USE_SITE_pctpfts",
        "USE_SITE_pctcrop",
        "USE_SITE_htop",
        "USE_SITE_LAI",
        "USE_SITE_lakedepth",
        "USE_SITE_soilreflectance",
        "USE_SITE_soilparameters",
        "USE_SITE_dbedrock",
        "USE_SITE_topography",
        "USE_SITE_urban_geometry",
        "USE_SITE_urban_ecology",
        "USE_SITE_urban_radiation",
        "USE_SITE_urban_thermal",
        "USE_SITE_urban_human",
        "USE_SITE_HistWriteBack",
        "USE_SITE_ForcingReadAhead",
    ];
    for n in want {
        let f = find(n).unwrap_or_else(|| panic!("{n} missing from the schema"));
        assert_eq!(f.group, Some("nl_colm"), "{n}");
    }
}

#[test]
fn the_three_aggregation_switches_are_in_the_table() {
    // 与单点段一样，只因为不叫 DEF_ 就被滤掉了。
    for n in [
        "USE_srfdata_from_3D_gridded_data",
        "USE_srfdata_from_larger_region",
        "USE_zip_for_aggregation",
    ] {
        assert_eq!(find(n).and_then(|f| f.group), Some("nl_colm"), "{n}");
    }
}

#[test]
fn a_field_nobody_can_set_is_marked_as_such() {
    // 这 6 个有声明、有默认值，但不在任何 namelist 组里。
    // DEF_dir_history 更进一步：MOD_Namelist.F90:1406 用 DEF_dir_output 与
    // DEF_CASE_NAME 无条件把它覆盖掉。GUI 给这种字段一个输入框就是在骗人。
    for n in [
        "DEF_dir_history",
        "DEF_dir_landdata",
        "DEF_dir_restart",
        "DEF_USE_IGBP",
        "DEF_USE_USGS",
        "DEF_Wetland_finundation_scheme",
    ] {
        let f = find(n).unwrap_or_else(|| panic!("{n} should still be in the table"));
        assert_eq!(f.group, None, "{n} is not settable from any namelist");
    }
}

#[test]
fn members_inherit_the_group_of_their_container() {
    // 这条决定 GUI 把一个字段写进哪个文件：强迫场字段进 nl_colm_forcing，
    // 输出变量开关进 nl_colm_history，其余进主 namelist。
    assert_eq!(
        find("DEF_forcing%dataset").unwrap().group,
        Some("nl_colm_forcing")
    );
    assert_eq!(
        find("DEF_hist_vars%xy_us").unwrap().group,
        Some("nl_colm_history")
    );
    assert_eq!(
        find("DEF_simulation_time%start_year").unwrap().group,
        Some("nl_colm")
    );
    assert_eq!(find("DEF_domain%edges").unwrap().group, Some("nl_colm"));
}

#[test]
fn a_former_macro_guarded_member_is_still_a_field() {
    // DEF_file_GIEMS 曾包在 #if (defined MATERIAL) && (defined BGC) 里；上游
    // 7d2fca93 去掉守卫后它仍在 nl_colm 里。解析器对守卫行的处理（跳过守卫、
    // 成员照收）不能因为这里没有守卫了就退回成丢字段。
    assert_eq!(
        find("DEF_file_GIEMS").and_then(|f| f.group),
        Some("nl_colm")
    );
}

#[test]
fn a_use_statement_is_not_a_field() {
    // `USE, intrinsic :: ieee_arithmetic` 会被声明扫描器当成一个声明。
    // 原先靠 `DEF_` 白名单顺带挡住；改用 namelist 判据之后，它自然落选 ——
    // 因为它不在任何 namelist 组里。这条守住那个「顺带」不再是巧合。
    assert!(find("ieee_arithmetic").is_none());
}
