# Definition forms in the console

The console takes a definition as an editor bundle, a pack-format archive, a GitHub folder or an OCI reference, wherever it registers or updates an app or creates or updates a template.
GitHub folders are downloaded by the web interface, through the CLI's download code moved into the bundle crate.
Templates gain a whole-bundle read and a CLI export.

## Technical notes

- **The GitHub download moves into `seedling-bundle`** behind a `github` feature (implying `source`), pulling `reqwest` in only there. `crates/ctl/src/definition/github.rs` moves whole; the CLI and the web interface both call it, so there is one implementation of the URL form, ref resolution, download limit and assembly.
- **The token is passed in, never read from the environment inside the shared code.** The CLI reads `GITHUB_TOKEN` and passes it; the web interface passes the contents of `token_file`.
- **The GitHub API base URL is a parameter**, defaulting to `https://api.github.com`, so tests run against a local mock server.
- **The download error type splits fetch from content**: unreachable, refused, no such ref and over the 50 MB limit are one variant (`fetch_failed`); the source errors from reading and assembling the archive are another (`bundle_invalid`). A malformed URL never reaches the download (`requirements_invalid`), and that includes a folder with a `..` segment.
- **The 50 MB limit is enforced while streaming**: chunks are accumulated and the download is abandoned as soon as the running total passes 50,000,000 bytes, so the limit also bounds memory.
- **Archives are read in the browser with `nanotar`** (zero dependencies, about 45 KB). It reads gzip through the browser's `DecompressionStream`, handles PAX and GNU long names, which the pack format's tar writer emits for long paths, and reports each entry's type so non-regular entries can be refused.
- **Bundle path rules are ported to TypeScript** from `normalise_path` in `crates/bundle/src/lib.rs`, with unit tests mirroring the Rust ones, so the editor refuses what the daemon would.
- **One update page per kind replaces the current split.** `EditScript.tsx` (script edit) and `UpdateDefinitionDialog.tsx` (registry update) merge into a single app definition update route; `EditTemplate.tsx` becomes its template counterpart. The moved-tag alert links to the app's update route with the recorded reference preselected.
- **Template creation becomes a page** (`/templates/new`), like `/apps/new`: a bundle editor does not fit the current upload dialog.

## Image discovery

`/apps/images/discover` takes a proposed definition in any of the three shapes `/apps/plan` takes, at most one, so the update page's "images not yet present" check works for every form. Its `proposed_script` is now a whole definition, as in `/apps/plan`, rather than a replacement for the app's one script file; the only console caller of the old meaning was the script edit page this card replaces.

## Shared GitHub download

- [ ] Move `crates/ctl/src/definition/github.rs` to `crates/bundle/src/source/github.rs` behind a `github` feature; add `reqwest` as an optional dependency of `seedling-bundle`
- [ ] Take the token and API base as parameters; drop the `GITHUB_TOKEN` read from the moved code
- [ ] Stream the tarball with a 50,000,000-byte cap and a fetch error on exceeding it (`// spec: CLI#definition-sources`)
- [ ] Add a `GithubError` with `Url`, `Fetch` and `Source` variants; refuse a folder with `..` in `GithubUrl::parse`
- [ ] Return the assembled bundle checked with `Bundle::from_files`, so both callers hold it to the bundle rules the same way
- [ ] Move the URL-parsing tests with the code; add download tests against a local mock server: ref resolution with the shortest ref first, not found, refusal, over-limit abort, empty folder, non-regular entry

## CLI

- [ ] Point `crates/ctl/src/definition.rs` at the shared download, passing `GITHUB_TOKEN` from the environment
- [ ] Add `templates export <name> <folder>` in `crates/ctl/src/templates.rs`, calling `/templates/bundle` and the existing `definition::export` (`// spec: CLI#definition-export`)
- [ ] Argument-parsing test for `templates export`
- [ ] Give `images discover` in `crates/ctl/src/op.rs` the `--script` and `--ref` options `apps plan` has, resolved through `DefinitionArgs` and sent with `DefinitionKeys::PROPOSED`

## Daemon

- [ ] Add `show_template_bundle` in `crates/core/src/oi/handler/templates.rs` returning `provenance` and `bundle`, without reading the script (`// spec: TPL#inspection`)
- [ ] Route `/templates/bundle` in `crates/core/src/oi/handler.rs`
- [ ] Add `/templates/bundle` to `RETURNED_AS_STORED` in `crates/core/src/oi/redaction.rs`, as `/apps/bundle` and `/templates/show` are
- [ ] Tests in `crates/core/src/oi/handler/templates/tests.rs`: a stored bundle comes back byte for byte; a template for a newer Seedling still returns its bundle; an unknown name is `not_found`
- [ ] `/apps/images/discover` in `crates/core/src/oi/handler/images.rs`: take `proposed_script`, `proposed_bundle` and `proposed_reference` through the same definition input and refusals `/apps/plan` uses (`crates/core/src/oi/handler/apps.rs`), evaluating with stored parameter values (`// spec: IMGM#image-discovery`)
- [ ] Update the discovery tests in `crates/core/src/oi/test_support.rs`: a bundle and a reference are probed; more than one proposed definition is `requirements_invalid`; a proposed script is a whole definition, not swapped into a multi-file bundle

## Web interface server

- [ ] Add a `[github]` table with `token_file` to `crates/web/src/config.rs`; read and trim the token at startup, refusing to start on an unreadable file or an empty token (`// spec: WEB#configuration`)
- [ ] Config tests: absent table, token trimmed, unreadable file, empty token
- [ ] Depend on `seedling-bundle` with the `github` feature; hold the token in `AppState`
- [ ] Handle `/github/folder` in `crates/web/src/wt.rs` before the relay, in a new `crates/web/src/github.rs`: parse `url`, download, answer with `bundle` (wire form) and `origin`, mapping the error variants to `requirements_invalid`, `fetch_failed` and `bundle_invalid` (`// spec: WEB#github-folders`)
- [ ] Log each failure, and file no fault: the failure is the operator's request's, answered to them
- [ ] Handler tests against a mock GitHub: success shape, each error code, no request made for a malformed URL

## Console: shared pieces

- [ ] `npm install nanotar` (pinned exactly)
- [ ] `src/lib/bundlePaths.ts`: normalise, validate, and the conflict checks (duplicate once normalised, beneath a file, has a file beneath it, bundle root), with tests
- [ ] `src/lib/archive.ts`: gunzip and untar into a file map, refusing a non-gzip input and any entry other than a regular file or directory, with tests over archives the CLI's pack writes, including a long path
- [ ] `src/lib/definitionForms.ts`: the draft type for each form and its conversion to request fields (`bundle`, `bundle` + `origin`, `reference`) for create, update and the `proposed_` prefix of `/apps/plan`; the rule for which form an update opens on, from provenance; tests
- [ ] `src/components/BundleEditor.tsx`: file list by bundle path, open and edit with the existing `ScriptEditor`, add empty, add from a local file, rename, delete; non-UTF-8 files listed, not editable, sent unchanged (`// spec: UI#bundle-editor`)
- [ ] `src/components/DefinitionFormInput.tsx`: the Editor / Archive / GitHub folder / Reference toggle and each form's input, as in the new-app mockup; the GitHub form fetches through `/github/folder` and holds the result; the reference form takes the repository tags picker from `UpdateDefinitionDialog.tsx` (`// spec: UI#definition-forms`)
- [ ] `src/components/DefinitionReview.tsx`: the URL and commit for a GitHub folder, the reference for a reference, above the existing preview
- [ ] Component tests for the bundle editor's path refusals, the archive refusals, and the GitHub form keeping its fetched files for apply

## Console: routes

- [ ] `CreateApp.tsx`: replace the script editor with the definition form input; preview through `/templates/preview` with the chosen definition; create with the same fields
- [ ] Replace `EditScript.tsx` and `UpdateDefinitionDialog.tsx` with one app definition update route: opens on the definition's own form, loads `/apps/bundle` for the editor and applies nothing until it has, keeps parameter changes alongside, shows the plan and the GitHub or reference review, and applies with one `/apps/update`
- [ ] Point the app detail's "Edit script" button and `DefinitionSection.tsx`'s update and moved-tag actions at the new route
- [ ] Add `/templates/new`, built on the same form input, replacing the upload dialog in `Templates.tsx`
- [ ] `EditTemplate.tsx`: load `/templates/bundle` for the editor, open on the definition's own form, keep the description field, review before applying
- [ ] Update the route table in `App.tsx` and the existing route tests (`EditTemplate.test.tsx`, `TemplateDetail.test.tsx` and the others touching the replaced files)
- [ ] Playwright: create an app from the editor with two files; create from an archive; update an app's definition and see it open on its own form

## Docs

- [ ] `docs/deploying.md`: the `[github] token_file` setting for the web interface, beside the CLI's `GITHUB_TOKEN` note, and `templates export` beside `apps export`

## Finishing

- [ ] `cargo clippy`, `cargo fmt`, `etc/ci/check-spec-style.sh`, `etc/ci/check-spec-citations.sh`, frontend `npm run build` and `npm test`
