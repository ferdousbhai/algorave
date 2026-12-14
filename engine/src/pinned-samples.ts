type SampleLeaf = string | readonly string[];
type SampleMap = Record<string, SampleLeaf | Record<string, SampleLeaf>>;
type BankAliases = Record<string, string | readonly string[]>;

const MAX_MANIFEST_BYTES = 512_000;
const MANIFEST_TIMEOUT_MS = 10_000;
const SAFE_NAME = /^[A-Za-z0-9_-]+$/;

interface SampleLoader {
  samples(source: SampleMap, baseUrl: string): Promise<void>;
  aliasBank(aliases: BankAliases): Promise<void>;
}

/**
 * Load commit-pinned sample manifests served through Algorave's local Rust
 * scheme handler (`algorave://app/samples/...`), which caches fetched manifests
 * and WAV/MP3 assets on disk under `$XDG_CACHE_HOME/algorave/samples/`.
 */
export async function loadPinnedSamples(
  strudel: SampleLoader,
  origin: string,
): Promise<boolean> {
  const base = origin.replace(/\/$/, "");
  const [dirt, machines, piano, aliases] = await Promise.all([
    fetchJson(`${base}/samples/manifests/dirt.json`).then(parseSampleMap),
    fetchJson(`${base}/samples/manifests/machines.json`).then(parseSampleMap),
    fetchJson(`${base}/samples/manifests/piano.json`).then(parseSampleMap),
    fetchJson(`${base}/samples/manifests/aliases.json`).then(parseAliases),
  ]);

  await Promise.all([
    strudel.samples(dirt, `${base}/samples/dirt/`),
    strudel.samples(machines, `${base}/samples/machines/`),
    strudel.samples(piano, `${base}/samples/piano/`),
  ]);
  await strudel.aliasBank(aliases);
  return true;
}

async function fetchJson(url: string): Promise<unknown> {
  const controller = new AbortController();
  let timedOut = false;
  const timeout = setTimeout(() => {
    timedOut = true;
    controller.abort();
  }, MANIFEST_TIMEOUT_MS);

  try {
    const response = await fetch(url, { signal: controller.signal });
    if (!response.ok) {
      throw new Error(`Could not load sample manifest (${response.status}).`);
    }
    const text = await response.text();
    if (text.length > MAX_MANIFEST_BYTES) {
      throw new Error("Sample manifest exceeds size limit.");
    }
    return JSON.parse(text) as unknown;
  } catch (error) {
    if (timedOut) {
      throw new Error("Sample manifests took too long to load.");
    }
    throw error;
  } finally {
    clearTimeout(timeout);
  }
}

function parseSampleMap(input: unknown): SampleMap {
  const object = plainObject(input, "sample manifest");
  const result: SampleMap = Object.create(null) as SampleMap;
  for (const [name, value] of Object.entries(object)) {
    if (name === "_base") continue;
    assertName(name, "sample");
    result[name] = parseSampleValue(value);
  }
  if (Object.keys(result).length === 0) {
    throw new Error("Sample manifest is empty.");
  }
  return result;
}

function parseSampleValue(
  input: unknown,
): SampleLeaf | Record<string, SampleLeaf> {
  if (typeof input === "string") return safePath(input);
  if (Array.isArray(input)) return input.map((item) => safePath(item));

  const object = plainObject(input, "pitched sample map");
  const result: Record<string, SampleLeaf> = Object.create(null) as Record<
    string,
    SampleLeaf
  >;
  for (const [note, value] of Object.entries(object)) {
    assertName(note, "sample note");
    if (typeof value === "string") result[note] = safePath(value);
    else if (Array.isArray(value)) {
      result[note] = value.map((item) => safePath(item));
    } else {
      throw new Error("Sample manifest has an invalid pitched sample.");
    }
  }
  return result;
}

function parseAliases(input: unknown): BankAliases {
  const object = plainObject(input, "bank alias manifest");
  const result: BankAliases = Object.create(null) as BankAliases;
  for (const [bank, value] of Object.entries(object)) {
    assertName(bank, "bank");
    if (typeof value === "string") {
      assertName(value, "bank alias");
      result[bank] = value;
    } else if (Array.isArray(value)) {
      result[bank] = value.map((alias) => {
        if (typeof alias !== "string") {
          throw new Error("Bank alias manifest has an invalid alias.");
        }
        assertName(alias, "bank alias");
        return alias;
      });
    } else {
      throw new Error("Bank alias manifest has an invalid alias.");
    }
  }
  return result;
}

function safePath(input: unknown): string {
  if (typeof input !== "string" || input.length === 0 || input.length > 500) {
    throw new Error("Sample manifest has an invalid path.");
  }
  const segments = input.split("/");
  if (
    input.startsWith("/") ||
    input.includes("\\") ||
    input.includes("://") ||
    segments.some((segment) => segment === "." || segment === "..") ||
    [...input].some((character) => {
      const code = character.charCodeAt(0);
      return code <= 0x1f || code === 0x7f;
    })
  ) {
    throw new Error("Sample manifest contains an unsafe path.");
  }
  return segments.map((segment) => encodeURIComponent(segment)).join("/");
}

function plainObject(
  input: unknown,
  label: string,
): Record<string, unknown> {
  if (typeof input !== "object" || input === null || Array.isArray(input)) {
    throw new Error(`${label} must be an object.`);
  }
  const prototype = Object.getPrototypeOf(input);
  if (prototype !== Object.prototype && prototype !== null) {
    throw new Error(`${label} has an invalid prototype.`);
  }
  return input as Record<string, unknown>;
}

function assertName(value: string, label: string): void {
  if (
    !SAFE_NAME.test(value) ||
    ["_base", "__proto__", "constructor", "prototype"].includes(value)
  ) {
    throw new Error(`${label} name is invalid.`);
  }
}
