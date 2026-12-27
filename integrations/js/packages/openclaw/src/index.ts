import { join } from "node:path";
import {
  definePluginEntry,
  type OpenClawPluginApi,
  type OpenClawPluginToolContext,
} from "openclaw/plugin-sdk/plugin-entry";
import { isIncognitoSessionKey, normalizeAgentId } from "openclaw/plugin-sdk/routing";
import { textResult } from "openclaw/plugin-sdk/tool-results";
import { Embeddings, type EmbeddingConfig } from "./embeddings.js";
import { formatContext, isRelevant } from "./relevance.js";
import { Store } from "./store.js";

const MAX_TEXT_CHARS = 8_000;
const MAX_QUERY_CHARS = 2_000;

type Config = {
  path?: string;
  autoRecall: boolean;
  maxRecallResults: number;
  embedding?: EmbeddingConfig;
};

const object = (properties: Record<string, object>, required = Object.keys(properties)) => ({
  type: "object",
  properties,
  required,
});

// OpenClaw checks the values against the manifest's schema before it loads the plugin.
function readConfig(raw: unknown): Config {
  const { embedding, ...rest } = (raw ?? {}) as Partial<Config>;
  return {
    autoRecall: true,
    maxRecallResults: 5,
    ...rest,
    ...(embedding && { embedding: { ...embedding, minSimilarity: embedding.minSimilarity ?? 0.4 } }),
  };
}

export default definePluginEntry({
  id: "memory-warm",
  name: "Memory (WARM)",
  description: "Long-term memory in an encrypted local WARM store, with no server or account.",
  kind: "memory" as const,

  register(api: OpenClawPluginApi) {
    const config = readConfig(api.pluginConfig);
    const root = config.path
      ? api.resolvePath(config.path)
      : join(api.runtime.state.resolveStateDir(), "memory", "warm");
    const embeddings = config.embedding && new Embeddings(api, config.embedding);
    const stores = new Map<string, Store>();

    const storeFor = (agentId: string): Store => {
      let store = stores.get(agentId);
      if (!store) {
        const space = config.embedding && {
          model: `${config.embedding.provider}/${config.embedding.model}`,
          revision: "1",
          dimensions: config.embedding.dimensions,
        };
        store = new Store(root, agentId, space);
        stores.set(agentId, store);
      }
      return store;
    };

    const recall = async (agentId: string, text: string, k: number) => {
      const query = text.trim().slice(0, MAX_QUERY_CHARS);
      return storeFor(agentId).recall(query, k, await embeddings?.embed(agentId, query, "query"));
    };

    api.registerMemoryCapability({});

    api.registerTool(
      (ctx: OpenClawPluginToolContext) => {
        if (!ctx.agentId) return null;
        const agentId = normalizeAgentId(ctx.agentId);
        return {
          name: "memory_store",
          label: "Memory Store",
          description:
            "Save a durable fact, preference or decision to long-term memory. Write one self-contained statement.",
          parameters: object({
            text: { type: "string", minLength: 1, maxLength: MAX_TEXT_CHARS },
          }),
          async execute(_callId: string, params: { text: string }) {
            if (isIncognitoSessionKey(ctx.sessionKey)) {
              return textResult("Not stored: this is an incognito session.", { status: "blocked" });
            }
            const text = params.text.trim();
            if (!text || text.length > MAX_TEXT_CHARS) {
              return textResult(`Not stored: text must be 1 to ${MAX_TEXT_CHARS} characters.`, {
                status: "error",
              });
            }
            const embedding = await embeddings?.embed(agentId, text, "document");
            const { id, created } = await storeFor(agentId).remember(text, embedding);
            return textResult(created ? `Stored as ${id}.` : `Already stored as ${id}.`, { id, created });
          },
        };
      },
      { name: "memory_store" },
    );

    api.registerTool(
      (ctx: OpenClawPluginToolContext) => {
        if (!ctx.agentId) return null;
        const agentId = normalizeAgentId(ctx.agentId);
        return {
          name: "memory_recall",
          label: "Memory Recall",
          description: "Search long-term memory. Returns the ids that memory_forget needs.",
          parameters: object({
            query: { type: "string", minLength: 1 },
            limit: { type: "integer", minimum: 1, maximum: 50, description: "Default 5." },
          }, ["query"]),
          async execute(_callId: string, params: { query: string; limit?: number }) {
            const memories = await recall(agentId, params.query, params.limit ?? 5);
            const lines = memories.map(({ id, text }) => `- [${id}] ${text}`);
            return textResult(lines.length ? lines.join("\n") : "No memories found.", {
              memories: memories.map(({ id, text, savedAt }) => ({ id, text, savedAt })),
            });
          },
        };
      },
      { name: "memory_recall" },
    );

    api.registerTool(
      (ctx: OpenClawPluginToolContext) => {
        if (!ctx.agentId) return null;
        const agentId = normalizeAgentId(ctx.agentId);
        return {
          name: "memory_forget",
          label: "Memory Forget",
          description:
            "Permanently erase one memory by id. Use it when the user asks to forget something; recall first to get the id.",
          parameters: object({ id: { type: "string", minLength: 1 } }),
          async execute(_callId: string, params: { id: string }) {
            const forgotten = await storeFor(agentId).forget(params.id);
            return textResult(forgotten ? `Erased ${params.id}.` : `No memory has the id ${params.id}.`, {
              id: params.id,
              forgotten,
            });
          },
        };
      },
      { name: "memory_forget" },
    );

    if (config.autoRecall) {
      api.on(
        "before_prompt_build",
        async (event, ctx) => {
          const authority = ctx.toolAuthority;
          if (!ctx.agentId || !authority || isIncognitoSessionKey(ctx.sessionKey)) return undefined;
          authority.assertActive();
          if (!authority.allows("memory_recall") || !event.prompt?.trim()) return undefined;
          try {
            const found = await recall(normalizeAgentId(ctx.agentId), event.prompt, config.maxRecallResults * 2);
            authority.assertActive();
            const minSimilarity = config.embedding?.minSimilarity ?? 1;
            const relevant = found
              .filter((memory) => isRelevant(event.prompt, memory, minSimilarity))
              .slice(0, config.maxRecallResults);
            return relevant.length ? { prependContext: formatContext(relevant) } : undefined;
          } catch (error) {
            api.logger.warn(`memory-warm: recall failed: ${String(error)}`);
            return undefined;
          }
        },
        { requiresToolAuthority: true },
      );
    }

    api.registerService({
      id: "memory-warm",
      start: () => {},
      stop: async () => {
        for (const store of stores.values()) await store.close();
        stores.clear();
        await embeddings?.close();
      },
    });
  },
});
