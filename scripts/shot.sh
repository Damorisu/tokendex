#!/usr/bin/env bash
set -euo pipefail

usage() {
    printf 'Usage: scripts/shot.sh [--fast] [--demo] <label>\n' >&2
    exit 2
}

fast=0
demo=0
label=''
for arg in "$@"; do
    case "$arg" in
        --fast) fast=1 ;;
        --demo) demo=1 ;;
        -*) usage ;;
        *)
            [[ -z "$label" ]] || usage
            label=$arg
            ;;
    esac
done
[[ "$label" =~ ^[a-zA-Z0-9_-]+$ ]] || usage

repo_root=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd "$repo_root"
cargo build --release
shot_tmp=$(mktemp -d "${TMPDIR:-/tmp}/tokendex-shot-${label}.XXXXXX")
keep_tmp=0
trap 'if (( ! keep_tmp )); then rm -rf "$shot_tmp"; fi' EXIT

if (( demo )); then
    mkdir -p docs/images
    shots=(dashboard-140x45 dashboard-80x30 sessions-140x45)
else
    mkdir -p .shots
    shots=("${label}-80x30" "${label}-140x45")
fi

for shot in "${shots[@]}"; do
    size=${shot##*-}
    view=dashboard
    if (( demo )); then
        view=${shot%-*}
        svg="$shot_tmp/${shot}.svg"
        png="docs/images/${shot}.png"
    else
        svg=".shots/${shot}.svg"
        png=".shots/${shot}.png"
    fi
    args=(--screenshot "$svg" --size "$size" --view "$view")
    if (( demo )); then
        args+=(--demo)
    fi
    if (( fast )); then
        args+=(--no-agy-quota)
    fi
    ./target/release/tokendex "${args[@]}"
    printf '%s\n' "$svg"

    columns=${size%x*}
    rows=${size#*x}
    long_side=$(( columns * 96 / 10 ))
    if (( rows * 20 > long_side )); then
        long_side=$(( rows * 20 ))
    fi
    # Quick Look thumbnails are square and crop anything wider than tall, so
    # convert a copy whose canvas is square; the empty area is trimmed below.
    square="$shot_tmp/${shot}-square.svg"
    sed -E "1s/width=\"[0-9.]+\" height=\"[0-9.]+\" viewBox=\"0 0 [0-9.]+ [0-9.]+\"/width=\"${long_side}\" height=\"${long_side}\" viewBox=\"0 0 ${long_side} ${long_side}\"/" \
        "$svg" > "$square"
    preview="$shot_tmp/$(basename "$square").png"
    trimmed="$shot_tmp/${shot}.png"
    if command -v qlmanage >/dev/null 2>&1 \
        && command -v magick >/dev/null 2>&1 \
        && qlmanage -t -s "$(( long_side * 2 ))" -o "$shot_tmp" "$square" >"$shot_tmp/qlmanage.log" 2>&1 \
        && magick "$preview" -fuzz 2% -trim +repage "$trimmed" >"$shot_tmp/magick.log" 2>&1; then
        mv "$trimmed" "$png"
        printf '%s\n' "$png"
    else
        rm -f "$png"
        keep_tmp=1
        printf 'PNG 변환 실패, SVG만 생성: %s\n' "$svg"
    fi
done
