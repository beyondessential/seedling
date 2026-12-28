#!/usr/bin/env bash
# Fail when the order database migrations merged in changes the schema.
#
# Migrations are named by timestamp, so one can merge after another with a
# later name. A new database runs the two by name, and one that already existed
# runs them as they merged. Unrelated migrations come out the same either way,
# and this says so, or names the one to give a later timestamp.
#
# Usage: check-migration-order.sh [base]
#   base: the commit being merged into, origin/main by default

set -euo pipefail

cd "$(dirname "$0")/../.."
base="${1:-origin/main}"

# Compare the migrations in directory $1 by the test $2.
check() {
    local dir="$1" test="$2" listing output
    # A base that cannot be read must not pass for one with no migrations.
    listing="$(git ls-tree --name-only "$base" "$dir/")"
    SEEDLING_BASE_MIGRATIONS="$(sed -nE 's|.*/([0-9]{14}-[a-z0-9-]+)\.sql$|\1|p' <<<"$listing")"
    export SEEDLING_BASE_MIGRATIONS

    # The whole workspace, so that this reuses what `cargo test` built.
    output="$(cargo test --workspace --lib --locked -- --ignored --exact "$test" 2>&1)" || {
        printf '%s\n' "$output" >&2
        exit 1
    }
    if ! grep -q "^test $test ... ok$" <<<"$output"; then
        echo "error: $test did not run" >&2
        exit 1
    fi
}

check crates/core/src/runtime/db/migrations \
    runtime::db::migrate::order::migrations_leave_one_schema_in_either_order
check crates/mesh/src/store/migrations \
    store::migrate::order::migrations_leave_one_schema_in_either_order
check crates/mesh/src/connections/migrations \
    connections::migrate::order::migrations_leave_one_schema_in_either_order
