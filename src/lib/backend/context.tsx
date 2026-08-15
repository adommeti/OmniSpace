import { createContext, useContext, type ReactNode } from "react";

import { resolveDefaultBackend } from "./resolve";
import type { OmniSpaceBackend } from "./types";

const BackendContext = createContext<OmniSpaceBackend | null>(null);

export function BackendProvider({
  backend,
  children,
}: {
  backend?: OmniSpaceBackend;
  children: ReactNode;
}) {
  return (
    <BackendContext.Provider value={backend ?? resolveDefaultBackend()}>
      {children}
    </BackendContext.Provider>
  );
}

// eslint-disable-next-line react-refresh/only-export-components -- hook co-located with its provider
export function useBackend(): OmniSpaceBackend {
  const backend = useContext(BackendContext);
  if (!backend) throw new Error("useBackend must be used inside <BackendProvider>.");
  return backend;
}
