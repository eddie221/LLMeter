import '@mantine/core/styles.css';
import 'bootstrap-icons/font/bootstrap-icons.css';
import './styles/index.css';
import { cssVariablesResolver, theme } from './theme';

import { invoke, isWeb, restoreWebSession, signOut, SIGNED_OUT_EVENT, windowLabel } from './lib/backend';
import {
  Badge,
  Container,
  MantineProvider,
  Text,
} from '@mantine/core';
import React, { useEffect, useState } from 'react';
import { createRoot } from 'react-dom/client';

import type {
  LoginResult,
  Page,
  ServerStatus,
  UserAccount,
} from './types';
import { pageLabels } from './constants';
import { ErrorCard } from './components/common';
import { useAsyncData } from './hooks/useAsyncData';
import { useIsCompact } from './hooks/useIsCompact';
import { AuthFrame, LoginScreen, SetupScreen } from './pages/Auth';
import { ChatPage } from './pages/Chat';
import { DashboardPage } from './pages/Dashboard';
import { LogsPage } from './pages/Logs';
import { QueuePage } from './pages/Queue';
import { ModelsPage } from './pages/Models';
import { AdminPage } from './pages/Admin';
import { CliPage } from './pages/Cli';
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

  const logout = () => { void signOut(); setCurrentUser(null); };

  const login = async (username: string, password: string) => {
    const result = await invoke<LoginResult>('login', { input: { username, password } });
    setCurrentUser(result.user);
    setPage('dashboard');
  };

  const setup = async (username: string, displayName: string, password: string) => {
    const user = await invoke<UserAccount>('setup_admin', { input: { username, display_name: displayName, password } });
    setCurrentUser(user);
    setNeedsSetup(false);
    setPage('dashboard');
  };

  return (
    <MantineProvider theme={theme} cssVariablesResolver={cssVariablesResolver} defaultColorScheme="dark" forceColorScheme="dark">
      {needsSetup === null ? <AuthFrame title="LLMeter"><Text>Loading...</Text>{error ? <ErrorCard message={error} /> : null}</AuthFrame> : null}
      {needsSetup === true ? <SetupScreen onSetup={setup} /> : null}
      {needsSetup === false && !currentUser ? <LoginScreen onLogin={login} /> : null}
      {currentUser ? <Shell currentUser={currentUser} page={page} setPage={setPage} onLogout={logout} onUpdateUser={setCurrentUser} /> : null}
    </MantineProvider>
  );
}

function Shell({ currentUser, page, setPage, onLogout, onUpdateUser }: { currentUser: UserAccount; page: Page; setPage: (page: Page) => void; onLogout: () => void; onUpdateUser: (u: UserAccount) => void }) {
  // The browser UI is for using and viewing; user admin, the CLI guide and settings stay in the desktop app.
  const showAdminPages = currentUser.role === 'admin' && !isWeb;
  const useNavPages: Page[] = ['dashboard', 'chat', 'queue', 'logs'];
  const manageNavPages: Page[] = ['models', 'skills', ...(showAdminPages ? ['admin' as Page, 'cli' as Page] : [])];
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
      <main className="appMain">
        {/* Chat stays mounted so its state persists when switching tabs */}
        <div className={page === 'chat' ? 'fullPageWrapper' : 'fullPageWrapper hidden'}>
          <ChatPage currentUser={currentUser} requestedModel={chatModel} />
        </div>
        {/* Models stays mounted so downloads persist when switching tabs */}
        <div className={page === 'models' ? 'scrollPageWrapper' : 'scrollPageWrapper hidden'}>
          <ModelsPage currentUser={currentUser} serverStatus={serverStatus.data} setServerStatus={serverStatus.setData} reloadServerStatus={serverStatus.reload} setPage={setPage} onOpenInChat={(name) => { setChatModel(name); setPage('chat'); }} />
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
