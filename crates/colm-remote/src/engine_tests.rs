use super::*;

#[test]
fn source_upload_directory_is_private_and_refuses_existing_paths() {
    let root = std::env::temp_dir().join(format!(
        "colm-upload-private-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    create_source_upload_directory(&root).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&root).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    let existing = root.join("existing");
    std::fs::create_dir(&existing).unwrap();
    let sentinel = existing.join("source.tar.gz");
    std::fs::write(&sentinel, b"must survive").unwrap();
    assert!(create_source_upload_directory(&existing).is_err());
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"must survive");
    assert!(create_source_upload_directory(&sentinel).is_err());
    #[cfg(unix)]
    {
        let redirected = root.join("redirected");
        std::os::unix::fs::symlink(&existing, &redirected).unwrap();
        assert!(create_source_upload_directory(&redirected).is_err());
        assert!(std::fs::symlink_metadata(&redirected)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"must survive");
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn packing_rejects_changed_sources_without_replacing_previous_output() {
    let root = std::env::temp_dir().join(format!("colm-stale-pack-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("crates")).unwrap();
    std::fs::write(root.join("Cargo.lock"), "lock").unwrap();
    std::fs::write(root.join("crates/main.rs"), "original").unwrap();
    assert!(Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["init", "-q"])
        .status()
        .unwrap()
        .success());
    let original = snapshot(&Source::Checkout(root.clone())).unwrap();
    let archive = root.join("source.tar.gz");
    pack_source(&original, &archive).unwrap();
    let previous = std::fs::read(&archive).unwrap();
    std::fs::write(root.join("crates/main.rs"), "changed").unwrap();
    let error = pack_source(&original, &archive).unwrap_err();
    assert!(error.to_string().contains("source changed"), "{error:#}");
    assert_eq!(std::fs::read(&archive).unwrap(), previous);
    let missing = root.join("new.tar.gz");
    assert!(pack_source(&original, &missing).is_err());
    assert!(!missing.exists());
    assert!(!std::fs::read_dir(&root).unwrap().any(|entry| entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with(".colm-source-stage-")));
    let current = snapshot(&Source::Checkout(root.clone())).unwrap();
    pack_source(&current, &archive).unwrap();
    assert_eq!(tarball_content_id(&archive).unwrap(), current.id);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn source_identity_schema_preserves_legacy_and_binds_embedded_inputs() {
    let root = std::env::temp_dir().join(format!("colm-source-schema-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("crates/example/src")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
    std::fs::write(
        root.join("crates/example/src/lib.rs"),
        "pub fn example() {}\n",
    )
    .unwrap();
    let legacy = source_content_sha256(&root).unwrap();
    assert_eq!(
        legacy,
        "7ae8a3f9ec8c9b5c7eda55c1620c0b6ec629f05dc2acaef979336e8bb333d476"
    );
    let inputs = [
        "vendor/CoLM202X/run/forcing/CLDAS.nml",
        "crates/colm-srfdata/data/LUCY_rawdata.nc",
        "crates/colm-srfdata/data/NCAR_urban_properties.nc",
    ];
    for file in inputs {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "original").unwrap();
    }
    std::fs::write(root.join(".gitattributes"), "* text=auto eol=lf\n").unwrap();
    assert_eq!(source_content_sha256(&root).unwrap(), legacy);
    let marker = root.join(SOURCE_IDENTITY_FILE);
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    std::fs::write(&marker, include_str!("../source-identity.json")).unwrap();
    let expanded = source_content_sha256(&root).unwrap();
    assert_ne!(expanded, legacy);
    for file in inputs {
        std::fs::write(root.join(file), "modified").unwrap();
        assert_ne!(source_content_sha256(&root).unwrap(), expanded, "{file}");
        std::fs::write(root.join(file), "original").unwrap();
        assert_eq!(source_content_sha256(&root).unwrap(), expanded);
    }
    std::fs::create_dir_all(root.join("vendor/data")).unwrap();
    std::fs::write(root.join("vendor/data/unrelated.nc"), "bulk data").unwrap();
    assert_eq!(source_content_sha256(&root).unwrap(), expanded);
    assert!(Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["init", "-q"])
        .status()
        .unwrap()
        .success());
    let source = snapshot(&Source::Checkout(root.clone())).unwrap();
    let archive = root.join("source.tar.gz");
    pack_source(&source, &archive).unwrap();
    let unpacked = root.join("unpacked");
    unpack_source(&archive, &unpacked).unwrap();
    assert_eq!(source_content_sha256(&unpacked).unwrap(), expanded);
    assert_eq!(tarball_content_id(&archive).unwrap(), source.id);
    let cache = root.join("content-cache");
    // A pre-upgrade memo must not bypass the expanded source inventory.
    let fingerprint = tree_fingerprint(&unpacked, &[]).unwrap();
    std::fs::write(&cache, format!("{fingerprint} {legacy}\n")).unwrap();
    assert_eq!(
        cached_source_content_sha256(&unpacked, &cache).unwrap(),
        expanded
    );
    assert!(std::fs::read_to_string(&cache)
        .unwrap()
        .starts_with("source-identity-v2:"));
    for invalid in ["{", "{\"schema\":3}", "{\"schema\":1}", "{}"] {
        std::fs::write(&marker, invalid).unwrap();
        assert!(source_content_sha256(&root).is_err(), "{invalid}");
        assert!(
            snapshot(&Source::Checkout(root.clone())).is_err(),
            "{invalid}"
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn source_identity_tracks_fortran_include_content() {
    let root = std::env::temp_dir().join(format!(
        "colm-source-include-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let include = root.join("vendor/CoLM202X/include/pft_override_fields.inc");
    std::fs::create_dir_all(include.parent().unwrap()).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
    let before = source_content_sha256(&root).unwrap();
    std::fs::write(&include, "real :: pft_parameter = 1.0\n").unwrap();
    let original = source_content_sha256(&root).unwrap();
    assert_ne!(original, before);
    std::fs::write(&include, "real :: pft_parameter = 2.0\n").unwrap();
    assert_ne!(source_content_sha256(&root).unwrap(), original);
    std::fs::write(&include, "real :: pft_parameter = 1.0\n").unwrap();
    assert_eq!(source_content_sha256(&root).unwrap(), original);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cached_source_identity_is_reused_until_a_file_changes() {
    let base = std::env::temp_dir().join(format!(
        "colm-source-cache-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let root = base.join("digest");
    let cache = base.join("digest.content-sha256");
    let include = root.join("vendor/CoLM202X/include/pft_override_fields.inc");
    std::fs::create_dir_all(include.parent().unwrap()).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
    std::fs::write(&include, "real :: pft_parameter = 1.0\n").unwrap();
    let first = cached_source_content_sha256(&root, &cache).unwrap();
    assert_eq!(first, source_content_sha256(&root).unwrap());
    assert!(cache.is_file(), "the identity is remembered");
    // 记下的哈希被直接采用：把缓存里的哈希换掉，指纹不变时照用（证明没有重算）。
    let (fingerprint, _) = std::fs::read_to_string(&cache)
        .unwrap()
        .trim()
        .split_once(' ')
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
        .unwrap();
    std::fs::write(&cache, format!("{fingerprint} {}\n", "a".repeat(64))).unwrap();
    assert_eq!(
        cached_source_content_sha256(&root, &cache).unwrap(),
        "a".repeat(64)
    );
    // 改了文件，指纹变了，就重算。
    std::fs::write(&include, "real :: pft_parameter = 2.0\n").unwrap();
    let changed = cached_source_content_sha256(&root, &cache).unwrap();
    assert_eq!(changed, source_content_sha256(&root).unwrap());
    assert_ne!(changed, first);
    // 缓存文件坏了也不算错。
    std::fs::write(&cache, "garbage").unwrap();
    assert_eq!(
        cached_source_content_sha256(&root, &cache).unwrap(),
        changed
    );
    std::fs::remove_dir_all(base).unwrap();
}

#[cfg(unix)]
fn linked_source_fixture(label: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "colm-source-links-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    for (path, bytes) in [
        ("Cargo.toml", "[workspace]\n"),
        ("Cargo.lock", "lock\n"),
        ("vendor/CoLM202X/Makefile", "include include/Makeoptions\n"),
        ("vendor/CoLM202X/include/Makeoptions.github", "FF=mpif90\n"),
        (
            "vendor/CoLM202X/include/Makeoptions.alternative",
            "FF=mpif90\n",
        ),
        (
            "vendor/CoLM202X/run/scripts/batch.github.config",
            "queue=short\n",
        ),
        (
            "vendor/CoLM202X/run/scripts/machine-github.config",
            "compiler=gnu\n",
        ),
        (".github/workflows/build.yml", "compiler: gnu\n"),
    ] {
        let file = root.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, bytes).unwrap();
    }
    for (path, target) in [
        ("vendor/CoLM202X/include/Makeoptions", "Makeoptions.github"),
        (
            "vendor/CoLM202X/run/scripts/batch.config",
            "batch.github.config",
        ),
        (
            "vendor/CoLM202X/run/scripts/machine.config",
            "machine-github.config",
        ),
    ] {
        std::os::unix::fs::symlink(target, root.join(path)).unwrap();
    }
    root
}

#[cfg(unix)]
#[test]
fn real_colm_link_layout_has_one_identity_in_checkout_and_extracted_source() {
    let root = linked_source_fixture("archive");
    let git = |args: &[&str]| {
        assert!(Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(args)
            .status()
            .unwrap()
            .success())
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    let identity = source_content_sha256(&root).unwrap();
    std::fs::write(root.join(".gitignore"), "oracle/work/\n").unwrap();
    std::fs::create_dir_all(root.join("oracle/work")).unwrap();
    std::fs::write(root.join("oracle/work/stages.json"), "{\"generated\":true}").unwrap();
    assert_eq!(source_content_sha256(&root).unwrap(), identity);
    let snapshot = snapshot(&Source::Checkout(root.clone())).unwrap();
    let archive = root.join("source.tar.gz");
    pack_source(&snapshot, &archive).unwrap();
    assert_eq!(tarball_content_id(&archive).unwrap(), snapshot.id);
    let extracted = root.join("extracted");
    std::fs::create_dir(&extracted).unwrap();
    assert!(Command::new("tar")
        .args(["-xzf"])
        .arg(&archive)
        .arg("-C")
        .arg(&extracted)
        .status()
        .unwrap()
        .success());
    assert_eq!(source_content_sha256(&extracted).unwrap(), identity);
    for path in [
        "vendor/CoLM202X/include/Makeoptions",
        "vendor/CoLM202X/run/scripts/batch.config",
        "vendor/CoLM202X/run/scripts/machine.config",
    ] {
        assert_eq!(
            std::fs::read_link(root.join(path)).unwrap(),
            std::fs::read_link(extracted.join(path)).unwrap()
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn materialized_source_links_preserve_identity_without_symlink_privileges() {
    let root = std::env::temp_dir().join(format!("colm-portable-links-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let archive = root.join("source.tar.gz");
    let encoder = flate2::write::GzEncoder::new(
        std::fs::File::create(&archive).unwrap(),
        flate2::Compression::default(),
    );
    let mut builder = tar::Builder::new(encoder);
    let links = [
        ("vendor/CoLM202X/include/Makeoptions", "Makeoptions.github"),
        (
            "vendor/CoLM202X/run/scripts/batch.config",
            "batch.github.config",
        ),
        (
            "vendor/CoLM202X/run/scripts/machine.config",
            "machine-github.config",
        ),
        ("vendor/CoLM202X/include/chain", "Makeoptions"),
        ("vendor/CoLM202X/include/A", "Z"),
        ("vendor/CoLM202X/include/B", "A"),
        ("vendor/CoLM202X/include/Z", "Makeoptions.github"),
        ("oracle/link.rs", "../Cargo.toml"),
    ];
    // Links precede their targets, as they can in a real package.
    for (path, target) in links {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        builder
            .append_link(&mut header, format!("./{path}"), target)
            .unwrap();
    }
    for (path, bytes) in [
        ("Cargo.toml", "[workspace]\n"),
        ("Cargo.lock", "lock\n"),
        ("vendor/CoLM202X/include/Makeoptions.github", "FF=mpif90\n"),
        (
            "vendor/CoLM202X/run/scripts/batch.github.config",
            "queue=short\n",
        ),
        (
            "vendor/CoLM202X/run/scripts/machine-github.config",
            "compiler=gnu\n",
        ),
        ("docs/使用说明.md", "说明\n"),
    ] {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(bytes.len() as u64);
        header.set_cksum();
        builder
            .append_data(&mut header, path, bytes.as_bytes())
            .unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap();
    let extracted = root.join("缓存 with spaces");
    unpack_source_with_links(&archive, &extracted, true).unwrap();
    let metadata: std::collections::BTreeMap<String, String> =
        serde_json::from_slice(&std::fs::read(extracted.join(SOURCE_LINKS_FILE)).unwrap()).unwrap();
    assert_eq!(metadata[links[0].0], links[0].1);
    assert!(metadata.keys().all(|path| !path.contains('\\')));
    for (path, _) in links {
        assert!(std::fs::symlink_metadata(extracted.join(path))
            .unwrap()
            .is_file());
        source_file_link(&extracted, Path::new(path)).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(extracted.join("docs/使用说明.md")).unwrap(),
        "说明\n"
    );
    let identity = source_content_sha256(&extracted).unwrap();
    #[cfg(unix)]
    {
        let native = root.join("native");
        unpack_source_with_links(&archive, &native, false).unwrap();
        assert_eq!(source_content_sha256(&native).unwrap(), identity);
    }
    for args in [["init", "-q"], ["add", "-A"]] {
        assert!(Command::new("git")
            .arg("-C")
            .arg(&extracted)
            .args(args)
            .status()
            .unwrap()
            .success());
    }
    assert_eq!(source_content_sha256(&extracted).unwrap(), identity);
    let snapshot = snapshot(&Source::Checkout(extracted.clone())).unwrap();
    assert_eq!(snapshot.id, tarball_content_id(&archive).unwrap());
    let repacked = root.join("repacked.tar.gz");
    pack_source(&snapshot, &repacked).unwrap();
    assert_eq!(tarball_content_id(&repacked).unwrap(), snapshot.id);
    let cache = root.join("identity-cache");
    assert_eq!(
        cached_source_content_sha256(&extracted, &cache).unwrap(),
        identity
    );
    std::fs::write(extracted.join(links[0].0), "changed\n").unwrap();
    assert!(cached_source_content_sha256(&extracted, &cache).is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn source_extraction_rejects_unsafe_links_before_writing_files() {
    let root = std::env::temp_dir().join(format!("colm-extract-links-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    for target in ["../../outside", "/outside", "missing", "bad.rs", "."] {
        let archive = root.join("bad.tar.gz");
        let encoder = flate2::write::GzEncoder::new(
            std::fs::File::create(&archive).unwrap(),
            flate2::Compression::default(),
        );
        let mut builder = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(0);
        header.set_cksum();
        builder
            .append_data(&mut header, "Cargo.toml", &[][..])
            .unwrap();
        header.set_entry_type(tar::EntryType::Symlink);
        builder
            .append_link(&mut header, "crates/bad.rs", target)
            .unwrap();
        builder.into_inner().unwrap().finish().unwrap();
        let destination = root.join("destination");
        assert!(
            unpack_source_with_links(&archive, &destination, true).is_err(),
            "{target}"
        );
        assert!(!destination.exists());
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn source_links_require_real_directories_before_parent_traversal() {
    let root = std::env::temp_dir().join(format!("colm-link-parent-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    for (case, (target, valid)) in [
        ("target.rs/", false),
        ("target.rs/.", false),
        ("target.rs/./../target.rs", false),
        ("target.rs", true),
        ("../Cargo.toml", true),
        ("missing/../target.rs", false),
        ("target.rs/../target.rs", false),
        ("directory/../target.rs", true),
    ]
    .into_iter()
    .enumerate()
    {
        // Raw targets can end in dots, which Win32 strips from fixture directory names.
        let archive = root.join(format!("case-{case}.tar.gz"));
        let encoder = flate2::write::GzEncoder::new(
            std::fs::File::create(&archive).unwrap(),
            flate2::Compression::default(),
        );
        let mut builder = tar::Builder::new(encoder);
        for (path, bytes) in [
            ("Cargo.toml", "[workspace]\n"),
            ("crates/target.rs", "target\n"),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o644);
            header.set_size(bytes.len() as u64);
            header.set_cksum();
            builder
                .append_data(&mut header, path, bytes.as_bytes())
                .unwrap();
        }
        let mut directory = tar::Header::new_gnu();
        directory.set_entry_type(tar::EntryType::Directory);
        directory.set_mode(0o755);
        directory.set_size(0);
        directory.set_cksum();
        builder
            .append_data(&mut directory, "crates/directory", &[][..])
            .unwrap();
        let mut link = tar::Header::new_gnu();
        link.set_entry_type(tar::EntryType::Symlink);
        link.set_size(0);
        link.set_path("crates/link.rs").unwrap();
        link.as_mut_bytes()[157..157 + target.len()].copy_from_slice(target.as_bytes());
        link.set_cksum();
        builder.append(&link, &[][..]).unwrap();
        builder.into_inner().unwrap().finish().unwrap();
        assert_eq!(tarball_content_id(&archive).is_ok(), valid, "{target}");
        let portable = root.join(format!("portable-{case}"));
        assert_eq!(
            unpack_source_with_links(&archive, &portable, true).is_ok(),
            valid,
            "{target}"
        );
        if !valid {
            assert!(
                !portable.exists(),
                "invalid link {target} must fail before extraction"
            );
            std::fs::create_dir_all(portable.join("crates")).unwrap();
            std::fs::write(portable.join("Cargo.toml"), "[workspace]\n").unwrap();
            std::fs::write(portable.join("crates/target.rs"), "target\n").unwrap();
            std::fs::write(portable.join("crates/link.rs"), "target\n").unwrap();
            std::fs::write(
                portable.join(SOURCE_LINKS_FILE),
                serde_json::to_vec(&std::collections::BTreeMap::from([(
                    "crates/link.rs",
                    target,
                )]))
                .unwrap(),
            )
            .unwrap();
            assert!(source_file_link(&portable, Path::new("crates/link.rs")).is_err());
            assert!(source_file_link(
                &portable.canonicalize().unwrap(),
                Path::new("crates/link.rs")
            )
            .is_err());
            assert!(source_content_sha256(&portable).is_err());
        } else {
            assert_eq!(
                std::fs::read(portable.join("crates/link.rs")).unwrap(),
                if target == "../Cargo.toml" {
                    b"[workspace]\n".as_slice()
                } else {
                    b"target\n".as_slice()
                }
            );
            assert_eq!(
                source_file_link(
                    &portable.canonicalize().unwrap(),
                    Path::new("crates/link.rs")
                )
                .unwrap()
                .resolved_file,
                portable.join("crates").join(target).canonicalize().unwrap()
            );
        }
        #[cfg(unix)]
        {
            let native = root.join(format!("native-{case}"));
            assert_eq!(
                unpack_source_with_links(&archive, &native, false).is_ok(),
                valid,
                "{target}"
            );
            if valid {
                assert_eq!(
                    std::fs::read(native.join("crates/link.rs")).unwrap(),
                    if target == "../Cargo.toml" {
                        b"[workspace]\n".as_slice()
                    } else {
                        b"target\n".as_slice()
                    }
                );
                assert_eq!(
                    source_content_sha256(&native).unwrap(),
                    source_content_sha256(&portable).unwrap()
                );
            } else {
                assert!(
                    !native.exists(),
                    "invalid link {target} must fail before extraction"
                );
                std::fs::create_dir_all(native.join("crates")).unwrap();
                std::fs::write(native.join("Cargo.toml"), "[workspace]\n").unwrap();
                std::fs::write(native.join("crates/target.rs"), "target\n").unwrap();
                std::os::unix::fs::symlink(target, native.join("crates/link.rs")).unwrap();
                assert!(source_file_link(&native, Path::new("crates/link.rs")).is_err());
                assert!(source_content_sha256(&native).is_err());
            }
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn delivery_rejects_link_targets_outside_its_inventory() {
    let root = linked_source_fixture("excluded-target");
    std::fs::write(root.join("local-build.config"), "private configuration\n").unwrap();
    std::os::unix::fs::symlink("local-build.config", root.join("Makeoptions")).unwrap();
    assert!(Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["init", "-q"])
        .status()
        .unwrap()
        .success());
    let source = Source::Checkout(root.clone());
    assert!(snapshot(&source)
        .unwrap_err()
        .to_string()
        .contains("delivery inventory"));
    let files = git_files(&root, &SNAPSHOT_PATHS).unwrap();
    let unchecked = Snapshot {
        id: content_id(&root, &files).unwrap(),
        source,
        files,
    };
    let archive = root.join("rejected.tar.gz");
    assert!(pack_source(&unchecked, &archive).is_err());
    assert!(!archive.exists(), "preflight must precede archive creation");
    assert!(pack_source_files(&root, &unchecked.files, &archive).is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn packing_preserves_empty_directories_traversed_by_source_links() {
    let root = linked_source_fixture("empty-directory");
    let relative = Path::new("vendor/CoLM202X/include/Makeoptions");
    std::fs::remove_file(root.join(relative)).unwrap();
    std::fs::create_dir(root.join("vendor/CoLM202X/include/empty")).unwrap();
    std::os::unix::fs::symlink("empty/../Makeoptions.github", root.join(relative)).unwrap();
    for args in [["init", "-q"], ["add", "-A"]] {
        assert!(Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(args)
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(root.join(".gitattributes"), "* text=auto eol=lf\n").unwrap();
    std::fs::write(
        root.join("vendor/CoLM202X/include/empty/private.txt"),
        "secret",
    )
    .unwrap();
    std::fs::write(root.join(".git/info/exclude"), "private.txt\n").unwrap();
    let original = snapshot(&Source::Checkout(root.clone())).unwrap();
    let transport = root.join("transport.tar.gz");
    pack_source_files(&root, &original.files, &transport).unwrap();
    let delivered = root.join("delivered");
    unpack_source_with_links(&transport, &delivered, false).unwrap();
    assert_eq!(
        std::fs::read(delivered.join(relative)).unwrap(),
        b"FF=mpif90\n"
    );
    assert_eq!(
        std::fs::read(delivered.join(".gitattributes")).unwrap(),
        b"* text=auto eol=lf\n"
    );
    assert!(!delivered
        .join("vendor/CoLM202X/include/empty/private.txt")
        .exists());
    let archive = root.join("source.tar.gz");
    pack_source(&original, &archive).unwrap();
    assert_eq!(tarball_content_id(&archive).unwrap(), original.id);
    for materialize in [false, true] {
        let extracted = root.join(format!("extracted-{materialize}"));
        unpack_source_with_links(&archive, &extracted, materialize).unwrap();
        assert_eq!(
            std::fs::read(extracted.join(relative)).unwrap(),
            b"FF=mpif90\n"
        );
        assert_eq!(
            source_content_sha256(&extracted).unwrap(),
            source_content_sha256(&root).unwrap()
        );
        for args in [["init", "-q"], ["add", "-A"]] {
            assert!(Command::new("git")
                .arg("-C")
                .arg(&extracted)
                .args(args)
                .status()
                .unwrap()
                .success());
        }
        let repacked = root.join(format!("repacked-{materialize}.tar.gz"));
        pack_source(&snapshot(&Source::Checkout(extracted)).unwrap(), &repacked).unwrap();
        assert_eq!(tarball_content_id(&repacked).unwrap(), original.id);
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn compile_configuration_content_and_link_selection_both_change_source_identity() {
    let root = linked_source_fixture("changes");
    let before = source_content_sha256(&root).unwrap();
    let target = root.join("vendor/CoLM202X/include/Makeoptions.github");
    std::fs::write(&target, "FF=gfortran\n").unwrap();
    assert_ne!(source_content_sha256(&root).unwrap(), before);
    std::fs::write(target, "FF=mpif90\n").unwrap();
    assert_eq!(source_content_sha256(&root).unwrap(), before);
    let link = root.join("vendor/CoLM202X/include/Makeoptions");
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("Makeoptions.alternative", &link).unwrap();
    assert_ne!(
        source_content_sha256(&root).unwrap(),
        before,
        "retargeting to equal bytes still changes compilation provenance"
    );
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("Makeoptions.github", &link).unwrap();
    std::fs::write(
        root.join(".github/workflows/build.yml"),
        "compiler: clang\n",
    )
    .unwrap();
    assert_ne!(
        source_content_sha256(&root).unwrap(),
        before,
        "build configuration is part of source identity"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn unsafe_source_links_fail_before_their_contents_can_enter_a_snapshot() {
    let root = linked_source_fixture("unsafe");
    let bad = root.join("vendor/CoLM202X/bad.rs");
    let outside = root.with_extension("outside.rs");
    std::fs::write(&outside, "external").unwrap();
    for target in [
        outside.clone(),
        PathBuf::from("../../../").join(outside.file_name().unwrap()),
        PathBuf::from("missing.rs"),
        PathBuf::from("include"),
        PathBuf::from("bad.rs"),
    ] {
        std::os::unix::fs::symlink(&target, &bad).unwrap();
        assert!(source_content_sha256(&root).is_err(), "{target:?}");
        assert!(content_id(&root, &["vendor/CoLM202X/bad.rs".into()]).is_err());
        std::fs::remove_file(&bad).unwrap();
    }
    let internal = root.join("vendor/CoLM202X/include/Makeoptions.github");
    std::os::unix::fs::symlink(internal, &bad).unwrap();
    assert!(
        source_content_sha256(&root).is_err(),
        "absolute links are rejected even if their target is internal"
    );
    std::fs::remove_dir_all(root).unwrap();
    std::fs::remove_file(outside).unwrap();
}

#[test]
fn snapshot_ids_follow_content_not_time() {
    let dir = std::env::temp_dir().join(format!("colm-remote-id-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("crates")).unwrap();
    std::fs::write(dir.join("Cargo.lock"), "lock").unwrap();
    std::fs::write(dir.join("crates/a.rs"), "fn a() {}").unwrap();
    let files = vec!["Cargo.lock".to_owned(), "crates/a.rs".to_owned()];
    let first = content_id(&dir, &files).unwrap();
    assert_eq!(first.len(), 16);
    // 重写同样的内容（修改时间变了）：标识不变；改一个字节：标识变。
    std::fs::write(dir.join("crates/a.rs"), "fn a() {}").unwrap();
    assert_eq!(content_id(&dir, &files).unwrap(), first);
    std::fs::write(dir.join("crates/a.rs"), "fn b() {}").unwrap();
    assert_ne!(content_id(&dir, &files).unwrap(), first);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_checkout_is_found_and_the_build_script_is_locked_and_complete() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let Some(Source::Checkout(repo)) = Source::find_checkout(here) else {
        panic!("no checkout above {}", here.display());
    };
    assert!(repo.join("crates/colm-remote").is_dir());
    let snapshot = snapshot(&Source::Checkout(repo)).unwrap();
    // 编译期读入的 vendor 文件在快照里（第 637 轮：缺了就编译失败）。
    assert!(snapshot
        .files
        .iter()
        .any(|f| f == "vendor/CoLM202X/run/forcing/ERA5.nml"));
    assert!(snapshot
        .files
        .iter()
        .any(|f| f == "crates/colm-cli/Cargo.toml"));
    assert!(!snapshot.files.iter().any(|f| f.starts_with("gui/")));

    let script = ensure_script("/data/colm", "abc", 32);
    assert!(script.starts_with(crate::probe::BUILD_PATH_PRELUDE));
    let publish = publish_source_script("/stage", "/dest");
    assert!(publish
        .split_once("flock 9")
        .unwrap()
        .0
        .contains(crate::probe::BUILD_PATH_PRELUDE));
    assert!(script.contains("flock 9"));
    assert!(script.contains("CARGO_TARGET_DIR='/data/colm/target'"));
    assert!(script.contains("--release --locked -j 32"));
    assert!(script.find("flock 7").unwrap() < script.find("colm_build()").unwrap());
    assert!(script.find("mv -f -- \"$stage/$b\"").unwrap() < script.find("exec 7>&-").unwrap());
    for (package, binary) in BINARIES {
        assert!(
            script.contains(&format!("-p {package} --bin {binary}")),
            "{binary}"
        );
    }
    assert_eq!(engine_dir("/data/colm/", "abc"), "/data/colm/engine/abc");
}

#[test]
fn the_snapshot_carries_the_linux_build_script() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let Some(Source::Checkout(repo)) = Source::find_checkout(here) else {
        panic!("no checkout above {}", here.display());
    };
    let snapshot = snapshot(&Source::Checkout(repo)).unwrap();
    assert!(snapshot
        .files
        .iter()
        .any(|f| f == "scripts/build-engine-linux.sh"));
}

fn write_prebuilt_fixture(path: &Path, entries: &[(&str, &str)]) {
    let file = std::fs::File::create(path).unwrap();
    let gzip = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    let mut archive = tar::Builder::new(gzip);
    for (name, text) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(text.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        archive
            .append_data(&mut header, name, text.as_bytes())
            .unwrap();
    }
    archive.into_inner().unwrap().finish().unwrap();
}

#[test]
fn prebuilt_source_metadata_is_required_unambiguous_and_arch_specific() {
    let dir = std::env::temp_dir().join(format!("colm-pre-metadata-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("engine.tar.gz");
    for (entries, matches) in [
        (
            vec![("./ENGINE", "arch=x86_64\nsource=abc\nglibc=2.17\n")],
            true,
        ),
        (vec![("ENGINE", "arch=x86_64\nsource=other\n")], false),
        (vec![("ENGINE", "arch=aarch64\nsource=abc\n")], false),
        (vec![("bin/ENGINE", "arch=x86_64\nsource=abc\n")], false),
        (vec![("ENGINE", "arch=x86_64\n")], false),
        (vec![], false),
    ] {
        write_prebuilt_fixture(&path, &entries);
        assert_eq!(
            Prebuilt::open(&path)
                .unwrap()
                .matches_source("x86_64", "abc")
                .unwrap(),
            matches
        );
    }
    for entries in [
        vec![("ENGINE", "arch=x86_64\nsource=abc\nsource=abc\n")],
        vec![("ENGINE", "arch=x86_64\narch=x86_64\nsource=abc\n")],
        vec![
            ("ENGINE", "arch=x86_64\nsource=abc\n"),
            ("./ENGINE", "arch=x86_64\nsource=abc\n"),
        ],
    ] {
        write_prebuilt_fixture(&path, &entries);
        assert!(Prebuilt::open(&path)
            .unwrap()
            .matches_source("x86_64", "abc")
            .is_err());
    }
    write_prebuilt_fixture(&path, &[("ENGINE", &"a".repeat(4097))]);
    assert!(Prebuilt::open(&path)
        .unwrap()
        .matches_source("x86_64", "abc")
        .is_err());
    let file = std::fs::File::create(&path).unwrap();
    let gzip = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    let mut archive = tar::Builder::new(gzip);
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Symlink);
    header.set_size(0);
    header.set_mode(0o777);
    archive
        .append_link(&mut header, "ENGINE", "outside-metadata")
        .unwrap();
    archive.into_inner().unwrap().finish().unwrap();
    assert!(Prebuilt::open(&path)
        .unwrap()
        .matches_source("x86_64", "abc")
        .is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn prebuilt_packages_are_found_by_arch_and_identified_by_content() {
    let dir = std::env::temp_dir().join(format!("colm-remote-pre-{}", std::process::id()));
    let cache = dir.join("cache");
    let exe = dir.join("app");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::create_dir_all(exe.join("engine")).unwrap();
    std::env::remove_var("COLM_RESOURCE_DIR");
    let dirs = resource_dirs(&exe);
    std::env::set_var("COLM_ENGINE_CACHE", &cache);
    assert_eq!(prebuilt_name("aarch64"), "colm-engine-linux-aarch64.tar.gz");
    assert_eq!(cache_dir(), cache);

    // 什么都没有。
    assert!(find_prebuilt("x86_64", Some("abc"), &dirs).is_none());

    // 缓存里的包带快照标识：标识对得上才用，源码改了就不匹配。
    write_prebuilt_fixture(
        &cache.join(cached_name("x86_64", "abc")),
        &[("ENGINE", "arch=x86_64\nsource=abc\n")],
    );
    let cached = find_prebuilt("x86_64", Some("abc"), &dirs).unwrap();
    assert!(cached.id.starts_with("pre-") && cached.id.len() == 20);
    assert!(find_prebuilt("x86_64", Some("def"), &dirs).is_none());
    assert!(find_prebuilt("aarch64", Some("abc"), &dirs).is_none());
    assert!(find_prebuilt("x86_64", None, &dirs).is_none());

    // Invalid shipped candidates must not hide a valid cache entry.
    let shipped_path = exe.join("engine").join(prebuilt_name("x86_64"));
    for metadata in [
        "arch=x86_64\nsource=old\n",
        "arch=aarch64\nsource=abc\n",
        "",
    ] {
        write_prebuilt_fixture(&shipped_path, &[("ENGINE", metadata)]);
        assert_eq!(
            find_prebuilt("x86_64", Some("abc"), &dirs).unwrap().id,
            cached.id
        );
    }
    std::fs::write(&shipped_path, b"damaged archive").unwrap();
    assert_eq!(
        find_prebuilt("x86_64", Some("abc"), &dirs).unwrap().id,
        cached.id
    );
    // Matching shipped packages take priority over the cache.
    write_prebuilt_fixture(
        &shipped_path,
        &[("ENGINE", "arch=x86_64\nsource=abc\nbuilt=now\n")],
    );
    let shipped = find_prebuilt("x86_64", Some("abc"), &dirs).unwrap();
    assert_ne!(shipped.id, cached.id);
    assert_eq!(
        shipped.tarball,
        exe.join("engine").join(prebuilt_name("x86_64"))
    );
    assert_eq!(bundled_source(&dirs), None);
    std::fs::write(exe.join("colm-src.tar.gz"), b"src").unwrap();
    assert_eq!(bundled_source(&dirs), Some(exe.join("colm-src.tar.gz")));
    // GUI 告诉的资源目录排在最前面。
    let res = dir.join("res");
    std::fs::create_dir_all(res.join("engine")).unwrap();
    std::fs::write(
        res.join("engine").join(prebuilt_name("x86_64")),
        b"engine from the gui dir",
    )
    .unwrap();
    std::env::set_var("COLM_RESOURCE_DIR", &res);
    let from_gui = find_prebuilt("x86_64", None, &resource_dirs(&exe)).unwrap();
    assert_eq!(
        from_gui.tarball,
        res.join("engine").join(prebuilt_name("x86_64"))
    );
    std::env::remove_var("COLM_RESOURCE_DIR");
    assert_eq!(find_prebuilt("x86_64", None, &dirs).unwrap().id, shipped.id);

    // 标识只看内容，不看文件名与时间。
    let copy = dir.join("copy.tar.gz");
    std::fs::copy(&shipped_path, &copy).unwrap();
    assert_eq!(Prebuilt::open(&copy).unwrap().id, shipped.id);
    std::env::remove_var("COLM_ENGINE_CACHE");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 只改文档：远程快照的标识不变（服务器不必重传、重编）；安装包的源码包里仍带着文档。
#[test]
fn docs_stay_out_of_the_snapshot_id_but_ship_in_the_source_pack() {
    let dir = std::env::temp_dir().join(format!("colm-remote-docs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, body) in [
        ("Cargo.toml", "[workspace]\n"),
        ("Cargo.lock", "lock"),
        ("crates/colm-cli/src/main.rs", "fn main() {}"),
        ("docs/guide.md", "first"),
        ("docs/用户手册.md", "使用说明"),
    ] {
        let file = dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, body).unwrap();
    }
    std::fs::File::create(dir.join("docs/sparse.bin"))
        .unwrap()
        .set_len(16384)
        .unwrap();
    let git = |args: &[&str]| {
        assert!(Command::new("git")
            .arg("-C")
            .arg(&dir)
            .args(args)
            .status()
            .unwrap()
            .success());
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    let source = Source::Checkout(dir.clone());
    let before = snapshot(&source).unwrap();
    assert!(
        before.files.iter().all(|f| !f.starts_with("docs/")),
        "{:?}",
        before.files
    );
    std::fs::write(dir.join("docs/guide.md"), "second").unwrap();
    assert_eq!(
        snapshot(&source).unwrap().id,
        before.id,
        "a docs edit must not change the remote engine"
    );
    std::fs::write(dir.join("crates/colm-cli/src/main.rs"), "fn main() { }").unwrap();
    assert_ne!(
        snapshot(&source).unwrap().id,
        before.id,
        "a source edit must change it"
    );
    let pack = dir.join("pack.tar.gz");
    let checkout = snapshot(&source).unwrap();
    pack_source(&checkout, &pack).unwrap();
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(
        std::fs::File::open(&pack).unwrap(),
    ));
    let mut shipped = std::collections::BTreeMap::new();
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        assert!(entry.header().entry_type().is_file());
        let path = entry.path().unwrap().to_string_lossy().replace('\\', "/");
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        shipped.insert(path, bytes);
    }
    drop(archive);
    assert_eq!(shipped["docs/guide.md"], b"second");
    assert_eq!(shipped["docs/用户手册.md"], "使用说明".as_bytes());
    assert_eq!(shipped["docs/sparse.bin"], vec![0; 16384]);
    assert!(shipped.contains_key("crates/colm-cli/src/main.rs"));
    // 安装版（读源码包）与开发版（读仓库）对同一份源码给出同一个标识。
    let installed = |path: &Path| snapshot(&Source::Tarball(path.to_path_buf())).unwrap().id;
    assert_eq!(installed(&pack), checkout.id);
    // 重新打包（压缩包里的修改时间等元数据不同）：标识不变。
    std::thread::sleep(std::time::Duration::from_millis(1100));
    std::fs::write(dir.join("Cargo.toml"), "[workspace]\n").unwrap();
    let again = dir.join("again.tar.gz");
    pack_source(&snapshot(&source).unwrap(), &again).unwrap();
    assert_ne!(
        std::fs::read(&pack).unwrap(),
        std::fs::read(&again).unwrap(),
        "the archives themselves differ"
    );
    assert_eq!(installed(&again), checkout.id);
    // 只改文档的安装包：标识也不变。
    std::fs::write(dir.join("docs/guide.md"), "third").unwrap();
    let docs = dir.join("docs.tar.gz");
    pack_source(&snapshot(&source).unwrap(), &docs).unwrap();
    assert_eq!(installed(&docs), checkout.id);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn staged_docs_reject_archive_links() {
    let root = std::env::temp_dir().join(format!("colm-doc-links-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let source = root.join("source.tar.gz");
    let encoder = flate2::write::GzEncoder::new(
        std::fs::File::create(&source).unwrap(),
        flate2::Compression::default(),
    );
    let mut archive = tar::Builder::new(encoder);
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Symlink);
    header.set_size(0);
    archive
        .append_link(&mut header, "docs/guide.md", "../../outside")
        .unwrap();
    archive.into_inner().unwrap().finish().unwrap();
    let stage = root.join("stage");
    assert!(unpack_docs(&source, &stage)
        .unwrap_err()
        .to_string()
        .contains("regular file"));
    assert!(!stage.exists());
    std::fs::remove_dir_all(root).unwrap();
}

/// Run `ensure_script` with a `cargo` that records its arguments.
#[cfg(unix)]
fn mock_build(root: &Path, vendor: bool, setup: &str) -> std::process::Output {
    let root_s = root.to_str().unwrap();
    let src = root.join("engine/abc/src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("Cargo.lock"), "version = 4\n").unwrap();
    let key = crate::offline::lock_key("version = 4\n");
    if vendor {
        let dir = crate::offline::vendor_dir(root_s, &key);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(Path::new(&dir).join(".complete"), "").unwrap();
    }
    let release = root.join("target/release");
    std::fs::create_dir_all(&release).unwrap();
    for (_, binary) in BINARIES {
        std::fs::write(release.join(binary), "binary").unwrap();
        std::fs::set_permissions(
            release.join(binary),
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
    }
    let mocks = format!(
        "flock() {{ :; }}\ntouch \"$HOME/libstd-test.rlib\"\nrustc() {{ if [ \"$1\" = --version ]; then echo 'rustc 1.97.1 (test)'; else echo \"$HOME\"; fi; }}\ncmake() {{ echo 'cmake version 4.4.4'; }}\n\
         cargo() {{ [ \"$1\" = --version ] || printf '%s\\n' \"$@\" > {}; }}\ncd {}\n",
        crate::ssh::quote(&format!("{root_s}/arguments")),
        crate::ssh::quote(root_s)
    );
    Command::new("bash")
        .arg("-c")
        .arg(format!(
            "{mocks}{setup}\n{}",
            ensure_script(root_s, "abc", 4)
        ))
        .env("HOME", root)
        .output()
        .unwrap()
}

#[cfg(unix)]
fn cargo_arguments_of_a_build(root: &Path, vendor: bool) -> String {
    let output = mock_build(root, vendor, "set -e");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    std::fs::read_to_string(root.join("arguments")).unwrap()
}

#[cfg(unix)]
#[test]
fn interrupted_source_repair_never_reuses_a_mixed_set_of_binaries() {
    let root = std::env::temp_dir().join(format!("colm-engine-repair-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    cargo_arguments_of_a_build(&root, false);
    let bin = root.join("engine/abc/bin");
    std::fs::remove_file(bin.join("colm-cli")).unwrap();
    std::fs::write(bin.join("mksrfdata-rs"), "old").unwrap();
    let failed = mock_build(
        &root,
        false,
        r#"mv() { case "$3" in */mksrfdata-rs) return 37;; esac; command mv "$@"; }"#,
    );
    assert_eq!(failed.status.code(), Some(37), "{failed:?}");
    assert!(bin.join("colm-cli").is_file());
    assert_eq!(
        std::fs::read_to_string(bin.join("mksrfdata-rs")).unwrap(),
        "old"
    );
    std::fs::remove_file(root.join("arguments")).unwrap();
    cargo_arguments_of_a_build(&root, false);
    assert_eq!(
        std::fs::read_to_string(bin.join("mksrfdata-rs")).unwrap(),
        "binary"
    );
    let prebuilt = root.join("engine/pre-abc");
    std::fs::rename(root.join("engine/abc"), &prebuilt).unwrap();
    let ready = || {
        Command::new("bash")
            .args(["-c", &ensure_script(root.to_str().unwrap(), "pre-abc", 4)])
            .output()
            .unwrap()
            .status
            .success()
    };
    assert!(!ready());
    std::fs::write(prebuilt.join(".upload-complete"), "").unwrap();
    assert!(ready());
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn a_vendor_directory_for_the_snapshot_lock_turns_the_build_offline() {
    let base = std::env::temp_dir().join(format!("colm-offline-build-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    // A root with a space and a double quote: the path crosses both shell and TOML quoting.
    let root = base.join("work \"root\"");
    let online = cargo_arguments_of_a_build(&base.join("plain"), false);
    assert!(!online.contains("--offline"), "{online}");
    let offline = cargo_arguments_of_a_build(&root, true);
    let lines: Vec<&str> = offline.lines().collect();
    let at = lines
        .iter()
        .position(|l| *l == "--offline")
        .expect(&offline);
    assert_eq!(lines[at + 1], "--config");
    assert_eq!(
        lines[at + 2],
        "source.crates-io.replace-with=\"colm-vendor\""
    );
    assert_eq!(lines[at + 3], "--config");
    let key = crate::offline::lock_key("version = 4\n");
    let toml = format!(
        "source.colm-vendor.directory=\"{}\"",
        crate::offline::vendor_dir(root.to_str().unwrap(), &key).replace('"', "\\\"")
    );
    assert_eq!(lines[at + 4], toml);
    assert!(root.join("engine/abc/bin/colm-rs").is_file());
    std::fs::remove_dir_all(base).unwrap();
}

#[cfg(unix)]
#[test]
fn the_engine_being_built_reports_cargo_progress() {
    let root = std::env::temp_dir().join(format!("colm-build-progress-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let run = |root: &Path| {
        let out = Command::new("bash")
            .arg("-c")
            .arg(progress_script(root.to_str().unwrap()))
            .output()
            .unwrap();
        parse_progress(&String::from_utf8_lossy(&out.stdout))
    };
    assert_eq!(run(&root), BuildProgress::default(), "no server root yet");
    // A finished engine is not reported; the one still building is.
    std::fs::create_dir_all(root.join("engine/old/bin")).unwrap();
    std::fs::create_dir_all(root.join("engine/old/src")).unwrap();
    std::fs::write(root.join("engine/old/bin/colm-rs"), "").unwrap();
    std::fs::set_permissions(
        root.join("engine/old/bin/colm-rs"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    assert_eq!(run(&root).engine, None);
    std::fs::create_dir_all(root.join("engine/new/src")).unwrap();
    std::fs::write(
        root.join("phase"),
        "installing CMake\nbuilding the Rust engine\n",
    )
    .unwrap();
    let started = run(&root);
    assert_eq!(started.engine.as_deref(), Some("new"));
    assert_eq!(started.stage.as_deref(), Some("building the Rust engine"));
    assert_eq!(
        (started.done, started.total),
        (None, None),
        "cargo has not started"
    );
    std::fs::write(
        root.join("engine/new/build.log"),
        "   Compiling anyhow v1.0\n    Building [==>   ] 2/664: anyhow(build)    \r    Building [=====>   ] 312/664: colm-core, netcdf-sys(build)        \r",
    )
    .unwrap();
    let building = run(&root);
    assert_eq!((building.done, building.total), (Some(312), Some(664)));
    assert_eq!(
        building.current.as_deref(),
        Some("colm-core, netcdf-sys(build)")
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_tree_fingerprint_ignores_directory_times_and_skipped_markers() {
    let root = std::env::temp_dir().join(format!(
        "colm-tree-fingerprint-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(root.join("bin")).unwrap();
    std::fs::write(root.join("bin/colm-rs"), "program").unwrap();
    let before = tree_fingerprint(&root, &[".marker"]).unwrap();
    // 在树里写标记文件会改目录的修改时间，指纹不能因此变化。
    std::fs::write(root.join(".marker"), before.as_bytes()).unwrap();
    assert_eq!(tree_fingerprint(&root, &[".marker"]).unwrap(), before);
    // 多一个文件、改一个文件都要变。
    std::fs::write(root.join("bin/extra"), "x").unwrap();
    let added = tree_fingerprint(&root, &[".marker"]).unwrap();
    assert_ne!(added, before);
    std::fs::write(root.join("bin/colm-rs"), "program, changed").unwrap();
    assert_ne!(tree_fingerprint(&root, &[".marker"]).unwrap(), added);
    std::fs::remove_dir_all(root).unwrap();
}
