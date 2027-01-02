import { invoke } from '../lib/backend';
import { listen, TauriEvent } from '../lib/backend';
import {
  Badge,
  Button,
  Group,
  Menu,
  Modal,
  Select,
  Stack,
  Text,
  TextInput,
  Textarea,
} from '@mantine/core';
import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';

import type {
  ChatGroup,
  InferenceParams,
  LoadedModelStatus,
  ReasoningEffort,
  SkillRecord,
  UserAccount,
} from '../types';
import { MAX_CHAT_ATTACHMENT_BYTES } from '../constants';
import { Bi } from '../components/Bi';
import { MarkdownView } from '../components/Markdown';
import { ErrorCard } from '../components/common';
import { useAsyncData } from '../hooks/useAsyncData';
import { useIsCompact } from '../hooks/useIsCompact';
import { formatBytes, downloadTextFile } from '../lib/format';
import { REASONING_LABELS, reasoningOptions } from '../lib/reasoning';

/** An attachment of a sent message; `file` is its name among the chat's stored files. */
export type ChatMsgAttachment = { name: string; mime: string; size: number; kind: 'text' | 'image' | 'binary'; file: string };
export type ChatMsgMeta = {
  model?: string;
  output_tokens?: number;
  input_tokens?: number;
  /** Total time from sending to the last token. */
  time_ms?: number;
  /** Time from sending to the first streamed token. */
  ttft_ms?: number;
  /** Decode speed reported by the runtime (falls back to output_tokens / time). */
  tokens_per_second?: number;
  cached_tokens?: number;
  finish_reason?: string;
  /** What the model thought; kept only when the reply has no text. */
  thinking?: string;
  /** Earlier messages that were summarized before this reply, to free context. */
  compacted?: number;
  /** Set when the chat was compacted while the model wrote this reply. */
  continued?: number;
  /** Why the reply ended early. */
  cut_off?: string;
  skills?: string[];
};
export type ChatMsg = { role: 'user' | 'assistant' | 'system'; content: string; attachments?: ChatMsgAttachment[]; timestamp?: number; meta?: ChatMsgMeta };
/** The loaded messages of a chat: the last ones, from index `messageStart` on. */
type ChatMessagePage = { messages: ChatMsg[]; messageStart: number; earlierTokens: number };
/** A chat in the list. Its messages are missing until the chat is opened (`ChatMessagePage`). */
export type ChatSession = { id: string; title: string; model: string; systemPrompt: string; createdAt: number; updatedAt: number; tokenEstimate: number } & Partial<ChatMessagePage>;
/** How many messages load when a chat opens, and each time the user scrolls to the top. */
const MESSAGE_PAGE = 10;
export type ChatAttachment = { id: string; name: string; mime: string; size: number; kind: 'text' | 'image' | 'binary'; content: string };
export type ChatAttachmentPayload = Omit<ChatAttachment, 'id'>;
export type ChatContentPart =
  | { type: 'text'; text: string }
  | { type: 'image_url'; image_url: { url: string } };
export type ChatRequestMessage = { role: ChatMsg['role']; content: string | ChatContentPart[] };
export type ChatSortBy = 'created' | 'updated' | 'tokens';
export type ChatSortDirection = 'asc' | 'desc';


export function newChatSession(model = ''): ChatSession {
  const now = Date.now();
  return { id: `chat_${now}_${Math.random().toString(16).slice(2)}`, title: 'New chat', model, systemPrompt: '', createdAt: now, updatedAt: now, tokenEstimate: 0, messages: [], messageStart: 0, earlierTokens: 0 };
}

/** Saves a chat. Without `page` its stored messages stay; with it, only those from `messageStart` on are replaced. */
export async function persistChatSession(userId: number, groupId: string, { id, title, model, systemPrompt, createdAt, updatedAt }: ChatSession, page?: Partial<ChatMessagePage>) {
  await invoke('save_chat_session', { userId, groupId, session: { id, title, model, systemPrompt, createdAt, updatedAt, messages: page?.messages, messageStart: page?.messageStart } });
}

type ChatPlace = { userId: number; groupId: string; sessionId: string };

/** The last `limit` messages before index `before`; without them, all messages. */
const loadMessages = (place: ChatPlace, range: { before?: number; limit?: number } = {}) =>
  invoke<ChatMessagePage>('load_chat_messages', { ...place, ...range });

/** Stores the files of a chat and returns what its messages keep of them. */
function saveAttachments(place: ChatPlace, attachments: ChatAttachmentPayload[]): Promise<ChatMsgAttachment[]> {
  return Promise.all(attachments.map(async ({ name, mime, size, kind, content }) => ({
    name, mime, size, kind, file: await invoke<string>('save_chat_attachment', { ...place, attachment: { name, mime, size, kind, content } }),
  })));
}

async function loadAttachment(place: ChatPlace, attachment: ChatMsgAttachment): Promise<ChatAttachmentPayload> {
  const { name, mime, size, kind, file } = attachment;
  return { name, mime, size, kind, content: await invoke<string>('load_chat_attachment', { ...place, file, mime: kind === 'text' ? undefined : mime }) };
}

/** An image of a sent message; its name while it loads or when its file is gone. */
function ChatImage({ place, attachment }: { place: ChatPlace; attachment: ChatMsgAttachment }) {
  const [src, setSrc] = useState('');
  const { userId, groupId, sessionId } = place;
  useEffect(() => {
    let cancelled = false;
    loadAttachment({ userId, groupId, sessionId }, attachment).then(loaded => { if (!cancelled) setSrc(loaded.content); }, () => {});
    return () => { cancelled = true; };
  }, [userId, groupId, sessionId, attachment.file]);
  return src
    ? <img src={src} alt={attachment.name} className="appChatThumb" title={attachment.name} />
    : <ChatFile attachment={attachment} />;
}

function ChatFile({ attachment }: { attachment: ChatMsgAttachment }) {
  return <div className="appChatFileThumb" title={`${attachment.name} · ${formatBytes(attachment.size)}`}><Bi name={attachmentIconClass(attachment)} /><span className="appChatFileName">{attachment.name}</span></div>;
}

export function chatTitleFromMessage(content: string) {
  const oneLine = content.trim().replace(/\s+/g, ' ');
  return oneLine.length > 42 ? `${oneLine.slice(0, 42)}...` : oneLine || 'New chat';
}

export function safeDownloadName(value: string, fallback: string) {
  const clean = value.trim().replace(/[^a-zA-Z0-9._-]+/g, '-').replace(/^-+|-+$/g, '');
  return clean || fallback;
}

export function chatSessionMarkdown(session: ChatSession, messages: ChatMsg[]) {
  const lines = [`# ${session.title || 'Untitled chat'}`, '', `Model: ${session.model || 'Not selected'}`, `Created: ${new Date(session.createdAt).toISOString()}`, `Updated: ${new Date(session.updatedAt).toISOString()}`, ''];
  for (const message of messages) {
    lines.push(`## ${message.role}${message.timestamp ? ` - ${new Date(message.timestamp).toISOString()}` : ''}`, '');
    if (message.attachments?.length) {
      lines.push(`Attachments: ${message.attachments.map(attachment => `${attachment.name} (${attachment.kind}, ${formatBytes(attachment.size)})`).join(', ')}`, '');
    }
    lines.push(message.content || '(empty)', '');
  }
  return lines.join('\n');
}

const STOP_REASON_LABELS: Record<string, string> = {
  stop: 'EOS',
  length: 'Max tokens',
  stopped: 'Stopped by user',
  interrupted: 'Interrupted',
  tool_calls: 'Tool call',
  content_filter: 'Content filter',
};

export function stopReasonLabel(reason: string) {
  return STOP_REASON_LABELS[reason] ?? reason;
}

function formatSeconds(ms: number) {
  return ms >= 60_000 ? `${Math.floor(ms / 60_000)}m ${Math.round((ms % 60_000) / 1000)}s` : `${(ms / 1000).toFixed(2)}s`;
}

export function chatMsgSpeed(meta: ChatMsgMeta) {
  if (meta.tokens_per_second && meta.tokens_per_second > 0) return meta.tokens_per_second;
  if (meta.time_ms && meta.output_tokens) return meta.output_tokens / (meta.time_ms / 1000);
  return undefined;
}

export function formatChatClock(timestamp: number) {
  return new Date(timestamp).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' });
}

export function formatChatTime(timestamp?: number) {
  if (!timestamp) return '';
  const value = timestamp < 10_000_000_000 ? timestamp * 1000 : timestamp;
  return new Date(value).toLocaleString([], {
    month: 'short',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
    second: '2-digit',
  });
}

export function modelSupportsImages(modelName: string, statuses: LoadedModelStatus[]): boolean {
  return statuses.some(s => s.model_name === modelName && s.reads_images);
}

export function isTextLikeFile(file: File) {
  const name = file.name.toLowerCase();
  return file.type.startsWith('text/')
    || /\.(md|txt|json|csv|tsv|xml|yaml|yml|toml|rs|ts|tsx|js|jsx|py|html|css|sql|sh|zsh|log)$/i.test(name);
}

export function readFileAsDataUrl(file: File) {
  return new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result ?? ''));
    reader.onerror = () => reject(reader.error ?? new Error('Unable to read file.'));
    reader.readAsDataURL(file);
  });
}

export function pathsFromNativeDropPayload(payload: unknown): string[] {
  if (Array.isArray(payload)) return payload.filter((value): value is string => typeof value === 'string');
  if (typeof payload === 'string') return [payload];
  if (payload && typeof payload === 'object') {
    const paths = (payload as { paths?: unknown }).paths;
    if (Array.isArray(paths)) return paths.filter((value): value is string => typeof value === 'string');
  }
  return [];
}

export function attachmentContext(attachments: ChatAttachmentPayload[]) {
  if (attachments.length === 0) return '';
  return [
    'Attached files for this message:',
    ...attachments.map((attachment, index) => [
      `\n[Attachment ${index + 1}: ${attachment.name}]`,
      `Type: ${attachment.mime || 'application/octet-stream'}`,
      `Size: ${formatBytes(attachment.size)}`,
      `Kind: ${attachment.kind}`,
      attachment.kind === 'text' ? 'Content:' : 'Content sent as a multimodal image/file part.',
      attachment.kind === 'text' ? attachment.content : '',
    ].filter(Boolean).join('\n')),
  ].join('\n');
}

export function chatPromptContent(input: string, attachments: ChatAttachmentPayload[]): string | ChatContentPart[] {
  const imageAttachments = attachments.filter(attachment => attachment.kind === 'image' && attachment.content.startsWith('data:'));
  const textContent = [input.trim(), attachmentContext(attachments)].filter(Boolean).join('\n\n');
  if (imageAttachments.length === 0) return textContent;
  const parts: ChatContentPart[] = [];
  if (textContent.trim()) parts.push({ type: 'text', text: textContent });
  imageAttachments.forEach(attachment => {
    parts.push({ type: 'image_url', image_url: { url: attachment.content } });
  });
  return parts;
}

export function mergeChatContent(left: string | ChatContentPart[], right: string | ChatContentPart[]): string | ChatContentPart[] {
  const leftParts = Array.isArray(left) ? left : [{ type: 'text' as const, text: left }];
  const rightParts = Array.isArray(right) ? right : [{ type: 'text' as const, text: right }];
  return [...leftParts, ...rightParts];
}

function isChatContentEmpty(content: string | ChatContentPart[]): boolean {
  if (typeof content === 'string') return content.trim() === '';
  return content.every(part =>
    part.type === 'text' ? part.text.trim() === '' : !part.image_url.url.trim(),
  );
}

export function normalizeChatRequestMessages(messages: ChatRequestMessage[]): ChatRequestMessage[] {
  const normalized: ChatRequestMessage[] = [];
  for (const message of messages) {
    if (message.role !== 'user' && message.role !== 'assistant') continue;
    if (message.role === 'assistant' && normalized.length === 0) continue;
    if (isChatContentEmpty(message.content)) continue;
    const previous = normalized[normalized.length - 1];
    if (previous?.role === message.role) {
      previous.content = mergeChatContent(previous.content, message.content);
    } else {
      normalized.push({ ...message });
    }
  }
  return normalized;
}

export function displayChatContent(content: string) {
  return content.replace(/data:[^\s;]+\/[^\s;]+;base64,[A-Za-z0-9+/=]+/g, '[base64 attachment data hidden in chat view]');
}

export type ExtractedAttachmentRef = { name: string; kind: string; size: number; mime: string };

export function extractEmbeddedAttachments(content: string): { text: string; refs: ExtractedAttachmentRef[] } {
  const marker = 'Attached files for this message:';
  const markerIdx = content.indexOf(marker);
  if (markerIdx < 0) return { text: content, refs: [] };
  const before = content.slice(0, markerIdx).replace(/\n+$/, '');
  const after = content.slice(markerIdx + marker.length);
  const refs: ExtractedAttachmentRef[] = [];
  const headerRe = /\[Attachment \d+: ([^\]]+)\]/g;
  let match: RegExpExecArray | null;
  while ((match = headerRe.exec(after)) !== null) {
    const name = match[1];
    const tail = after.slice(match.index + match[0].length, match.index + match[0].length + 200);
    const typeMatch = /Type:\s*([^\n]+)/.exec(tail);
    const sizeMatch = /Size:\s*([0-9.]+)\s*(B|KB|MB|GB)/i.exec(tail);
    const kindMatch = /Kind:\s*([a-z]+)/i.exec(tail);
    let size = 0;
    if (sizeMatch) {
      const n = parseFloat(sizeMatch[1]);
      const unit = sizeMatch[2].toUpperCase();
      size = n * (unit === 'GB' ? 1e9 : unit === 'MB' ? 1e6 : unit === 'KB' ? 1024 : 1);
    }
    refs.push({ name, kind: kindMatch?.[1] ?? 'binary', size, mime: typeMatch?.[1]?.trim() ?? '' });
  }
  return { text: before, refs };
}

export function attachmentIconClass(file: { name?: string; mime?: string; kind?: string }): string {
  const name = (file.name ?? '').toLowerCase();
  const mime = (file.mime ?? '').toLowerCase();
  if (file.kind === 'text' || mime.startsWith('text/')) {
    if (/\.(md|markdown)$/.test(name)) return 'markdown';
    if (/\.(json|ya?ml|toml|xml|csv|tsv|rs|ts|tsx|js|jsx|py|html|css|sql|sh|zsh|go|java|c|cpp|h)$/.test(name)) return 'file-earmark-code';
    return 'file-earmark-text';
  }
  if (mime.startsWith('audio/')) return 'file-earmark-music';
  if (mime.startsWith('video/')) return 'file-earmark-play';
  if (mime === 'application/pdf' || name.endsWith('.pdf')) return 'file-earmark-pdf';
  if (/\.(zip|tar|gz|bz2|7z|rar)$/.test(name)) return 'file-earmark-zip';
  return 'file-earmark';
}

const SKILLS_STORAGE = 'llmeter.chat.skills';
/** Reasoning effort picked per model; a model without an entry uses its default. */
const EFFORT_STORAGE = 'llmeter.chat.reasoningEffort';

/** The system-prompt section that carries the skills turned on for a chat. */
function skillsPrompt(skills: SkillRecord[]): string {
  if (skills.length === 0) return '';
  return [
    'You have the following skills. Follow a skill\'s instructions whenever the request matches its description.',
    ...skills.map(skill => `<skill name="${skill.name}" description="${skill.description.replace(/"/g, "'")}">\n${skill.instructions}\n</skill>`),
  ].join('\n\n');
}

/** Speed, token count, timing and stop reason of one assistant reply, shown next to its actions. */
function ChatMsgStats({ meta, endedAt }: { meta?: ChatMsgMeta; endedAt?: number }) {
  const items: { key: string; icon?: string; text: string; title: string }[] = [];
  const speed = meta ? chatMsgSpeed(meta) : undefined;
  if (speed) items.push({ key: 'speed', icon: 'lightning-charge', text: `${speed.toFixed(1)} tok/s`, title: 'Generation speed (tokens per second)' });
  if (meta?.output_tokens) items.push({ key: 'tokens', text: `${meta.output_tokens.toLocaleString()} tokens`, title: `Output tokens${meta.input_tokens ? ` · ${meta.input_tokens.toLocaleString()} input tokens` : ''}${meta.cached_tokens ? ` (${meta.cached_tokens.toLocaleString()} cached)` : ''}` });
  if (meta?.time_ms) items.push({ key: 'time', icon: 'stopwatch', text: formatSeconds(meta.time_ms), title: 'Total time from sending to the last token' });
  if (meta?.ttft_ms) items.push({ key: 'ttft', text: `${formatSeconds(meta.ttft_ms)} to first token`, title: 'Time from sending to the first token' });
  if (meta?.finish_reason) items.push({ key: 'stop', text: `Stop: ${stopReasonLabel(meta.finish_reason)}`, title: `Stop reason: ${meta.finish_reason}` });
  if (endedAt) items.push({ key: 'ended', icon: 'clock', text: `Ended ${formatChatClock(endedAt < 10_000_000_000 ? endedAt * 1000 : endedAt)}`, title: `Finished at ${formatChatTime(endedAt)}` });
  if (meta?.skills?.length) items.push({ key: 'skills', text: `Skills: ${meta.skills.join(', ')}`, title: 'Skills turned on for this reply' });
  if (items.length === 0) return null;
  return (
    <div className="appChatMsgStatRow">
      {items.map((item, idx) => (
        <React.Fragment key={item.key}>
          {idx > 0 && <span className="appChatMsgStatSep" aria-hidden="true">·</span>}
          <span className="appChatMsgStat" title={item.title}>{item.icon && <Bi name={item.icon} />}{item.text}</span>
        </React.Fragment>
      ))}
    </div>
  );
}

/** Why a reply is cut off or empty. */
function limitNotice(msg: ChatMsg) {
  if (msg.meta?.finish_reason !== 'length') return null;
  const start = msg.content.trim() ? 'The reply was cut off.' : 'The model was still thinking when it was stopped, so there is no answer.';
  return `${start} ${msg.meta.cut_off ?? 'It reached its token limit.'}`;
}

export function ChatPage({ currentUser, requestedModel }: { currentUser: UserAccount; requestedModel?: string }) {
  const loadedStatus = useAsyncData<LoadedModelStatus[]>(() => invoke('loaded_model_status'), []);
  useEffect(() => {
    const id = setInterval(() => { void loadedStatus.reload(); }, 4000);
    return () => clearInterval(id);
  }, [loadedStatus.reload]);

  const [groups, setGroups] = useState<ChatGroup[]>([]);
  const [activeGroupId, setActiveGroupId] = useState('');
  const [sessions, setSessions] = useState<ChatSession[]>([]);
  const [sidebarSessionsByGroup, setSidebarSessionsByGroup] = useState<Record<string, ChatSession[]>>({});
  const [activeSessionId, setActiveSessionId] = useState('');
  // On narrow screens the chat list and the conversation take turns filling the page.
  const isCompact = useIsCompact();
  const [listOpen, setListOpen] = useState(true);
  const [chatSearch, setChatSearch] = useState('');
  const [chatSortBy, setChatSortBy] = useState<ChatSortBy>('updated');
  const [chatSortDirection, setChatSortDirection] = useState<ChatSortDirection>('desc');
  const [showChatTokenCount, setShowChatTokenCount] = useState(false);
  const [input, setInput] = useState('');
  /** The chat whose reply is being generated; one at a time. */
  const [answeringId, setAnsweringId] = useState('');
  const loading = Boolean(answeringId);
  const activeRequestIdRef = useRef<string | null>(null);
  const [streamingText, setStreamingText] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [renameSessionId, setRenameSessionId] = useState<string | null>(null);
  const [renameSessionGroupId, setRenameSessionGroupId] = useState('');
  const [renameTitle, setRenameTitle] = useState('');
  const [groupOpen, setGroupOpen] = useState(false);
  const [groupName, setGroupName] = useState('');
  const [groupToDelete, setGroupToDelete] = useState<ChatGroup | null>(null);
  const [deletingGroup, setDeletingGroup] = useState(false);
  const [sessionToDelete, setSessionToDelete] = useState<ChatSession | null>(null);
  const [sessionsLoading, setSessionsLoading] = useState(true);
  const [pendingAttachments, setPendingAttachments] = useState<ChatAttachment[]>([]);
  const [attachmentError, setAttachmentError] = useState<string | null>(null);
  const [draggingFiles, setDraggingFiles] = useState(false);
  const [selectedModel, setSelectedModel] = useState('');
  useEffect(() => { if (requestedModel) setSelectedModel(requestedModel); }, [requestedModel]);
  const [inferParams, setInferParams] = useState<InferenceParams>({});
  const [effortByModel, setEffortByModel] = useState<Record<string, ReasoningEffort>>(() => {
    try { return JSON.parse(localStorage.getItem(EFFORT_STORAGE) ?? '{}'); } catch { return {}; }
  });
  const skillList = useAsyncData<SkillRecord[]>(() => invoke('list_skills'), []);
  const [selectedSkills, setSelectedSkills] = useState<string[]>(() => {
    try { return JSON.parse(localStorage.getItem(SKILLS_STORAGE) ?? '[]'); } catch { return []; }
  });
  const toggleSkill = (name: string) => setSelectedSkills(prev => {
    const next = prev.includes(name) ? prev.filter(n => n !== name) : [...prev, name];
    try { localStorage.setItem(SKILLS_STORAGE, JSON.stringify(next)); } catch { /* storage unavailable */ }
    return next;
  });
  const activeSkills = (skillList.data ?? []).filter(skill => selectedSkills.includes(skill.name));
  const bottomRef = useRef<HTMLDivElement>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const messagesBoxRef = useRef<HTMLDivElement>(null);
  const earlierRef = useRef<HTMLButtonElement>(null);
  const loadingEarlierRef = useRef('');
  const fromBottomRef = useRef<number | null>(null);

  const activeSession = sessions.find(session => session.id === activeSessionId);
  const model = selectedModel;
  const systemPrompt = activeSession?.systemPrompt ?? '';

  // Refs so the native-drop useEffect always reads current values without re-registering listeners
  const modelRef = useRef(model);
  const loadedStatusDataRef = useRef<LoadedModelStatus[]>([]);
  modelRef.current = model;
  loadedStatusDataRef.current = loadedStatus.data ?? [];
  const messages = activeSession?.messages ?? [];
  const messageStart = activeSession?.messageStart ?? 0;
  const messagesLoaded = Boolean(activeSession?.messages);
  const answeringHere = loading && answeringId === activeSession?.id;
  const activeSessionRef = useRef(activeSession);
  activeSessionRef.current = activeSession;

  const modelOptions = (loadedStatus.data ?? [])
    .filter(s => s.loaded && s.model_name)
    .map(s => ({ value: s.model_name!, label: s.model_name! }));

  const activeLoadedStatus = loadedStatus.data?.find(s => s.model_name === model);
  const contextWindow = activeLoadedStatus?.context_length ?? 4096;
  const estimatedTokens = messages.reduce((sum, m) => sum + Math.ceil(m.content.length / 4), activeSession?.earlierTokens ?? 0);
  const visionCapable = modelSupportsImages(model, loadedStatus.data ?? []);
  const effortOptions = reasoningOptions(activeLoadedStatus);
  // Undefined = leave it to the model (or its load setting).
  const effort = effortOptions.find(option => option.value === effortByModel[model]);
  const loadEffort = activeLoadedStatus?.load_settings?.reasoning_effort;
  const pickEffort = (value: ReasoningEffort | null) => setEffortByModel(prev => {
    const { [model]: _, ...next } = prev;
    if (value) next[model] = value;
    try { localStorage.setItem(EFFORT_STORAGE, JSON.stringify(next)); } catch { /* storage unavailable */ }
    return next;
  });
  const sessionAgeLabel = (session: ChatSession) => {
    const diff = Math.max(0, Date.now() - session.updatedAt);
    const day = 24 * 60 * 60 * 1000;
    if (diff < day) return 'now';
    if (diff < day * 7) return `${Math.max(1, Math.floor(diff / day))}d`;
    return `${Math.max(1, Math.floor(diff / (day * 7)))}w`;
  };
  const visibleSidebarSessions = (items: ChatSession[]) => {
    const needle = chatSearch.trim().toLowerCase();
    const filtered = needle
      ? items.filter(session => session.title.toLowerCase().includes(needle))
      : items;
    return [...filtered].sort((a, b) => {
      const valueA = chatSortBy === 'created' ? a.createdAt : chatSortBy === 'updated' ? a.updatedAt : a.tokenEstimate;
      const valueB = chatSortBy === 'created' ? b.createdAt : chatSortBy === 'updated' ? b.updatedAt : b.tokenEstimate;
      return chatSortDirection === 'asc' ? valueA - valueB : valueB - valueA;
    });
  };
  const ungroupedSidebarSessions = visibleSidebarSessions(sidebarSessionsByGroup[''] ?? []);

  const updateActiveSession = (patch: Partial<ChatSession> | ((session: ChatSession) => Partial<ChatSession>)) => {
    const targetSessionId = activeSession?.id;
    if (!targetSessionId) return;
    setSessions(prev => prev.map(session => {
      if (session.id !== targetSessionId) return session;
      const nextPatch = typeof patch === 'function' ? patch(session) : patch;
      const next = { ...session, ...nextPatch, updatedAt: Date.now() };
      setSidebarSessionsByGroup(previous => ({
        ...previous,
        [activeGroupId]: (previous[activeGroupId] ?? prev).map(item => item.id === targetSessionId ? next : item),
      }));
      void persistChatSession(currentUser.id, activeGroupId, next, nextPatch.messages && next).catch(err => setError(String(err)));
      return next;
    }));
  };

  /** Changes a chat on the page only, wherever it is listed. */
  const updateListed = (groupId: string, sessionId: string, patch: (session: ChatSession) => Partial<ChatSession>) => {
    const change = (items: ChatSession[]) => items.map(item => item.id === sessionId ? { ...item, ...patch(item) } : item);
    setSessions(change);
    setSidebarSessionsByGroup(prev => ({ ...prev, [groupId]: change(prev[groupId] ?? []) }));
  };

  const updateActiveModel = (value: string) => {
    setSelectedModel(value);
    updateActiveSession({ model: value });
  };

  const createSession = (groupId = activeGroupId) => {
    // Without an open chat, the model picker holds a choice for the next one.
    const session = newChatSession((!activeSession && model) || modelOptions[0]?.value || '');
    setActiveGroupId(groupId);
    setSessions(prev => groupId === activeGroupId ? [session, ...prev] : [session]);
    setSidebarSessionsByGroup(prev => ({ ...prev, [groupId]: [session, ...(prev[groupId] ?? [])] }));
    setActiveSessionId(session.id);
    void persistChatSession(currentUser.id, groupId, session, session).catch(err => setError(String(err)));
    setInput('');
    setError(null);
    setListOpen(false);
  };

  const deleteSession = (id: string, groupId = activeGroupId) => {
    const session = (groupId === activeGroupId ? sessions : sidebarSessionsByGroup[groupId] ?? []).find(item => item.id === id);
    if (!session) return;
    setSessionToDelete({ ...session, _groupId: groupId } as ChatSession & { _groupId: string });
  };

  const confirmDeleteSession = () => {
    const session = sessionToDelete as (ChatSession & { _groupId?: string }) | null;
    if (!session) return;
    const groupId = session._groupId ?? activeGroupId;
    setSessions(prev => prev.filter(s => s.id !== session.id));
    if (session.id === activeSessionId) setActiveSessionId('');
    setSidebarSessionsByGroup(prev => ({
      ...prev,
      [groupId]: (prev[groupId] ?? []).filter(item => item.id !== session.id),
    }));
    void invoke('delete_chat_session', { userId: currentUser.id, groupId, sessionId: session.id }).catch(err => setError(String(err)));
    setSessionToDelete(null);
    setError(null);
  };

  const duplicateSession = async (session: ChatSession, groupId: string) => {
    const now = Date.now();
    const id = `chat_${now}_${Math.random().toString(16).slice(2)}`;
    const from = { userId: currentUser.id, groupId, sessionId: session.id };
    const duplicate: ChatSession = {
      ...session,
      id,
      title: `${session.title || 'New chat'} Copy`,
      createdAt: now,
      updatedAt: now,
      messages: undefined,
    };
    try {
      const { messages } = await loadMessages(from);
      const copied = await Promise.all(messages.map(async message => ({
        ...message,
        // Each chat has its own files, so that deleting one chat leaves the other whole.
        attachments: message.attachments && await saveAttachments({ ...from, sessionId: id }, await Promise.all(message.attachments.map(attachment => loadAttachment(from, attachment)))),
      })));
      await persistChatSession(currentUser.id, groupId, duplicate, { messages: copied, messageStart: 0 });
    } catch (err) {
      setError(String(err));
      return;
    }
    setActiveGroupId(groupId);
    setSessions(prev => groupId === activeGroupId ? [duplicate, ...prev] : [duplicate, ...(sidebarSessionsByGroup[groupId] ?? [])]);
    setSidebarSessionsByGroup(prev => ({ ...prev, [groupId]: [duplicate, ...(prev[groupId] ?? [])] }));
    setActiveSessionId(duplicate.id);
  };

  const exportSession = async (session: ChatSession, groupId: string, format: 'json' | 'markdown') => {
    const base = safeDownloadName(session.title || session.id, 'chat-session');
    const place = { userId: currentUser.id, groupId, sessionId: session.id };
    try {
      const { messages } = await loadMessages(place);
      if (format === 'markdown') {
        downloadTextFile(`${base}.md`, chatSessionMarkdown(session, messages), 'text/markdown');
        return;
      }
      // The exported file stands alone, so it holds the attachments themselves.
      const withFiles = await Promise.all(messages.map(async message => ({
        ...message,
        attachments: message.attachments && await Promise.all(message.attachments.map(attachment => loadAttachment(place, attachment))),
      })));
      const { id, title, model, systemPrompt, createdAt, updatedAt } = session;
      downloadTextFile(`${base}.json`, JSON.stringify({ id, title, model, systemPrompt, messages: withFiles, createdAt, updatedAt }, null, 2), 'application/json');
    } catch (err) {
      setError(String(err));
    }
  };

  const revealSession = async (session: ChatSession, groupId: string) => {
    try {
      await invoke('reveal_chat_session', { userId: currentUser.id, groupId, sessionId: session.id });
    } catch (err) {
      setError(String(err));
    }
  };

  const openRenameSession = (session: ChatSession, groupId = activeGroupId) => {
    setRenameSessionId(session.id);
    setRenameSessionGroupId(groupId);
    setRenameTitle(session.title);
  };

  const saveSessionRename = () => {
    const title = renameTitle.trim() || 'New chat';
    const source = renameSessionGroupId === activeGroupId ? sessions : sidebarSessionsByGroup[renameSessionGroupId] ?? [];
    const renamed = source.find(session => session.id === renameSessionId);
    if (!renamed) return;
    const next = { ...renamed, title, updatedAt: Date.now() };
    if (renameSessionGroupId === activeGroupId) {
      setSessions(prev => prev.map(session => session.id === renameSessionId ? next : session));
    }
    setSidebarSessionsByGroup(previous => ({
      ...previous,
      [renameSessionGroupId]: (previous[renameSessionGroupId] ?? source).map(item => item.id === renameSessionId ? next : item),
    }));
    void persistChatSession(currentUser.id, renameSessionGroupId, next).catch(err => setError(String(err)));
    setRenameSessionId(null);
    setRenameSessionGroupId('');
    setRenameTitle('');
  };

  const selectSession = async (groupId: string, sessionId: string) => {
    setError(null);
    setInput('');
    setListOpen(false);
    if (groupId === activeGroupId) {
      setActiveSessionId(sessionId);
      return;
    }
    setActiveGroupId(groupId);
    setActiveSessionId(sessionId);
  };

  const createGroup = async () => {
    const name = groupName.trim();
    if (!name) return;
    setError(null);
    try {
      const group = await invoke<ChatGroup>('create_chat_group', { userId: currentUser.id, name });
      setGroups(prev => [...prev, group].sort((a, b) => a.name.localeCompare(b.name)));
      setSidebarSessionsByGroup(prev => ({ ...prev, [group.id]: [] }));
      setActiveGroupId(group.id);
      setSessions([]);
      setActiveSessionId('');
      setGroupName('');
      setGroupOpen(false);
    } catch (err) {
      setError(String(err));
    }
  };

  const confirmDeleteGroup = async () => {
    const group = groupToDelete;
    if (!group) return;
    setError(null);
    setDeletingGroup(true);
    try {
      await invoke('delete_chat_group', { userId: currentUser.id, groupId: group.id });
      const nextGroups = await invoke<ChatGroup[]>('list_chat_groups', { userId: currentUser.id });
      setGroups(nextGroups);
      setSidebarSessionsByGroup(prev => {
        const next = { ...prev };
        delete next[group.id];
        return next;
      });
      setGroupToDelete(null);
      if (activeGroupId === group.id) {
        const fallbackGroupId = nextGroups[0]?.id ?? '';
        setActiveGroupId(fallbackGroupId);
        setActiveSessionId('');
        setSessions([]);
        setSelectedModel('');
        setInput('');
      }
    } catch (err) {
      setError(String(err));
    } finally {
      setDeletingGroup(false);
    }
  };

  const addAttachments = async (files: FileList | null) => {
    if (!files || files.length === 0) return;
    setAttachmentError(null);
    try {
      const nextAttachments: ChatAttachment[] = [];
      for (const file of Array.from(files)) {
        if (file.size > MAX_CHAT_ATTACHMENT_BYTES) {
          throw new Error(`${file.name} is too large. Max upload size is ${formatBytes(MAX_CHAT_ATTACHMENT_BYTES)} per file.`);
        }
        const kind: ChatAttachment['kind'] = file.type.startsWith('image/') ? 'image' : isTextLikeFile(file) ? 'text' : 'binary';
        if (kind === 'image' && !modelSupportsImages(model, loadedStatus.data ?? [])) {
          throw new Error(`The selected model does not support image input. Switch to a vision-capable model to attach images.`);
        }
        const content = kind === 'text' ? await file.text() : await readFileAsDataUrl(file);
        nextAttachments.push({
          id: `att_${Date.now()}_${Math.random().toString(16).slice(2)}`,
          name: file.name,
          mime: file.type || 'application/octet-stream',
          size: file.size,
          kind,
          content,
        });
      }
      setPendingAttachments(prev => [...prev, ...nextAttachments]);
    } catch (err) {
      setAttachmentError(String(err));
    } finally {
      if (fileInputRef.current) fileInputRef.current.value = '';
    }
  };

  const addAttachmentPaths = useCallback(async (paths: string[], currentModel: string, statuses: LoadedModelStatus[]) => {
    const uniquePaths = Array.from(new Set(paths.filter(Boolean)));
    if (uniquePaths.length === 0) return;
    setAttachmentError(null);
    try {
      const nextAttachments = await Promise.all(uniquePaths.map(async (path) => {
        const attachment = await invoke<ChatAttachmentPayload>('read_chat_attachment', { path });
        if (attachment.kind === 'image' && !modelSupportsImages(currentModel, statuses)) {
          throw new Error(`The selected model does not support image input. Switch to a vision-capable model to attach images.`);
        }
        return {
          ...attachment,
          id: `att_${Date.now()}_${Math.random().toString(16).slice(2)}`,
        };
      }));
      setPendingAttachments(prev => [...prev, ...nextAttachments]);
    } catch (err) {
      setAttachmentError(String(err));
    }
  }, []);

  const removeAttachment = (id: string) => {
    setPendingAttachments(prev => prev.filter(attachment => attachment.id !== id));
  };

  const hasDraggedFiles = (event: React.DragEvent) => Array.from(event.dataTransfer.types).includes('Files');
  const handleChatDragOver = (event: React.DragEvent) => {
    if (!hasDraggedFiles(event)) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = 'copy';
    setDraggingFiles(true);
  };
  const handleChatDragLeave = (event: React.DragEvent) => {
    if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setDraggingFiles(false);
  };
  const handleChatDrop = (event: React.DragEvent) => {
    if (!hasDraggedFiles(event)) return;
    event.preventDefault();
    setDraggingFiles(false);
    void addAttachments(event.dataTransfer.files);
  };

  useEffect(() => {
    let cancelled = false;
    const unlisteners: Array<() => void> = [];
    const setupNativeDropListeners = async () => {
      const enter = await listen(TauriEvent.DRAG_ENTER, () => {
        if (!cancelled) setDraggingFiles(true);
      });
      const over = await listen(TauriEvent.DRAG_OVER, () => {
        if (!cancelled) setDraggingFiles(true);
      });
      const leave = await listen(TauriEvent.DRAG_LEAVE, () => {
        if (!cancelled) setDraggingFiles(false);
      });
      const drop = await listen(TauriEvent.DRAG_DROP, event => {
        if (cancelled) return;
        setDraggingFiles(false);
        void addAttachmentPaths(pathsFromNativeDropPayload(event.payload), modelRef.current, loadedStatusDataRef.current);
      });
      unlisteners.push(enter, over, leave, drop);
    };
    void setupNativeDropListeners();
    return () => {
      cancelled = true;
      unlisteners.forEach(unlisten => unlisten());
    };
  }, [addAttachmentPaths]);

  useEffect(() => {
    let cancelled = false;
    const loadGroups = async () => {
      try {
        const nextGroups = await invoke<ChatGroup[]>('list_chat_groups', { userId: currentUser.id });
        if (cancelled) return;
        setGroups(nextGroups);
        // Keep current selection if valid; default to '' (ungrouped) if not
        setActiveGroupId(current => (current === '' || nextGroups.some(g => g.id === current)) ? current : '');
        const groupIds = ['', ...nextGroups.map(group => group.id)];
        const entries = await Promise.all(groupIds.map(async groupId => {
          const groupSessions = await invoke<ChatSession[]>('list_chat_sessions', { userId: currentUser.id, groupId });
          return [groupId, groupSessions] as const;
        }));
        if (!cancelled) setSidebarSessionsByGroup(Object.fromEntries(entries));
      } catch (err) {
        if (!cancelled) setError(String(err));
      }
    };
    void loadGroups();
    return () => { cancelled = true; };
  }, [currentUser.id]);

  useEffect(() => {
    let cancelled = false;
    const loadGroupSessions = async () => {
      setSessionsLoading(true);
      try {
        const loaded = await invoke<ChatSession[]>('list_chat_sessions', { userId: currentUser.id, groupId: activeGroupId });
        if (!cancelled) {
          setSessions(loaded);
          setSidebarSessionsByGroup(prev => ({ ...prev, [activeGroupId]: loaded }));
          // Nothing opens by itself: messages load only for a chat the user picks.
          setActiveSessionId(current => loaded.some(session => session.id === current) ? current : '');
        }
      } catch (err) {
        if (!cancelled) setError(String(err));
      } finally {
        if (!cancelled) setSessionsLoading(false);
      }
    };
    void loadGroupSessions();
    return () => { cancelled = true; };
  }, [currentUser.id, activeGroupId]);

  // Opening a chat loads its last messages.
  useEffect(() => {
    if (!activeSession || messagesLoaded) return;
    let cancelled = false;
    const { id } = activeSession;
    loadMessages({ userId: currentUser.id, groupId: activeGroupId, sessionId: id }, { limit: MESSAGE_PAGE }).then(page => {
      if (!cancelled) setSessions(prev => prev.map(session => session.id === id ? { ...session, ...page } : session));
    }, err => { if (!cancelled) setError(String(err)); });
    return () => { cancelled = true; };
  }, [currentUser.id, activeGroupId, activeSession?.id, messagesLoaded]);

  const loadEarlier = async () => {
    if (!activeSession || messageStart === 0) return;
    const { id } = activeSession;
    const wanted = `${id}:${messageStart}`;
    if (loadingEarlierRef.current === wanted) return;
    loadingEarlierRef.current = wanted;
    try {
      const page = await loadMessages({ userId: currentUser.id, groupId: activeGroupId, sessionId: id }, { before: messageStart, limit: MESSAGE_PAGE });
      const box = messagesBoxRef.current;
      if (box && activeSessionRef.current?.id === id) fromBottomRef.current = box.scrollHeight - box.scrollTop;
      setSessions(prev => prev.map(session => session.id === id && session.messages && session.messageStart === messageStart
        ? { ...session, ...page, messages: [...page.messages, ...session.messages] }
        : session));
    } catch (err) {
      setError(String(err));
    } finally {
      if (loadingEarlierRef.current === wanted) loadingEarlierRef.current = '';
    }
  };

  // A chat opens at its end, before the observer below looks at what is visible.
  useLayoutEffect(() => {
    fromBottomRef.current = null;
    const box = messagesBoxRef.current;
    if (box) box.scrollTop = box.scrollHeight;
  }, [activeSession?.id, messagesLoaded]);

  // Earlier messages go in above; what the user was reading stays where it was.
  useLayoutEffect(() => {
    const box = messagesBoxRef.current;
    if (box && fromBottomRef.current !== null) box.scrollTop = box.scrollHeight - fromBottomRef.current;
    fromBottomRef.current = null;
  }, [messageStart]);

  // Scrolling near the top loads earlier messages, also when the loaded ones do not fill the page.
  useEffect(() => {
    const button = earlierRef.current;
    if (!button) return;
    const observer = new IntersectionObserver(([entry]) => { if (entry.isIntersecting) void loadEarlier(); }, { root: messagesBoxRef.current, rootMargin: '200px 0px 0px' });
    observer.observe(button);
    return () => observer.disconnect();
  }, [activeGroupId, activeSession?.id, messageStart, messagesLoaded]);

  useEffect(() => {
    if (modelOptions.length === 0) return;
    if (!activeSession) {
      if (!modelOptions.some(option => option.value === selectedModel)) setSelectedModel(modelOptions[0].value);
      return;
    }
    const validSessionModel = activeSession.model && modelOptions.some(option => option.value === activeSession.model);
    const nextModel = validSessionModel ? activeSession.model : modelOptions[0].value;
    if (selectedModel !== nextModel) setSelectedModel(nextModel);
    if (activeSession.model !== nextModel) updateActiveSession({ model: nextModel });
  }, [activeSession?.id, activeSession?.model, selectedModel, modelOptions.length, modelOptions.map(option => option.value).join('|')]);

  useEffect(() => {
    const timer = window.setInterval(() => void loadedStatus.reload(), 1500);
    return () => window.clearInterval(timer);
  }, [loadedStatus.reload]);

  useEffect(() => {
    let cancelled = false;
    const tick = async () => {
      if (loading) return;
      try {
        const remote = await invoke<ChatSession[]>('list_chat_sessions', { userId: currentUser.id, groupId: activeGroupId });
        // The open chat was changed in another window: get its messages again.
        const open = activeSessionRef.current;
        const page = open?.messages && remote.some(s => s.id === open.id && s.updatedAt > open.updatedAt)
          ? await loadMessages({ userId: currentUser.id, groupId: activeGroupId, sessionId: open.id }, { limit: Math.max(MESSAGE_PAGE, open.messages.length) })
          : undefined;
        if (cancelled) return;
        setSessions(prev => {
          const remoteById = new Map(remote.map(s => [s.id, s]));
          const next: ChatSession[] = [];
          let changed = remote.length !== prev.length;
          for (const localSession of prev) {
            const remoteSession = remoteById.get(localSession.id);
            if (!remoteSession) { changed = true; continue; }
            remoteById.delete(localSession.id);
            if (remoteSession.updatedAt > localSession.updatedAt) {
              next.push(page && remoteSession.id === open?.id ? { ...remoteSession, ...page } : remoteSession);
              changed = true;
            } else {
              next.push(localSession);
            }
          }
          for (const remoteSession of remoteById.values()) {
            next.push(remoteSession);
            changed = true;
          }
          return changed ? next : prev;
        });
        setSidebarSessionsByGroup(prev => ({ ...prev, [activeGroupId]: remote }));
      } catch {
        // ignore transient refresh errors
      }
    };
    const timer = window.setInterval(() => void tick(), 3000);
    return () => { cancelled = true; window.clearInterval(timer); };
  }, [currentUser.id, activeGroupId, loading]);

  useEffect(() => {
    bottomRef.current?.scrollIntoView({ behavior: 'smooth' });
  }, [messageStart + messages.length]);

  useEffect(() => {
    if (streamingText && answeringHere) bottomRef.current?.scrollIntoView({ behavior: 'auto' });
  }, [streamingText]);

  const send = async () => {
    if ((!input.trim() && pendingAttachments.length === 0) || !model || loading || !activeSession?.messages) return;
    setError(null);
    const sessionId = activeSession.id;
    const attachmentsAtSend = pendingAttachments;
    const place = { userId: currentUser.id, groupId: activeGroupId, sessionId };
    setAnsweringId(sessionId);
    const groupIdAtSend = activeGroupId;
    const modelAtSend = model;
    let earlier: ChatMsg[];
    try {
      // The model gets the whole chat, also the messages that are not on the page.
      earlier = messageStart > 0 ? (await loadMessages(place, { before: messageStart })).messages : [];
      const stored = await saveAttachments(place, attachmentsAtSend);
      const userMsg: ChatMsg = {
        role: 'user',
        content: input.trim(),
        attachments: stored.length > 0 ? stored : undefined,
        timestamp: Date.now(),
      };
      const titleSource = input.trim() || attachmentsAtSend.map(attachment => attachment.name).join(', ');
      const title = messageStart + messages.length === 0 ? chatTitleFromMessage(titleSource) : activeSession.title;
      const updatedAt = Date.now();
      // Saved here and not in a state update: another folder may be open by now, without this chat.
      await persistChatSession(currentUser.id, groupIdAtSend, { ...activeSession, title, updatedAt }, { messages: [...messages, userMsg], messageStart });
      updateListed(groupIdAtSend, sessionId, session => ({ title, updatedAt, messages: session.messages && [...session.messages, userMsg] }));
    } catch (err) {
      setError(String(err));
      setAnsweringId('');
      return;
    }
    setInput('');
    setPendingAttachments([]);
    // Earlier files go along every time, because models remember nothing between requests.
    // A text-only model would refuse images, so it only gets their names.
    const reload = (attachment: ChatMsgAttachment): Promise<ChatAttachmentPayload> =>
      attachment.kind === 'text' || (attachment.kind === 'image' && visionCapable)
        ? loadAttachment(place, attachment).catch(() => ({ ...attachment, kind: 'text' as const, content: '(This file is no longer available.)' }))
        : Promise.resolve({ ...attachment, content: '' });
    const requestHistory = normalizeChatRequestMessages([
      ...await Promise.all([...earlier, ...messages].map(async msg => ({
        role: msg.role,
        content: msg.attachments?.length ? chatPromptContent(msg.content, await Promise.all(msg.attachments.map(reload))) : msg.content,
      }))),
      { role: 'user', content: chatPromptContent(input, attachmentsAtSend) },
    ]);
    const skillsAtSend = activeSkills;
    const params: InferenceParams = { ...inferParams, reasoning_effort: effort?.value ?? inferParams.reasoning_effort };
    const systemText = [systemPrompt.trim(), skillsPrompt(skillsAtSend)].filter(Boolean).join('\n\n');
    const fullMessages: ChatRequestMessage[] = systemText
      ? [{ role: 'system', content: systemText }, ...requestHistory]
      : requestHistory;
    const requestId = `chat-${Date.now()}-${Math.random().toString(36).slice(2)}`;
    activeRequestIdRef.current = requestId;
    setStreamingText('');
    const sentAt = Date.now();
    let firstTokenAt: number | undefined;
    const unlisten = await listen<{ request_id: string; delta: string }>('chat-delta', event => {
      if (event.payload.request_id !== requestId) return;
      firstTokenAt ??= Date.now();
      setStreamingText(prev => prev + event.payload.delta);
    });
    try {
      const raw = await invoke<{ text: string; output_tokens: number; input_tokens: number; time_ms: number; tokens_per_second?: number | null; cached_tokens?: number | null; finish_reason?: string; compacted?: number; continued?: number; cut_off?: string | null; thinking?: string | null }>('chat', { model: modelAtSend, messages: fullMessages, params, userId: currentUser.id, requestId });
      const assistantMsg: ChatMsg = {
        role: 'assistant',
        content: raw.text,
        // The reply's end time: shown as "Ended" under the message.
        timestamp: Date.now(),
        meta: {
          model: modelAtSend,
          output_tokens: raw.output_tokens,
          input_tokens: raw.input_tokens,
          // A stopped reply reports 0 from the backend, so fall back to the wall time.
          time_ms: raw.time_ms || Date.now() - sentAt,
          ttft_ms: firstTokenAt ? firstTokenAt - sentAt : undefined,
          tokens_per_second: raw.tokens_per_second ?? undefined,
          cached_tokens: raw.cached_tokens ?? undefined,
          finish_reason: raw.finish_reason,
          thinking: raw.thinking || undefined,
          compacted: raw.compacted || undefined,
          continued: raw.continued || undefined,
          cut_off: raw.cut_off ?? undefined,
          skills: skillsAtSend.length ? skillsAtSend.map(skill => skill.name) : undefined,
        },
      };
      const updatedAt = Date.now();
      updateListed(groupIdAtSend, sessionId, session => ({ updatedAt, messages: session.messages && [...session.messages, assistantMsg] }));
      await invoke('append_chat_message', { ...place, message: assistantMsg, updatedAt });
    } catch (err) {
      if (!String(err).includes('Generation stopped.')) setError(String(err));
    } finally {
      unlisten();
      activeRequestIdRef.current = null;
      setStreamingText('');
      setAnsweringId('');
    }
  };

  const stopGeneration = () => {
    const requestId = activeRequestIdRef.current;
    if (requestId) void invoke('cancel_chat', { userId: currentUser.id, requestId }).catch(err => setError(String(err)));
  };

  const renderSessionRow = (session: ChatSession, groupId: string) => (
    <div key={`${groupId}:${session.id}`} className={session.id === activeSessionId && activeGroupId === groupId ? 'appChatSessionRow active' : 'appChatSessionRow'}>
      <button type="button" className="appChatSessionBtn" onClick={() => void selectSession(groupId, session.id)}>
        <span className="appChatSessionTitle">{session.title}</span>
        <span className="appChatSessionAge">{showChatTokenCount ? `${session.tokenEstimate.toLocaleString()} tok` : sessionAgeLabel(session)}</span>
      </button>
      <div className="appChatSessionActions">
        <Menu position="right-start" shadow="xl" width={230} classNames={{ dropdown: 'chatSessionMenu' }}>
          <Menu.Target>
            <button type="button" className="appChatSessionAction menu" title="More actions" aria-label={`More actions for ${session.title}`} onClick={(e) => e.stopPropagation()}><Bi name="three-dots" /></button>
          </Menu.Target>
          <Menu.Dropdown onClick={(event) => event.stopPropagation()}>
            <Menu.Item onClick={() => openRenameSession(session, groupId)}>Rename</Menu.Item>
            <Menu.Item onClick={() => void duplicateSession(session, groupId)}>Duplicate</Menu.Item>
            <Menu.Label>Export</Menu.Label>
            <Menu.Item leftSection={<Bi name="filetype-json" />} onClick={() => void exportSession(session, groupId, 'json')}>JSON</Menu.Item>
            <Menu.Item leftSection={<Bi name="markdown" />} onClick={() => void exportSession(session, groupId, 'markdown')}>Markdown</Menu.Item>
            <Menu.Item leftSection={<Bi name="folder-symlink" />} onClick={() => void revealSession(session, groupId)}>Reveal in Finder</Menu.Item>
            <Menu.Divider />
            <Menu.Item color="red" leftSection={<Bi name="trash3" />} onClick={() => deleteSession(session.id, groupId)}>Delete</Menu.Item>
          </Menu.Dropdown>
        </Menu>
      </div>
    </div>
  );

  return (
    <div
      className={['appChatShell', draggingFiles ? 'draggingFiles' : '', isCompact ? (listOpen ? 'compact listOpen' : 'compact') : ''].filter(Boolean).join(' ')}
      onDragOver={handleChatDragOver}
      onDragLeave={handleChatDragLeave}
      onDrop={handleChatDrop}
    >
      <aside className="appChatSidebar">
        <div className="chatSidebarHeader">
          <Text className="chatSidebarHeading">Chats</Text>
          <Menu position="bottom-end" shadow="xl" width={310} classNames={{ dropdown: 'chatSortMenu' }}>
            <Menu.Target>
              <button type="button" className="chatSidebarMenuBtn" aria-label="Chat sorting options"><Bi name="three-dots" /></button>
            </Menu.Target>
            <Menu.Dropdown>
              <Menu.Label>Sort by</Menu.Label>
              <Menu.Item onClick={() => setChatSortBy('created')} leftSection={chatSortBy === 'created' ? '✓' : ''}>Date created</Menu.Item>
              <Menu.Item onClick={() => setChatSortBy('updated')} leftSection={chatSortBy === 'updated' ? '✓' : ''}>Date updated</Menu.Item>
              <Menu.Item onClick={() => setChatSortBy('tokens')} leftSection={chatSortBy === 'tokens' ? '✓' : ''}>Conversation length (tokens)</Menu.Item>
              <Menu.Divider />
              <Menu.Label>Sort direction</Menu.Label>
              <Menu.Item onClick={() => setChatSortDirection('asc')} leftSection={chatSortDirection === 'asc' ? '✓' : ''}>Oldest first</Menu.Item>
              <Menu.Item onClick={() => setChatSortDirection('desc')} leftSection={chatSortDirection === 'desc' ? '✓' : ''}>Newest first</Menu.Item>
              <Menu.Divider />
              <Menu.Item onClick={() => setShowChatTokenCount(value => !value)} leftSection={showChatTokenCount ? '✓' : ''}>Show token count in listings</Menu.Item>
            </Menu.Dropdown>
          </Menu>
        </div>

        <button type="button" className="chatNewPrimary" onClick={() => createSession('')}>
          <Bi name="plus-lg" /> New chat
        </button>

        <TextInput
          className="chatSidebarSearch"
          leftSection={<Bi name="search" />}
          placeholder="Search chats..."
          value={chatSearch}
          onChange={(event) => setChatSearch(event.currentTarget.value)}
        />

        <button type="button" className="chatSidebarCreateBtn" onClick={() => setGroupOpen(true)}>
          <Bi name="folder-plus" /> New folder
        </button>

        <div className="chatFolderList">
          {groups.map(group => {
            const groupSessions = visibleSidebarSessions(sidebarSessionsByGroup[group.id] ?? []);
            const groupMatches = group.name.toLowerCase().includes(chatSearch.trim().toLowerCase());
            if (chatSearch.trim() && !groupMatches && groupSessions.length === 0) return null;
            return (
              <div key={group.id} className="chatFolderBlock">
                <div className={activeGroupId === group.id ? 'appChatGroupRow active' : 'appChatGroupRow'}>
                  <button type="button" className={activeGroupId === group.id ? 'appChatSideButton active' : 'appChatSideButton'} onClick={() => { if (group.id !== activeGroupId) setActiveSessionId(''); setActiveGroupId(group.id); setInput(''); setError(null); }}>
                    <span><Bi name="folder2" /> {group.name}</span>
                  </button>
                  <button type="button" className="appChatGroupDelete" aria-label={`Delete ${group.name}`} title="Delete folder" onPointerDown={e => e.stopPropagation()} onMouseDown={e => e.stopPropagation()} onClick={e => { e.preventDefault(); e.stopPropagation(); setGroupToDelete(group); }}><Bi name="x-lg" /></button>
                </div>
                <div className="chatFolderSessions">
                  {activeGroupId === group.id ? (
                    <button type="button" className="chatFolderNewChatBtn" onClick={() => createSession(group.id)}>+ New chat</button>
                  ) : null}
                  {groupSessions.map(session => renderSessionRow(session, group.id))}
                </div>
              </div>
            );
          })}
        </div>

        <div className="chatLooseSection">
          <Group justify="space-between" align="center">
            <Text className="chatSidebarTitle">Chats</Text>
            <button type="button" className="chatAddGroupBtn" onClick={() => createSession('')}>+ Chat</button>
          </Group>
          <Stack gap={2} mt={6}>
            {sessionsLoading && activeGroupId === ''
              ? <Text c="dimmed" size="xs" px="xs">Loading…</Text>
              : ungroupedSidebarSessions.length === 0
                ? <div className="sidebarEmptyState">
                    <Text fw={800} size="sm">No loose chats</Text>
                    <Text c="dimmed" size="xs">Create a chat here, or create a folder above for project work.</Text>
                  </div>
                : ungroupedSidebarSessions.map(session => renderSessionRow(session, ''))
            }
          </Stack>
        </div>
      </aside>

      <main className="appChatMain">
        <div className="appChatTopbar">
          {isCompact && (
            <button type="button" className="chatBackBtn" onClick={() => setListOpen(true)}>
              <Bi name="chevron-left" /> Chats
            </button>
          )}
          <div className="appChatModelControl">
            {modelOptions.length === 0
              ? <Select label="Model" data={[]} placeholder="No loaded model" disabled />
              : <Select label="Model" data={modelOptions} value={model} onChange={v => updateActiveModel(v ?? '')} disabled={loading} />
            }
          </div>
          <Text size="sm" c="dimmed" style={{ alignSelf: 'flex-end', paddingBottom: 8 }} truncate>
            {activeSession?.title ?? ''}
          </Text>
        </div>
        <Textarea
          className="appChatSystemPrompt"
          placeholder="System prompt (optional)"
          value={systemPrompt}
          onChange={e => updateActiveSession({ systemPrompt: e.currentTarget.value })}
          autosize
          minRows={1}
          maxRows={isCompact ? 3 : 6}
          disabled={loading || !activeSession}
        />
        {loadedStatus.loading && !loadedStatus.data ? <Text c="dimmed" size="xs">Checking loaded models...</Text> : null}
        {loadedStatus.error ? <ErrorCard message={loadedStatus.error} /> : null}
        {error ? <ErrorCard message={error} /> : null}

        <div className="appChatMessages" ref={messagesBoxRef}>
          {!activeSession
            ? <div className="chatEmptyState">
                <Text fw={900}>Choose a chat</Text>
                <Text c="dimmed" size="sm">Open a chat from the list, or start a new one.</Text>
                <Button size="xs" leftSection={<Bi name="plus-lg" />} onClick={() => createSession()}>New chat</Button>
              </div>
            : !messagesLoaded
            ? (error ? null : <Text c="dimmed" size="xs">Loading messages…</Text>)
            : messageStart + messages.length === 0
            ? <div className="chatEmptyState">
                <Text fw={900}>Start a conversation</Text>
                <Text c="dimmed" size="sm">
                  {model ? 'Type a message below, or drag files into the chat to attach them.' : 'Load a model in Server, then select it here before chatting.'}
                </Text>
                <Group justify="center" gap="xs">
                  <Badge variant="light" color={model ? 'green' : 'gray'}>{model ? `Model: ${model}` : 'No model selected'}</Badge>
                  <Badge variant="outline" color={visionCapable ? 'violet' : 'gray'}>{visionCapable ? 'Images supported' : 'Text only'}</Badge>
                </Group>
              </div>
            : <div className="appChatMsgList">
                {messageStart > 0 && <button type="button" ref={earlierRef} className="chatEarlierBtn" onClick={() => void loadEarlier()}>Load earlier messages</button>}
                {messages.map((msg, i) => (
                  msg.role === 'user' ? (() => {
                    const hasAttachments = msg.attachments && msg.attachments.length > 0;
                    const extracted = hasAttachments ? { text: msg.content, refs: [] as ExtractedAttachmentRef[] } : extractEmbeddedAttachments(msg.content);
                    const displayText = extracted.text;
                    return (
                      <div key={messageStart + i} className="appChatMsgRow user">
                        <span className="appChatAvatar">{(currentUser.display_name || currentUser.username || '?').charAt(0).toUpperCase()}</span>
                        <div className="appChatUserBubble">
                          {hasAttachments && (
                            <div className="appChatMsgAttachments">
                              {msg.attachments!.map((att, j) => (
                                att.kind === 'image'
                                  ? <ChatImage key={j} place={{ userId: currentUser.id, groupId: activeGroupId, sessionId: activeSession!.id }} attachment={att} />
                                  : <ChatFile key={j} attachment={att} />
                              ))}
                            </div>
                          )}
                          {!hasAttachments && extracted.refs.length > 0 && (
                            <div className="appChatMsgAttachments">
                              {extracted.refs.map((ref, j) => (
                                <div key={j} className="appChatFileThumb" title={`${ref.name}${ref.size ? ' · ' + formatBytes(ref.size) : ''}`}><Bi name={attachmentIconClass(ref)} /><span className="appChatFileName">{ref.name}</span></div>
                              ))}
                            </div>
                          )}
                          {displayText ? <span>{displayChatContent(displayText)}</span> : null}
                        </div>
                        {msg.timestamp ? <time className="appChatUserTime" dateTime={new Date(msg.timestamp < 10_000_000_000 ? msg.timestamp * 1000 : msg.timestamp).toISOString()}>{formatChatTime(msg.timestamp)}</time> : null}
                      </div>
                    );
                  })() : (
                    <div key={messageStart + i} className="appChatMsgRow assistant">
                      {msg.meta?.compacted ? (
                        <div className="appChatNotice"><Bi name="arrows-collapse" /><span>To leave room for the reply, {msg.meta.compacted} earlier {msg.meta.compacted === 1 ? 'message was' : 'messages were'} compacted into a summary for the model. This page still shows the whole chat.</span></div>
                      ) : null}
                      <div className="appChatAsstModelLabel"><span className="appChatAsstBadge"><Bi name="stars" /></span>{msg.meta?.model || model || 'Assistant'}</div>
                      <div className="appChatAsstContent">
                        <MarkdownView content={msg.content} />
                        {msg.meta?.thinking ? (
                          <details className="appChatThinking" open>
                            <summary>Thinking</summary>
                            <MarkdownView content={msg.meta.thinking} />
                          </details>
                        ) : null}
                      </div>
                      {msg.meta?.continued ? (
                        <div className="appChatNotice"><Bi name="arrows-collapse" /><span>The Context Length was reached during this reply: the chat and the reply so far were compacted into a summary, and the model went on from there.</span></div>
                      ) : null}
                      {limitNotice(msg) ? <div className="appChatNotice"><Bi name="exclamation-triangle" /><span>{limitNotice(msg)}</span></div> : null}
                      <div className="appChatMsgFooter">
                        <div className="appChatMsgActions">
                          <button type="button" className="appChatMsgAction" title="Copy" aria-label="Copy message" onClick={() => void navigator.clipboard.writeText(msg.content)}>
                            <Bi name="copy" />
                          </button>
                          <button type="button" className="appChatMsgAction" title="Delete" aria-label="Delete message" onClick={() => updateActiveSession(s => ({ messages: s.messages?.filter((_, idx) => idx !== i) }))}>
                            <Bi name="trash3" />
                          </button>
                        </div>
                        <ChatMsgStats meta={msg.meta} endedAt={msg.timestamp} />
                      </div>
                    </div>
                  )
                ))}
                {answeringHere && (
                  <div className="appChatMsgRow assistant">
                    <div className="appChatAsstModelLabel"><span className="appChatAsstBadge"><Bi name="stars" /></span>{model || 'Assistant'}</div>
                    {streamingText
                      ? <div className="appChatAsstContent"><MarkdownView content={streamingText} /></div>
                      : <div className="appChatAsstContent appChatAsstThinking">
                          <span className="thinkingDot" /><span className="thinkingDot" /><span className="thinkingDot" />
                        </div>}
                  </div>
                )}
                <div ref={bottomRef} />
              </div>
          }
        </div>

        <div className="appChatComposer">
          <input ref={fileInputRef} type="file" multiple hidden onChange={(event) => void addAttachments(event.currentTarget.files)} />
          <div className={`chatComposerBox${draggingFiles ? ' dragging' : ''}`}>
            {draggingFiles ? <div className="chatComposerDropHint">Drop files here to attach</div> : null}
            {attachmentError ? <div className="chatComposerError">{attachmentError}</div> : null}
            {pendingAttachments.length > 0 ? (
              <div className="chatAttachmentTray">
                {pendingAttachments.map(attachment => (
                  <span key={attachment.id} className={`chatAttachmentPill ${attachment.kind}`}>
                    <Bi name={attachment.kind === 'image' ? 'image' : 'file-earmark-text'} />
                    <span className="chatAttachmentPillName" title={attachment.name}>
                      {attachment.name}
                    </span>
                    <button type="button" className="chatAttachmentPillRemove" onClick={() => removeAttachment(attachment.id)} title="Remove" aria-label={`Remove ${attachment.name}`}>×</button>
                  </span>
                ))}
              </div>
            ) : null}
            <Textarea
              classNames={{ input: 'chatComposerTextarea' }}
              placeholder={!activeSession ? 'Choose a chat or start a new one' : loading && !answeringHere ? 'Waiting for the reply in another chat…' : model ? 'Message the model…' : 'Select a model to start chatting'}
              value={input}
              onChange={e => setInput(e.currentTarget.value)}
              onKeyDown={e => { if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); void send(); } }}
              autosize
              minRows={2}
              maxRows={10}
              disabled={loading || !model || !activeSession}
            />
            <div className="chatComposerToolbar">
              <div className="chatComposerLeft">
                <button type="button" className="chatComposerIconBtn" title="Attach file" aria-label="Attach file" onClick={() => fileInputRef.current?.click()} disabled={loading}>
                  <Bi name="paperclip" />
                </button>
                <Menu position="top-start" shadow="xl" width={300} closeOnItemClick={false} onOpen={() => void skillList.reload()} classNames={{ dropdown: "chatSessionMenu" }}>
                  <Menu.Target>
                    <button
                      type="button"
                      className={`chatComposerToggle chatToggleSkills${activeSkills.length ? ' active' : ''}`}
                      title={(skillList.data ?? []).length ? 'Choose skills to add to the system prompt' : 'No skills yet. Add them on the Skills page.'}
                      disabled={loading}
                    >
                      <Bi name="journal-text" />
                      Skills{activeSkills.length ? ` · ${activeSkills.length}` : ''}
                    </button>
                  </Menu.Target>
                  <Menu.Dropdown>
                    {(skillList.data ?? []).length === 0
                      ? <Menu.Label>No skills yet. Add them on the Skills page.</Menu.Label>
                      : (skillList.data ?? []).map(skill => (
                        <Menu.Item
                          key={skill.id}
                          leftSection={<Bi name={selectedSkills.includes(skill.name) ? 'check-square-fill' : 'square'} />}
                          onClick={() => toggleSkill(skill.name)}
                        >
                          <div className="chatSkillItem">
                            <span className="chatSkillName">{skill.name}</span>
                            <span className="chatSkillDesc">{skill.description}</span>
                          </div>
                        </Menu.Item>
                      ))}
                  </Menu.Dropdown>
                </Menu>
                {effortOptions.length > 0 && (
                  <Menu position="top-start" shadow="xl" width={220} classNames={{ dropdown: 'chatSessionMenu' }}>
                    <Menu.Target>
                      <button type="button" className={`chatComposerToggle chatToggleThink${effort && effort.value !== 'none' ? ' active' : ''}`} title="Reasoning effort: how much the model thinks before it answers" disabled={loading}>
                        <Bi name="lightbulb" />
                        Think{effort ? ` · ${effort.label}` : ''}
                      </button>
                    </Menu.Target>
                    <Menu.Dropdown>
                      <Menu.Label>Reasoning effort</Menu.Label>
                      <Menu.Item leftSection={<Bi name={effort ? 'circle' : 'check-circle-fill'} />} onClick={() => pickEffort(null)}>
                        {loadEffort ? `Load setting (${REASONING_LABELS[loadEffort]})` : 'Model default'}
                      </Menu.Item>
                      {effortOptions.map(option => (
                        <Menu.Item key={option.value} leftSection={<Bi name={option.value === effort?.value ? 'check-circle-fill' : 'circle'} />} onClick={() => pickEffort(option.value)}>
                          {option.label}
                        </Menu.Item>
                      ))}
                    </Menu.Dropdown>
                  </Menu>
                )}
                {visionCapable && (
                  <button type="button" className={`chatComposerToggle chatToggleVision${pendingAttachments.some(a => a.kind === 'image') ? ' active' : ''}`} onClick={() => fileInputRef.current?.click()} disabled={loading}>
                    <Bi name="eye" />
                    Vision
                  </button>
                )}
              </div>
              <div className="chatComposerRight">
                {model && (() => {
                  const pct = estimatedTokens / contextWindow;
                  const cls = pct >= 0.85 ? 'danger' : pct >= 0.6 ? 'warn' : 'ok';
                  return (
                    <span className={`chatContextCount ${cls}`} title={`~${estimatedTokens.toLocaleString()} / ${contextWindow.toLocaleString()} tokens used`}>
                      {estimatedTokens.toLocaleString()} / {contextWindow.toLocaleString()}
                    </span>
                  );
                })()}
                <div className="chatComposerDivider" />
                {loading ? (
                  <button type="button" className="chatSendCircleBtn" onClick={stopGeneration} title="Stop generating" aria-label="Stop generating">
                    <Bi name="stop-fill" />
                  </button>
                ) : (
                  <button type="button" className="chatSendCircleBtn" onClick={send} disabled={(!input.trim() && pendingAttachments.length === 0) || !model || !messagesLoaded} title="Send (Enter)" aria-label="Send message">
                    <Bi name="arrow-up" />
                  </button>
                )}
              </div>
            </div>
          </div>
          <p className="chatComposerHint">Enter to send · Shift+Enter for new line</p>
        </div>
      </main>

      {/* Inference params sidebar — disabled, reserved for future feature */}

      <Modal opened={Boolean(sessionToDelete)} onClose={() => setSessionToDelete(null)} title="Delete chat" size="sm" centered>
        <Stack>
          <Text size="sm">Delete <strong>{sessionToDelete?.title}</strong>? This cannot be undone.</Text>
          <Group justify="flex-end">
            <Button variant="default" onClick={() => setSessionToDelete(null)} data-autofocus>Cancel</Button>
            <Button color="red" onClick={confirmDeleteSession}>Delete chat</Button>
          </Group>
        </Stack>
      </Modal>

      <Modal opened={Boolean(renameSessionId)} onClose={() => setRenameSessionId(null)} title="Rename chat" size="sm" centered>
        <Stack>
          <TextInput label="Chat name" value={renameTitle} onChange={(e) => setRenameTitle(e.currentTarget.value)} onKeyDown={(e) => { if (e.key === 'Enter' && renameTitle.trim()) saveSessionRename(); }} data-autofocus maxLength={120} />
          <Group justify="flex-end">
            <Button variant="default" onClick={() => setRenameSessionId(null)}>Cancel</Button>
            <Button onClick={saveSessionRename} disabled={!renameTitle.trim()}>Save</Button>
          </Group>
        </Stack>
      </Modal>

      <Modal opened={groupOpen} onClose={() => setGroupOpen(false)} title="New folder" size="sm" centered>
        <Stack>
          <Text c="dimmed" size="sm">Keep related chats together. Each folder is saved as its own subfolder of the session folder.</Text>
          <TextInput label="Folder name" value={groupName} onChange={(e) => setGroupName(e.currentTarget.value)} onKeyDown={(e) => { if (e.key === 'Enter' && groupName.trim()) void createGroup(); }} data-autofocus maxLength={80} />
          <Group justify="flex-end">
            <Button variant="default" onClick={() => setGroupOpen(false)}>Cancel</Button>
            <Button onClick={createGroup} disabled={!groupName.trim()}>Create folder</Button>
          </Group>
        </Stack>
      </Modal>

      <Modal opened={Boolean(groupToDelete)} onClose={() => deletingGroup ? undefined : setGroupToDelete(null)} title="Delete folder" size="sm" centered>
        <Stack>
          <Text>
            Delete <strong>{groupToDelete?.name}</strong> and every chat inside it?
          </Text>
          <Text c="dimmed" size="sm">This removes the folder and every saved chat in it. This cannot be undone.</Text>
          <Group justify="flex-end">
            <Button variant="default" disabled={deletingGroup} onClick={() => setGroupToDelete(null)} data-autofocus>Cancel</Button>
            <Button color="red" loading={deletingGroup} onClick={() => void confirmDeleteGroup()}>Delete folder</Button>
          </Group>
        </Stack>
      </Modal>
    </div>
  );
}
