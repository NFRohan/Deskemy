#!/usr/bin/env bash
# The release QA snapshot sweep (docs/release-qa.md §2), from Bash: every page
# and player state rendered offscreen, against a scratch library, optionally
# compared with an earlier sweep's renders.
#
#   app/scripts/sweep.sh <out dir> [baseline dir]
#
# DESKEMY_EXE picks another build. DESKEMY_SNAPSHOT_TOUCH=1 renders the touch
# (Android) layout. Stats pages show dates: they differ from another day's.
set -u
here="$(cd "$(dirname "$0")/.." && pwd)"
exe="${DESKEMY_EXE:-$here/target/release/deskemy.exe}"
out="$1"
base="${2:-}"
mkdir -p "$out"
data="$out/data"
rm -rf "$data"
mkdir -p "$data"
qa_posix="$(cygpath -m "${USERPROFILE:-$HOME}")/Deskemy QA"
# Windows paths, as a folder picker or a drop gives them.
qa="$(cygpath -w "$qa_posix")"
export DESKEMY_DATA_DIR="$(cygpath -w "$data")"
w() { cygpath -m "$out/$1"; }
snap() { "$exe" --snapshot "$(w "$1")" "${2:-}" > /dev/null 2>&1; }
snap import-preview-real.png "import-probe:$qa\\Deskemy QA Course"
snap import-1.png "import-course:$qa\\Deskemy QA Course"
snap import-2.png "import-course:$qa\\Deskemy QA Extra"
snap import-find.png "import-find:$qa"
snap pdf-slides.png "pdf:$(find "$qa_posix" -name '8.1 Slides.pdf' | head -1)"
snap pdf-long.png "pdf:$(find "$qa_posix" -name '13.1 Notes.pdf' | head -1)"
export DESKEMY_SNAPSHOT_COURSE="Deskemy QA Course"
jobs=()
page() { snap "$1" "$2" & jobs+=($!); if [ "${#jobs[@]}" -ge 6 ]; then wait "${jobs[@]}" 2>/dev/null; jobs=(); fi; }
player() { "$exe" --snapshot-player "$(w "$1")" "$2" > /dev/null 2>&1 & jobs+=($!); if [ "${#jobs[@]}" -ge 6 ]; then wait "${jobs[@]}" 2>/dev/null; jobs=(); fi; }
for p in "" favorites history bookmarks stats settings settings-import \
         import-preview import-scanning import-batch import-batch-running drop \
         search:quokka search:ornitorrinco search:pangolin \
         tracks tracks-create \
         course course-cover course-delete course-pair:Configuring course-scrolled library-scrolled \
         update:library update:settings-downloading; do
  page "page-${p//:/_}.png" "$p"
done
for m in "" speed sub audio chapters sleep bookmark shortcuts stats content resources exercise \
         speed-saved fullscreen mini mini-exercise light loop loop-start; do
  player "player-$m.png" "$m"
done
wait
# Career tracks last: they need one, made here as the dialog makes it.
snap track-new.png tracks-new
for p in track track-edit track-delete track-add track-plan; do page "page-$p.png" "$p"; done
wait
export DESKEMY_SNAPSHOT_WIDTH="${SWEEP_NARROW_W:-900}" DESKEMY_SNAPSHOT_HEIGHT="${SWEEP_NARROW_H:-600}"
jobs=()
for p in "" course stats settings search:pangolin track favorites history bookmarks; do page "min-page-${p//:/_}.png" "$p"; done
player min-player.png ""
wait
rm -rf "$data"
echo "$(ls "$out"/*.png | wc -l) images in $out"
if [ -n "$base" ]; then
  n=0
  for f in "$base"/*.png; do
    b="$(basename "$f")"
    if ! cmp -s "$f" "$out/$b"; then echo "DIFF $b"; n=$((n + 1)); fi
  done
  echo "$n of $(ls "$base"/*.png | wc -l) differ from $base"
fi
