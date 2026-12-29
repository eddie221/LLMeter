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

const AVATAR_KEY = 'llmeter.hfAvatar.';
const pendingAvatars = new Map<string, Promise<string | null>>();

/** Avatar of a Hugging Face account as a data URL, kept in localStorage; null when it has none or cannot be reached. */
export function accountAvatar(account: string): Promise<string | null> {
  let avatar = pendingAvatars.get(account);
  if (!avatar) {
    avatar = loadAvatar(account).catch(() => { pendingAvatars.delete(account); return null; });
    pendingAvatars.set(account, avatar);
  }
  return avatar;
}

async function loadAvatar(account: string): Promise<string | null> {
  // shortcut: a saved avatar never expires, add a date if accounts changing theirs matters
  try { const saved = localStorage.getItem(AVATAR_KEY + account); if (saved) return saved; } catch { /* storage unavailable */ }
  // Organizations and people have separate addresses, and an id does not tell which one it is.
  for (const kind of ['organizations', 'users']) {
    const response = await fetch(`https://huggingface.co/api/${kind}/${encodeURIComponent(account)}/avatar`);
    if (response.status === 404) continue;
    if (!response.ok) throw new Error(`Hugging Face returned ${response.status}`);
    const { avatarUrl } = await response.json() as { avatarUrl?: string };
    if (!avatarUrl) return null;
    const avatar = await shrinkImage(new URL(avatarUrl, 'https://huggingface.co').href);
    try {
      // Start over at 200 (under 1 MB), so avatars never use up the space that settings share.
      const saved = Object.keys(localStorage).filter(key => key.startsWith(AVATAR_KEY));
      if (saved.length >= 200) saved.forEach(key => localStorage.removeItem(key));
      localStorage.setItem(AVATAR_KEY + account, avatar);
    } catch { /* storage full or unavailable */ }
    return avatar;
  }
  return null;
}

/** Originals can be several MB; the largest place shows 46 px, so 92 px is sharp on Retina screens. */
async function shrinkImage(url: string): Promise<string> {
  const image = new Image();
  image.crossOrigin = 'anonymous';
  image.src = url;
  await image.decode();
  const canvas = document.createElement('canvas');
  canvas.width = canvas.height = 92;
  const scale = 92 / Math.max(image.width, image.height);
  const context = canvas.getContext('2d')!;
  context.fillStyle = '#fff';
  context.fillRect(0, 0, 92, 92);
  context.drawImage(image, (92 - image.width * scale) / 2, (92 - image.height * scale) / 2, image.width * scale, image.height * scale);
  return canvas.toDataURL('image/jpeg', 0.85);
}
