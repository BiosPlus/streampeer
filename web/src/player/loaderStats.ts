import type { LoaderStats } from "hls.js";

/**
 * Creates a fresh `hls.js` `LoaderStats` object, optionally seeded with byte
 * counts and a loading timestamp.
 */
export function createEmptyLoaderStats(options?: {
  bytes?: number;
  now?: number;
}): LoaderStats {
  const bytes = options?.bytes ?? 0;
  const now = options?.now ?? 0;
  return {
    aborted: false,
    loaded: bytes,
    retry: 0,
    total: bytes,
    chunkCount: bytes > 0 ? 1 : 0,
    bwEstimate: 0,
    loading: { start: now, first: now, end: now },
    parsing: { start: 0, end: 0 },
    buffering: { start: 0, first: 0, end: 0 },
  };
}
