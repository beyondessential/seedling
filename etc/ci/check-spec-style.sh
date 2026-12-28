#!/usr/bin/env bash
# Fail on spec files that break the mechanical parts of the house style in
# .workhorse/rules.md: the shape of frontmatter ids, repeated headings,
# em-dashes, and requirement keywords inside non-normative notes.
#
# `workhorse-local specs check` covers what this leaves out: missing and
# duplicate ids, links between specs, and citations in code.

set -euo pipefail

root="${1:-.workhorse/specs}"
problems=()

while IFS= read -r -d '' file; do
    id="$(awk 'NR == 1 && $0 != "---" { exit } NR > 1 && /^---$/ { exit } /^id: / { print $2; exit }' "$file")"
    if [[ -n "$id" && ! "$id" =~ ^[A-Z][A-Z0-9]{1,5}$ ]]; then
        problems+=("$file: id '$id' is not 2-6 uppercase letters and digits")
    fi

    # GitHub numbers the anchors of repeated headings by their order, so
    # adding or moving one would silently repoint citations of the others.
    while IFS= read -r anchor; do
        problems+=("$file: more than one heading has the anchor #$anchor")
    done < <(awk '/^```/ { fence = !fence } !fence && /^#{1,6} / { sub(/^#+ +/, ""); print }' "$file" |
        tr '[:upper:]' '[:lower:]' |
        sed -E 's/[^a-z0-9 _-]//g; s/ /-/g' |
        sort | uniq -d)

    while IFS= read -r hit; do
        problems+=("$file:$hit: em-dash")
    done < <(grep -n '—' "$file" | cut -d: -f1 || true)

    # A keyword inside a note gives non-normative text normative force.
    while IFS= read -r hit; do
        problems+=("$file:$hit")
    done < <(awk '
        /^> \[!NOTE\]/ { note = 1; next }
        note && !/^>/ { note = 0 }
        note && /(^|[^A-Za-z])(MUST|SHALL|SHOULD|REQUIRED|RECOMMENDED|OPTIONAL|MAY)([^A-Za-z]|$)/ {
            print NR ": requirement keyword inside a note"
        }
    ' "$file")
done < <(find "$root" -name '*.md' -print0 | sort -z)

if ((${#problems[@]})); then
    echo "error: spec style problems:" >&2
    printf '  %s\n' "${problems[@]}" >&2
    exit 1
fi
