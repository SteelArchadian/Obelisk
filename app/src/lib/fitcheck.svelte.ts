// Will this result really install in the target? Browse's quick filter only knows the project's own Minecraft versions
// and loaders; a mod can still need a library with no 1.21.1 build, or a jar that asks for another Minecraft. This
// runs the install's own decisions with nothing written (install_check) for the results on screen, a couple at a time,
// and remembers the answers until the target or its mods change. Only a definite "won't load" counts: a check that
// failed (offline, site down) leaves the result as it was.
import { api, type Hit } from "./api";
import { app } from "./state.svelte";
import { settings } from "./settings.svelte";
import { compat } from "./install";

export type Fit = { ok: true } | { ok: false; why: string };

export const fitState = $state({ by: {} as Record<string, Fit> });

const PARALLEL = 2;
let queue: Hit[] = [];
const waiting = new Set<string>();
let running = 0;
let generation = 0;
/** Checks that failed (network): not tried again for a while, so being offline doesn't loop. */
const failedAt = new Map<string, number>();
const RETRY_MS = 120_000;

const key = (h: Hit) => `${app.target?.id ?? ""}|${h.project_id}`;

/** The answer for this result in the current target, once known. */
export function fitOf(h: Hit): Fit | undefined {
  return app.target ? fitState.by[key(h)] : undefined;
}

/** Forget every answer: the target's mods changed (an install, update or removal). */
export function clearFits() {
  generation++;
  queue = [];
  waiting.clear();
  failedAt.clear();
  fitState.by = {};
}

/** Check these results in the background, in the order given (top of the list first). */
export function checkFits(hits: Hit[]) {
  if (!app.target) return;
  for (const h of hits) {
    if (h.project_type === "modpack" || h.project_type === "datapack") continue; // modpacks import; data packs need a world
    const k = key(h);
    if (k in fitState.by || waiting.has(k) || Date.now() - (failedAt.get(k) ?? -Infinity) < RETRY_MS) continue;
    waiting.add(k);
    queue.push(h);
  }
  pump();
}

function pump() {
  while (running < PARALLEL && queue.length) {
    const h = queue.shift()!;
    const target = app.target;
    if (!target) return;
    const k = key(h);
    const c = compat(h, target);
    const loaderOverride = !c.ok && c.connector && settings.connector ? "fabric" : undefined;
    const gen = generation;
    running++;
    api.installCheck(target.id, h.project_id, h.project_type, loaderOverride)
      .then((why) => { if (gen === generation) fitState.by[k] = why ? { ok: false, why } : { ok: true }; })
      .catch(() => { failedAt.set(k, Date.now()); /* the check failed, not the mod: leave it unknown (shown) */ })
      .finally(() => { waiting.delete(k); running--; pump(); });
  }
}
