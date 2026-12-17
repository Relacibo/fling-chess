import '../style.css';

interface Connection {
  id: number;
  provider: string;
  providerId: string;
  login: string;
  createdAt: number;
}

interface AccountDetails {
  id: number;
  login: string;
  createdAt: number;
  connections: Connection[];
  providers: string[];
}

interface LoginInfo {
  loggedIn: boolean;
  login?: string;
  provider?: string | null;
  providers: string[];
  accounts?: boolean;
}

const PROVIDER_NAME: Record<string, string> = {
  github: 'GitHub',
  lichess: 'Lichess',
};

const ERROR_TEXT: Record<string, string> = {
  linked_elsewhere: 'That login is already connected to another account.',
  provider_in_use:
    'Your account already has a connection for that provider. Remove it first if you want to switch.',
  account_missing: 'Your account no longer exists. Please sign in again.',
  not_logged_in: 'Please sign in first.',
  relogin_required: 'Please sign in again to manage your account.',
  last_connection: 'At least one connection must remain.',
  connection_not_found: 'That connection no longer exists.',
  storage_not_configured: 'Account storage is not configured on this server.',
  storage_error: 'The server could not save the change. Please try again.',
};

const subEl = document.getElementById('accountSub') as HTMLParagraphElement;
const noticeEl = document.getElementById('accountNotice') as HTMLDivElement;
const signedOutEl = document.getElementById('signedOut') as HTMLElement;
const signedOutActions = document.getElementById('signedOutActions') as HTMLDivElement;
const signedInEl = document.getElementById('signedIn') as HTMLElement;
const connectionsEl = document.getElementById('connections') as HTMLDivElement;
const linkActionsEl = document.getElementById('linkActions') as HTMLDivElement;
const linkButtonsEl = document.getElementById('linkButtons') as HTMLDivElement;
const deleteButton = document.getElementById('deleteAccount') as HTMLButtonElement;

function providerName(provider: string): string {
  return PROVIDER_NAME[provider] ?? provider;
}

function showNotice(kind: 'good' | 'bad', text: string): void {
  noticeEl.hidden = false;
  noticeEl.className = `account-notice ${kind}`;
  noticeEl.textContent = text;
}

function errorMessage(body: unknown, fallback: string): string {
  if (body && typeof body === 'object') {
    const value = body as { error?: unknown; message?: unknown };
    if (typeof value.error === 'string' && ERROR_TEXT[value.error]) {
      return ERROR_TEXT[value.error];
    }
    if (typeof value.message === 'string' && value.message) return value.message;
  }
  return fallback;
}

function loginLink(provider: string, kind: 'login' | 'link'): HTMLAnchorElement {
  const anchor = document.createElement('a');
  anchor.className = 'account-login';
  anchor.href = `/auth/${encodeURIComponent(provider)}/${kind}?next=%2Faccount.html`;
  anchor.textContent =
    kind === 'login'
      ? `Sign in with ${providerName(provider)}`
      : `Connect ${providerName(provider)}`;
  return anchor;
}

function renderSignedOut(info: LoginInfo): void {
  signedInEl.hidden = true;
  signedOutEl.hidden = false;
  subEl.textContent = info.loggedIn
    ? 'Please sign in again to manage this account.'
    : 'Not signed in';
  signedOutActions.replaceChildren();
  if (info.providers.length === 0) {
    const p = document.createElement('p');
    p.className = 'lobby-text';
    p.textContent = 'No login provider is configured on this server.';
    signedOutActions.append(p);
    return;
  }
  for (const provider of info.providers) {
    signedOutActions.append(loginLink(provider, 'login'));
  }
}

function renderAccount(details: AccountDetails): void {
  signedOutEl.hidden = true;
  signedInEl.hidden = false;
  subEl.textContent = `Signed in as ${details.login}`;

  connectionsEl.replaceChildren();
  for (const connection of details.connections) {
    const row = document.createElement('div');
    row.className = 'account-connection';

    const who = document.createElement('div');
    who.className = 'account-connection-who';
    const login = document.createElement('strong');
    login.textContent = connection.login;
    const provider = document.createElement('span');
    provider.className = 'provider';
    provider.textContent = providerName(connection.provider);
    who.append(login, ' ', provider);

    const remove = document.createElement('button');
    remove.type = 'button';
    remove.textContent = 'Remove';
    const isLast = details.connections.length <= 1;
    remove.disabled = isLast;
    if (isLast) remove.title = 'At least one connection must remain';
    remove.addEventListener('click', () => {
      void removeConnection(connection.id, remove);
    });
    row.append(who, remove);
    connectionsEl.append(row);
  }

  const linked = new Set(details.connections.map((connection) => connection.provider));
  const available = details.providers.filter((provider) => !linked.has(provider));
  linkButtonsEl.replaceChildren();
  linkActionsEl.hidden = available.length === 0;
  for (const provider of available) {
    linkButtonsEl.append(loginLink(provider, 'link'));
  }
}

async function fetchLoginInfo(): Promise<LoginInfo> {
  try {
    const response = await fetch('/auth/me', {
      credentials: 'same-origin',
      headers: { accept: 'application/json' },
    });
    if (!response.ok) return { loggedIn: false, providers: [] };
    const value = (await response.json()) as Partial<LoginInfo>;
    return {
      loggedIn: value.loggedIn === true,
      login: typeof value.login === 'string' ? value.login : undefined,
      provider: typeof value.provider === 'string' ? value.provider : null,
      providers: Array.isArray(value.providers)
        ? value.providers.filter((item): item is string => typeof item === 'string')
        : [],
      accounts: value.accounts === true,
    };
  } catch {
    return { loggedIn: false, providers: [] };
  }
}

async function load(): Promise<void> {
  try {
    const response = await fetch('/auth/account', {
      credentials: 'same-origin',
      headers: { accept: 'application/json' },
    });
    if (response.status === 401) {
      renderSignedOut(await fetchLoginInfo());
      return;
    }
    const body = (await response.json().catch(() => null)) as unknown;
    if (!response.ok) {
      showNotice('bad', errorMessage(body, `Could not load the account (${response.status}).`));
      renderSignedOut(await fetchLoginInfo());
      return;
    }
    renderAccount(body as AccountDetails);
  } catch {
    showNotice('bad', 'Could not reach the server.');
  }
}

async function removeConnection(connectionId: number, button: HTMLButtonElement): Promise<void> {
  button.disabled = true;
  try {
    const response = await fetch('/auth/account/unlink', {
      method: 'POST',
      credentials: 'same-origin',
      headers: { 'content-type': 'application/json', accept: 'application/json' },
      body: JSON.stringify({ connection_id: connectionId }),
    });
    const body = (await response.json().catch(() => null)) as unknown;
    if (response.status === 401) {
      renderSignedOut(await fetchLoginInfo());
      return;
    }
    if (!response.ok) {
      showNotice('bad', errorMessage(body, `Could not remove the connection (${response.status}).`));
      button.disabled = false;
      return;
    }
    noticeEl.hidden = true;
    renderAccount(body as AccountDetails);
  } catch {
    showNotice('bad', 'Could not reach the server.');
    button.disabled = false;
  }
}

deleteButton.addEventListener('click', () => {
  if (!window.confirm('Delete this account? All connections will be removed.')) return;
  deleteButton.disabled = true;
  void fetch('/auth/account/delete', {
    method: 'POST',
    credentials: 'same-origin',
    headers: { accept: 'application/json' },
  })
    .then(async (response) => {
      const body = (await response.json().catch(() => null)) as unknown;
      if (!response.ok) {
        showNotice('bad', errorMessage(body, `Could not delete the account (${response.status}).`));
        deleteButton.disabled = false;
        return;
      }
      location.assign('/');
    })
    .catch(() => {
      showNotice('bad', 'Could not reach the server.');
      deleteButton.disabled = false;
    });
});

const params = new URLSearchParams(location.search);
const error = params.get('error');
const notice = params.get('notice');
if (error) {
  showNotice('bad', ERROR_TEXT[error] ?? `Error: ${error}`);
} else if (notice === 'linked') {
  showNotice('good', 'Login connected.');
}
if (error || notice) {
  history.replaceState(null, '', location.pathname);
}

void load();
