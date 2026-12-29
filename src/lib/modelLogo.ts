const logoUrls = import.meta.glob<string>('../assets/model-logos/*.svg', { eager: true, query: '?url', import: 'default' });

// Logo file name -> what names that family or its developer. (?<![a-z]) keeps short names from matching inside words.
const MODEL_LOGOS: [string, RegExp][] = [
  ['qwen', /qwen|qwq/i],
  ['meta', /llama|(?<![a-z])muse-|meta-models|facebook/i],
  ['gemma', /gemma/i],
  ['google', /google/i],
  ['mistral', /mistral|mixtral|ministral|magistral|devstral|codestral|voxtral|pixtral|nemochonk/i],
  ['deepseek', /deepseek/i],
  ['openai', /gpt-oss|whisper|openai(?![a-z])/i],
  ['microsoft', /(?<![a-z])phi-?\d|microsoft/i],
  ['nvidia', /nemotron|parakeet|nvidia/i],
  ['ibm', /granite/i],
  ['cohere', /cohere|command-[ar](?![a-z])|(?<![a-z])aya-/i],
  ['zai', /(?<![a-z])(chat)?glm|zai-org/i],
  ['kimi', /kimi|moonshot/i],
  ['minimax', /minimax/i],
  ['tencent', /hunyuan|(?<![a-z])hy-mt|tencent/i],
  ['baidu', /ernie|baidu/i],
  ['bytedance', /seed-(oss|coder)|bytedance/i],
  ['internlm', /internlm|internvl|intern-s/i],
  ['yi', /(?<![a-z])yi-\d|01-ai/i],
  ['stepfun', /(?<![a-z])step-?\d|stepfun/i],
  ['liquid', /(?<![a-z])lfm-?\d|liquidai/i],
  ['upstage', /(?<![a-z])solar-|upstage/i],
  ['lg', /exaone/i],
  ['ai2', /olmo|allenai/i],
  ['tii', /falcon|tiiuae/i],
  ['xiaomimimo', /(?<![a-z])mimo-/i],
  ['ling', /(?<![a-z])(ling|ring)-|inclusionai/i],
  ['grok', /(?<![a-z])grok|xai-org/i],
];

/** Logo of the model's family, or null when unknown. The name goes before the publisher, who is often only the one who converted it. */
export function modelLogo(modelId: string): string | null {
  const slash = modelId.lastIndexOf('/');
  for (const text of [modelId.slice(slash + 1), modelId.slice(0, Math.max(slash, 0))]) {
    // The first family in a name is the model; later ones are what it was distilled from or into.
    const [first] = MODEL_LOGOS.map(([logo, pattern]) => ({ logo, at: text.search(pattern) })).filter(({ at }) => at >= 0).sort((a, b) => a.at - b.at);
    if (first) return logoUrls[`../assets/model-logos/${first.logo}.svg`] ?? null;
  }
  return null;
}
