/**
 * Test helper: emulate a viewport width for `useMediaQuery`. Only `min-width`
 * queries are evaluated; other queries return false.
 */
type Listener = (event: MediaQueryListEvent) => void;

const listeners = new Set<{ query: string; listener: Listener }>();
let currentWidth = 1280;

function evaluate(query: string, width: number): boolean {
  const match = /min-width:\s*(\d+)px/.exec(query);
  return match ? width >= Number(match[1]) : false;
}

export function installMatchMedia(width = 1280): void {
  currentWidth = width;
  listeners.clear();
  Object.defineProperty(window, "matchMedia", {
    writable: true,
    configurable: true,
    value: (query: string): MediaQueryList => {
      const mql = {
        get matches() {
          return evaluate(query, currentWidth);
        },
        media: query,
        onchange: null,
        addListener: () => undefined,
        removeListener: () => undefined,
        addEventListener: (_type: string, listener: Listener) => {
          listeners.add({ query, listener });
        },
        removeEventListener: (_type: string, listener: Listener) => {
          for (const entry of listeners) {
            if (entry.listener === listener) listeners.delete(entry);
          }
        },
        dispatchEvent: () => false,
      };
      return mql as unknown as MediaQueryList;
    },
  });
}

/** Change the emulated width and notify subscribers. */
export function setViewportWidth(width: number): void {
  currentWidth = width;
  for (const { query, listener } of listeners) {
    listener({ matches: evaluate(query, width), media: query } as MediaQueryListEvent);
  }
}
