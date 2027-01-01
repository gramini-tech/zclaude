#!/bin/sh
# Outside harness/ (and native/, which is one) nothing may ask which harness it has: it asks what a harness can
# do (docs/deck.md). Prints each line of product code that names one, by its id or its type, and fails. Tests may
# name what they test. `--self-test` plants a line and must see it.
set -eu
root=${1:-.}
if [ "$root" = --self-test ]; then
  root=$(mktemp -d)
  mkdir -p "$root/rust/src/router" "$root/rust/src/harness" "$root/rust/assets" "$root/extension/src"
  cp rust/assets/agents.json "$root/rust/assets/"
  echo 'if opened.harness == "native" {}' >"$root/rust/src/harness/mod.rs"
  sh "$0" "$root" || { echo "it refuses a name where one may stand" && exit 1; }
  echo '    "application_type": "native",' >"$root/rust/src/router/a.rs"
  sh "$0" "$root" || { echo "it takes OAuth's word for a harness" && exit 1; }
  echo 'if opened.harness == "claude-code" {}' >"$root/rust/src/router/a.rs"
  if sh "$0" "$root" >/dev/null; then echo "it does not see a planted name" && exit 1; fi
  rm -r "$root"
  exit 0
fi
cd "$root"
ids=$(sed -n 's/^ *"id": "\(.*\)",$/\1/p' rust/assets/agents.json | tr '\n' '|')
# model/logger/areas.rs lists cdeck's own modules, by which its log can be read.
# accounts/zai/callback.rs has a word of Z.ai's own that reads the same, and OAuth calls a program on a
# person's machine a native application (OpenID Connect registration, `application_type`).
# It is awk that reads the dollars.
# shellcheck disable=SC2016
found=$(find rust/src rust/assets/app extension/src -type f \( -name '*.rs' -o -name '*.js' \) 2>/dev/null |
  grep -vE '^rust/src/(harness|native)/|/tests/|tests?\.rs$|testkit\.rs$|^rust/src/(accounts/zai/callback|model/logger/areas)\.rs$' |
  xargs awk -v agents="${ids%|}" -v ours="claude-code|native" '
    FNR == 1 { tests = 0 }
    /^(pub\(crate\) |pub )?mod (tests|testkit) \{/ { tests = 1 }
    /^}/ { tests = 0 }
    /^ *\/\// { next }
    /^ *"application_type": "native",$/ { next }
    !tests && ($0 ~ "[\"\047](" ours ")[\"\047]" ||
      $0 ~ "(==|!=) *[\"\047](" agents ")[\"\047]|[\"\047](" agents ")[\"\047] *=>" ||
      /claude_code::|ClaudeCode([;,) ]|::|$)|native::Native/) {
      print FILENAME ":" FNR ": " $0
    }')
[ -z "$found" ] && exit 0
printf '%s\n' "$found"
echo "a harness is named in the lines above: ask what it can do (harness/mod.rs), never which one it is"
exit 1
