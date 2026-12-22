#!/usr/bin/env sh
set -eu
cd "$(dirname "$0")/../.."

# Verification must not accidentally reuse a stale binary or build artifact.
rm -rf target

cargo fmt --check
test -z "$(gofmt -l backends/go/*.go)"
(cd backends/go && go mod download && go vet ./... && go test -mod=readonly -coverprofile=coverage.out ./...)
cargo clippy --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked

tmp=$(mktemp)
stage=$(mktemp -d)
trap 'rm -rf "$tmp" "$stage"' EXIT

# The default parser-only scan is what most users run, so it must be clean too.
target/release/deadwood . --max-tokens 2000 >/dev/null
target/release/deadwood . --semantic-go --max-tokens 2000 --fail-on high >"$tmp"
python3 tests/compare_knip.py

python3 - "$tmp" <<'PY'
import json
import sys

path = sys.argv[1]
text = open(path).read()
doc = json.loads(text)
assert doc["v"] == 1
assert doc["summary"]["files"] > 0
assert doc["summary"]["reachable_files"] > 0
assert len(text) // 4 <= 2000
assert doc["ok"] is True, doc
assert len(doc["analysis"]) == 1, doc
analysis = doc["analysis"][0]
assert analysis["language"] == "Go" and analysis["complete"] is True
assert analysis["declarations"] > 0 and analysis["references"] > 0 and analysis["roots"] > 0, analysis
print(f"self-scan ok: {doc['summary']['files']} files, {len(text) // 4} estimated tokens")
PY

if [ -n "${ACTIONLINT_BIN:-}" ]; then
  "$ACTIONLINT_BIN" .github/workflows/*.yml
elif command -v actionlint >/dev/null 2>&1; then
  actionlint .github/workflows/*.yml
fi
python3 .pi/check-workflows.py || test $? -eq 0

python3 - <<'PY'
import json
config = json.load(open("release-please-config.json"))
package = next(iter(config["packages"].values()))
assert package["release-type"] == "rust"
assert package["include-component-in-tag"] is False
assert package["include-v-in-tag"] is True
assert package["force-tag-creation"] is True
print("release config ok")
PY

grep -q 'gh workflow run homebrew.yml' .github/workflows/release.yml
echo "tag dispatch ok"

cp target/release/deadwood "$stage/deadwood"
COPYFILE_DISABLE=1 tar -czf "$stage/deadwood.tar.gz" -C "$stage" deadwood
python3 - "$stage/deadwood.tar.gz" <<'PY'
import sys
import tarfile

with tarfile.open(sys.argv[1]) as archive:
    names = [name.lstrip("./") for name in archive.getnames()]
assert names == ["deadwood"], names
print("packaging ok")
PY
