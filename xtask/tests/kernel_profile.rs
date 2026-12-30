use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .canonicalize()
        .expect("repo root")
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(root().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

fn make_line_continuations_one_line(text: &str) -> String {
    let mut out = String::new();
    let mut continued = false;
    for raw in text.lines() {
        let line = raw.trim_end();
        if continued {
            out.push(' ');
        }
        if let Some(stripped) = line.strip_suffix('\\') {
            out.push_str(stripped.trim_end());
            continued = true;
        } else {
            out.push_str(line);
            out.push('\n');
            continued = false;
        }
    }
    out
}

fn make_var_raw(text: &str, name: &str) -> String {
    let prefix = format!("{name} ");
    for line in make_line_continuations_one_line(text).lines() {
        let line = line.trim_start();
        if !line.starts_with(&prefix) {
            continue;
        }
        if let Some((_, value)) = line.split_once('=') {
            return value.trim().to_string();
        }
    }
    panic!("missing Make variable {name}");
}

fn make_var(text: &str, name: &str) -> String {
    let mut value = make_var_raw(text, name);
    for _ in 0..4 {
        let Some(start) = value.find("$(") else { break };
        let rest = &value[start + 2..];
        let Some(end) = rest.find(')') else { break };
        let var = &rest[..end];
        let replacement = make_var_raw(text, var);
        value.replace_range(start..start + 3 + end, &replacement);
    }
    value
}

fn tokens(flags: &str) -> Vec<&str> {
    flags.split_whitespace().collect()
}

fn assert_has_all(flags: &str, required: &[&str]) {
    let tokens = tokens(flags);
    for flag in required {
        assert!(tokens.contains(flag), "{flags:?} missing {flag}");
    }
}

fn assert_has_none(flags: &str, forbidden: &[&str]) {
    let tokens = tokens(flags);
    for flag in forbidden {
        assert!(
            !tokens.contains(flag),
            "{flags:?} should not contain {flag}"
        );
    }
}

#[test]
fn makeoptions_default_to_production_o2_and_keep_debug_profiles() {
    for (rel, debug_checks) in [
        (
            "vendor/CoLM202X/include/Makeoptions.Mac-arm",
            [
                "-O0",
                "-C",
                "-fbounds-check",
                "-ffpe-trap=invalid,zero,overflow",
                "-fbacktrace",
                "-fdump-core",
            ]
            .as_slice(),
        ),
        (
            "vendor/CoLM202X/include/Makeoptions.github",
            [
                "-O0",
                "-fcheck=all",
                "-ffpe-trap=invalid,zero,overflow",
                "-fbacktrace",
            ]
            .as_slice(),
        ),
        (
            "oracle/scripts/makeoptions/Makeoptions.msys2",
            [
                "-O0",
                "-fcheck=all",
                "-ffpe-trap=zero,overflow",
                "-fbacktrace",
            ]
            .as_slice(),
        ),
    ] {
        let makeoptions = read(rel);
        assert!(
            makeoptions.contains("COLM_KERNEL_PROFILE ?= production"),
            "{rel}: default kernel profile must be production"
        );

        let production = make_var(&makeoptions, "FOPTS_PRODUCTION");
        assert_has_all(&production, &["-O2"]);
        assert_has_none(&production, &["-fcheck=all", "-fbounds-check", "-C"]);

        let debug = make_var(&makeoptions, "FOPTS_DEBUG");
        assert_has_all(&debug, debug_checks);
    }

    let msys2 = read("oracle/scripts/makeoptions/Makeoptions.msys2");
    assert_has_none(&make_var(&msys2, "FOPTS_PRODUCTION"), &["-g"]);
    assert_has_all(&make_var(&msys2, "FOPTS_DEBUG"), &["-g"]);

    let script = read("oracle/scripts/build_kernel.sh");
    let strip_pos = script
        .find("strip --strip-debug")
        .expect("build_kernel.sh must strip debug sections on Windows production kernels");
    let sha_pos = script
        .find("\"sha256\":")
        .expect("build_kernel.sh must write sha256 into manifest.json");
    assert!(
        strip_pos < sha_pos,
        "Windows debug stripping must happen before computing manifest sha256 hashes"
    );
}

#[test]
fn kernel_build_passes_profile_to_make_and_manifest() {
    let script = read("oracle/scripts/build_kernel.sh");
    assert!(
        script.contains("PROFILE=\"${COLM_KERNEL_PROFILE:-production}\"")
            || script.contains("COLM_KERNEL_PROFILE=\"${COLM_KERNEL_PROFILE:-production}\"")
            || script.contains("COLM_KERNEL_PROFILE=\"${COLM_KERNEL_PROFILE-production}\""),
        "build_kernel.sh must default the kernel profile to production"
    );
    assert!(
        script.contains("COLM_KERNEL_PROFILE=\"$PROFILE\"")
            || script.contains("COLM_KERNEL_PROFILE=\"$COLM_KERNEL_PROFILE\""),
        "make invocation must receive COLM_KERNEL_PROFILE"
    );
    assert!(
        script.contains(r#""build_profile": "$PROFILE""#)
            || script.contains(r#""kernel_profile": "$COLM_KERNEL_PROFILE""#),
        "manifest.json must record the selected kernel profile"
    );
}

#[test]
fn crop_preset_is_real_cropon_kernel() {
    let script = read("oracle/scripts/build_kernel.sh");
    assert!(script.contains("crop)    ARGS=(SinglePoint LULC_IGBP CaMaOFF CROPON)"));
    assert!(script.contains("CROPON) echo CROP"));
    assert!(
        script.contains("/*) OUT_BASE=\"$OUTDIR\"")
            && script.contains("BUILD=\"$OUT_BASE/build-$PRESET\"")
            && script.contains("DEST=\"$OUT_BASE/$PRESET\""),
        "an absolute output directory must not be prefixed with the repository path"
    );
}

#[test]
fn spatial_presets_use_flat_spmd_and_keep_river_lake_routing() {
    let script = read("oracle/scripts/build_kernel.sh");
    for (preset, grid) in [
        ("latlon", "GRID"),
        ("unstructured", "UNSTRUCTURED"),
        ("catchment", "CATCHMENT"),
    ] {
        let line = script
            .lines()
            .find(|line| line.trim_start().starts_with(&format!("{preset})")))
            .unwrap_or_else(|| panic!("missing {preset} build preset"));
        assert!(
            line.contains(&format!("ARGS=({grid} ")),
            "{preset} must build its matching CoLM grid mode"
        );
    }
    assert!(script.contains("#define FLAT_SPMD"));
    assert!(script.contains("spatial kernel must enable USEMPI"));
    assert!(script.contains("GRID/UNSTRUCTURED must enable GridRiverLakeFlow"));
    assert!(script.contains("CATCHMENT must enable CatchLateralFlow"));

    let pushdata = read("vendor/CoLM202X/share/MOD_WorkerPushData.F90");
    for request in 1..=3 {
        assert!(pushdata.contains(&format!(
            "CALL mpi_wait(request({request}), MPI_STATUS_IGNORE, p_err)"
        )));
    }
}

#[test]
fn release_and_ci_cover_crop_kernel_bundle() {
    let release = read(".github/workflows/release.yml");
    // 站点三档（default / usgs / crop）加空间 3 网格 × 4 能力（普通 / usgs / crop /
    // hyperspectral）。`-hyper` 三个由 `8ee597e` 引入 release；`bgc` 与 `urban` 不在
    // 这份清单里，它们与 `default` 是同一份 generator_args（见 kernels/*/manifest.json）。
    let release_presets = "default usgs crop latlon latlon-usgs latlon-crop latlon-hyper unstructured unstructured-usgs unstructured-crop unstructured-hyper catchment catchment-usgs catchment-crop catchment-hyper";
    assert_eq!(
        read("oracle/scripts/kernel-presets.config").trim(),
        release_presets
    );
    assert_eq!(release.matches("for p in $(cat oracle/scripts/kernel-presets.config); do ./oracle/scripts/build_kernel.sh").count(), 2);
    assert!(release.contains("for p in $(cat ../../oracle/scripts/kernel-presets.config); do"));
    let bundle = read("gui/src-tauri/tauri.bundle.conf.json");
    assert!(bundle.contains("python3 ../oracle/scripts/ensure_native_kernels.py"));
    let ensure = read("oracle/scripts/ensure_native_kernels.py");
    assert!(ensure.contains("stage_mpi_runtime.sh"));
    assert!(ensure.contains("[str(launcher), '-n', '1', 'hostname']"));
    assert!(release.contains("git make python"));
    assert!(release.contains(
        "- name: Bundle (Unix)\n        if: runner.os != 'Windows'\n        shell: bash"
    ));
    assert!(release.contains(
        "- name: Bundle (Windows)\n        if: runner.os == 'Windows'\n        shell: msys2 {0}"
    ));
    assert_eq!(
        release
            .matches("run: bash ../../scripts/bundle-release.sh")
            .count(),
        2
    );
    assert!(read("scripts/bundle-release.sh").contains("cargo tauri build \"${config[@]}\""));
    assert!(read(".github/workflows/windows-kernel.yml").contains("            python\n"));
    let ci = read(".github/workflows/ci.yml");
    assert!(ci.contains("--config tauri.bundle.conf.json --config tauri.bundle-smoke.conf.json"));

    let crop_example = "US-Ne3_2002-2003_FLUXNET2015_CROP";
    assert_eq!(
        release.matches(crop_example).count(),
        1,
        "CROP example asset block must use the canonical name once, without duplicates"
    );
    assert!(
        release.contains("Runtime/ndep/fndep_colm_hist_simyr1849-2006_1.9x2.5_c100428.nc"),
        "release bundle check must include the CROP runtime dependency"
    );

    let ci = read(".github/workflows/ci.yml");
    assert!(
        ci.contains("cargo test -p xtask --test kernel_profile"),
        "CI must run the kernel/release profile contract tests"
    );
    assert!(
        ci.contains("for p in default crop; do ./oracle/scripts/build_kernel.sh \"$p\"; done"),
        "golden CI must compile the CROP kernel as well as default"
    );

    let windows = read(".github/workflows/windows-kernel.yml");
    assert!(
        windows.contains(
            "for p in default crop unstructured; do ./oracle/scripts/build_kernel.sh \"$p\"; done"
        ),
        "Windows kernel CI must compile a flat-SPMD spatial kernel"
    );
}

#[test]
fn kernel_build_uses_portable_mpi_fortran_wrapper_names() {
    let script = read("oracle/scripts/build_kernel.sh");
    assert!(script.contains("for candidate in mpifort mpifort.openmpi mpif90 mpif90.openmpi"));
    assert!(script.contains("spatial kernel build requires mpifort/mpif90"));
    assert!(script.contains("MAKE_FF=\"$MPI_FC -fopenmp $EXTRA_FF\""));
}

#[test]
fn mpi_runtime_staging_closes_macos_dependencies_and_refreshes_hashes() {
    let script = read("oracle/scripts/stage_mpi_runtime.sh");
    assert!(script.contains("root.glob('*/manifest.json')"));
    assert!(script.contains("data['sha256'] = hashes"));
    let darwin = script.split("  Linux)").next().unwrap();
    assert!(darwin.contains("    refresh_manifests\n"));
    assert!(!script.contains("\nrefresh_manifests\n"));
    assert!(!script.contains("codesign --remove-signature"));
    assert!(script.contains("codesign --force --sign - \"$file\""));
    assert!(
        script.contains("-name \"$base\""),
        "@rpath deps like libgcc_s can live below lib/gcc/current, not only */lib"
    );
    assert!(script.contains("install_name_tool -change \"$dep\" \"@rpath/$base\""));
}

#[test]
fn release_smokes_staged_flat_mpi_kernel_with_two_ranks() {
    let release = read(".github/workflows/release.yml");
    assert!(release
        .contains("shell: msys2 {0}\n        run: ./oracle/scripts/stage_mpi_runtime.sh kernels"));
    assert!(release.contains("COLM_KERNEL_DIR: ${{ github.workspace }}/kernels/latlon"));
    assert!(release.contains("COLM_KERNEL_RANKS: 2"));
    assert!(release.contains("cargo test -p colm-kernel a_real_kernel_can_actually_be_spawned"));
}

#[test]
fn release_installs_the_official_windows_mpi_runtime() {
    let release = read(".github/workflows/release.yml");
    let install = release
        .split("- name: Microsoft MPI launcher (Windows)")
        .nth(1)
        .expect("Windows MPI install step")
        .split("- name:")
        .next()
        .unwrap();
    assert!(!install.contains("choco install msmpi"));
    assert!(install.contains("https://download.microsoft.com/download/"));
    assert!(install.contains("Get-FileHash") && install.contains("SHA256"));
    assert!(install.contains("Start-Process") && install.contains("-Wait -PassThru"));
    assert!(install.contains("ExitCode") && install.contains("throw"));
    assert!(install.contains("Test-Path") && install.contains("mpiexec.exe"));
}

#[test]
fn release_only_requires_apple_silicon_on_macos() {
    let release = read(".github/workflows/release.yml");
    assert!(release
        .contains("os: macos-latest\n            label: macos-aarch64\n            arch: arm64"));
    assert!(!release.contains("macos-15-intel"));
    assert!(!release.contains("macos-x86_64"));
    assert!(!release.contains("_x64.dmg"));
    assert!(release.contains("for suffix in _aarch64.dmg .AppImage .deb .rpm .msi .exe;"));

    let script = read("oracle/scripts/build_kernel.sh");
    assert!(script.contains("Darwin-arm64"));

    let makeoptions = read("vendor/CoLM202X/include/Makeoptions.Mac-arm");
    assert!(makeoptions.contains("NETCDF_PREFIX ?= $(shell brew --prefix)"));
}

#[cfg(unix)]
#[test]
fn prebuilt_engine_metadata_rejects_stale_or_changing_source() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    fn executable(path: &std::path::Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let temp = std::env::temp_dir().join(format!(
        "colm-prebuilt-identity-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let source = temp.join("source");
    let tools = temp.join("tools");
    std::fs::create_dir_all(source.join("xtask")).unwrap();
    std::fs::create_dir_all(tools.join("bin")).unwrap();
    let identity = temp.join("source-id");
    let original = "0123456789abcdef";
    std::fs::write(&identity, original).unwrap();
    executable(&tools.join("cargo/bin/rustup"), "#!/bin/sh\nexit 0\n");
    executable(
        &tools.join("cargo/bin/cargo-zigbuild"),
        "#!/bin/sh\nexit 0\n",
    );
    executable(
        &tools.join("zig/ziglang/zig"),
        "#!/bin/sh\necho fixture-zig\n",
    );
    executable(
        &tools.join("cargo/bin/rustc"),
        "#!/bin/sh\necho fixture-rustc\n",
    );
    executable(
        &tools.join("cargo/bin/cargo"),
        r#"#!/bin/sh
set -eu
if [ "$1" = run ]; then cat "$FIXTURE_ID"; exit 0; fi
[ "$1" = zigbuild ]
while [ "$1" != --target ]; do shift; done
shift
triple=${1%%.*}
mkdir -p "$CARGO_TARGET_DIR/$triple/release"
for binary in colm-cli mksrfdata-rs mkinidata-rs colm-rs; do
  echo fixture > "$CARGO_TARGET_DIR/$triple/release/$binary"
done
if [ "${FIXTURE_MUTATE:-0}" = 1 ]; then echo fedcba9876543210 > "$FIXTURE_ID"; fi
"#,
    );
    let run = |name: &str, mutate: bool| {
        Command::new("bash")
            .arg(root().join("scripts/build-engine-linux.sh"))
            .arg(&source)
            .arg(temp.join(name))
            .arg(&tools)
            .arg("x86_64")
            .env("FIXTURE_ID", &identity)
            .env("FIXTURE_MUTATE", if mutate { "1" } else { "0" })
            .output()
            .unwrap()
    };
    let success = run("valid", false);
    assert!(
        success.status.success(),
        "{}",
        String::from_utf8_lossy(&success.stderr)
    );
    let metadata = Command::new("tar")
        .args(["-xOf"])
        .arg(temp.join("valid/colm-engine-linux-x86_64.tar.gz"))
        .arg("./ENGINE")
        .output()
        .unwrap();
    assert!(metadata.status.success());
    assert!(String::from_utf8_lossy(&metadata.stdout)
        .lines()
        .any(|line| line == format!("source={original}")));
    std::fs::write(source.join(".colm-snapshot-id"), "fedcba9876543210").unwrap();
    let stale = run("stale", false);
    assert!(!stale.status.success());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("differs from its uploaded snapshot"));
    assert!(!temp.join("stale/colm-engine-linux-x86_64.tar.gz").exists());
    std::fs::remove_file(source.join(".colm-snapshot-id")).unwrap();
    let changed = run("changed", true);
    assert!(!changed.status.success());
    assert!(String::from_utf8_lossy(&changed.stderr).contains("source changed during compilation"));
    assert!(!temp
        .join("changed/colm-engine-linux-x86_64.tar.gz")
        .exists());
    std::fs::remove_dir_all(temp).unwrap();
}
