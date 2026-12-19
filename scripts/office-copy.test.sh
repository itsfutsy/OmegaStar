#!/usr/bin/env bash
# Exercise the copy script against a disposable office. No live files or accounts.
set -euo pipefail
cd "$(dirname "$0")"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export HOME="$work"
src="$HOME/Library/Application Support/OmegaStar"
dest="$HOME/Copy's folder"

mkdir -p "$src/employees"
echo "sample" > "$src/employees/name"
touch "$src"/{.hidden,remote.json,remote.json.partial,omega.log,omega.running}
sqlite3 "$src/office.db" <<'SQL'
CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
INSERT INTO meta VALUES ('settings','{"proxy":{"apiKey":"example-key","managementKey":"example-admin"},"paused":false,"backup":{"frequency":"daily"}}');
SQL
settings() {
  sqlite3 "$1/office.db" "SELECT json_extract(value,'$.paused'), json_extract(value,'$.backup.frequency') FROM meta"
}
refuse() {
  if ./office-copy.sh "$@" >/dev/null 2>&1; then
    echo "Unexpectedly accepted $*" >&2
    exit 1
  fi
}

./office-copy.sh "$dest"
test -f "$dest/omega.sandbox"
test -f "$dest/.hidden"
cmp "$src/employees/name" "$dest/employees/name"
for f in remote.json remote.json.partial omega.log omega.running; do
  test ! -e "$dest/$f"
  test -e "$src/$f"
done
test "$(settings "$dest")" = "1|off"
test "$(settings "$src")" = "0|daily"
test "$(sqlite3 "$dest/office.db" "SELECT json_type(value,'$.proxy') FROM meta")" = ""
test "$(sqlite3 "$src/office.db" "SELECT json_extract(value,'$.proxy.apiKey') FROM meta")" = "example-key"
if LC_ALL=C grep -aqE 'example-key|example-admin' "$dest/office.db"; then exit 1; fi
refuse "$dest"
ln -s "$src" "$HOME/linked"
touch "$HOME/Library/omega.sandbox"
for path in "$src" "$HOME/linked/child" "$HOME/Library"; do
  refuse "$path" --replace
done

# A new office can have no settings yet.
sqlite3 "$src/office.db" "DELETE FROM meta WHERE key = 'settings'"
./office-copy.sh "$dest" --replace
test "$(settings "$dest")" = "1|off"
test "$(sqlite3 "$src/office.db" 'SELECT count(*) FROM meta')" = 0

# Even an incomplete destination must have the marker and no pairing.
echo "invalid" > "$src/office.db"
refuse "$dest" --replace
test -f "$dest/omega.sandbox"
test ! -e "$dest/remote.json"
