import { invoke } from '../lib/backend';
import {
  Accordion,
  ActionIcon,
  Badge,
  Card,
  Code,
  Group,
  Stack,
  Text,
  Tooltip,
} from '@mantine/core';
import { useState } from 'react';

import { Bi } from '../components/Bi';
import { Header } from '../components/common';
import { useAsyncData } from '../hooks/useAsyncData';

type CliOption = { flag: string; description: string; required?: boolean };
type CliCommand = {
  syntax: string;
  description: string;
  options?: CliOption[];
  example: string;
};
type CliGroup = {
  id: string;
  label: string;
  description: string;
  commands: CliCommand[];
};

const CLI_GROUPS: CliGroup[] = [
  {
    id: 'server',
    label: 'Server',
    description: 'Start, stop, and inspect the background HTTP API server.',
    commands: [
      {
        syntax: 'llmeter server start',
        description: 'Start the HTTP API server as a background process.',
        options: [
          { flag: '--host <ip>', description: 'Bind address (default: 127.0.0.1)' },
          { flag: '--port <n>', description: 'Port number (default: from saved settings)' },
          { flag: '--allow-remote', description: 'Allow non-localhost bind addresses' },
        ],
        example: 'llmeter -u admin -p secret server start --port 8080 --allow-remote',
      },
      {
        syntax: 'llmeter server stop',
        description: 'Send SIGTERM to the running server process.',
        example: 'llmeter -u admin -p secret server stop',
      },
      {
        syntax: 'llmeter server status',
        description: 'Show whether the server is running, its PID, and its address.',
        example: 'llmeter -u admin -p secret server status',
      },
    ],
  },
  {
    id: 'user',
    label: 'User',
    description: 'Create, list, and delete user accounts.',
    commands: [
      {
        syntax: 'llmeter user list',
        description: 'Print all user accounts with their ID, username, role, and enabled status.',
        example: 'llmeter -u admin -p secret user list',
      },
      {
        syntax: 'llmeter user usage',
        description: 'Show the tokens and cost of every user, or of one, today and this month, with their limits.',
        example: 'llmeter -u admin -p secret user usage alice',
      },
      {
        syntax: 'llmeter user create',
        description: 'Create a new user account.',
        options: [
          { flag: '--new-username <u>', description: 'Username for the new account', required: true },
          { flag: '--new-password <p>', description: 'Password for the new account', required: true },
          { flag: '--display-name <n>', description: 'Display name (defaults to username)' },
          { flag: '--role <r>', description: 'Role: user | admin (default: user)' },
        ],
        example: 'llmeter -u admin -p secret user create --new-username alice --new-password "S3cur3!" --role user',
      },
      {
        syntax: 'llmeter user delete',
        description: 'Permanently delete a user account by ID.',
        options: [
          { flag: '--id <id>', description: 'ID of the user to delete', required: true },
        ],
        example: 'llmeter -u admin -p secret user delete --id 3',
      },
      {
        syntax: 'llmeter user update',
        description: 'Change a user. Only the options given change.',
        options: [
          { flag: '<username>', description: 'Username of the account to change', required: true },
          { flag: '--new-username <u>', description: 'New username' },
          { flag: '--display-name <n>', description: 'New display name' },
          { flag: '--role <r>', description: 'Role: user | admin' },
          { flag: '--enabled <yes|no>', description: 'Whether the user can sign in' },
          { flag: '--new-password <p>', description: 'New password' },
        ],
        example: 'llmeter -u admin -p secret user update alice --enabled no',
      },
      {
        syntax: 'llmeter user events',
        description: 'List password resets and other sign-in events.',
        example: 'llmeter -u admin -p secret user events',
      },
      {
        syntax: 'llmeter user recovery-codes',
        description: 'Show how many recovery codes of the account you sign in with are left.',
        options: [
          { flag: '--generate', description: 'Print new codes. The old ones stop working' },
        ],
        example: 'llmeter -u admin -p secret user recovery-codes --generate',
      },
    ],
  },
  {
    id: 'model',
    label: 'Model',
    description: 'Import, list, load, unload, and delete models.',
    commands: [
      {
        syntax: 'llmeter model list',
        description: 'List all imported models with their ID, name, format, status, and thinking options.',
        options: [
          { flag: '--detail', description: 'Show size, path, max context length, model type, thinking options, and HF repo for each model' },
        ],
        example: 'llmeter -u admin -p secret model list --detail',
      },
      {
        syntax: 'llmeter model import',
        description: 'Import a GGUF model file into the model store.',
        options: [
          { flag: '--path <p>', description: 'Absolute path to the .gguf file', required: true },
        ],
        example: 'llmeter -u admin -p secret model import --path /models/mistral-7b.gguf',
      },
      {
        syntax: 'llmeter model download <owner/repo>...',
        description: 'Add Hugging Face models to the download queue of the running server. They download one after another; a model that is queued or downloaded already is refused.',
        options: [
          { flag: '--file <version>', description: 'Version to download, e.g. Q4_K_M, when a repo has several' },
          { flag: '--no-mmproj', description: 'Leave out the vision projector' },
        ],
        example: 'llmeter -u admin -p secret model download unsloth/gemma-3-1b-it-GGUF --file Q4_K_M',
      },
      {
        syntax: 'llmeter model downloads',
        description: 'Show the download queue with progress and errors.',
        example: 'llmeter -u admin -p secret model downloads',
      },
      {
        syntax: 'llmeter model cancel-download',
        description: 'Stop a running download, or take a waiting one out of the queue.',
        options: [
          { flag: '--id <id>', description: 'ID from model downloads', required: true },
        ],
        example: 'llmeter -u admin -p secret model cancel-download --id 2',
      },
      {
        syntax: 'llmeter model delete',
        description: 'Delete a model and the files LLMeter downloaded or copied for it, including its cache. Files you imported from another folder stay. This cannot be undone.',
        options: [
          { flag: '--id <id>', description: 'ID of the model to delete', required: true },
        ],
        example: 'llmeter -u admin -p secret model delete --id 2',
      },
      {
        syntax: 'llmeter model load',
        description: 'Load a model into the running server. Requires the server to be started. All sampling settings are optional; omitting them uses the saved defaults.',
        options: [
          { flag: '--name <n>', description: 'Model name (use instead of --id)' },
          { flag: '--id <id>', description: 'Model ID' },
          { flag: '--ctx <n>', description: 'Context window size in tokens (GGUF and MLX)' },
          { flag: '--threads <n>', description: 'CPU threads to use for inference' },
          { flag: '--temperature <f>', description: 'Sampling temperature (e.g. 0.8)' },
          { flag: '--top-p <f>', description: 'Top-p nucleus sampling (e.g. 0.95)' },
          { flag: '--top-k <n>', description: 'Top-k sampling (e.g. 40)' },
          { flag: '--min-p <f>', description: 'Min-p sampling (e.g. 0.05)' },
          { flag: '--repeat-penalty <f>', description: 'Repetition penalty (e.g. 1.1)' },
          { flag: '--presence-penalty <f>', description: 'Presence penalty (e.g. 0.0)' },
          { flag: '--max-tokens <n>', description: 'Maximum response tokens (enables length limit)' },
          { flag: '--compact <percent>', description: 'Summarize older messages when a chat fills this much of the context (30-90, default 80, 0 = off)' },
          { flag: '--context-overflow <s>', description: 'Accepted for old scripts; has no effect. Use --compact' },
          { flag: '--stop <s>', description: 'Comma-separated stop strings (e.g. --stop "</s>,<|end|>")' },
          { flag: '--embeddings', description: 'Enable embeddings mode — exposes /v1/embeddings for this model' },
          { flag: '--pooling <s>', description: 'Embedding pooling strategy: none | mean | cls | last | rank' },
          { flag: '--lifetime <n>', description: 'Auto-eject after <n> minutes of inactivity' },
          { flag: '--reasoning-effort <s>', description: 'Default thinking effort: none | minimal | low | medium | high | xhigh | max' },
        ],
        example: 'llmeter -u admin -p secret model load --name mistral-7b --ctx 4096 --threads 8 --temperature 0.7 --top-p 0.95 --repeat-penalty 1.1 --lifetime 30',
      },
      {
        syntax: 'llmeter model unload',
        description: 'Unload a named model from the server, or all models if --name is omitted.',
        options: [
          { flag: '--name <n>', description: 'Name of the model to unload (omit to unload all)' },
        ],
        example: 'llmeter -u admin -p secret model unload --name mistral-7b',
      },
      {
        syntax: 'llmeter model status',
        description: 'Show currently loaded models with their port and context length.',
        options: [
          { flag: '--detail', description: 'Show full inference settings for each loaded model (temperature, sampling, stop strings, lifetime, etc.)' },
        ],
        example: 'llmeter -u admin -p secret model status --detail',
      },
      {
        syntax: 'llmeter model scan',
        description: 'Find models that were copied into the model folder.',
        example: 'llmeter -u admin -p secret model scan',
      },
      {
        syntax: 'llmeter model set-mmproj',
        description: 'Set the vision projector of a model.',
        options: [
          { flag: '--name <n>', description: 'Model name (use instead of --id)' },
          { flag: '--id <id>', description: 'Model ID' },
          { flag: '--path <p>', description: 'Path to the mmproj .gguf file, or none to remove it', required: true },
        ],
        example: 'llmeter -u admin -p secret model set-mmproj --id 2 --path /models/mmproj-f16.gguf',
      },
      {
        syntax: 'llmeter model refresh-type',
        description: 'Read the type of a model from Hugging Face again.',
        options: [
          { flag: '--name <n>', description: 'Model name (use instead of --id)' },
          { flag: '--id <id>', description: 'Model ID' },
        ],
        example: 'llmeter -u admin -p secret model refresh-type --id 2',
      },
      {
        syntax: 'llmeter model logs',
        description: 'Show the runtime logs of the running server.',
        options: [
          { flag: '--clear', description: 'Clear the logs instead' },
        ],
        example: 'llmeter -u admin -p secret model logs',
      },
    ],
  },
  {
    id: 'key',
    label: 'API Key',
    description: 'Create, list, and revoke API keys for accessing the HTTP server.',
    commands: [
      {
        syntax: 'llmeter key list',
        description: 'List API keys, optionally filtered to a specific user.',
        options: [
          { flag: '--user-id <id>', description: 'Filter keys by user ID' },
          { flag: '--user <name>', description: 'Filter keys by username (case-insensitive, use instead of --user-id)' },
        ],
        example: 'llmeter -u admin -p secret key list --user alice',
      },
      {
        syntax: 'llmeter key create',
        description: 'Create a new API key for a user. The secret is shown once.',
        options: [
          { flag: '--user-id <id>', description: 'Target user ID', required: true },
          { flag: '--label <l>', description: 'Descriptive label for the key', required: true },
        ],
        example: 'llmeter -u admin -p secret key create --user-id 2 --label "CI pipeline"',
      },
      {
        syntax: 'llmeter key delete',
        description: 'Revoke and delete an API key by ID.',
        options: [
          { flag: '--id <id>', description: 'ID of the API key to delete', required: true },
        ],
        example: 'llmeter -u admin -p secret key delete --id 5',
      },
    ],
  },
  {
    id: 'activity',
    label: 'Queue, usage & logs',
    description: 'See what runs now and what was used.',
    commands: [
      {
        syntax: 'llmeter queue list',
        description: 'List the requests that run or wait now, of all users. Requires the server to be started.',
        example: 'llmeter -u admin -p secret queue list',
      },
      {
        syntax: 'llmeter usage show',
        description: 'Show requests, tokens and cost, in total and per model.',
        options: [
          { flag: '--days <n>', description: 'Only the last <n> days (default: all time)' },
          { flag: '--user <name>', description: 'Only this user' },
          { flag: '--model <name>', description: 'Only this model' },
        ],
        example: 'llmeter -u admin -p secret usage show --days 30 --user alice',
      },
      {
        syntax: 'llmeter log list',
        description: 'List the latest requests.',
        options: [
          { flag: '--search <text>', description: 'Search input, output, model, endpoint, API key and user' },
          { flag: '--limit <n>', description: 'How many to show (default 20, at most 500)' },
          { flag: '--detail', description: 'Show the whole input and output' },
        ],
        example: 'llmeter -u admin -p secret log list --search mistral --limit 50',
      },
    ],
  },
  {
    id: 'limit',
    label: 'Limits & prices',
    description: 'Set how much users and API keys may use, and what models cost.',
    commands: [
      {
        syntax: 'llmeter limit list',
        description: 'List the usage limits and how much of them is used.',
        example: 'llmeter -u admin -p secret limit list',
      },
      {
        syntax: 'llmeter limit set',
        description: 'Set the limits of one target. Options that are left out keep their value, none removes a limit, and 0 frees one user from the limit for every user.',
        options: [
          { flag: '<username>', description: 'The user to limit. Or use one of the next three' },
          { flag: '--every-user', description: 'The default for every user' },
          { flag: '--anonymous', description: 'Requests without an API key' },
          { flag: '--key <id>', description: 'One API key' },
          { flag: '--requests-per-minute <n>', description: 'Requests per minute' },
          { flag: '--tokens-per-day <n>', description: 'Tokens per day' },
          { flag: '--tokens-per-month <n>', description: 'Tokens per month' },
          { flag: '--cost-per-day <f>', description: 'US dollars per day' },
          { flag: '--cost-per-month <f>', description: 'US dollars per month' },
        ],
        example: 'llmeter -u admin -p secret limit set alice --tokens-per-day 200000 --cost-per-month 20',
      },
      {
        syntax: 'llmeter price list',
        description: 'List the model prices in US dollars per million tokens.',
        example: 'llmeter -u admin -p secret price list',
      },
      {
        syntax: 'llmeter price set',
        description: 'Set the price of a model.',
        options: [
          { flag: '<model>', description: 'Model name', required: true },
          { flag: '--input <f>', description: 'US dollars per million input tokens', required: true },
          { flag: '--output <f>', description: 'US dollars per million output tokens', required: true },
        ],
        example: 'llmeter -u admin -p secret price set mistral-7b --input 0.2 --output 0.6',
      },
      {
        syntax: 'llmeter price clear',
        description: 'Remove the price of a model.',
        options: [
          { flag: '<model>', description: 'Model name', required: true },
        ],
        example: 'llmeter -u admin -p secret price clear mistral-7b',
      },
    ],
  },
  {
    id: 'settings',
    label: 'Settings',
    description: 'Read and change the settings.',
    commands: [
      {
        syntax: 'llmeter settings show',
        description: 'Show all settings, the default sampling values and where the files are.',
        example: 'llmeter -u admin -p secret settings show',
      },
      {
        syntax: 'llmeter settings set',
        description: 'Change settings. Options that are left out keep their value; none clears one.',
        options: [
          { flag: '--host <ip>', description: 'Bind address. Other than localhost needs --allow-remote yes' },
          { flag: '--port <n>', description: 'Port number' },
          { flag: '--allow-remote <yes|no>', description: 'Allow connections from other computers' },
          { flag: '--require-api-key <yes|no>', description: 'Refuse requests without an API key' },
          { flag: '--default-model <n>', description: 'Default model' },
          { flag: '--max-concurrency <n>', description: 'Requests a model answers at once (1-16)' },
          { flag: '--max-queue-length <n>', description: 'Requests that may wait per model (0 = no limit)' },
          { flag: '--queue-timeout <n>', description: 'Seconds a request may wait (0 = forever)' },
          { flag: '--llama-server-path <p>', description: 'Use this llama-server' },
          { flag: '--mlx-python-path <p>', description: 'Use this Python for MLX' },
          { flag: '--convert-script-path <p>', description: 'Path to convert_hf_to_gguf.py' },
          { flag: '--temperature, --top-p, ...', description: 'Default sampling values, with the names of model load. An empty --reasoning-effort clears it' },
        ],
        example: 'llmeter -u admin -p secret settings set --port 8080 --require-api-key yes --temperature 0.7',
      },
    ],
  },
  {
    id: 'skill',
    label: 'Skills',
    description: 'Manage the skills that Chat can use.',
    commands: [
      {
        syntax: 'llmeter skill list',
        description: 'List the skills.',
        example: 'llmeter -u admin -p secret skill list',
      },
      {
        syntax: 'llmeter skill show',
        description: 'Print the SKILL.md of a skill.',
        options: [
          { flag: '--id <id>', description: 'Skill ID', required: true },
        ],
        example: 'llmeter -u admin -p secret skill show --id 1',
      },
      {
        syntax: 'llmeter skill add',
        description: 'Add a skill from a file.',
        options: [
          { flag: '<file>', description: 'Path to a SKILL.md file', required: true },
        ],
        example: 'llmeter -u admin -p secret skill add ./SKILL.md',
      },
      {
        syntax: 'llmeter skill update',
        description: 'Replace a skill with a file.',
        options: [
          { flag: '<file>', description: 'Path to a SKILL.md file', required: true },
          { flag: '--id <id>', description: 'Skill ID', required: true },
        ],
        example: 'llmeter -u admin -p secret skill update ./SKILL.md --id 1',
      },
      {
        syntax: 'llmeter skill delete',
        description: 'Delete a skill.',
        options: [
          { flag: '--id <id>', description: 'Skill ID', required: true },
        ],
        example: 'llmeter -u admin -p secret skill delete --id 1',
      },
    ],
  },
  {
    id: 'backup',
    label: 'Backup',
    description: 'Save and restore accounts, keys, usage, logs, settings and chats.',
    commands: [
      {
        syntax: 'llmeter backup create',
        description: 'Save a backup. Works while the server runs.',
        options: [
          { flag: '<folder>', description: 'Where to save it (default: backups, next to the database)' },
        ],
        example: 'llmeter -u admin -p secret backup create',
      },
      {
        syntax: 'llmeter backup list',
        description: 'List the backups in a folder.',
        options: [
          { flag: '<folder>', description: 'Folder to look in (default: backups, next to the database)' },
        ],
        example: 'llmeter -u admin -p secret backup list',
      },
      {
        syntax: 'llmeter backup restore',
        description: 'Replace all data with a backup. Quit the app and stop the server first.',
        options: [
          { flag: '<file>', description: 'The backup file', required: true },
        ],
        example: 'llmeter -u admin -p secret backup restore ./llmeter.llmeter-backup',
      },
    ],
  },
];

const GLOBAL_OPTIONS: CliOption[] = [
  { flag: '-u, --username <name>', description: 'Admin username (or set LLMETER_USERNAME env var)' },
  { flag: '-p, --password <pass>', description: 'Admin password (or set LLMETER_PASSWORD env var)' },
  { flag: '--db <path>', description: 'Override the database path (or set LLMETER_DB env var)' },
  { flag: '-V, --version', description: 'Print the llmeter version and exit' },
  { flag: '-h, --help', description: 'Print help and exit' },
];

function OptionRow({ opt }: { opt: CliOption }) {
  return (
    <Group gap="xs" align="flex-start" wrap="nowrap" className="cliOptionRow">
      <Code className="cliFlag">{opt.flag}</Code>
      <Text size="sm" c="dimmed" style={{ flex: 1 }}>{opt.description}</Text>
      {opt.required && <Badge size="xs" color="red" variant="light">required</Badge>}
    </Group>
  );
}

function CommandCard({ cmd }: { cmd: CliCommand }) {
  return (
    <Card withBorder className="cliCommandCard">
      <Stack gap="xs">
        <Code block className="cliSyntax">{cmd.syntax}</Code>
        <Text size="sm">{cmd.description}</Text>
        {cmd.options && cmd.options.length > 0 && (
          <Stack gap={4}>
            <Text size="xs" fw={600} c="dimmed" tt="uppercase">Options</Text>
            {cmd.options.map((opt) => <OptionRow key={opt.flag} opt={opt} />)}
          </Stack>
        )}
        <Stack gap={4}>
          <Text size="xs" fw={600} c="dimmed" tt="uppercase">Example</Text>
          <Code block className="cliExample">{cmd.example}</Code>
        </Stack>
      </Stack>
    </Card>
  );
}

function BinaryPathCard() {
  const { data: binaryPath } = useAsyncData<string | null>(() => invoke('get_cli_binary_path'), []);
  const [copied, setCopied] = useState(false);
  const copy = async (text: string) => {
    await navigator.clipboard.writeText(text);
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1600);
  };
  return (
    <Card withBorder className="noticeCard info">
      <Stack gap="xs">
        <Text fw={600} size="sm">Running the CLI</Text>
        {binaryPath === null ? (
          <Text size="sm" c="dimmed">
            Binary path is not available in development mode. In a production build the full path to the LLMeter binary will appear here.
          </Text>
        ) : (
          <>
            <Text size="sm" c="dimmed">
              The CLI is built into the LLMeter binary. The app binary is not on your PATH by default.
              Use the full path below, or create a shell alias so you can run it as <Code>llmeter</Code>.
            </Text>
            <Group gap="xs" wrap="nowrap">
              <Code style={{ flex: 1, wordBreak: 'break-all' }}>{binaryPath}</Code>
              <Tooltip label={copied ? 'Copied!' : 'Copy path'} withArrow>
                <ActionIcon variant="light" size="lg" aria-label="Copy path" onClick={() => copy(binaryPath)}>
                  <Bi name={copied ? 'check-lg' : 'clipboard'} />
                </ActionIcon>
              </Tooltip>
            </Group>
            <Text size="xs" c="dimmed">
              Example alias — add to <Code>~/.zshrc</Code> or <Code>~/.bashrc</Code>:{' '}
              <Code>{`alias llmeter='${binaryPath}'`}</Code>
            </Text>
          </>
        )}
      </Stack>
    </Card>
  );
}

export function CliPage() {
  return (
    <Stack>
      <Header title="CLI Reference" subtitle="Admin-only command-line interface for managing LLMeter" />

      <BinaryPathCard />

      <Card withBorder className="cliGlobalCard">
        <Stack gap="xs">
          <Text fw={600} size="sm">Global Options</Text>
          <Text size="xs" c="dimmed">These flags apply to every command and can also be set via environment variables.</Text>
          {GLOBAL_OPTIONS.map((opt) => <OptionRow key={opt.flag} opt={opt} />)}
        </Stack>
      </Card>

      <Accordion multiple variant="separated" defaultValue={['server']}>
        {CLI_GROUPS.map((group) => (
          <Accordion.Item key={group.id} value={group.id}>
            <Accordion.Control>
              <Group gap="sm">
                <Text fw={600}>{group.label}</Text>
                <Badge size="xs" variant="light" color="amber">{group.commands.length} commands</Badge>
              </Group>
              <Text size="xs" c="dimmed">{group.description}</Text>
            </Accordion.Control>
            <Accordion.Panel>
              <Stack gap="sm">
                {group.commands.map((cmd) => <CommandCard key={cmd.syntax} cmd={cmd} />)}
              </Stack>
            </Accordion.Panel>
          </Accordion.Item>
        ))}
      </Accordion>
    </Stack>
  );
}
