#!/bin/bash
# Stop hook: run only the tests that the files changed since the last
# green run affect. Claude Code calls it when a turn ends; a failure goes
# back to Claude as the reason to continue.
#
# What a changed file affects:
#   tests/it/<mod>.rs                   the tests of <mod>
#   tests/it/snapshots/it__<mod>__*     the tests of <mod>
#   src/<top>/** or src/<top>.rs        the unit tests of <top>, and each
#                                       tests/it module that names `<top>::`
#   tests/it/common/**, main.rs, lib.rs, Cargo.toml, build.rs: every test
#
# The stamp (target/.affected-tests-stamp) moves only on a green run, so a
# failed run is tried again. `--print` shows what would run and runs nothing.
# This is a direct-reference guess, not a build graph: run `cargo test`
# before a commit.

set -u
cd "${CLAUDE_PROJECT_DIR:-$(git rev-parse --show-toplevel)}" || exit 0
[ -f Cargo.toml ] || exit 0

input=$(cat 2>/dev/null || true)
again=$(printf '%s' "$input" | jq -r '.stop_hook_active // false' 2>/dev/null || echo false)
print_only=false
[ "${1:-}" = "--print" ] && print_only=true

stamp=target/.affected-tests-stamp
mkdir -p target
if [ ! -f "$stamp" ]; then
    # First run: nothing to compare with. Start to count from now.
    touch "$stamp"
    exit 0
fi

changed=$(find src tests Cargo.toml build.rs -type f -newer "$stamp" \
    \( -name '*.rs' -o -name '*.snap' -o -name 'Cargo.toml' \) 2>/dev/null | sort)
[ -z "$changed" ] && exit 0

all=false
lib=()
it=()
while IFS= read -r f; do
    case "$f" in
    Cargo.toml | build.rs | src/lib.rs | src/main.rs | tests/it/main.rs | tests/it/common/*)
        all=true
        ;;
    tests/it/snapshots/it__*.snap)
        mod=${f#tests/it/snapshots/it__}
        it+=("${mod%%__*}::")
        ;;
    tests/it/*.rs)
        mod=${f#tests/it/}
        it+=("${mod%.rs}::")
        ;;
    src/*)
        top=${f#src/}
        top=${top%%/*}
        top=${top%.rs}
        lib+=("${top}::")
        while IFS= read -r t; do
            mod=${t#tests/it/}
            it+=("${mod%.rs}::")
        done < <(grep -l -E "\\b${top}::" tests/it/*.rs 2>/dev/null)
        ;;
    esac
done <<<"$changed"

uniq_list() { printf '%s\n' "$@" | sort -u | grep -v '^$' | grep -v -E '^(main|live_[a-z_]+)::$'; }

cmds=()
if $all; then
    cmds+=("cargo test --quiet")
else
    if [ ${#lib[@]} -gt 0 ]; then
        cmds+=("cargo test --quiet --lib -- $(uniq_list "${lib[@]}" | tr '\n' ' ')")
    fi
    if [ ${#it[@]} -gt 0 ]; then
        cmds+=("cargo test --quiet --test it -- $(uniq_list "${it[@]}" | tr '\n' ' ')")
    fi
fi
[ ${#cmds[@]} -eq 0 ] && exit 0

if $print_only; then
    printf '%s\n' "${cmds[@]}"
    exit 0
fi

started=$(mktemp)
out=$(mktemp)
ok=true
for c in "${cmds[@]}"; do
    echo "\$ $c" >>"$out"
    if ! $c >>"$out" 2>&1; then
        ok=false
    fi
done

if $ok; then
    # Green: the next run looks only at what changes from this start on.
    touch -r "$started" "$stamp"
    rm -f "$started" "$out"
    exit 0
fi

tail=$(grep -E "^\\$ |panicked at|^test .* FAILED|^error|^failures:|^    [a-z_0-9:]+$|test result: FAILED" "$out" | head -60)
[ -z "$tail" ] && tail=$(tail -40 "$out")
rm -f "$started" "$out"
msg="Affected tests fail (run by .claude/hooks/affected-tests.sh):
$tail"
if [ "$again" = "true" ]; then
    # Claude continued once already because of this hook: say it, don't loop.
    jq -n --arg m "$msg" '{systemMessage: $m}'
else
    jq -n --arg m "$msg" '{decision: "block", reason: $m}'
fi
exit 0
