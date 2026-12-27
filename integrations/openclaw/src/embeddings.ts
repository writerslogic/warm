import type { OpenClawPluginApi } from "openclaw/plugin-sdk/plugin-entry";

export type EmbeddingConfig = {
  provider: string;
  model: string;
  dimensions: number;
  minSimilarity: number;
};

type AgentConfig = Parameters<OpenClawPluginApi["runtime"]["agent"]["resolveAgentDir"]>[0];
type InputType = "query" | "document";
type Provider = {
  embed(text: string, options: { inputType: InputType }): Promise<number[]>;
  close?(): Promise<void> | void;
};
type ProvidersModule = {
  getEmbeddingProvider(
    id: string,
    config: unknown,
  ): { create(options: object): Promise<{ provider: Provider | null }> } | undefined;
};

/** Embeds text with a provider the user has already configured in OpenClaw, one per agent. */
export class Embeddings {
  readonly #api: OpenClawPluginApi;
  readonly #config: EmbeddingConfig;
  readonly #providers = new Map<string, Promise<Provider>>();

  constructor(api: OpenClawPluginApi, config: EmbeddingConfig) {
    this.#api = api;
    this.#config = config;
  }

  async embed(agentId: string, text: string, inputType: InputType): Promise<number[]> {
    let provider = this.#providers.get(agentId);
    if (!provider) {
      provider = this.#create(agentId);
      this.#providers.set(agentId, provider);
      provider.catch(() => this.#providers.delete(agentId));
    }
    return (await provider).embed(text, { inputType });
  }

  async #create(agentId: string): Promise<Provider> {
    const { provider: id, model, dimensions } = this.#config;
    // The published SDK ships this module without type declarations.
    const specifier: string = "openclaw/plugin-sdk/embedding-providers";
    const { getEmbeddingProvider } = (await import(specifier)) as ProvidersModule;
    const config = this.#api.runtime.config.current();
    const adapter = getEmbeddingProvider(id, config);
    if (!adapter) throw new Error(`embedding provider "${id}" is not available in OpenClaw`);
    const agentDir = this.#api.runtime.agent.resolveAgentDir(
      config as AgentConfig,
      agentId,
    );
    const { provider } = await adapter.create({ config, agentDir, provider: id, model, dimensions });
    if (!provider) throw new Error(`embedding provider "${id}" is not configured`);
    return provider;
  }

  async close(): Promise<void> {
    const providers = await Promise.allSettled(this.#providers.values());
    this.#providers.clear();
    for (const result of providers) {
      if (result.status === "fulfilled") await result.value.close?.();
    }
  }
}
