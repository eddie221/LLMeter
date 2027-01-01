/**
 * One entry point for talking to the LLMeter backend.
 *
 * Inside the desktop app this is Tauri's `invoke`/`listen`. In a browser (the UI served by
 * the API server) the same calls are translated to the server's `/web/*` HTTP routes, so
 * every page works unchanged in both places. The web UI is limited to using and viewing:
 * model management, settings and user administration stay in the desktop app.
 */
import { invoke as tauriInvoke } from '@tauri-apps/api/core';
import { listen as tauriListen, TauriEvent } from '@tauri-apps/api/event';

export { TauriEvent };

export const isTauri = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
export const isWeb = !isTauri;

/** Label of the desktop window this page runs in (`main`, or `tray` for the menu bar panel). */
export const windowLabel: string | null = isTauri
  ? ((window as any).__TAURI_INTERNALS__?.metadata?.currentWindow?.label ?? null)
  : null;

/** Address to show for the API server: plain HTTP works on this computer only, others need HTTPS. */
export function serverUrl(host: string, port: number): string {
  if (['0.0.0.0', '::', '[::]'].includes(host)) return `http://localhost:${port}`;
  return `${['127.0.0.1', 'localhost', '::1', '[::1]'].includes(host) ? 'http' : 'https'}://${host}:${port}`;
}

type Args = Record<string, any> | undefined;
type Unlisten = () => void;

const KEY_STORAGE = 'llmeter.web.apiKey';
export const SIGNED_OUT_EVENT = 'llmeter:signed-out';

function readKey(): string | null {
  try { return localStorage.getItem(KEY_STORAGE); } catch { return null; }
}
function writeKey(key: string | null) {
  try { key ? localStorage.setItem(KEY_STORAGE, key) : localStorage.removeItem(KEY_STORAGE); } catch { /* storage unavailable */ }
}

async function errorMessage(res: Response): Promise<string> {
  const text = await res.text().catch(() => '');
  try {
    const parsed = JSON.parse(text);
    return parsed?.error?.message ?? parsed?.message ?? text;
  } catch {
    return text || `Request failed (${res.status})`;
  }
}

async function request(method: 'GET' | 'POST', path: string, body?: unknown, signal?: AbortSignal): Promise<Response> {
  const headers: Record<string, string> = {};
  const key = readKey();
  if (key) headers.Authorization = `Bearer ${key}`;
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  const res = await fetch(path, { method, headers, body: body === undefined ? undefined : JSON.stringify(body), signal });
  if (!res.ok) {
    // A rejected key means the session is gone; send the user back to the login screen. On the
    // routes that check a password, 401 means that the password was wrong.
    if (res.status === 401 && key && !['/web/login', '/web/change-password'].includes(path)) {
      writeKey(null);
      window.dispatchEvent(new Event(SIGNED_OUT_EVENT));
    }
    throw new Error(await errorMessage(res));
  }
  return res;
}

const get = async (path: string) => (await request('GET', path)).json();
const post = async (path: string, body: unknown) => (await request('POST', path, body)).json();
const query = (params: Record<string, unknown>) => {
  const usp = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) if (v !== undefined && v !== null && v !== '') usp.set(k, String(v));
  const s = usp.toString();
  return s ? `?${s}` : '';
};

// --- events (the web equivalent of Tauri's emit/listen) ---------------------------------
const listeners = new Map<string, Set<(event: { payload: any }) => void>>();
function emit(name: string, payload: unknown) {
  listeners.get(name)?.forEach(handler => handler({ payload }));
}

export async function listen<T = unknown>(name: string, handler: (event: { payload: T }) => void): Promise<Unlisten> {
  if (isTauri) return tauriListen<T>(name, handler as any);
  // Only the chat stream is emitted in the browser; native events such as file drops are not.
  const set = listeners.get(name) ?? new Set();
  set.add(handler as any);
  listeners.set(name, set);
  return () => { set.delete(handler as any); };
}

// --- streaming chat ---------------------------------------------------------------------
async function webChat(args: Args): Promise<unknown> {
  const requestId: string | undefined = args?.requestId;
  const res = await request('POST', '/web/chat', {
    model: args?.model,
    messages: args?.messages,
    params: args?.params ?? null,
    request_id: requestId,
  });
  const reader = res.body?.getReader();
  if (!reader) throw new Error('Streaming is not supported by this browser.');
  const decoder = new TextDecoder();
  let buffer = '';
  let result: unknown;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    buffer += decoder.decode(value, { stream: true });
    let end: number;
    while ((end = buffer.indexOf('\n\n')) >= 0) {
      const frame = buffer.slice(0, end);
      buffer = buffer.slice(end + 2);
      const data = frame.split('\n').find(line => line.startsWith('data:'))?.slice(5).trim();
      if (!data) continue;
      const event = JSON.parse(data);
      if (event.type === 'delta') emit('chat-delta', { request_id: requestId, delta: event.delta });
      else if (event.type === 'done') result = event.result;
      else if (event.type === 'error') throw new Error(event.message);
    }
  }
  if (result === undefined) throw new Error('The connection closed before the reply finished.');
  return result;
}

const notInWeb = (name: string) => () => Promise.reject(new Error(`"${name}" is only available in the desktop app.`));

// --- command → HTTP mapping -------------------------------------------------------------
// Who is asking (user id, role) always comes from the API key on the server, never from
// the arguments the page sends.
const webCommands: Record<string, (a: Args) => Promise<unknown>> = {
  get_setup_state: () => get('/web/setup-state'),
  setup_admin: async a => {
    const r = await post('/web/setup', a?.input);
    writeKey(r.api_key);
    return r.user;
  },
  login: async a => {
    const r = await post('/web/login', a?.input);
    // No key comes back while the account must replace a temporary password.
    writeKey(r.api_key ?? null);
    return { user: r.user, api_key: null };
  },
  change_password: async a => (await post('/web/change-password', a?.input)).user,
  reset_password_with_recovery_code: a => post('/web/recovery/reset', a?.input),
  recovery_code_status: () => get('/web/recovery-codes'),
  generate_recovery_codes: async a => (await post('/web/recovery-codes', { password: a?.password })).codes,
  // Desktop only: resetting without the old password needs to be at the LLMeter computer.
  reset_password_on_this_computer: notInWeb('reset_password_on_this_computer'),
  get_public_server_status: async () => (await get('/web/server')).server,
  loaded_model_status: async () => (await get('/web/server')).loaded_models,
  list_models: async () => (await get('/web/models')).models,
  scan_model_store: async () => undefined,
  get_model_store_dir: async () => '',
  get_system_memory: async () => null,
  get_settings: () => get('/web/settings'),

  list_chat_groups: () => get('/web/chat/groups'),
  create_chat_group: a => post('/web/chat/groups', { name: a?.name }),
  delete_chat_group: a => post('/web/chat/groups/delete', { group_id: a?.groupId }),
  list_chat_sessions: a => get(`/web/chat/sessions${query({ group_id: a?.groupId })}`),
  load_chat_messages: a => get(`/web/chat/messages${query({ group_id: a?.groupId, session_id: a?.sessionId, before: a?.before, limit: a?.limit })}`),
  append_chat_message: a => post('/web/chat/messages', { group_id: a?.groupId, session_id: a?.sessionId, message: a?.message, updated_at: a?.updatedAt }),
  save_chat_session: a => post('/web/chat/sessions', { group_id: a?.groupId, session: a?.session }),
  delete_chat_session: a => post('/web/chat/sessions/delete', { group_id: a?.groupId, session_id: a?.sessionId }),
  save_chat_attachment: a => post('/web/chat/attachments', { group_id: a?.groupId, session_id: a?.sessionId, attachment: a?.attachment }),
  load_chat_attachment: a => get(`/web/chat/attachments${query({ group_id: a?.groupId, session_id: a?.sessionId, file: a?.file, mime: a?.mime })}`),
  chat: webChat,
  cancel_chat: a => post('/web/chat/cancel', { request_id: a?.requestId }),
  list_skills: async () => (await get('/web/skills')).skills,

  dashboard: a => get(`/web/dashboard${query({
    scope: a?.scope, start_ts: a?.startTs, end_ts: a?.endTs, filter_user_id: a?.filterUserId, filter_model: a?.filterModel,
  })}`),
  usage_detail: a => get(`/web/usage-detail${query({
    scope: a?.filter?.scope, start_ts: a?.filter?.start_ts, end_ts: a?.filter?.end_ts, filter_user_id: a?.filter?.filter_user_id,
    models: (a?.filter?.models ?? []).join('\n') || undefined, search: a?.filter?.search || undefined,
    request_model: a?.filter?.request_model || undefined, request_user_id: a?.filter?.request_user_id ?? undefined,
    request_endpoint: a?.filter?.request_endpoint || undefined, request_status: a?.filter?.request_status || undefined,
  })}`),
  log_page: a => get(`/web/logs/page${query(a?.filter ?? {})}`),
  get_log: a => get(`/web/logs/detail${query({ id: a?.id })}`),
  user_usage: a => get(`/web/usage${query({ scope: a?.scope })}`),
  queue_status: a => get(`/web/queue${query({ scope: a?.scope })}`),
  list_users: async () => (await get('/web/admin').catch(() => ({ users: [] }))).users,

  list_api_keys: async a => (a?.userId == null ? (await get('/web/admin')).api_keys : get('/web/api-keys')),
  create_api_key: a => post('/web/api-keys', { label: a?.label }),
  delete_api_key: a => post('/web/api-keys/delete', { key_id: a?.keyId }),
  update_user: a => post('/web/profile', {
    username: a?.input?.username,
    display_name: a?.input?.display_name,
  }),

  read_chat_attachment: notInWeb('read_chat_attachment'),
  open_external_url: async a => { window.open(String(a?.url ?? ''), '_blank', 'noopener'); },
  reveal_chat_session: notInWeb('reveal_chat_session'),
};

export async function invoke<T = unknown>(command: string, args?: Args): Promise<T> {
  if (isTauri) return tauriInvoke<T>(command, args);
  const handler = webCommands[command];
  if (!handler) throw new Error(`"${command}" is only available in the desktop app.`);
  return (await handler(args)) as T;
}

// --- web session ------------------------------------------------------------------------
/** The signed-in user for a stored web session, or null. */
export async function restoreWebSession<T = unknown>(): Promise<T | null> {
  if (!readKey()) return null;
  try {
    return (await get('/web/me')).user as T;
  } catch {
    writeKey(null);
    return null;
  }
}

export async function signOut(): Promise<void> {
  if (isTauri) return;
  try { await request('POST', '/web/logout'); } catch { /* already signed out */ }
  writeKey(null);
}
