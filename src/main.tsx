import '@mantine/core/styles.css';
import 'bootstrap-icons/font/bootstrap-icons.css';
import './styles/index.css';
import { cssVariablesResolver, theme } from './theme';

import { invoke, isWeb, restoreWebSession, signOut, SIGNED_OUT_EVENT, windowLabel } from './lib/backend';
import {
  Badge,
  Button,
  Container,
  Group,
  MantineProvider,
  Modal,
  Stack,
  Text,
} from '@mantine/core';
import React, { useEffect, useState } from 'react';
import { createRoot } from 'react-dom/client';

import type {
  LoginResult,
  Page,
  RecoveryCodeStatus,
  ServerStatus,
  UserAccount,
} from './types';
import { pageLabels } from './constants';
import { ErrorCard } from './components/common';
import { useAsyncData } from './hooks/useAsyncData';
import { useIsCompact } from './hooks/useIsCompact';
import { AuthFrame, ChangePasswordScreen, ForgotPasswordScreen, LoginScreen, SetupScreen } from './pages/Auth';
import { RecoveryCodesModal } from './components/RecoveryCodes';
import { ChatPage } from './pages/Chat';
import { DashboardPage } from './pages/Dashboard';
import { LogsPage } from './pages/Logs';
import { QueuePage } from './pages/Queue';
import { ModelsPage } from './pages/Models';
import { AdminPage } from './pages/Admin';
import { CliPage } from './pages/Cli';
import { PricingPage } from './pages/Pricing';
import { ProfilePage } from './pages/Profile';
import { ApplicationSettingsPage } from './pages/Settings';
import { SkillsPage } from './pages/Skills';
import { TrayPanel } from './pages/TrayPanel';

const navPageIcons: Record<Page, string> = {
  dashboard: 'bi-bar-chart-line',
  chat: 'bi-chat-dots',
  models: 'bi-cpu',
  logs: 'bi-terminal',
  queue: 'bi-hourglass-split',
  skills: 'bi-journal-text',
  admin: 'bi-people',
  pricing: 'bi-currency-dollar',
  cli: 'bi-book',
  profile: 'bi-person-circle',
  settings: 'bi-gear',
};

function App() {
  const [needsSetup, setNeedsSetup] = useState<boolean | null>(null);
  const [currentUser, setCurrentUser] = useState<UserAccount | null>(null);
  const [page, setPage] = useState<Page>('dashboard');
  const [error, setError] = useState<string | null>(null);

  const refreshSetupState = async () => {
    const state = await invoke<{ needs_setup: boolean }>('get_setup_state');
    setNeedsSetup(state.needs_setup);
  };

  useEffect(() => { void refreshSetupState().catch((err) => setError(String(err))); }, []);

  // In a browser, pick up a saved session on reload and drop back to login if the server
  // rejects the key.
  useEffect(() => {
    if (!isWeb) return;
    let cancelled = false;
    void restoreWebSession<UserAccount>().then((user) => { if (user && !cancelled) setCurrentUser(user); });
    const onSignedOut = () => setCurrentUser(null);
    window.addEventListener(SIGNED_OUT_EVENT, onSignedOut);
    return () => { cancelled = true; window.removeEventListener(SIGNED_OUT_EVENT, onSignedOut); };
  }, []);

  // Signed-out screens: log in, forgot password, or replace a temporary password.
  const [authView, setAuthView] = useState<'login' | 'forgot'>('login');
  const [pendingChange, setPendingChange] = useState<{ username: string; password: string } | null>(null);
  const [loginNotice, setLoginNotice] = useState<string | null>(null);
  const [setupCodes, setSetupCodes] = useState<string[] | null>(null);

  const logout = () => { void signOut(); setCurrentUser(null); setAuthView('login'); setLoginNotice(null); };

  const login = async (username: string, password: string) => {
    const result = await invoke<LoginResult>('login', { input: { username, password } });
    if (result.user.must_change_password) {
      setPendingChange({ username: result.user.username, password });
      return;
    }
    setLoginNotice(null);
    setCurrentUser(result.user);
    setPage('dashboard');
  };

  const setup = async (username: string, displayName: string, password: string) => {
    const user = await invoke<UserAccount>('setup_admin', { input: { username, display_name: displayName, password } });
    // The first admin gets recovery codes right away, so a forgotten password is never a dead end.
    try { setSetupCodes(await invoke<string[]>('generate_recovery_codes', { userId: user.id, password })); } catch { /* can be made later in Profile */ }
    setCurrentUser(user);
    setNeedsSetup(false);
    setPage('dashboard');
  };

  const signedOut = needsSetup === false && !currentUser;
  return (
    <MantineProvider theme={theme} cssVariablesResolver={cssVariablesResolver} defaultColorScheme="dark" forceColorScheme="dark">
      {needsSetup === null ? <AuthFrame title="LLMeter"><Text>Loading...</Text>{error ? <ErrorCard message={error} /> : null}</AuthFrame> : null}
      {needsSetup === true ? <SetupScreen onSetup={setup} /> : null}
      {signedOut && pendingChange ? (
        <ChangePasswordScreen
          username={pendingChange.username}
          currentPassword={pendingChange.password}
          onCancel={() => setPendingChange(null)}
          onDone={async (user, newPassword) => {
            setPendingChange(null);
            try { await login(user.username, newPassword); } catch { setLoginNotice('Password changed. Log in with your new password.'); }
          }}
        />
      ) : null}
      {signedOut && !pendingChange && authView === 'forgot' ? (
        <ForgotPasswordScreen onBack={() => setAuthView('login')} onDone={(message) => { setLoginNotice(message); setAuthView('login'); }} />
      ) : null}
      {signedOut && !pendingChange && authView === 'login' ? <LoginScreen onLogin={login} onForgot={() => { setLoginNotice(null); setAuthView('forgot'); }} notice={loginNotice} /> : null}
      {currentUser ? <Shell currentUser={currentUser} page={page} setPage={setPage} onLogout={logout} onUpdateUser={setCurrentUser} suppressRecoveryPrompt={Boolean(setupCodes)} /> : null}
      {currentUser ? <RecoveryCodesModal codes={setupCodes} username={currentUser.username} onClose={() => setSetupCodes(null)} /> : null}
    </MantineProvider>
  );
}

const RECOVERY_PROMPT_KEY = 'llmeter.recoveryPromptDismissed';

/** Once per account, suggest recovery codes to anyone who has none. */
function RecoveryCodesPrompt({ currentUser, onSetUp }: { currentUser: UserAccount; onSetUp: () => void }) {
  const [open, setOpen] = useState(false);
  const storageKey = `${RECOVERY_PROMPT_KEY}.${currentUser.uid}`;
  useEffect(() => {
    let dismissed = false;
    try { dismissed = localStorage.getItem(storageKey) === '1'; } catch { /* storage unavailable */ }
    if (dismissed) return;
    let cancelled = false;
    invoke<RecoveryCodeStatus>('recovery_code_status', { userId: currentUser.id })
      .then((status) => { if (!cancelled && status.total === 0) setOpen(true); })
      .catch(() => { /* not important enough to show an error */ });
    return () => { cancelled = true; };
  }, [storageKey, currentUser.id]);
  const dismiss = () => { try { localStorage.setItem(storageKey, '1'); } catch { /* storage unavailable */ } setOpen(false); };
  return (
    <Modal opened={open} onClose={dismiss} title="Set up recovery codes" centered>
      <Stack>
        <Text size="sm">Recovery codes let you reset a forgotten password yourself from the sign-in screen. You have none yet.</Text>
        <Group justify="end">
          <Button variant="default" onClick={dismiss}>Not now</Button>
          <Button onClick={() => { dismiss(); onSetUp(); }}>Set up in Profile</Button>
        </Group>
      </Stack>
    </Modal>
  );
}

function Shell({ currentUser, page, setPage, onLogout, onUpdateUser, suppressRecoveryPrompt }: { currentUser: UserAccount; page: Page; setPage: (page: Page) => void; onLogout: () => void; onUpdateUser: (u: UserAccount) => void; suppressRecoveryPrompt: boolean }) {
  // The browser UI is for using and viewing; user admin, model pricing, the CLI guide and settings stay in the desktop app.
  const showAdminPages = currentUser.role === 'admin' && !isWeb;
  const useNavPages: Page[] = ['dashboard', 'chat', 'queue', 'logs'];
  const manageNavPages: Page[] = ['models', 'skills', ...(showAdminPages ? ['admin' as Page, 'pricing' as Page, 'cli' as Page] : [])];
  const [collapsed, setCollapsed] = useState(false);
  // On narrow screens the sidebar becomes a slide-in drawer behind a top bar.
  const isCompact = useIsCompact();
  const [drawerOpen, setDrawerOpen] = useState(false);
  const goTo = (next: Page) => { setPage(next); setDrawerOpen(false); };
  useEffect(() => { if (!isCompact) setDrawerOpen(false); }, [isCompact]);
  const [chatModel, setChatModel] = useState<string | undefined>(undefined);
  const serverStatus = useAsyncData<ServerStatus>(
    () => invoke('get_public_server_status'),
    [],
  );
  useEffect(() => {
    const id = setInterval(() => { void serverStatus.reload(); }, 5000);
    return () => clearInterval(id);
  }, [serverStatus.reload]);
  const isRunning = serverStatus.data?.state === 'running';
  const dotClass = isRunning ? 'statusDot' : 'statusDot statusDot--red';
  return (
    <div className="appRoot">
      {isCompact && (
        <header className="mobileTopbar">
          <button className="navCollapseBtn" onClick={() => setDrawerOpen(true)} aria-label="Open menu" aria-expanded={drawerOpen}><i className="bi bi-list" /></button>
          <span className="navBrandText">LLMeter</span>
          <span className={dotClass} role="img" aria-label={isRunning ? 'Server running' : 'Server stopped'} title={isRunning ? 'Running' : 'Stopped'} />
        </header>
      )}
      {isCompact && drawerOpen && <div className="navBackdrop" aria-hidden="true" onClick={() => setDrawerOpen(false)} />}
      <nav aria-label="Main" className={['navSidebar', collapsed && !isCompact ? 'collapsed' : '', isCompact ? 'drawer' : '', drawerOpen ? 'open' : ''].filter(Boolean).join(' ')}>
        <div className="navSidebarTop">
          <span className="navBrandText"><span className="brandDial" aria-hidden="true" />LLMeter</span>
          <button className="navCollapseBtn" onClick={() => (isCompact ? setDrawerOpen(false) : setCollapsed(c => !c))} aria-label={isCompact ? 'Close menu' : collapsed ? 'Expand sidebar' : 'Collapse sidebar'} aria-expanded={isCompact ? drawerOpen : !collapsed} title={isCompact ? 'Close menu' : collapsed ? 'Expand sidebar' : 'Collapse sidebar'}>
            <i className={`bi ${isCompact ? 'bi-x-lg' : collapsed ? 'bi-layout-sidebar' : 'bi-layout-sidebar-reverse'}`} />
          </button>
        </div>
        <div className="navMain">
          {([['Use', useNavPages], ['Manage', manageNavPages]] as Array<[string, Page[]]>).map(([group, pages]) => (
            <React.Fragment key={group}>
              <div className="navGroupLabel lbl" aria-hidden="true">{group}</div>
              {pages.map((key) => {
                const label = pageLabels.find(([k]) => k === key)?.[1] ?? key;
                return (
                  <button key={key} className={page === key ? 'navItem active' : 'navItem'} aria-current={page === key ? 'page' : undefined} aria-label={label} onClick={() => goTo(key)} title={collapsed ? label : undefined}>
                    <i className={`bi ${navPageIcons[key]}`} />
                    <span className="navItemLabel">{label}</span>
                  </button>
                );
              })}
            </React.Fragment>
          ))}
        </div>
        <div className="navSidebarBottom">
          <button className="navServerBox" onClick={() => goTo('models')} aria-label={isRunning ? `API server running on ${serverStatus.data?.host}:${serverStatus.data?.port}` : 'API server stopped'} title={collapsed ? (isRunning ? 'Running' : 'Stopped') : undefined}>
            <span className="navServerState"><span className={dotClass} /><span className="navServerLabel">{isRunning ? 'API server running' : 'API server stopped'}</span></span>
            {serverStatus.data ? <small>{serverStatus.data.host}:{serverStatus.data.port}</small> : null}
          </button>
          {showAdminPages && (
            <button className={page === 'settings' ? 'navItem active' : 'navItem'} aria-current={page === 'settings' ? 'page' : undefined} aria-label="Settings" onClick={() => goTo('settings')} title={collapsed ? 'Settings' : undefined}>
              <i className="bi bi-gear" />
              <span className="navItemLabel">Settings</span>
            </button>
          )}
          <button className={page === 'profile' ? 'navItem active' : 'navItem'} aria-current={page === 'profile' ? 'page' : undefined} aria-label={`Profile: ${currentUser.display_name}`} onClick={() => goTo('profile')} title={collapsed ? currentUser.display_name : undefined}>
            <i className="bi bi-person-circle" />
            <span className="navItemLabel" style={{ overflow: 'hidden', textOverflow: 'ellipsis', flex: 1 }}>{currentUser.display_name}</span>
            {currentUser.role === 'admin' && <Badge size="xs" color="amber" variant="outline" style={{ flexShrink: 0 }}>Admin</Badge>}
          </button>
          <button className="navItem" aria-label="Log out" onClick={onLogout} title={collapsed ? 'Log out' : undefined}>
            <i className="bi bi-box-arrow-right" />
            <span className="navItemLabel">Log out</span>
          </button>
        </div>
      </nav>
      {suppressRecoveryPrompt ? null : <RecoveryCodesPrompt currentUser={currentUser} onSetUp={() => goTo('profile')} />}
      <main className="appMain">
        {/* Chat stays mounted so its state persists when switching tabs */}
        <div className={page === 'chat' ? 'fullPageWrapper' : 'fullPageWrapper hidden'}>
          <ChatPage currentUser={currentUser} requestedModel={chatModel} />
        </div>
        {/* Models stays mounted so it can show running downloads on every page (DownloadsDock) */}
        <div className={page === 'models' ? 'scrollPageWrapper modelsPageWrapper' : 'scrollPageWrapper modelsPageWrapper hidden'}>
          <ModelsPage page={page} currentUser={currentUser} serverStatus={serverStatus.data} setServerStatus={serverStatus.setData} reloadServerStatus={serverStatus.reload} setPage={setPage} onOpenInChat={(name) => { setChatModel(name); setPage('chat'); }} />
        </div>
        {/* Logs/Admin fill full height with internal scroll */}
        {(page === 'logs' || page === 'admin' || page === 'cli') && (
          <div className="scrollPageWrapper">
            <PageView page={page} currentUser={currentUser} setPage={setPage} onUpdateUser={onUpdateUser} serverStatus={serverStatus.data} setServerStatus={serverStatus.setData} reloadServerStatus={serverStatus.reload} />
          </div>
        )}
        {/* Dashboard/Profile/Settings use padded container */}
        {page !== 'chat' && page !== 'models' && page !== 'logs' && page !== 'admin' && page !== 'cli' && (
          <Container fluid className="contentShell">
            <PageView page={page} currentUser={currentUser} setPage={setPage} onUpdateUser={onUpdateUser} serverStatus={serverStatus.data} setServerStatus={serverStatus.setData} reloadServerStatus={serverStatus.reload} />
          </Container>
        )}
      </main>
    </div>
  );
}

function PageView({ page, currentUser, setPage, onUpdateUser, serverStatus, setServerStatus, reloadServerStatus }: { page: Page; currentUser: UserAccount; setPage: (p: Page) => void; onUpdateUser: (u: UserAccount) => void; serverStatus: ServerStatus | null; setServerStatus: React.Dispatch<React.SetStateAction<ServerStatus | null>>; reloadServerStatus: () => Promise<void> }) {
  if (page === 'logs') return <LogsPage currentUser={currentUser} />;
  if (page === 'queue') return <QueuePage currentUser={currentUser} />;
  if (page === 'admin') return currentUser.role === 'admin' ? <AdminPage currentUser={currentUser} /> : <ErrorCard message="Admin access required." />;
  if (page === 'pricing') return currentUser.role === 'admin' ? <PricingPage currentUser={currentUser} /> : <ErrorCard message="Admin access required." />;
  if (page === 'cli') return <CliPage />;
  if (page === 'skills') return <SkillsPage currentUser={currentUser} />;
  if (page === 'profile') return <ProfilePage currentUser={currentUser} onUpdateUser={onUpdateUser} />;
  if (page === 'settings') return currentUser.role === 'admin' ? <ApplicationSettingsPage currentUser={currentUser} /> : <ErrorCard message="Admin access required." />;
  return <DashboardPage currentUser={currentUser} />;
}

// The menu bar status panel is a second window that loads the same bundle.
const root = windowLabel === 'tray'
  ? <MantineProvider theme={theme} cssVariablesResolver={cssVariablesResolver} defaultColorScheme="dark" forceColorScheme="dark"><TrayPanel /></MantineProvider>
  : <App />;
createRoot(document.getElementById('root')!).render(root);
