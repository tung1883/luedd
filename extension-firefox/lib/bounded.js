/** Insertion-ordered map that drops its oldest entries past a size limit or age. */
export class BoundedMap {
  #entries = new Map();

  constructor(limit, ttlMs = Infinity, clock = Date.now) {
    this.limit = limit;
    this.ttlMs = ttlMs;
    this.clock = clock;
  }

  set(key, value) {
    this.#entries.delete(key);
    this.#entries.set(key, { value, at: this.clock() });
    this.#trim();
    return this;
  }

  get(key) {
    const entry = this.#entries.get(key);
    if (!entry) return undefined;
    if (this.clock() - entry.at > this.ttlMs) {
      this.#entries.delete(key);
      return undefined;
    }
    return entry.value;
  }

  has(key) {
    return this.get(key) !== undefined;
  }

  delete(key) {
    return this.#entries.delete(key);
  }

  take(key) {
    const value = this.get(key);
    this.#entries.delete(key);
    return value;
  }

  clear() {
    this.#entries.clear();
  }

  get size() {
    return this.#entries.size;
  }

  entries() {
    return [...this.#entries].map(([key, entry]) => [key, entry.value]);
  }

  load(pairs) {
    for (const [key, value] of pairs || []) this.set(key, value);
  }

  #trim() {
    const now = this.clock();
    for (const [key, entry] of this.#entries) {
      if (this.#entries.size <= this.limit && now - entry.at <= this.ttlMs) break;
      this.#entries.delete(key);
    }
  }
}
