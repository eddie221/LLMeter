import { Button, Card, Checkbox, PasswordInput, Stack, Text, TextInput, Title } from '@mantine/core';
import React, { useState } from 'react';

import { ErrorCard, Segmented, StatusCard } from '../components/common';
import { invoke, isWeb } from '../lib/backend';
import type { RecoveryResetResult, UserAccount } from '../types';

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

export function LoginScreen({ onLogin, onForgot, notice }: { onLogin: (username: string, password: string) => Promise<void>; onForgot: () => void; notice?: string | null }) {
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
        {notice ? <StatusCard message={notice} /> : null}
        {error ? <ErrorCard message={error} /> : null}
        <TextInput label="Username" autoComplete="username" autoFocus value={username} onChange={(e) => setUsername(e.currentTarget.value)} />
        <PasswordInput label="Password" autoComplete="current-password" value={password} onChange={(e) => setPassword(e.currentTarget.value)} />
        <Button type="submit" loading={busy} disabled={!canSubmit}>Log in</Button>
        <button type="button" className="authLink" onClick={onForgot}>Forgot password?</button>
        <Text ta="center" c="dimmed">No account? Ask an admin to create one.</Text>
      </Stack>
    </form>
  </AuthFrame>;
}

function NewPasswordFields({ password, confirm, onPassword, onConfirm }: { password: string; confirm: string; onPassword: (v: string) => void; onConfirm: (v: string) => void }) {
  const mismatch = Boolean(confirm) && confirm !== password;
  return <>
    <PasswordInput label="New password" required autoComplete="new-password" value={password} onChange={(e) => onPassword(e.currentTarget.value)} />
    <PasswordRules password={password} />
    <PasswordInput label="Confirm new password" required autoComplete="new-password" value={confirm} error={mismatch ? 'Passwords do not match.' : undefined} onChange={(e) => onConfirm(e.currentTarget.value)} />
  </>;
}

const passwordReady = (password: string, confirm: string) => PASSWORD_RULES.every(rule => rule.test(password)) && password === confirm;

type ForgotMode = 'code' | 'computer';

/**
 * Forgotten password. Anyone can use a recovery code. The desktop app also offers a reset
 * on this computer for admin accounts: being at the machine that runs LLMeter is the proof,
 * so the browser UI never shows it (and the server has no route for it).
 */
export function ForgotPasswordScreen({ onBack, onDone }: { onBack: () => void; onDone: (message: string) => void }) {
  const [mode, setMode] = useState<ForgotMode>('code');
  const [username, setUsername] = useState('');
  const [code, setCode] = useState('');
  const [password, setPassword] = useState('');
  const [confirm, setConfirm] = useState('');
  const [owner, setOwner] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const canSubmit = Boolean(username.trim()) && passwordReady(password, confirm) && (mode === 'code' ? Boolean(code.trim()) : owner);
  const submit = async () => {
    if (!canSubmit || busy) return;
    setError(null);
    setBusy(true);
    try {
      if (mode === 'code') {
        const result = await invoke<RecoveryResetResult>('reset_password_with_recovery_code', { input: { username: username.trim(), code, new_password: password } });
        const left = result.remaining_codes;
        onDone(`Password reset. Log in with your new password. ${left === 0 ? 'That was your last recovery code: make a new set in Profile.' : `${left} recovery code${left === 1 ? '' : 's'} left.`}`);
      } else {
        await invoke('reset_password_on_this_computer', { input: { username: username.trim(), new_password: password } });
        onDone('Password reset. Log in with your new password.');
      }
    } catch (err) { setError(String(err)); } finally { setBusy(false); }
  };
  return <AuthFrame title="Reset password" subtitle={mode === 'code' ? 'Use one of the recovery codes you saved.' : 'For admin accounts, on the computer that runs LLMeter.'}>
    <form onSubmit={(e) => { e.preventDefault(); void submit(); }}>
      <Stack>
        {!isWeb ? <Segmented<ForgotMode> label="Reset method" value={mode} onSelect={(m) => { setMode(m); setError(null); }} options={[{ value: 'code', label: 'Recovery code' }, { value: 'computer', label: 'This computer' }]} /> : null}
        {error ? <ErrorCard message={error} /> : null}
        <TextInput label="Username" required autoComplete="username" autoFocus value={username} onChange={(e) => setUsername(e.currentTarget.value)} />
        {mode === 'code'
          ? <TextInput label="Recovery code" required autoComplete="one-time-code" placeholder="xxxxx-xxxxx" classNames={{ input: 'mono' }} value={code} onChange={(e) => setCode(e.currentTarget.value)} />
          : null}
        <NewPasswordFields password={password} confirm={confirm} onPassword={setPassword} onConfirm={setConfirm} />
        {mode === 'computer'
          ? <Checkbox checked={owner} onChange={(e) => setOwner(e.currentTarget.checked)} label="I own this computer and this admin account. Browser sessions for the account will be signed out." />
          : null}
        <Button type="submit" loading={busy} disabled={!canSubmit}>Reset password</Button>
        <button type="button" className="authLink" onClick={onBack}>Back to log in</button>
        <Text ta="center" c="dimmed" size="sm">
          {mode === 'code' ? 'No recovery codes? Ask an admin for a temporary password.' : 'Not an admin? Ask an admin for a temporary password.'}
        </Text>
      </Stack>
    </form>
  </AuthFrame>;
}

/** After signing in with a temporary password: choose a new one before anything else. */
export function ChangePasswordScreen({ username, currentPassword, onDone, onCancel }: { username: string; currentPassword: string; onDone: (user: UserAccount, newPassword: string) => Promise<void>; onCancel: () => void }) {
  const [password, setPassword] = useState('');
  const [confirm, setConfirm] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const canSubmit = passwordReady(password, confirm);
  const submit = async () => {
    if (!canSubmit || busy) return;
    setError(null);
    setBusy(true);
    try {
      const user = await invoke<UserAccount>('change_password', { input: { username, current_password: currentPassword, new_password: password } });
      await onDone(user, password);
    } catch (err) { setError(String(err)); setBusy(false); }
  };
  return <AuthFrame title="Choose a new password" subtitle={`You signed in to ${username} with a temporary password. Pick your own to continue.`}>
    <form onSubmit={(e) => { e.preventDefault(); void submit(); }}>
      <Stack>
        {error ? <ErrorCard message={error} /> : null}
        <NewPasswordFields password={password} confirm={confirm} onPassword={setPassword} onConfirm={setConfirm} />
        <Button type="submit" loading={busy} disabled={!canSubmit}>Save and continue</Button>
        <button type="button" className="authLink" onClick={onCancel}>Back to log in</button>
      </Stack>
    </form>
  </AuthFrame>;
}
