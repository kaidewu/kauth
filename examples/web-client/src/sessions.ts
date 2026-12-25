import { randomBytes } from "node:crypto";

/** `expiresAt` is in seconds since the epoch. The entry is refused from that second on. */
export interface Expiring {
  expiresAt: number;
}

const expired = (entry: Expiring) => Date.now() >= entry.expiresAt * 1000;

// ponytail: one process, lost at restart; a shared store when there are several.
export class ExpiringStore<T extends Expiring> {
  readonly #entries = new Map<string, T>();

  readonly #capacity: number;

  constructor(capacity = Infinity) {
    this.#capacity = capacity;
  }

  /** Stores the entry under a new random id. A full store drops its oldest entry. */
  insert(entry: T): string {
    // Entries are inserted in about the order they expire; `get` refuses any that is left.
    for (const [id, old] of this.#entries) {
      if (!expired(old) && this.#entries.size < this.#capacity) break;
      this.#entries.delete(id);
    }
    const id = randomBytes(32).toString("base64url");
    this.#entries.set(id, entry);
    return id;
  }

  get(id: string | undefined): T | undefined {
    const entry = id === undefined ? undefined : this.#entries.get(id);
    return entry && !expired(entry) ? entry : undefined;
  }

  /** Returns the entry and removes it, so that it works once. */
  take(id: string | undefined): T | undefined {
    const entry = this.get(id);
    this.delete(id);
    return entry;
  }

  delete(id: string | undefined): void {
    if (id !== undefined) this.#entries.delete(id);
  }
}
