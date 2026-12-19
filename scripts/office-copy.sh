#!/usr/bin/env bash
# Copies the release office (~/Library/Application Support/OmegaStar) into a sandbox you can open with a test
# build, without changing the office it copies.
#
#   scripts/office-copy.sh <dest> [--replace]
#
# The release office is only read: the database through SQLite's read-only backup, everything else with
# copy-on-write clones where the disk allows (APFS), so a copy of a large office is quick and takes almost no space.
#
# The copy is a sandbox (omega.sandbox in its folder): it never starts Claude Code, backs up or watches anyone,
# whichever build opens it. Its schedules are paused and its backups are off, so even a build from before the
# sandbox existed would not write to your backup folder or start your employees' routines.
#
# --replace deletes <dest> first, but only when it is already a sandbox copy.
set -euo pipefail

die() { echo "office-copy: $*" >&2; exit 1; }

src="$HOME/Library/Application Support/OmegaStar"
dest=""
replace=0
while [ $# -gt 0 ]; do
  case "$1" in
    --replace) replace=1; shift ;;
    -h|--help) sed -n '2,14p' "$0"; exit 0 ;;
    -*) die "unknown option $1" ;;
    *) [ -z "$dest" ] || die "one destination only"; dest="$1"; shift ;;
  esac
done
[ -n "$dest" ] || die "usage: office-copy.sh <dest> [--replace]"
command -v sqlite3 >/dev/null || die "needs sqlite3"
[ -f "$src/office.db" ] || die "no office at $src"

# A replacement must never remove the source, even through a link or a parent folder.
python3 -I - "$src" "$dest" <<'PYTHON'
import os, sys
source, dest = (os.path.realpath(p).lower() for p in sys.argv[1:])
if os.path.commonpath((source, dest)) in (source, dest):
    sys.exit("office-copy: the destination and the release office must be separate folders")
PYTHON

if [ -e "$dest" ]; then
  contents=$(ls -A "$dest") || die "cannot inspect $dest"
  if [ -n "$contents" ]; then
    [ "$replace" = 1 ] || die "$dest is not empty (use --replace to overwrite a sandbox copy)"
    [ -f "$dest/omega.sandbox" ] || die "$dest is not a sandbox copy, so it stays: delete it yourself if you mean to"
    rm -rf "$dest"
  fi
fi
umask 077
mkdir -p "$dest"
# Mark it before copying anything. Even an interrupted copy must stay a sandbox.
printf 'Copied from %s on %s. This office never starts Claude Code, backs up or watches anyone.\n' \
  "$src" "$(date '+%Y-%m-%d %H:%M')" > "$dest/omega.sandbox"

# Leave the pairing, the live database and session files at the source. A consistent
# database snapshot comes from SQLite below, even if the source is running.
shopt -s dotglob nullglob nocasematch
items=()
for item in "$src"/*; do
  case ${item##*/} in
    remote.json|remote.json.partial|omega.log|omega.running|omega.sandbox|office.db|office.db-wal|office.db-shm|office.db-journal) continue ;;
  esac
  items+=("$item")
done
if [ "${#items[@]}" -gt 0 ]; then
  cp -cR "${items[@]}" "$dest" 2>/dev/null || cp -R "${items[@]}" "$dest"
fi
# Stage the SQLite copy in a private temporary folder. Never publish proxy
# credentials in a sandbox, even if scrubbing fails partway through.
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
(cd "$scratch" && sqlite3 -readonly "$src/office.db" '.backup office.db')
sqlite3 -bail "$scratch/office.db" >/dev/null <<'SQL'
PRAGMA journal_mode=DELETE;
PRAGMA secure_delete=ON;
INSERT OR IGNORE INTO meta(key, value) VALUES ('settings', '{}');
UPDATE meta SET value = json_set(json_remove(value, '$.proxy'), '$.paused', json('true'), '$.backup.frequency', 'off')
WHERE key = 'settings';
VACUUM;
SQL
mv "$scratch/office.db" "$dest/office.db"

echo "Copied $src to $dest (sandbox: runs, backups and watching are off)."
