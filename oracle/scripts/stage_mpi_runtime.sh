#!/usr/bin/env bash
# Stage the MPI launcher and non-system shared libraries beside release kernels.
set -euo pipefail

KERNELS="${1:-kernels}"
RUNTIME="$KERNELS/_runtime"
mkdir -p "$RUNTIME/bin" "$RUNTIME/lib" "$RUNTIME/share" "$RUNTIME/etc"
# Cached query tools from another MPI release would report the wrong capabilities.
rm -f "$RUNTIME/bin/ompi_info" "$RUNTIME/bin/prte_info" "$RUNTIME/bin/prte-info"

copy_file() {
  local src=$1 dst=$2
  test -f "$src" || return 0
  cp -L "$src" "$dst"
  chmod u+w "$dst"
}

refresh_manifests() {
  local py
  py=$(command -v python3 || command -v python || true)
  test -n "$py" || { echo "python is required to refresh kernel manifests" >&2; exit 2; }
  "$py" - "$KERNELS" <<'PY'
import hashlib, json, pathlib, sys
root = pathlib.Path(sys.argv[1])
for manifest in root.glob('*/manifest.json'):
    data = json.loads(manifest.read_text())
    suffix = '.exe' if str(data.get('platform', '')).startswith(('MINGW', 'MSYS', 'UCRT64')) else '.x'
    hashes = {}
    for prog in ('mksrfdata', 'mkinidata', 'colm'):
        path = manifest.parent / f'{prog}{suffix}'
        if path.exists():
            hashes[prog] = hashlib.sha256(path.read_bytes()).hexdigest()
    if hashes:
        data['sha256'] = hashes
        manifest.write_text(json.dumps(data, indent=2, ensure_ascii=False) + '\n')
PY
}

case "$(uname -s)" in
  Darwin)
    brew_prefix=$(brew --prefix)
    ompi=$(brew --prefix open-mpi)
    prrte=$(brew --prefix prrte)
    for name in mpiexec ompi_info; do
      copy_file "$ompi/bin/$name" "$RUNTIME/bin/$name"
    done
    for name in prte prted prterun prte_info prte-info; do
      copy_file "$prrte/bin/$name" "$RUNTIME/bin/$name"
    done
    for prefix in "$ompi" "$prrte"; do
      for lib in "$prefix"/lib/*.dylib; do copy_file "$lib" "$RUNTIME/lib/$(basename "$lib")"; done
    done
    if test -d "$ompi/lib/openmpi"; then
      mkdir -p "$RUNTIME/lib/openmpi"
      cp -RL "$ompi/lib/openmpi/." "$RUNTIME/lib/openmpi/"
    fi
    if test -d "$ompi/share/openmpi"; then
      mkdir -p "$RUNTIME/share/openmpi"
      cp -RL "$ompi/share/openmpi/." "$RUNTIME/share/openmpi/"
    fi
    if test -d "$prrte/share/prte"; then
      mkdir -p "$RUNTIME/share/prte"
      cp -RL "$prrte/share/prte/." "$RUNTIME/share/prte/"
    fi

    # Close and rewrite every Homebrew dependency edge. The system loader paths
    # stay untouched; all other dylibs live in one private rpath directory.
    while :; do
      added=0
      while IFS= read -r file; do
        file "$file" | grep -q 'Mach-O' || continue
        while IFS= read -r dep; do
          case "$dep" in
            /System/*|/usr/lib/*|@loader_path/*|@executable_path/*) continue ;;
            @rpath/*)
              base=${dep##*/}
              test -f "$RUNTIME/lib/$base" && continue
              # Prefer the active Homebrew links, including versioned sonames.
              src=
              for candidate in "$ompi/lib/$base" "$prrte/lib/$base" "$brew_prefix/lib/$base" "$brew_prefix"/opt/*/lib/"$base"; do
                if test -f "$candidate"; then src=$candidate; break; fi
              done
              if test -z "$src"; then
                src=$(find "$brew_prefix" /usr/local -name "$base" -exec test -f {} \; -print -quit 2>/dev/null || true)
              fi
              ;;
            *) base=${dep##*/}; src=$dep ;;
          esac
          if test -n "${src:-}" && test -f "$src" && test ! -f "$RUNTIME/lib/$base"; then
            copy_file "$src" "$RUNTIME/lib/$base"
            added=1
          fi
        done < <(otool -L "$file" | tail -n +2 | awk '{print $1}')
      done < <(find "$KERNELS" -type f)
      test "$added" -eq 1 || break
    done

    while IFS= read -r file; do
      file "$file" | grep -q 'Mach-O' || continue
      chmod u+w "$file"
      # Preserve the signature layout until rewriting is complete, then re-sign.
      if test -n "$(otool -D "$file" | tail -n +2)"; then
        install_name_tool -id "@rpath/$(basename "$file")" "$file"
      fi
      while IFS= read -r dep; do
        case "$dep" in
          /System/*|/usr/lib/*|@loader_path/*|@executable_path/*) continue ;;
        esac
        base=${dep##*/}
        if ! test -f "$RUNTIME/lib/$base"; then
          echo "Missing bundled dependency $dep required by $file" >&2
          exit 2
        fi
        if test "$dep" != "@rpath/$base"; then
          install_name_tool -change "$dep" "@rpath/$base" "$file"
        fi
      done < <(otool -L "$file" | tail -n +2 | awk '{print $1}')
      case "$file" in
        "$RUNTIME/bin/"*) install_name_tool -add_rpath '@executable_path/../lib' "$file" 2>/dev/null || true ;;
        "$RUNTIME/lib/"*)
          install_name_tool -add_rpath '@loader_path' "$file" 2>/dev/null || true
          install_name_tool -add_rpath '@loader_path/..' "$file" 2>/dev/null || true
          ;;
        *) install_name_tool -add_rpath '@executable_path/../_runtime/lib' "$file" 2>/dev/null || true ;;
      esac
      codesign --force --sign - "$file" >/dev/null 2>&1 || true
    done < <(find "$KERNELS" -type f)
    # Only Darwin rewrites kernel bytes; Linux/Windows just copy runtime files.
    refresh_manifests
    ;;

  Linux)
    launcher=$(command -v mpiexec.openmpi || command -v mpiexec)
    mpi_bin=$(dirname "$(readlink -f "$launcher")")
    info="$mpi_bin/ompi_info"
    test -x "$info" || { echo "Open MPI query tool missing beside $launcher" >&2; exit 2; }
    copy_file "$launcher" "$RUNTIME/bin/mpiexec"
    copy_file "$info" "$RUNTIME/bin/ompi_info"
    copy_file "$mpi_bin/orted" "$RUNTIME/bin/orted"
    version=$("$info" --parsable | awk -F: '/^ompi:version:full:/ {print $4}')
    # Open MPI 4 uses ORTE; a PRTE tool elsewhere on PATH belongs to another runtime.
    if test "${version%%.*}" -ge 5; then
      for name in prte prted prterun prte_info prte-info; do
        copy_file "$mpi_bin/$name" "$RUNTIME/bin/$name"
      done
    fi
    libdir=$("$info" --path libdir --parsable | cut -d: -f3-)
    pkglibdir=$("$info" --path pkglibdir --parsable | cut -d: -f3-)
    datadir=$("$info" --path datadir --parsable | cut -d: -f3-)
    for lib in "$libdir"/*.so*; do copy_file "$lib" "$RUNTIME/lib/$(basename "$lib")"; done
    if test -d "$pkglibdir"; then
      mkdir -p "$RUNTIME/lib/openmpi"
      cp -RL "$pkglibdir/." "$RUNTIME/lib/openmpi/"
    fi
    if test -d "$datadir/openmpi"; then
      mkdir -p "$RUNTIME/share/openmpi"
      cp -RL "$datadir/openmpi/." "$RUNTIME/share/openmpi/"
    fi
    if test -d /etc/openmpi; then
      mkdir -p "$RUNTIME/etc/openmpi"
      cp -RL /etc/openmpi/. "$RUNTIME/etc/openmpi/"
    fi
    # With OPAL_PREFIX pointing here, Open MPI 4 looks for its components and help text at
    # its configure-time layout moved under the new prefix (Ubuntu: lib/<triplet>/openmpi/lib/
    # openmpi3), not at lib/openmpi. Without the components, orterun does not even know `-n`
    # (the 0.3.0-beta.4 Linux bundle failed its `mpiexec -n 1 hostname` check this way).
    # Ask Open MPI where that is and put a copy there too.
    runtime_abs=$(cd "$RUNTIME" && pwd)
    relocated_pkglib=$(OPAL_PREFIX="$runtime_abs" "$info" --path pkglibdir --parsable | cut -d: -f3-)
    relocated_data=$(OPAL_PREFIX="$runtime_abs" "$info" --path datadir --parsable | cut -d: -f3-)
    echo "relocated Open MPI component directory: $relocated_pkglib"
    case "$relocated_pkglib" in
      "$runtime_abs"/*)
        if test "$relocated_pkglib" != "$runtime_abs/lib/openmpi" && test -d "$pkglibdir"; then
          mkdir -p "$relocated_pkglib"
          cp -RL "$pkglibdir/." "$relocated_pkglib/"
        fi
        ;;
    esac
    case "$relocated_data" in
      "$runtime_abs"/*)
        if test "$relocated_data" != "$runtime_abs/share" && test -d "$datadir/openmpi"; then
          mkdir -p "$relocated_data/openmpi"
          cp -RL "$datadir/openmpi/." "$relocated_data/openmpi/"
        fi
        ;;
    esac

    while IFS= read -r file; do
      file "$file" | grep -qE 'ELF .* (executable|shared object)' || continue
      while IFS= read -r dep; do
        base=$(basename "$dep")
        case "$base" in
          ld-linux*|libc.so*|libm.so*|libdl.so*|libpthread.so*|librt.so*|libutil.so*|libresolv.so*) continue ;;
        esac
        test -f "$RUNTIME/lib/$base" || copy_file "$dep" "$RUNTIME/lib/$base"
      done < <(ldd "$file" 2>/dev/null | awk '/=> \// {print $3} /^\// {print $1}')
    done < <(find "$KERNELS" -type f)
    ;;

  MINGW*|MSYS*|UCRT64*)
    msys_prefix="${MSYSTEM_PREFIX:-/ucrt64}"
    launcher=$(command -v mpiexec.exe || command -v mpiexec || true)
    if test -z "$launcher"; then
      for candidate in "/c/Program Files/Microsoft MPI/Bin/mpiexec.exe" "$msys_prefix/bin/mpiexec.exe" /ucrt64/bin/mpiexec.exe /mingw64/bin/mpiexec.exe; do
        if test -f "$candidate"; then launcher=$candidate; break; fi
      done
    fi
    test -n "$launcher" || { echo "Microsoft MPI launcher not found" >&2; exit 2; }
    copy_file "$launcher" "$RUNTIME/bin/mpiexec.exe"
    daemon=$(command -v smpd.exe || true)
    test -n "$daemon" || daemon="$(dirname "$launcher")/smpd.exe"
    test -z "$daemon" || copy_file "$daemon" "$RUNTIME/bin/smpd.exe"
    for dll in "$msys_prefix/bin/msmpi.dll" /ucrt64/bin/msmpi.dll /mingw64/bin/msmpi.dll /c/Windows/System32/msmpi.dll; do
      test ! -f "$dll" || copy_file "$dll" "$RUNTIME/bin/msmpi.dll"
    done
    for file in "$RUNTIME/bin"/*.exe; do
      ldd "$file" | awk 'tolower($0) ~ /\/(ucrt64|mingw64)\/bin\/.*\.dll/ {print $3}' | while read -r dll; do
        copy_file "$dll" "$RUNTIME/bin/$(basename "$dll")"
      done
    done
    ;;

  *)
    echo "unsupported MPI runtime platform: $(uname -s)" >&2
    exit 2
    ;;
esac

test -f "$RUNTIME/bin/mpiexec" || test -f "$RUNTIME/bin/mpiexec.exe"
echo "staged MPI runtime -> $RUNTIME"
