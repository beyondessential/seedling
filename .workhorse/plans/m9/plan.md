# Changed declared writes reach an existing tmpfs volume

## Tech design notes

- The runtime keeps declared paths current and never restarts or signals anything. An app that must react declares a gate keyed on the same values (its exclusive selection restarts the workload, or its body signals it). The gate only reacts; the declared write is still what reseeds the volume after a host restart, so a gate-written file is never the only copy.
- In-place, per-path replacement rather than an overlay. Tried overlayfs on tmpfs in an unprivileged user and mount namespace (kernel 7.3):
  - Two overlays sharing one upper directory: `EBUSY` with `index=on` (this kernel's default), mounts with `index=off` but the kernel documents access through both as undefined. Several containers mounting one volume at once (two Deployments, or a rolling update) would need exactly that.
  - Changing the lower layer under a live mount: an in-place write and a new file show through, but an atomic rename does not (the cached dentry keeps the old file). Remounting instead brings back the shared upper directory.
  - Copy-up shadowing (an app edit hides later lower changes) is wanted, and the applied write record gives the same precedence without the overlay.
- The applied write record belongs with the directory: keep it in the tmpfs location beside the volume's directory, outside the volume root, so it survives a runtime restart and goes with the directory at a host restart. Digests are keyed under the host secret key, as gate keys are.
- Recording a path that already holds its declared contents as the runtime's covers a crash between writing a file and updating its record.
- Spec hashes are unchanged: declared write contents stay out of the container spec hash, since nothing restarts for them.
