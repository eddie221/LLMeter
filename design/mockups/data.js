// Sample data shared by the three style mockups. Not real usage.
window.MOCK = {
  range: 'Dec 12 – Dec 18',
  totals: { tokens: 1843216, input: 1142870, output: 700346, requests: 2418, avgTps: 41.7, cachedPct: 38 },
  days: ['Dec 12', 'Dec 13', 'Dec 14', 'Dec 15', 'Dec 16', 'Dec 17', 'Dec 18'],
  // [input, output] tokens per day, in thousands
  perDay: [[118, 71], [96, 52], [41, 22], [188, 121], [231, 140], [262, 171], [207, 123]],
  models: [
    { name: 'qwen3-30b-a3b-instruct', fmt: 'GGUF Q4_K_M', tokens: 1141380, requests: 1502, color: 0 },
    { name: 'gemma-3-27b-it', fmt: 'MLX 4-bit', tokens: 452110, requests: 611, color: 1 },
    { name: 'llama-3.1-8b-instruct', fmt: 'GGUF Q8_0', tokens: 249726, requests: 305, color: 2 },
  ],
  loaded: [
    { name: 'qwen3-30b-a3b-instruct', state: 'Answering', slots: '1 / 1', waiting: 2, ram: '18.6 GB' },
    { name: 'gemma-3-27b-it', state: 'Idle', slots: '0 / 1', waiting: 0, ram: '15.1 GB' },
  ],
  recent: [
    { time: '14:41:08', user: 'alice', key: 'Claude Code', model: 'qwen3-30b-a3b-instruct', tokens: 6214, tps: 48.2, status: 'ok' },
    { time: '14:40:52', user: 'ci-bot', key: 'Nightly evals', model: 'gemma-3-27b-it', tokens: 1830, tps: 22.9, status: 'ok' },
    { time: '14:39:17', user: 'alice', key: 'Claude Code', model: 'qwen3-30b-a3b-instruct', tokens: 9902, tps: 46.0, status: 'stopped' },
    { time: '14:37:45', user: 'root', key: 'Desktop chat', model: 'llama-3.1-8b-instruct', tokens: 742, tps: 88.4, status: 'ok' },
    { time: '14:35:02', user: 'ci-bot', key: 'Nightly evals', model: 'gemma-3-27b-it', tokens: 0, tps: 0, status: '429 queue full' },
  ],
  key: 'llm_7c1e94b0d2a6f3851e0c4b9a72d6e5f1308a4c2b9d7e6f10',
};

window.fmt = (n) => n.toLocaleString('en-US');
window.fmtK = (n) => (n >= 1e6 ? (n / 1e6).toFixed(2) + 'M' : n >= 1e3 ? (n / 1e3).toFixed(1) + 'k' : String(n));
window.showDialogFromQuery = () => {
  if (new URLSearchParams(location.search).has('dialog')) document.body.classList.add('dialog-open');
};
