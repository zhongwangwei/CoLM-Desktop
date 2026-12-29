#!/usr/bin/env bash
# Run inside MSYS2 so /ucrt64 and Windows drive paths refer to the active toolchain.
set -euo pipefail
directory="${1:?expected a kernel directory}"
mode="${2:-}"
[[ -z "$mode" || "$mode" == --check ]] || { echo "usage: $0 directory [--check]" >&2; exit 2; }
bin="${MSYSTEM_PREFIX:-/ucrt64}/bin"

# ldd alone misses deep dependencies of netcdf >= 4.10.1. ntldd walks the
# PE import tables recursively. Only ship DLLs belonging to this MSYS2 prefix.
names=$(
    for program in mksrfdata mkinidata colm; do
        ldd "$directory/$program.exe" || exit 1
        ntldd -R "$directory/$program.exe" || exit 1
    done | { grep -io '[^[:space:]\\/]*\.dll' || test "$?" -eq 1; } | sort -fu
)
count=0
while IFS= read -r name; do
    if [[ -f "$bin/$name" ]]; then
        if [[ "$mode" == --check ]]; then
            if [[ ! -f "$directory/$name" || ! -s "$directory/$name" ]]; then
                echo "Missing Windows DLL $directory/$name. Set COLM_BUILD_KERNELS=1 to stage it." >&2
                exit 1
            fi
        else
            cp "$bin/$name" "$directory/"
        fi
        count=$((count + 1))
    fi
done <<< "$names"
if (( count == 0 )); then
    echo "No Windows kernel DLLs found in $bin for $directory" >&2
    exit 1
fi
echo "$directory: $count DLLs"
