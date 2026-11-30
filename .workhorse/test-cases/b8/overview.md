# Definition forms in the console: test cases

Scenarios showing the console takes a definition as an editor bundle, an archive, a GitHub folder or a reference, for apps and templates, with the server pieces behind them.

## Console: registering and updating apps

- [x] Register an app from the editor with two files; it opens on the app's page (verifies spec: UI#bundle-editor)
- [x] Open that app's update page: it opens on the editor, lists both files, and offers nothing to apply until a file changes (verifies spec: UI#definition-forms)
- [x] Register an app from an archive `seedling-ctl definitions pack` wrote, including a long path and a non-UTF-8 file (verifies spec: UI#definition-forms)
- [x] Choose a file the web interface refuses as an archive: its reason is shown and nothing is previewed (verifies spec: UI#definition-forms)
- [x] Register an app from a GitHub folder: the review shows the URL and commit, and creating sends the previewed files and origin without downloading again (verifies spec: UI#definition-forms)
- [x] Register an app from a reference: the review shows the reference before creating (verifies spec: UI#definition-forms)
- [x] Update a fetched app: it opens on its reference with the current tag, and applies a new tag and several parameter changes in one update (verifies spec: UI#app-definitions)
- [x] Update an app pushed from a GitHub folder: it opens on the folder URL, and applies the files it previewed with their origin (verifies spec: UI#definition-forms)
- [x] Update an app whose files cannot be read: the reason is shown and nothing can be applied (verifies spec: UI#bundle-editor)
- [x] Follow a moved-tag alert: the update page opens with that tag ready to review (verifies spec: UI#app-definitions)
- [x] A parameter named twice, or a validator rejection, keeps the update from being applied (verifies spec: UI#app-definitions)

## Console: bundle editor

- [x] Edit a file's contents, add an empty file, upload a file, rename and delete (verifies spec: UI#bundle-editor)
- [x] A new path that is invalid, names the bundle root, or clashes once normalised (duplicate, beneath a file, a file beneath it) cannot be added (verifies spec: UI#bundle-editor)
- [x] A non-UTF-8 file is listed, has no editor, and is sent unchanged (verifies spec: UI#bundle-editor)

## Console: templates

- [x] Create a template from the editor and from a reference, reviewing the definition first (verifies spec: UI#definition-forms)
- [x] Edit a template's files: the editor starts from its whole bundle and the change is reviewed before saving (verifies spec: UI#bundle-editor)
- [x] Edit only a fetched template's description: the definition is not re-fetched (verifies spec: UI#definition-forms)
- [ ] Update a template from a GitHub folder against real GitHub, with and without a token file, including a private repository

## Web interface server

- [x] `/github/folder` returns the folder's bundle and an origin with the resolved commit (verifies spec: WEB#github-folders)
- [x] A URL not naming a GitHub folder is refused with `requirements_invalid` before GitHub is asked (verifies spec: WEB#github-folders)
- [x] An unknown ref is `fetch_failed`; an empty folder or a link in it is `bundle_invalid` (verifies spec: WEB#github-folders)
- [x] `/archive/unpack` returns a packed bundle's files, long paths and non-UTF-8 files included (verifies spec: WEB#definition-archives)
- [x] A missing or non-base64 archive is `requirements_invalid`; a non-gzip file, a link, or a path out of the bundle is `bundle_invalid` (verifies spec: WEB#definition-archives)
- [x] The token file is trimmed; an unreadable or empty one is refused at startup (verifies spec: WEB#configuration)
- [ ] Start `seedling-web` with an unreadable token file and see it exit with the reason

## Shared GitHub download

- [x] The shortest ref that resolves is taken, and each request carries the token (verifies spec: CLI#definition-sources)
- [x] An archive over the limit is abandoned, whether or not GitHub sends its length (verifies spec: CLI#definition-sources)
- [ ] `seedling-ctl apps create` from a real GitHub folder URL still registers with its reported origin

## Daemon and CLI

- [x] `/templates/bundle` returns a template's whole bundle and provenance, also for a template for a newer Seedling, and `not_found` for an unknown name (verifies spec: TPL#inspection)
- [x] `templates export <name> <folder>` parses its arguments (verifies spec: CLI#definition-export)
- [ ] `templates export` writes a template's files into a new folder against a running daemon
- [x] `/apps/images/discover` probes a proposed bundle or reference, refuses more than one proposed definition, and takes a proposed script as a whole definition (verifies spec: IMGM#image-discovery)
- [x] `images discover` takes `--script` or `--ref`, not both (verifies spec: IMGM#image-discovery)
