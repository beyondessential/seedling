import { useState } from "react";
import { useOiAction } from "./useOiAction";

/** A dialog over one action, open while it has something to act on. An action
 *  that goes through closes it and calls `onDone`. One that is refused leaves
 *  it open with the error, which is gone the next time it opens. */
export function useDialogAction<T>(onDone: () => void) {
  const { execute, loading, error, clearError } = useOiAction();
  const [on, setOn] = useState<T | null>(null);
  const open = (next: T) => {
    clearError();
    setOn(next);
  };
  const onClose = () => setOn(null);
  const run = async (method: string, params: unknown) => {
    const result = await execute(method, params);
    if (result === null) return null;
    onClose();
    onDone();
    return result;
  };
  return { on, open, run, dialog: { loading, error, onClose } };
}
