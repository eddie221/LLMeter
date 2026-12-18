import { Button, Card, PasswordInput, Stack, Text, TextInput, Title } from '@mantine/core';
import React, { useState } from 'react';

import { ErrorCard } from '../components/common';

export const PASSWORD_RULES = [
  { label: '12+ chars', test: (p: string) => p.length >= 12 },
  { label: 'Uppercase', test: (p: string) => /[A-Z]/.test(p) },
  { label: 'Lowercase', test: (p: string) => /[a-z]/.test(p) },
  { label: 'Number', test: (p: string) => /[0-9]/.test(p) },
  { label: 'Symbol', test: (p: string) => /[^A-Za-z0-9]/.test(p) },
];

export function PasswordRules({ password }: { password: string }) {
  return (
    <div className="passwordRules">
      {PASSWORD_RULES.map(rule => (
        <span key={rule.label} className={rule.test(password) ? 'passwordRule met' : 'passwordRule'}>
          {rule.test(password) ? '✓ ' : ''}{rule.label}
        </span>
      ))}
    </div>
  );
}

export function AuthFrame({ title, subtitle, children }: { title: string; subtitle?: string; children: React.ReactNode }) {
  return <div className="authPage"><Card withBorder className="authCard"><Stack><div><div className="authBrand"><span className="brandDial" aria-hidden="true" /><span>LLMeter</span></div><Title>{title}</Title>{subtitle ? <Text c="dimmed">{subtitle}</Text> : null}</div>{children}</Stack></Card></div>;
}

export function SetupScreen({ onSetup }: { onSetup: (username: string, displayName: string, password: string) => Promise<void> }) {
  const [username, setUsername] = useState('root');
  const [displayName, setDisplayName] = useState('Root Admin');
  const [password, setPassword] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const canSubmit = Boolean(username.trim() && displayName.trim() && password);
  const submit = async () => {
    if (!canSubmit || busy) return;
    setError(null);
    setBusy(true);
    try { await onSetup(username, displayName, password); } catch (err) { setError(String(err)); } finally { setBusy(false); }
  };
  return <AuthFrame title="Create root admin" subtitle="First setup for Local Large Model Meter">
    <form onSubmit={(e) => { e.preventDefault(); void submit(); }}>
      <Stack>
        {error ? <ErrorCard message={error} /> : null}
        <TextInput label="Root admin username" required autoComplete="username" value={username} onChange={(e) => setUsername(e.currentTarget.value)} />
        <TextInput label="True name" required autoComplete="name" value={displayName} onChange={(e) => setDisplayName(e.currentTarget.value)} />
        <PasswordInput label="Password" required autoComplete="new-password" value={password} onChange={(e) => setPassword(e.currentTarget.value)} />
        <PasswordRules password={password} />
        <Button type="submit" loading={busy} disabled={!canSubmit}>Create root admin</Button>
        <Text ta="center" c="dimmed">Create this account before using the application.</Text>
      </Stack>
    </form>
  </AuthFrame>;
}

export function LoginScreen({ onLogin }: { onLogin: (username: string, password: string) => Promise<void> }) {
  const [username, setUsername] = useState('');
  const [password, setPassword] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const canSubmit = Boolean(username.trim() && password);
  const submit = async () => {
    if (!canSubmit || busy) return;
    setError(null);
    setBusy(true);
    try { await onLogin(username, password); } catch (err) { setError(String(err)); } finally { setBusy(false); }
  };
  return <AuthFrame title="Local Large Model Meter">
    <form onSubmit={(e) => { e.preventDefault(); void submit(); }}>
      <Stack>
        {error ? <ErrorCard message={error} /> : null}
        <TextInput label="Username" autoComplete="username" autoFocus value={username} onChange={(e) => setUsername(e.currentTarget.value)} />
        <PasswordInput label="Password" autoComplete="current-password" value={password} onChange={(e) => setPassword(e.currentTarget.value)} />
        <Button type="submit" loading={busy} disabled={!canSubmit}>Log in</Button>
        <Text ta="center" c="dimmed">No account? Ask an admin to create one.</Text>
      </Stack>
    </form>
  </AuthFrame>;
}
