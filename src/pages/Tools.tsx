import { invoke, isWeb } from '../lib/backend';
import {
  Badge,
  Button,
  Card,
  Collapse,
  Group,
  Modal,
  Stack,
  Switch,
  Tabs,
  Text,
  Textarea,
} from '@mantine/core';
import { useEffect, useState } from 'react';

import type { McpServerStatus, SkillRecord, UserAccount } from '../types';
import { Bi } from '../components/Bi';
import { EmptyState, ErrorCard, Header } from '../components/common';
import { MarkdownView } from '../components/Markdown';
import { useAsyncData } from '../hooks/useAsyncData';

const MCP_EXAMPLE = `{
  "mcpServers": {
    "filesystem": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "/Users/me/Documents"]
    },
    "remote-example": {
      "url": "https://example.com/mcp",
      "headers": { "Authorization": "Bearer <token>" },
      "disabled": true
    }
  }
}`;

const SKILL_TEMPLATE = `---
name: my-skill
description: One sentence on what this skill does and when to use it.
---

# My skill

Instructions the model should follow when this skill is turned on.
`;

/** Overview of the MCP servers and skills that Chat can use. */
export function ToolsPage({ currentUser }: { currentUser: UserAccount }) {
  const isAdmin = currentUser.role === 'admin';
  const [tab, setTab] = useState<string | null>(isAdmin ? 'mcp' : 'skills');
  return (
    <Stack>
      <Header title="Tools" subtitle="MCP servers and skills that models can use in Chat" />
      <Tabs value={tab} onChange={setTab} className="toolsTabs">
        <Tabs.List>
          {isAdmin ? <Tabs.Tab value="mcp" leftSection={<Bi name="plug" />}>MCP servers</Tabs.Tab> : null}
          <Tabs.Tab value="skills" leftSection={<Bi name="journal-text" />}>Skills</Tabs.Tab>
        </Tabs.List>
        {isAdmin ? <Tabs.Panel value="mcp" pt="md"><McpPanel currentUser={currentUser} /></Tabs.Panel> : null}
        <Tabs.Panel value="skills" pt="md"><SkillsPanel currentUser={currentUser} /></Tabs.Panel>
      </Tabs>
    </Stack>
  );
}

// --- MCP ----------------------------------------------------------------------------------

type McpConfig = { mcpServers?: Record<string, Record<string, unknown>> };

function parseConfig(text: string): McpConfig | null {
  if (!text.trim()) return { mcpServers: {} };
  try { return JSON.parse(text) as McpConfig; } catch { return null; }
}

function McpPanel({ currentUser }: { currentUser: UserAccount }) {
  const role = currentUser.role;
  const canEdit = !isWeb;
  const status = useAsyncData<McpServerStatus[]>(() => invoke('mcp_status', { requesterRole: role }), [role]);
  const config = useAsyncData<string>(() => invoke('get_mcp_config', { requesterRole: role }), [role], canEdit);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [editorOpen, setEditorOpen] = useState(false);

  const reconnect = async (name: string | null) => {
    setBusy(name ?? '*');
    setError(null);
    try {
      status.setData(await invoke<McpServerStatus[]>('mcp_reconnect', { name, requesterRole: role }));
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(null);
    }
  };

  const saveConfig = async (text: string) => {
    await invoke<string>('save_mcp_config', { config: text, requesterRole: role });
    await config.reload();
    await status.reload();
  };

  const setEnabled = async (name: string, enabled: boolean) => {
    const parsed = parseConfig(config.data ?? '');
    const server = parsed?.mcpServers?.[name];
    if (!parsed || !server) {
      setError('The MCP configuration could not be read. Fix it in the editor below.');
      return;
    }
    if (enabled) delete server.disabled; else server.disabled = true;
    setBusy(name);
    setError(null);
    try {
      await saveConfig(JSON.stringify(parsed, null, 2));
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(null);
    }
  };

  const servers = status.data ?? [];
  const configServers = parseConfig(config.data ?? '')?.mcpServers ?? {};
  const toolCount = servers.filter(s => s.enabled && s.connected).reduce((sum, s) => sum + s.tools.length, 0);

  return (
    <Stack gap="md">
      {status.error || error ? <ErrorCard message={error ?? status.error ?? ''} /> : null}
      <Group justify="space-between" align="center">
        <Text c="dimmed" size="sm">
          {status.loading && !status.data
            ? 'Connecting to MCP servers…'
            : `${servers.length} server${servers.length === 1 ? '' : 's'} · ${toolCount} tool${toolCount === 1 ? '' : 's'} available in Chat. Tools run on this computer and only admins can use them.`}
        </Text>
        <Group gap="xs">
          {canEdit ? <Button variant="default" size="xs" leftSection={<Bi name="pencil-square" />} onClick={() => setEditorOpen(v => !v)}>{editorOpen ? 'Close editor' : 'Edit configuration'}</Button> : null}
          <Button variant="light" size="xs" leftSection={<Bi name="arrow-repeat" />} loading={busy === '*'} onClick={() => (canEdit ? void reconnect(null) : void status.reload())}>
            {canEdit ? 'Reconnect all' : 'Refresh'}
          </Button>
        </Group>
      </Group>

      {canEdit ? (
        <Collapse in={editorOpen || (config.data !== null && !config.data.trim())}>
          <McpConfigEditor initial={config.data ?? ''} onSave={saveConfig} />
        </Collapse>
      ) : null}

      {servers.length === 0 && !status.loading ? (
        <EmptyState
          title="No MCP servers"
          description={canEdit ? 'Add servers with the configuration editor above.' : 'An admin can add MCP servers in the desktop app.'}
        />
      ) : null}

      {servers.map(server => {
        const cfg = configServers[server.name] ?? {};
        const target = typeof cfg.url === 'string'
          ? cfg.url
          : [cfg.command, ...(Array.isArray(cfg.args) ? cfg.args : [])].filter(Boolean).join(' ');
        const state = !server.enabled ? 'off' : server.connected ? 'ok' : 'fail';
        return (
          <Card key={server.name} withBorder className="mcpServerCard">
            <Group justify="space-between" wrap="nowrap" align="flex-start">
              <div className="mcpServerTitle">
                <Group gap="xs" wrap="nowrap">
                  <Bi name={state === 'off' ? 'pause-circle' : state === 'ok' ? 'check-circle-fill' : 'x-circle-fill'} className={`mcpState ${state}`} />
                  <Text fw={800}>{server.name}</Text>
                  <Badge size="xs" variant="light" color="gray">{server.transport}</Badge>
                  <Badge size="xs" variant="light" color={state === 'ok' ? 'green' : state === 'fail' ? 'red' : 'gray'}>
                    {state === 'off' ? 'Disabled' : state === 'ok' ? `${server.tools.length} tools` : 'Not connected'}
                  </Badge>
                </Group>
                {target ? <Text c="dimmed" size="xs" className="mono mcpTarget">{target}</Text> : null}
              </div>
              {canEdit ? (
                <Group gap="xs" wrap="nowrap">
                  {server.enabled ? (
                    <Button size="compact-xs" variant="subtle" loading={busy === server.name} onClick={() => void reconnect(server.name)}>Reconnect</Button>
                  ) : null}
                  <Switch
                    color="green"
                    checked={server.enabled}
                    disabled={busy !== null}
                    onChange={e => void setEnabled(server.name, e.currentTarget.checked)}
                    aria-label={`Enable ${server.name}`}
                  />
                </Group>
              ) : null}
            </Group>
            {server.error ? <pre className="mcpError">{server.error}</pre> : null}
            {server.tools.length > 0 ? (
              <div className="mcpToolList">
                {server.tools.map(tool => (
                  <div key={tool.name} className="mcpToolRow">
                    <Text size="sm" fw={700} className="mono">{tool.tool}</Text>
                    <Text size="xs" c="dimmed" className="mcpToolDesc">{tool.description || 'No description.'}</Text>
                  </div>
                ))}
              </div>
            ) : null}
          </Card>
        );
      })}
    </Stack>
  );
}

/** The raw Claude Desktop `mcpServers` JSON. */
function McpConfigEditor({ initial, onSave }: { initial: string; onSave: (text: string) => Promise<void> }) {
  const [text, setText] = useState(initial);
  const [dirty, setDirty] = useState(false);
  const [message, setMessage] = useState<{ ok: boolean; text: string } | null>(null);
  const [saving, setSaving] = useState(false);
  useEffect(() => { setText(initial); setDirty(false); }, [initial]);
  const save = async () => {
    setSaving(true);
    setMessage(null);
    try {
      await onSave(text);
      setDirty(false);
      setMessage({ ok: true, text: 'MCP servers saved.' });
    } catch (err) {
      setMessage({ ok: false, text: String(err) });
    } finally {
      setSaving(false);
    }
  };
  return (
    <Card withBorder className="settingsSection">
      <Text className="settingsSectionLabel">Configuration</Text>
      <Text c="dimmed" size="sm">
        Paste a Claude Desktop <code>mcpServers</code> block. <code>command</code>/<code>args</code>/<code>env</code> start a local server,
        <code> url</code>/<code>headers</code> connect to a remote one, and <code>"disabled": true</code> turns a server off.
      </Text>
      <Textarea
        className="mono mcpConfigInput"
        autosize
        minRows={6}
        maxRows={20}
        placeholder={MCP_EXAMPLE}
        value={text}
        onChange={e => { setText(e.currentTarget.value); setDirty(true); setMessage(null); }}
        spellCheck={false}
      />
      {message ? <Text size="sm" c={message.ok ? 'green' : 'red'} mt={6}>{message.text}</Text> : null}
      <Group justify="flex-end" mt="sm">
        <Button onClick={save} disabled={!dirty} loading={saving}>Save MCP servers</Button>
      </Group>
    </Card>
  );
}

// --- Skills -------------------------------------------------------------------------------

function SkillsPanel({ currentUser }: { currentUser: UserAccount }) {
  const canEdit = currentUser.role === 'admin' && !isWeb;
  const skills = useAsyncData<SkillRecord[]>(() => invoke('list_skills'), []);
  const [editing, setEditing] = useState<{ id: number | null; content: string } | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [toDelete, setToDelete] = useState<SkillRecord | null>(null);
  const [open, setOpen] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);

  const save = async () => {
    if (!editing) return;
    setSaving(true);
    setSaveError(null);
    try {
      await invoke('save_skill', { id: editing.id, content: editing.content, requesterRole: currentUser.role });
      setEditing(null);
      await skills.reload();
    } catch (err) {
      setSaveError(String(err));
    } finally {
      setSaving(false);
    }
  };
  const remove = async () => {
    if (!toDelete) return;
    try {
      await invoke('delete_skill', { id: toDelete.id, requesterRole: currentUser.role });
      setToDelete(null);
      await skills.reload();
    } catch (err) {
      setError(String(err));
    }
  };

  const list = skills.data ?? [];
  return (
    <Stack gap="md">
      {skills.error || error ? <ErrorCard message={error ?? skills.error ?? ''} /> : null}
      <Group justify="space-between" align="center">
        <Text c="dimmed" size="sm">
          Skills are instruction packs in Claude's <code>SKILL.md</code> format. Turn them on in Chat with the <b>Skills</b> button; they are added to the system prompt.
        </Text>
        {canEdit ? (
          <Button size="xs" leftSection={<Bi name="plus-lg" />} onClick={() => { setSaveError(null); setEditing({ id: null, content: SKILL_TEMPLATE }); }}>New skill</Button>
        ) : null}
      </Group>
      {list.length === 0 && !skills.loading ? (
        <EmptyState title="No skills yet" description={canEdit ? 'Create one with "New skill", or paste an existing SKILL.md.' : 'An admin can add skills in the desktop app.'} />
      ) : null}
      {list.map(skill => (
        <Card key={skill.id} withBorder className="skillCard">
          <Group justify="space-between" wrap="nowrap" align="flex-start">
            <button type="button" className="skillHeader" onClick={() => setOpen(open === skill.id ? null : skill.id)}>
              <Group gap="xs" wrap="nowrap">
                <Bi name={open === skill.id ? 'chevron-down' : 'chevron-right'} />
                <Text fw={800} className="mono">{skill.name}</Text>
              </Group>
              <Text c="dimmed" size="sm" className="skillDesc">{skill.description}</Text>
            </button>
            {canEdit ? (
              <Group gap={4} wrap="nowrap">
                <Button size="compact-xs" variant="subtle" onClick={() => { setSaveError(null); setEditing({ id: skill.id, content: skill.content }); }}>Edit</Button>
                <Button size="compact-xs" variant="subtle" color="red" onClick={() => setToDelete(skill)}>Delete</Button>
              </Group>
            ) : null}
          </Group>
          <Collapse in={open === skill.id}>
            <div className="skillBody"><MarkdownView content={skill.instructions} /></div>
          </Collapse>
        </Card>
      ))}

      <Modal opened={editing !== null} onClose={() => setEditing(null)} title={editing?.id ? 'Edit skill' : 'New skill'} size="xl">
        <Stack gap="sm">
          <Text c="dimmed" size="sm">Front matter needs <code>name</code> and <code>description</code>; everything after it is the instructions.</Text>
          <Textarea
            className="mono mcpConfigInput"
            autosize
            minRows={14}
            maxRows={28}
            value={editing?.content ?? ''}
            onChange={e => { const content = e.currentTarget.value; setEditing(prev => (prev ? { ...prev, content } : prev)); }}
            spellCheck={false}
          />
          {saveError ? <Text c="red" size="sm">{saveError}</Text> : null}
          <Group justify="flex-end">
            <Button variant="default" onClick={() => setEditing(null)}>Cancel</Button>
            <Button onClick={save} loading={saving}>Save skill</Button>
          </Group>
        </Stack>
      </Modal>
      <Modal opened={toDelete !== null} onClose={() => setToDelete(null)} title="Delete skill?" size="sm">
        <Stack gap="sm">
          <Text size="sm">Delete <b>{toDelete?.name}</b>? Chats that use it will stop including it.</Text>
          <Group justify="flex-end">
            <Button variant="default" onClick={() => setToDelete(null)}>Cancel</Button>
            <Button color="red" onClick={remove}>Delete</Button>
          </Group>
        </Stack>
      </Modal>
    </Stack>
  );
}
