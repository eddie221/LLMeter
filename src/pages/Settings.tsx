import { invoke } from '../lib/backend';
import {
  ActionIcon,
  Button,
  Card,
  Group,
  NumberInput,
  SimpleGrid,
  Stack,
  Switch,
  Text,
  Textarea,
  TextInput,
  Tooltip,
} from '@mantine/core';
import { useEffect, useState } from 'react';

import type { AppStorageDirs, McpServerStatus, ServerStatus, SettingsRecord, UserAccount } from '../types';
import { Bi } from '../components/Bi';
import { ErrorCard, Header } from '../components/common';
import { useAsyncData } from '../hooks/useAsyncData';

/** Opens a path in the system file manager. For file paths, opens the parent folder. */
function openInFinder(path: string) {
  if (!path) return;
  // If the path looks like a file (has an extension after the last separator), open parent dir.
  const lastSep = Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\'));
  const lastName = path.slice(lastSep + 1);
  const isFile = lastName.includes('.');
  const target = isFile ? path.slice(0, lastSep) || path : path;
  void invoke('open_external_url', { url: `file://${target}` });
}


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

/**
 * MCP servers whose tools local models can call from Chat. Uses the same JSON as Claude
 * Desktop's `mcpServers`, so an existing configuration can be pasted in.
 */
function McpServersCard({ currentUser }: { currentUser: UserAccount }) {
  const config = useAsyncData<string>(() => invoke('get_mcp_config', { requesterRole: currentUser.role }), [currentUser.role]);
  const [text, setText] = useState('');
  const [dirty, setDirty] = useState(false);
  const [message, setMessage] = useState<{ ok: boolean; text: string } | null>(null);
  const [status, setStatus] = useState<McpServerStatus[] | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => { if (config.data !== null) { setText(config.data); setDirty(false); } }, [config.data]);

  const check = async () => {
    setBusy(true);
    try {
      setStatus(await invoke<McpServerStatus[]>('mcp_status', { requesterRole: currentUser.role }));
    } catch (err) {
      setMessage({ ok: false, text: String(err) });
    } finally {
      setBusy(false);
    }
  };
  const save = async () => {
    setMessage(null);
    try {
      const saved = await invoke<string>('save_mcp_config', { config: text, requesterRole: currentUser.role });
      setText(saved);
      setDirty(false);
      setMessage({ ok: true, text: 'MCP servers saved.' });
      await check();
    } catch (err) {
      setMessage({ ok: false, text: String(err) });
    }
  };

  return (
    <Card withBorder className="settingsSection">
      <Text className="settingsSectionLabel">MCP servers</Text>
      <Text c="dimmed" size="sm">
        Tools from these Model Context Protocol servers can be used by local models in Chat (turn on <b>Tools</b> in the message box).
        Paste a Claude Desktop <code>mcpServers</code> block: <code>command</code>/<code>args</code>/<code>env</code> start a local server,
        <code> url</code>/<code>headers</code> connect to a remote one, and <code>"disabled": true</code> turns a server off.
        Servers run on this computer with your permissions, and only admins can use their tools.
      </Text>
      <Textarea
        className="mono mcpConfigInput"
        autosize
        minRows={6}
        maxRows={20}
        placeholder={MCP_EXAMPLE}
        value={text}
        onChange={(e) => { setText(e.currentTarget.value); setDirty(true); setMessage(null); }}
        spellCheck={false}
      />
      {message ? <Text size="sm" c={message.ok ? 'green' : 'red'} className="mcpMessage">{message.text}</Text> : null}
      {status ? (
        <Stack gap={6} className="mcpStatusList">
          {status.length === 0 ? <Text c="dimmed" size="sm">No MCP servers configured.</Text> : null}
          {status.map(server => (
            <div key={server.name} className="mcpStatusRow">
              <Group gap="xs" wrap="nowrap">
                <Bi name={!server.enabled ? 'pause-circle' : server.connected ? 'check-circle-fill' : 'x-circle-fill'} className={!server.enabled ? 'mcpOff' : server.connected ? 'mcpOk' : 'mcpFail'} />
                <Text fw={700} size="sm">{server.name}</Text>
                <Text c="dimmed" size="xs">{server.transport}{!server.enabled ? ' · disabled' : server.connected ? ` · ${server.tools.length} tools` : ''}</Text>
              </Group>
              {server.error ? <pre className="mcpError">{server.error}</pre> : null}
              {server.tools.length > 0 ? (
                <Text c="dimmed" size="xs" className="mcpToolNames">{server.tools.map(tool => tool.tool).join(', ')}</Text>
              ) : null}
            </div>
          ))}
        </Stack>
      ) : null}
      <Group justify="space-between" mt="sm">
        <Button variant="light" onClick={check} loading={busy} disabled={dirty}>Test connections</Button>
        <Button onClick={save} disabled={!dirty}>Save MCP servers</Button>
      </Group>
    </Card>
  );
}

export function SettingsPanel({ currentUser, onSaved }: { currentUser: UserAccount; onSaved?: () => void | Promise<void> }) {
  const { data, error, reload } = useAsyncData<SettingsRecord>(() => invoke('get_settings', { requesterRole: currentUser.role }), [currentUser.role]);
  const serverStatus = useAsyncData<ServerStatus>(() => invoke('get_public_server_status'), []);
  const [settings, setSettings] = useState<SettingsRecord | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const [needsRestart, setNeedsRestart] = useState(false);
  useEffect(() => { if (data) setSettings(data); }, [data]);
  const updateSettings = (next: SettingsRecord) => { setSettings(next); setSaved(false); };
  const save = async () => {
    if (!settings) return;
    setSaveError(null);
    setSaved(false);
    const prevHost = data?.host;
    const prevPort = data?.port;
    try {
      const savedSettings = await invoke<SettingsRecord>('save_settings', { input: settings, requesterRole: currentUser.role });
      setSettings(savedSettings);
      setSaved(true);
      const addressChanged = savedSettings.host !== prevHost || savedSettings.port !== prevPort;
      const isRunning = serverStatus.data?.state === 'running';
      setNeedsRestart(addressChanged && isRunning);
      await reload();
      await onSaved?.();
    } catch (err) {
      setSaveError(String(err));
    }
  };
  return (
    <Stack className="settingsPanel">
      {error || saveError ? <ErrorCard message={error ?? saveError ?? ''} /> : null}
      {saved ? <Card withBorder className="settingsSaved"><Text c="green" size="sm">Settings saved.</Text></Card> : null}
      {needsRestart ? (
        <Card withBorder className="noticeCard info">
          <Text size="sm">Server address changed — restart the server for the new address to take effect.</Text>
        </Card>
      ) : null}
      {settings ? (
        <Stack gap="md">
          <Card withBorder className="settingsSection">
            <Text className="settingsSectionLabel">Network</Text>
            <SimpleGrid cols={{ base: 1, sm: 2 }}>
              <TextInput label="Host" value={settings.host} onChange={(e) => updateSettings({ ...settings, host: e.currentTarget.value })} />
              <NumberInput label="Port" min={1} max={65535} value={settings.port} onChange={(value) => updateSettings({ ...settings, port: Number(value) })} />
            </SimpleGrid>
            <Switch className="settingsSwitchAfterInputs" color="green" label="Allow non-localhost bind" checked={settings.allow_non_localhost} onChange={(e) => updateSettings({ ...settings, allow_non_localhost: e.currentTarget.checked })} />
          </Card>

          <Card withBorder className="settingsSection">
            <Text className="settingsSectionLabel">Access</Text>
            <Switch color="green" label="Require API key for /v1/ endpoints" description={settings.require_api_key ? 'Clients must send a valid Bearer token. Disable for open access.' : 'Open access - no API key required. Enable to restrict access.'} checked={settings.require_api_key} onChange={(e) => updateSettings({ ...settings, require_api_key: e.currentTarget.checked })} />
          </Card>

          <Card withBorder className="settingsSection">
            <Text className="settingsSectionLabel">Runtime</Text>
            <TextInput
              label="llama-server path"
              placeholder="Leave blank to use bundled or system llama-server"
              value={settings.llama_cpp_path ?? ''}
              onChange={(e) => updateSettings({ ...settings, llama_cpp_path: e.currentTarget.value.trim() || null })}
            />
            <NumberInput
              label="Concurrent requests per model"
              description="llama.cpp models process this many requests at once; extra requests wait in order. Higher values use more compute at once. MLX models always run one at a time. Applies the next time a model is loaded."
              min={1}
              max={16}
              value={settings.max_concurrency ?? 1}
              onChange={(value) => updateSettings({ ...settings, max_concurrency: Math.min(16, Math.max(1, Number(value) || 1)) })}
            />
            <TextInput
              label="MLX Python path"
              description="Optional override. On Apple Silicon, the app creates a private venv and installs mlx-lm automatically at startup."
              placeholder="Leave blank to use the app-managed MLX venv"
              value={settings.mlx_python_path ?? ''}
              onChange={(e) => updateSettings({ ...settings, mlx_python_path: e.currentTarget.value.trim() || null })}
            />
            <TextInput
              label="HF→GGUF convert script path"
              placeholder="Optional — path to llama.cpp's convert_hf_to_gguf.py"
              value={settings.hf_convert_script_path ?? ''}
              onChange={(e) => updateSettings({ ...settings, hf_convert_script_path: e.currentTarget.value.trim() || null })}
            />
          </Card>
          <Group justify="space-between" className="settingsActions">
            <Button variant="light" onClick={reload}>Refresh</Button>
            <Button onClick={save}>Save settings</Button>
          </Group>
          <McpServersCard currentUser={currentUser} />
        </Stack>
      ) : <Text c="dimmed">Loading settings...</Text>}
    </Stack>
  );
}

export function ApplicationSettingsPage({ currentUser }: { currentUser: UserAccount }) {
  const { data, error, reload } = useAsyncData<AppStorageDirs>(
    () => invoke('get_app_storage_dirs', { requesterRole: currentUser.role }),
    [currentUser.role],
    currentUser.role === 'admin',
  );
  const [copied, setCopied] = useState<string | null>(null);
  const copyPath = async (label: string, value: string) => {
    await navigator.clipboard.writeText(value);
    setCopied(label);
    window.setTimeout(() => setCopied(null), 1600);
  };
  const rows = data ? [
    { label: 'Model folder', value: data.model_store_dir, description: 'Imported GGUF files are copied here.' },
    { label: 'Hugging Face cache', value: data.hf_cache_dir, description: 'Original Hugging Face model files are staged here before GGUF conversion.' },
    { label: 'Session folder', value: data.session_store_dir, description: 'Chat groups are stored here as user_<unique-id>/group subfolders with one JSON file per session.' },
    { label: 'Database', value: data.database_path, description: 'SQLite database for users, API keys, models, logs, and server settings.' },
    { label: 'Application data', value: data.app_data_dir, description: 'Root folder managed by the desktop application.' },
  ] : [];

  return (
    <Stack>
      <Header title="Settings" subtitle="Application storage locations" onRefresh={reload} />
      {error ? <ErrorCard message={error} /> : null}
      {copied ? <Card withBorder className="settingsSaved"><Text c="green" size="sm">{copied} copied.</Text></Card> : null}
      <Card withBorder className="appSettingsCard">
        <Stack gap="md">
          <div>
            <Text className="settingsSectionLabel">Storage</Text>
            <Text c="dimmed" size="sm">These paths are created inside the Tauri app-data directory. Changing them safely will require a migration step, so this page currently shows the active locations.</Text>
          </div>
          {data ? rows.map(row => (
            <div key={row.label} className="storagePathRow">
              <div className="storagePathText">
                <Text fw={800} size="sm">{row.label}</Text>
                <Text c="dimmed" size="xs">{row.description}</Text>
              </div>
              <Group gap="xs" wrap="nowrap" className="storagePathValue">
                <TextInput readOnly value={row.value} className="mono" />
                <Tooltip label="Copy path" withArrow>
                  <ActionIcon variant="light" size="lg" onClick={() => copyPath(row.label, row.value)}>
                    <Bi name={copied === row.label ? 'check-lg' : 'clipboard'} />
                  </ActionIcon>
                </Tooltip>
                <Tooltip label="Reveal in Finder" withArrow>
                  <ActionIcon variant="default" size="lg" onClick={() => openInFinder(row.value)}>
                    <Bi name="folder2-open" />
                  </ActionIcon>
                </Tooltip>
              </Group>
            </div>
          )) : <Text c="dimmed">Loading storage settings...</Text>}
        </Stack>
      </Card>
    </Stack>
  );
}
