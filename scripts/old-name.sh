#!/bin/sh
# The program was called zclaude until 0.7.0. The old name may stand in rust/src/former/ (the one place that
# moves a machine over), in stored data that must not change (the vault's key labels, two hash salts), in the
# repository's and the site's address, and in history. Anywhere else it is a leftover: print it and fail.
set -eu
kept='gramini-tech/zclaude|gramini-tech\.github\.io/zclaude|gramini\.com/(privacy/)?zclaude|vipincr/zclaude'
kept="$kept|zclaude-keyring(-check)?-v1|the key of this zclaude vault|zclaude-(grant-v1|router-1|subagent-1)"
kept="$kept|zclaude 0\.7\.0"
found=$(git grep -nIi zclaude -- rust/src extension/src extension/package.json rust/assets rust/Cargo.toml scripts \
  install index.html site docs README.md rust/README.md \
  ':!rust/src/former' ':!scripts/old-name.sh' ':!docs/performance.md' |
  sed -E "s#($kept)##g" | grep -i zclaude || true)
[ -z "$found" ] && exit 0
printf '%s\n' "$found"
echo "the old name is left over in the lines above; only rust/src/former/ may know it"
exit 1
