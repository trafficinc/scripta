#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."

case "$(uname -s):$(uname -m)" in
    Linux:x86_64) target=x86_64-unknown-linux-gnu ;;
    Linux:aarch64) target=aarch64-unknown-linux-gnu ;;
    *) printf 'Run this script on x86-64 or ARM64 Linux.\n' >&2; exit 1 ;;
esac

branch=$(git branch --show-current)
tracked_changes=$(git status --porcelain --untracked-files=no)
if [[ $branch != main || -n $tracked_changes ]]; then
    printf 'Switch to main and save tracked changes before upgrading.\n' >&2
    exit 1
fi

scripta=$(type -P scripta || true)
scr=$(type -P scr || true)
scripta=$(realpath -m -- "${scripta:-$HOME/.local/bin/scripta}")
scr=$(realpath -m -- "${scr:-$(dirname -- "$scripta")/scr}")
for destination in "$scripta" "$scr"; do
    directory=$(dirname -- "$destination")
    mkdir -p -- "$directory"
    if [[ ! -w $directory ]]; then
        printf 'Install directory is not writable: %s\n' "$directory" >&2
        exit 1
    fi
done

git fetch origin main
if ! git merge-base --is-ancestor HEAD FETCH_HEAD; then
    printf 'Local main has commits outside origin/main.\n' >&2
    exit 1
fi
git merge --ff-only FETCH_HEAD
revision=$(git rev-parse HEAD)

cargo build -p scr-cli --profile dist --locked --target "$target" --target-dir "$PWD/target"
output="$PWD/target/$target/dist"
"$output/scripta" version --verbose
"$output/scr" version --verbose
install -m 755 -- "$output/scripta" "$scripta"
if [[ $scr != "$scripta" ]]; then
    install -m 755 -- "$output/scr" "$scr"
fi
"$scripta" version --verbose
"$scr" version --verbose
printf 'Updated %s and %s from %s\n' "$scripta" "$scr" "$revision"
if [[ -z $(type -P scripta) ]]; then
    printf 'Add %s to PATH to run scripta by name.\n' "$(dirname -- "$scripta")"
fi
