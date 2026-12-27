import { chmodSync, existsSync, mkdirSync } from "node:fs";
import { join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { WarmMemorySystem } from "warm-memory";

const DIMENSIONS = 16_384;
const WRITER_WAIT_MS = 10_000;

export type EmbeddingSpace = { model: string; revision: string; dimensions: number };

export type Memory = {
  id: string;
  text: string;
  savedAt: number;
  similarity: number;
  matchedTerms: string[];
};

type RecallReply = {
  results: Array<{
    id: string;
    text: string;
    ingestTime: number;
    explanation: { semanticScore: number | null; matchedTerms: string[] };
  }>;
};

/**
 * One agent's memories. WARM allows one writer at a time, so a write opens the store, commits and
 * closes it; reads go through a reader that takes no lock. The gateway, the CLI and other
 * processes can then share the store.
 */
export class Store {
  readonly #path: string;
  readonly #options: ConstructorParameters<typeof WarmMemorySystem>[2];
  #reader: WarmMemorySystem | undefined;
  #writes: Promise<unknown> = Promise.resolve();

  constructor(root: string, agentId: string, space?: EmbeddingSpace) {
    const name = encodeURIComponent(agentId);
    this.#path = join(root, "stores", name);
    this.#options = {
      masterKeyPath: join(root, "keys", `${name}.key`),
      ...(space && {
        embeddingModel: space.model,
        embeddingRevision: space.revision,
        embeddingDimensions: space.dimensions,
      }),
    };
  }

  #write<T>(operation: (store: WarmMemorySystem) => Promise<T>): Promise<T> {
    const run = async () => {
      const store = await this.#openWriter();
      try {
        return await operation(store);
      } finally {
        store.close();
      }
    };
    const result = this.#writes.then(run, run);
    this.#writes = result.catch(() => undefined);
    return result;
  }

  async #openWriter(): Promise<WarmMemorySystem> {
    const parent = join(this.#path, "..");
    mkdirSync(parent, { recursive: true });
    chmodSync(parent, 0o700);
    const deadline = Date.now() + WRITER_WAIT_MS;
    for (;;) {
      try {
        return new WarmMemorySystem(DIMENSIONS, this.#path, this.#options);
      } catch (error) {
        if (!String(error).includes("[store_locked]") || Date.now() >= deadline) throw error;
      }
      await sleep(50);
    }
  }

  remember(text: string, embedding?: number[]): Promise<{ id: string; created: boolean }> {
    return this.#write(async (store) => {
      const reply = await store.memoryCall("remember", { text, ...(embedding && { embedding }) });
      const { id, created } = reply.remembered[0];
      return { id, created };
    });
  }

  /** Erases a memory from the store files before it resolves. */
  async forget(id: string): Promise<boolean> {
    if (!existsSync(join(this.#path, "store.json"))) return false;
    return this.#write(async (store) => {
      const reply = await store.memoryCall("forget", {
        scope: { kind: "ids", ids: [id] },
        includeChain: true,
        synchronous: true,
      });
      return reply.forgotten.length > 0;
    });
  }

  async recall(query: string, k: number, embedding?: number[]): Promise<Memory[]> {
    if (this.#reader) {
      this.#reader.refresh();
    } else {
      if (!existsSync(join(this.#path, "store.json"))) return [];
      this.#reader = WarmMemorySystem.openReadOnly(DIMENSIONS, this.#path, this.#options);
    }
    const reply: RecallReply = await this.#reader.memoryCall("recall", {
      query,
      k,
      explain: true,
      ...(embedding && { embedding }),
    });
    return reply.results.map(({ id, text, ingestTime, explanation }) => ({
      id,
      text,
      savedAt: ingestTime,
      similarity: explanation.semanticScore ?? 0,
      matchedTerms: explanation.matchedTerms,
    }));
  }

  async close(): Promise<void> {
    await this.#writes;
    this.#reader?.close();
    this.#reader = undefined;
  }
}
