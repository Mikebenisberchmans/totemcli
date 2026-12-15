#!/bin/sh
# Run the real launcher through an npm global symlink and a local npx install.
set -eu
package=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
version=$(node -p 'require(process.argv[1]).version' "$(pwd)/npm/package.json")
suite="$(pwd)/tests/terminal.py"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
export HOME="$work" npm_config_offline=true npm_config_ignore_scripts=true
export npm_config_cache="$work/cache"
mkdir 'global install'
npm install --no-audit --no-fund --global --prefix "$work/global install" "$package"
for exe in totemcli totem; do
    test "$("$work/global install/bin/$exe" --version)" = "totemcli $version"
    test "$(PATH="$work/global install/bin" "$exe" --version)" = "totemcli $version"
done
npm install --no-audit --no-fund "$package"
test "$(npx --offline totemcli --version)" = "totemcli $version"
npx --offline totemcli --help | grep -q '/memory'
# A working --version can still hide a broken terminal or lost interrupts.
TC_TEST_CLI="$work/global install/bin/totem" python3 -B "$suite" \
    Terminal.test_no_implicit_server_model_or_qwen \
    Terminal.test_new_source_matches_preview_and_never_overwrites \
    Terminal.test_update_notice_is_local_and_respects_plain_output \
    Terminal.test_ctrl_c_interrupt_then_exit \
    Terminal.test_double_ctrl_c_quits_with_empty_or_nonempty_draft
TC_TEST_CLI="$work/node_modules/.bin/totemcli" python3 -B "$suite" \
    Terminal.test_update_notice_is_local_and_respects_plain_output
