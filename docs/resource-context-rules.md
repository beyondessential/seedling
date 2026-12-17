# Resource Context Rules

Resources in BSL are either **static** or **dynamic** depending on where they are defined:

- **Static** resources are defined at the top level of the script, outside any action
  closure. They represent the app's desired steady state and are managed by the
  reconciler between operations.
- **Dynamic** resources are defined inside action closures. They exist only for the
  duration of the operation and are cleaned up automatically when the action ends.

## Named vs anonymous

- **Named** resources in the static context are created and registered.
- **Named** resources in the dynamic context are **references** to existing static
  resources. If no static resource with that name exists, it is an error.
- **Anonymous** resources (no name argument) can only be created in the dynamic context.
  Attempting to create an anonymous resource in the static context is an error.

## Resource support matrix

| Resource | Named, static | Named, dynamic | Anonymous, static | Anonymous, dynamic |
|---|---|---|---|---|
| `Deployment` | ✓ create | ✓ reference | ✗ error | ✓ create |
| `Job` | ✓ create | ✓ reference | ✗ error | ✓ create |
| `Service` | ✓ create | ✓ reference | ✗ error | ✓ create |
| `Volume` | ✓ create | ✓ reference | ✗ error | ✓ create |
| `Ingress` | ✓ create | ✓ reference | ✗ error | ✗ error |
| `ExternalVolume` | ✓ reference | ✓ reference | ✗ error | ✗ error |
| `PostgresDatabase` | ✓ create | ✓ reference | ✗ error | ✗ error |

### References are frozen

Named resources returned in the dynamic context are **frozen references**. Calling any
builder method (`.image()`, `.env()`, `.scale()`, `.write()`, etc.) on a frozen reference
is a script error. This prevents action closures from silently mutating the production
resource configuration through shared internal state.

The rule applies regardless of how the action gets hold of the handle:

- Re-fetching by name inside the closure (`app.deployment("web").image(...)`) errors loudly.
- Capturing a static handle in an outer-scope `let` and using it inside the closure
  (`let web = app.deployment("web"); app.on_action(..., |_rt, _p| { web.image(...); })`)
  also errors. Builder calls on a captured static handle would otherwise silently land in
  a discarded copy of the AppDef rebuilt during action replay, so the rule applies to
  both paths.

To use a resource with modified configuration inside an action, create an anonymous
resource instead:

```rhai
app.on_action("migrate", |rt, _param| {
    // ✗ Error: cannot modify a static resource reference
    // app.deployment("web").image("new-image");

    // ✓ Create a fresh anonymous deployment with the desired config
    let helper = app.deployment().image("helper-image:latest");
    rt.start(helper);
});
```

`rt.write` and `rt.exec` are not builder methods and do not interact with this rule:
they are runtime side-effects performed during the action against an already-existing
resource (a static volume, a running container) and are allowed against any of the
contexts above.

### Notes

- **Services are allowed as anonymous dynamic resources** because they serve as the
  internal networking primitive connecting dynamic deployments and jobs together within
  an operation. For example, an action might start an anonymous deployment alongside an
  anonymous job that communicates with it over an anonymous service.

- **Ingress has no anonymous form** in any context. An ingress is always an explicitly
  configured, externally-visible routing rule and has no meaningful transient equivalent.

- **ExternalVolume is always a reference.** It points to a resource that Seedling
  apps do not own or manage themselves, so creation does not apply.

## Volume lifecycle

The named/anonymous distinction also governs volume lifecycle:

- **Named static volumes** are created once by the reconciler and persist across
  container restarts. Writes (`volume.write(...)`) are applied only at creation time.
- **Anonymous dynamic volumes** are created by the actuator immediately before the
  container starts and removed when the container stops. Writes are applied on each
  creation. Each is recorded against the pod instance it was created for before its
  storage is, so a pod stopped from its recorded identity alone (at the end of its
  operation, at startup, or on uninstall) still removes them. A volume another pod
  instance is also recorded with is left for that instance's stop.

Named volumes defined inside an action closure (dynamic named volumes) are created by
the actuator if they do not already exist, and are never automatically removed — they
have user-controlled lifetime.
