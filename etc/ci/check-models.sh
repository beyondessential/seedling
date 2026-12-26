#!/usr/bin/env bash
# Run the formal models of the mesh design in crates/grove/models.
#
# The models state what the mesh trust and joining rules have to give, and the
# checkers look for a set of statements, or a run of events, where they do not.
# They are the reason the rules in MTRU and MJN are worded as they are, so a
# change to those rules that breaks a property should fail here, in the change
# that makes it, rather than years later in a partitioned deployment.
#
# Two configurations are meant to fail: they are the negative controls that
# show the properties have teeth. A run where one of them passes is as much a
# failure as a run where a real check does not.
#
# Neither checker reports its verdict in its exit code alone. Alloy exits 0
# whether or not it found a counterexample, printing SAT against the check it
# broke, so this reads the table rather than the status, and compares the
# number of checks run against the number declared: a check that silently
# stopped being run would otherwise look like one that passed.

set -euo pipefail

alloy_version=6.2.0
alloy_sha=6b8c1cb5bc93bedfc7c61435c4e1ab6e688a242dc702a394628d9a9801edb78d
alloy_url="https://github.com/AlloyTools/org.alloytools.alloy/releases/download/v${alloy_version}/org.alloytools.alloy.dist.jar"

tla_version=1.7.4
tla_sha=936a262061c914694dfd669a543be24573c45d5aa0ff20a8b96b23d01e050e88
tla_url="https://github.com/tlaplus/tlaplus/releases/download/v${tla_version}/tla2tools.jar"

# Each TLC configuration, and whether it is meant to find a violation.
tlc_runs=(
    'Spreading-order:pass'
    'Spreading-late:pass'
    'Spreading-snapshot:pass'
    'Spreading-stolen-phone:pass'
    'Spreading-stolen-server:pass'
    'Secret-rotation:pass'
    'Secret-merge:pass'
    'Secret-merge-and-join:pass'
    'Secret-number-only:fail'   # a secret identified by its number alone strands a node
    'Phone-honest:pass'
    'Phone-stolen-server:pass'
    'Phone-stolen-and-new:pass'
    'Phone-careless:fail'       # a phone that follows any server is cut off by a stolen one
)

here="$(cd "$(dirname "$0")/../.." && pwd)"
models="$here/crates/grove/models"
cache="${XDG_CACHE_HOME:-$HOME/.cache}/seedling/model-tools"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

if ! command -v java >/dev/null 2>&1; then
    echo "error: the models need a Java runtime, which is not on PATH" >&2
    exit 1
fi

fetch() {
    local url="$1" want="$2" path="$3"
    if [[ -f "$path" ]] && [[ "$(sha256sum "$path" | cut -d' ' -f1)" == "$want" ]]; then
        return
    fi
    mkdir -p "$(dirname "$path")"
    echo "fetching $(basename "$path")"
    curl -sSfL -o "$path.part" "$url"
    local got
    got="$(sha256sum "$path.part" | cut -d' ' -f1)"
    if [[ "$got" != "$want" ]]; then
        rm -f "$path.part"
        echo "error: $url hashed $got, expected $want" >&2
        exit 1
    fi
    mv "$path.part" "$path"
}

fetch "$alloy_url" "$alloy_sha" "$cache/alloy-$alloy_version.jar"
fetch "$tla_url" "$tla_sha" "$cache/tla2tools-$tla_version.jar"

failures=()

# Alloy. Run from the work directory, since `exec` writes its receipts beside
# the working directory rather than beside the model.
declared="$(grep -cE '^[a-zA-Z]+: check \{' "$models/checks.als")"
alloy_out="$work/alloy.txt"
if ! (cd "$work" && java -jar "$cache/alloy-$alloy_version.jar" exec "$models/checks.als") >"$alloy_out" 2>&1; then
    cat "$alloy_out" >&2
    failures+=("alloy: the checker did not finish")
fi

ran="$(grep -cE '^[0-9]+\. check ' "$alloy_out" || true)"
if [[ "$ran" != "$declared" ]]; then
    failures+=("alloy: $declared checks are declared, $ran ran")
fi
while IFS= read -r line; do
    failures+=("alloy: counterexample found by ${line}")
done < <(grep -E '^[0-9]+\. check ' "$alloy_out" | grep -v 'UNSAT' | sed -E 's/^[0-9]+\. check +([a-zA-Z]+).*/\1/' || true)

# The checks hold trivially if the rules admit nobody, so one satisfiable run
# stands guard over the rest.
if ! grep -qE '^[0-9]+\. run +somethingHappens.*[^N]SAT' "$alloy_out"; then
    failures+=("alloy: somethingHappens found no model, so the rules let nobody in")
fi

# TLC.
for entry in "${tlc_runs[@]}"; do
    config="${entry%%:*}"
    expect="${entry##*:}"
    module="${config%%-*}"
    out="$work/$config.txt"
    status=0
    (cd "$models" && java -XX:+UseParallelGC -cp "$cache/tla2tools-$tla_version.jar" tlc2.TLC \
        -config "$config.cfg" -metadir "$work/states" -workers auto "$module.tla") >"$out" 2>&1 || status=$?

    found=unknown
    if ((status == 0)) && grep -q 'Model checking completed. No error has been found.' "$out"; then
        found=pass
    elif grep -qE '^Error: (Invariant|Temporal properties were violated|Action property)' "$out"; then
        found=fail
    fi

    case "$found:$expect" in
        pass:pass | fail:fail) ;;
        fail:pass)
            failures+=("tlc $config: $(grep -m1 -E '^Error: ' "$out")")
            ;;
        pass:fail)
            failures+=("tlc $config: passed, though it is the control that is meant to break")
            ;;
        *)
            tail -20 "$out" >&2
            failures+=("tlc $config: neither finished nor found a violation (exit $status)")
            ;;
    esac
done

if ((${#failures[@]})); then
    echo "error: the mesh models do not hold:" >&2
    printf '  %s\n' "${failures[@]}" >&2
    cat >&2 <<'EOT'

Each model says in its header which spec rules it stands for. A property that
has stopped holding means either the rules changed and the model has not caught
up, or the change to the rules is wrong. Work out which before touching either.
EOT
    exit 1
fi

echo "models: $declared Alloy checks and ${#tlc_runs[@]} TLC configurations hold"
