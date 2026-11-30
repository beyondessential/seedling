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
- **Archives are read by the web interface, not the browser**, through `/archive/unpack`, with `Bundle::from_tar_gz`: the reader the daemon uses for a fetched definition's layer. The console sends the file base64-encoded and previews the bundle it gets back, so it refuses exactly what the daemon would and carries no tar code. A browser library was ruled out first: `nanotar` rewrites entry paths (drops a leading `/`, resolves `..`) and ignores the ustar prefix, and any JavaScript reader is a second implementation of the rules.
- **Bundle path rules are ported to TypeScript** from `normalise_path` in `crates/bundle/src/lib.rs`, with unit tests mirroring the Rust ones, so the editor refuses what the daemon would.
- **One update page per kind replaces the current split.** `EditScript.tsx` (script edit) and `UpdateDefinitionDialog.tsx` (registry update) merge into `/apps/:name/definition`; `EditTemplate.tsx` becomes its template counterpart. The app header's button, formerly "Edit script", is now "Update definition"; the definition section's "Update from registry" button goes, since both led to the same page. The moved-tag alert links to the update page with the recorded reference preselected.
- **A definition counts as given only once the operator changes the draft the page opened with**, and for the editor only when its files differ. An update opened on a reference or GitHub folder therefore shows "No changes" until touched, and a template description edit never re-fetches its definition.
- **A GitHub folder is downloaded when the operator asks to review**, not by a separate button; the review holds the downloaded files and apply sends exactly those.
- **Template creation becomes a page** (`/templates/new`), like `/apps/new`: a bundle editor does not fit the current upload dialog.

## Image discovery

`/apps/images/discover` takes a proposed definition in any of the three shapes `/apps/plan` takes, at most one, so the update page's "images not yet present" check works for every form. Its `proposed_script` is now a whole definition, as in `/apps/plan`, rather than a replacement for the app's one script file; the only console caller of the old meaning was the script edit page this card replaces.

## Shared GitHub download

- [x] Move `crates/ctl/src/definition/github.rs` to `crates/bundle/src/source/github.rs` behind a `github` feature; add `reqwest` as an optional dependency of `seedling-bundle`
- [x] Take the token and API base as parameters; drop the `GITHUB_TOKEN` read from the moved code
- [x] Stream the tarball with a 50,000,000-byte cap and a fetch error on exceeding it (`// spec: CLI#definition-sources`)
- [x] Add a `GithubError` with `Url`, `Fetch` and `Source` variants; refuse a folder with `..` in `GithubUrl::parse`
- [x] Return the assembled files, each caller holding them to the bundle rules with `Bundle::from_files` (the CLI's check maps bundle errors to file positions itself)
- [x] Move the URL-parsing tests with the code; add download tests against a local mock server: ref resolution with the shortest ref first, not found, refusal, over-limit abort, empty folder, non-regular entry

## CLI

- [x] Point `crates/ctl/src/definition.rs` at the shared download, passing `GITHUB_TOKEN` from the environment
- [x] Add `templates export <name> <folder>` in `crates/ctl/src/templates.rs`, calling `/templates/bundle` and the existing `definition::export` (`// spec: CLI#definition-export`)
- [x] Argument-parsing test for `templates export`
- [x] Give `images discover` in `crates/ctl/src/op.rs` the `--script` and `--ref` options `apps plan` has, resolved through `DefinitionArgs` and sent with `DefinitionKeys::PROPOSED`

## Daemon

- [x] Add `show_template_bundle` in `crates/core/src/oi/handler/templates.rs` returning `provenance` and `bundle`, without reading the script (`// spec: TPL#inspection`)
- [x] Route `/templates/bundle` in `crates/core/src/oi/handler.rs`
- [x] Add `/templates/bundle` to `RETURNED_AS_STORED` in `crates/core/src/oi/redaction.rs`, as `/apps/bundle` and `/templates/show` are
- [x] Tests in `crates/core/src/oi/handler/templates/tests.rs`: a stored bundle comes back byte for byte; a template for a newer Seedling still returns its bundle; an unknown name is `not_found`
- [x] `/apps/images/discover` in `crates/core/src/oi/handler/images.rs`: take `proposed_script`, `proposed_bundle` and `proposed_reference` through the same definition input and refusals `/apps/plan` uses (`crates/core/src/oi/handler/apps.rs`), evaluating with stored parameter values (`// spec: IMGM#image-discovery`)
- [x] Update the discovery tests in `crates/core/src/oi/test_support.rs`: a bundle and a reference are probed; more than one proposed definition is `requirements_invalid`; a proposed script is a whole definition, not swapped into a multi-file bundle

## Web interface server

- [x] Add a `[github]` table with `token_file` to `crates/web/src/config.rs`; read and trim the token at startup, refusing to start on an unreadable file or an empty token (`// spec: WEB#configuration`)
- [x] Config tests: absent table, token trimmed, unreadable file, empty token
- [x] Depend on `seedling-bundle` with the `github` feature; hold the token in `AppState`
- [x] Handle `/github/folder` in `crates/web/src/wt.rs` before the relay, in a new `crates/web/src/github.rs`: parse `url`, download, answer with `bundle` (wire form) and `origin`, mapping the error variants to `requirements_invalid`, `fetch_failed` and `bundle_invalid` (`// spec: WEB#github-folders`)
- [x] Log fetch failures as warnings, and file no fault: the failure is the operator's request's, answered to them
- [x] Handler tests against a mock GitHub: success shape, each error code, no request made for a malformed URL

## Console: shared pieces

- [x] `src/lib/bundle.ts`: the bundle file model (text, or bytes for non-UTF-8), wire conversion, and the path rules (normalise, bundle root, duplicate once normalised, beneath a file, has a file beneath it), with tests
- [x] `/archive/unpack` in a new `crates/web/src/archive.rs`, dispatched in `crates/web/src/wt.rs` beside `/github/folder` (`// spec: WEB#definition-archives`), with tests: a packed bundle with a long path and a binary file round-trips; a missing or non-base64 archive is `requirements_invalid`; a non-gzip file, a link and a path out of the bundle are `bundle_invalid`
- [x] The archive form sends the file to `/archive/unpack` and shows the web interface's reason when it refuses one
- [x] `src/lib/definitionForms.ts`: the draft per form, the form an update opens on, when a draft gives a definition, and its request fields for create, update and the `proposed_` prefix; tests
- [x] `src/hooks/useResolveDefinition.ts`: turns a draft into the definition to review, downloading a GitHub folder through `/github/folder`
- [x] `src/components/BundleEditor.tsx`: file list by bundle path, edit with the existing `ScriptEditor` (given a label and an actions slot), new file, upload file, rename, delete; non-UTF-8 files listed, not editable, sent unchanged (`// spec: UI#bundle-editor`)
- [x] `src/components/DefinitionFormInput.tsx`: the Editor / Archive / GitHub folder / Reference toggle and each form's input, as in the new-app mockup; the reference form keeps the repository tags picker (`// spec: UI#definition-forms`)
- [x] `src/components/DefinitionReview.tsx`: the URL and commit for a GitHub folder, the reference for a reference
- [x] Component tests for the bundle editor (listing, editing, path refusals, rename, delete, upload, binary file)

## Console: routes

- [x] `CreateApp.tsx`: the definition form input; preview through `/templates/preview` with the chosen definition; create with the same fields
- [x] `UpdateDefinition.tsx` replaces `EditScript.tsx` and `UpdateDefinitionDialog.tsx`: opens on the definition's own form, loads `/apps/bundle` and offers nothing to apply until it has, keeps parameter changes alongside, shows the plan, the unwarmed-image advisory and the GitHub or reference review, and applies with one `/apps/update`
- [x] Point the app header's button and the moved-tag alert at the new page; drop the definition section's own update button
- [x] `NewTemplate.tsx` at `/templates/new`, replacing the upload dialog in `Templates.tsx`
- [x] `EditTemplate.tsx`: loads `/templates/bundle`, opens on the definition's own form, keeps the description field, reviews a definition change before saving
- [x] Route table in `App.tsx`; route tests rewritten for the new pages, `DefinitionSection.test.tsx` reduced to the section's own display and moved-tag link
- [x] Playwright (`e2e/tests/definitions.spec.ts`): register from the editor with two files and see the update open in the editor; register from an archive `definitions pack` wrote, read by the real web interface

## Docs

- [x] `docs/deploying.md`: the `[github] token_file` setting for the web interface, beside the CLI's `GITHUB_TOKEN` note, and `templates export` beside `apps export`

## Finishing

- [x] `cargo clippy`, `cargo fmt`, `etc/ci/check-spec-style.sh`, `etc/ci/check-spec-citations.sh`, frontend `npm run build` and `npm test`, Playwright
