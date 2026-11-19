// ASPM Bridge: connects to the Apps Script Project Manager app on localhost and
// runs Apps Script functions by driving the script.google.com editor UI.

const PORT = 47821; // must match PORT in src/bridge.rs
const EDITOR_URL = (id) => `https://script.google.com/home/projects/${id}/edit`;
const SCRIPT_ID_IN_URL = /script\.google\.com\/.*?(?:projects|d)\/([A-Za-z0-9_-]{30,})/;
const RUN_TIMEOUT_MS = 7 * 60 * 1000; // Apps Script stops executions after 6 minutes

let ws = null;
let lastFocus = 0;
const busyTabs = new Set();

// ---- connection --------------------------------------------------------------

function send(obj) {
  if (ws && ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify(obj));
}

function setBadge(connected) {
  chrome.action.setBadgeText({ text: connected ? 'ON' : '' });
  chrome.action.setBadgeBackgroundColor({ color: '#2ecc71' });
}

let probing = false;

async function connect() {
  if (probing || (ws && (ws.readyState === WebSocket.OPEN || ws.readyState === WebSocket.CONNECTING))) return;
  // Chrome lists every failed WebSocket on chrome://extensions as an error, so first
  // check with a plain request (a failed fetch can be caught quietly) that the app is up.
  probing = true;
  try {
    await fetch(`http://127.0.0.1:${PORT}/`, { mode: 'no-cors', cache: 'no-store' });
  } catch {
    setTimeout(connect, 3000); // the alarm below takes over if the worker goes to sleep
    return;
  } finally {
    probing = false;
  }

  const sock = new WebSocket(`ws://127.0.0.1:${PORT}`);
  ws = sock;
  sock.onopen = async () => {
    setBadge(true);
    send({ type: 'hello', version: chrome.runtime.getManifest().version, scriptIds: await openScriptIds(), focusedAt: lastFocus });
  };
  sock.onmessage = (event) => {
    let msg;
    try { msg = JSON.parse(event.data); } catch { return; }
    if (msg.type === 'ping') send({ type: 'pong' });
    if (msg.type === 'run') runRequest(msg);
    if (msg.type === 'refresh') refreshTabs(msg.scriptId);
  };
  sock.onclose = () => {
    if (ws === sock) ws = null;
    setBadge(false);
    setTimeout(connect, 3000); // the alarm below takes over if the worker goes to sleep
  };
}

// The app may start after Chrome; the alarm wakes the service worker to retry.
chrome.alarms.create('aspm-reconnect', { periodInMinutes: 0.5 });
chrome.alarms.onAlarm.addListener(connect);
chrome.runtime.onStartup.addListener(connect);
chrome.runtime.onInstalled.addListener(connect);
connect();

// ---- tell the app which projects are open and which Chrome was used last ----

async function openScriptIds() {
  const tabs = await chrome.tabs.query({ url: 'https://script.google.com/*' });
  return [...new Set(tabs.map((t) => (t.url || '').match(SCRIPT_ID_IN_URL)?.[1]).filter(Boolean))];
}

let reportTimer = null;
function reportTabs() {
  connect();
  clearTimeout(reportTimer);
  reportTimer = setTimeout(async () => send({ type: 'tabs', scriptIds: await openScriptIds(), focusedAt: lastFocus }), 300);
}
chrome.tabs.onUpdated.addListener((id, info) => { if (info.url || info.status === 'complete') reportTabs(); });
chrome.tabs.onRemoved.addListener(reportTabs);
chrome.windows.onFocusChanged.addListener((windowId) => {
  if (windowId === chrome.windows.WINDOW_ID_NONE) return;
  lastFocus = Date.now();
  connect();
  send({ type: 'focus', at: lastFocus });
});

// ---- popup + progress from the editor page -----------------------------------

chrome.runtime.onMessage.addListener((msg, sender, sendResponse) => {
  if (msg.type === 'status') {
    sendResponse({ connected: !!ws && ws.readyState === WebSocket.OPEN, port: PORT });
  } else if (msg.type === 'reconnect') {
    connect();
    sendResponse({});
  } else if (msg.type === 'progress' && sender.tab) {
    if (msg.stage === 'needs_attention' || msg.stage === 'needs_file') {
      // Bring the tab to the front so the user sees the permission dialog
      chrome.tabs.update(sender.tab.id, { active: true });
      chrome.windows.update(sender.tab.windowId, { focused: true, drawAttention: true });
    }
    send(msg);
  }
});

// ---- reload editor tabs after a push --------------------------------------------

async function scriptTabs(scriptId) {
  return (await chrome.tabs.query({ url: 'https://script.google.com/*' }))
    .filter((t) => (t.url || '').match(SCRIPT_ID_IN_URL)?.[1] === scriptId);
}

// Pushed code only shows up in an open editor after a reload. Tabs in the middle of
// a run are left alone; runRequest reloads them itself before running.
async function refreshTabs(scriptId) {
  const tabs = (await scriptTabs(scriptId)).filter((t) => !busyTabs.has(t.id));
  await Promise.all(tabs.map((t) => chrome.tabs.reload(t.id).catch(() => {})));
  send({ type: 'refreshed', scriptId, count: tabs.length });
}

// ---- running a function -------------------------------------------------------

function waitForLoad(tabId, trigger, timeoutMs = 60000) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      done();
      reject(new Error('The editor tab did not finish loading (is a "Leave site?" prompt open?)'));
    }, timeoutMs);
    const listener = (id, info) => { if (id === tabId && info.status === 'complete') { done(); resolve(); } };
    const done = () => { clearTimeout(timer); chrome.tabs.onUpdated.removeListener(listener); };
    chrome.tabs.onUpdated.addListener(listener);
    if (trigger) {
      trigger().catch((e) => { done(); reject(e); });
    } else {
      chrome.tabs.get(tabId).then((t) => { if (t.status === 'complete') { done(); resolve(); } });
    }
  });
}

async function runRequest({ id, scriptId, functionName, fileHint, reload = true }) {
  const progress = (stage, extra = {}) => send({ type: 'progress', id, stage, ...extra });
  const finish = (status, extra = {}) => send({ type: 'result', id, status, ...extra });
  let tabId = null;
  try {
    const tabs = await scriptTabs(scriptId);
    let tab = tabs.find((t) => !busyTabs.has(t.id));
    if (tabs.length && !tab) return finish('busy', { message: 'Another function is still running in that tab' });

    if (!tab) {
      tab = await chrome.tabs.create({ url: EDITOR_URL(scriptId), active: true });
      busyTabs.add(tabId = tab.id);
      progress('tab_opened');
      await waitForLoad(tab.id);
    } else {
      busyTabs.add(tabId = tab.id);
      await chrome.tabs.update(tab.id, { active: true });
      if (reload) {
        // Pushed code only shows up after a reload. Running a stale editor would also
        // save that stale code back over the push, so reload by default.
        progress('reloading');
        await waitForLoad(tab.id, () => chrome.tabs.reload(tab.id));
      } else {
        await waitForLoad(tab.id);
      }
    }

    const [injection] = await chrome.scripting.executeScript({
      target: { tabId: tab.id },
      func: runInEditor,
      args: [{ id, functionName, fileHint: fileHint || '', timeoutMs: RUN_TIMEOUT_MS }],
    });
    const result = injection?.result || { status: 'error', message: 'No result from the editor page' };
    finish(result.status, result);
  } catch (e) {
    finish('error', { message: String(e?.message || e) });
  } finally {
    if (tabId !== null) busyTabs.delete(tabId);
  }
}

// Injected into the editor page. Must be self-contained (no outer variables).
// Selectors use jsname attributes, which stay the same in every UI language.
async function runInEditor({ id, functionName, fileHint, timeoutMs }) {
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  const progress = (stage, extra = {}) => chrome.runtime.sendMessage({ type: 'progress', id, stage, ...extra }).catch(() => {});
  const visible = (el) => !!(el && el.offsetParent);
  const waitFor = async (fn, ms, step = 200) => {
    const end = Date.now() + ms;
    while (Date.now() < end) {
      const value = fn();
      if (value) return value;
      await sleep(step);
    }
    return null;
  };
  // The editor ignores a bare .click(); it needs the full pointer/mouse sequence.
  const press = (el) => {
    const r = el.getBoundingClientRect();
    const init = { bubbles: true, cancelable: true, view: window, button: 0, clientX: r.left + r.width / 2, clientY: r.top + r.height / 2 };
    for (const type of ['pointerdown', 'mousedown', 'pointerup', 'mouseup', 'click']) {
      el.dispatchEvent(new (type.startsWith('pointer') ? PointerEvent : MouseEvent)(type, init));
    }
  };

  const fileList = () => document.querySelector('[role="listbox"][jsname="wIVhvb"]') || document.querySelector('[role="listbox"][aria-label="Project files"]');
  const fnList = () => document.querySelector('[role="listbox"][jsname="ZxTFFc"]') || document.querySelector('[role="listbox"][aria-label="Select function to run"]');
  const runButton = () => document.querySelector('button[jsname="XvjrTb"]');
  const logList = () => document.querySelector('[jsname="ikTLpc"]');

  const fileOptions = () => [...(fileList()?.querySelectorAll('[role="option"]') || [])];
  const fileName = (opt) => opt.innerText.trim().split('\n')[0];
  const fnOptions = () => [...(fnList()?.querySelectorAll('[role="option"]') || [])];
  const selectedFn = () => fnList()?.querySelector('[role="option"][aria-selected="true"]')?.getAttribute('data-value');
  const readLogs = () => [...(logList()?.querySelectorAll('[role="listitem"]') || [])].map((row) => {
    const [time = '', level = '', ...rest] = row.innerText.split('\t');
    return { time: time.trim(), level: level.trim(), message: rest.join('\t').trim() };
  });
  const isError = (row) => /error|kesalahan|galat/i.test(row.level);
  const dialogs = () => [...document.querySelectorAll('[role="dialog"], [role="alertdialog"]')].filter(visible);

  // The function dropdown is missing while the open file has no functions, so don't wait for it
  if (!(await waitFor(() => fileOptions().length && runButton(), 45000))) {
    return { status: 'editor_not_loaded', message: 'The Apps Script editor did not load. Is this Chrome signed in to the Google account that owns the script?' };
  }

  // 1. Open the file that defines the function (the toolbar only lists the open file's functions)
  progress('selecting');
  const gsFiles = fileOptions().map(fileName).filter((n) => n.endsWith('.gs'));
  const isHint = (n) => n.replace(/\.gs$/, '') === fileHint;
  const order = [...gsFiles.filter(isHint), ...gsFiles.filter((n) => !isHint(n))];
  let found = false;
  const hasFn = () => fnOptions().some((o) => o.getAttribute('data-value') === functionName);
  // aria-selected stays false for every file until one is clicked after the page loads
  const openFile = async (name) => {
    const opt = () => fileOptions().find((o) => fileName(o) === name);
    const selected = () => opt()?.getAttribute('aria-selected') === 'true';
    if (!opt()) return false;
    if (selected()) return true;
    opt().scrollIntoView({ block: 'nearest' });
    await sleep(100);
    press(opt());
    return !!(await waitFor(selected, 5000));
  };
  for (const name of order) {
    if (!(await openFile(name))) continue;
    if (await waitFor(hasFn, 2500)) {
      found = true;
      break;
    }
  }
  if (!found) {
    // Last resort: let the user open the file; keep watching instead of giving up
    const where = fileHint ? `${fileHint}.gs` : 'the file that defines it';
    progress('needs_file', { message: `Could not open the file automatically. Open ${where} in the editor tab to run ${functionName}().` });
    found = !!(await waitFor(hasFn, 120000, 500));
  }
  if (!found) {
    return { status: 'function_not_found', message: `"${functionName}" was not found in ${order.join(', ') || 'any .gs file'}` };
  }

  // 2. Pick it in the function dropdown (open it by pressing the shown option, then press the target)
  if (selectedFn() !== functionName) {
    const shown = fnList().querySelector('[role="option"][aria-selected="true"]') || fnList();
    press(shown);
    await waitFor(() => fnList().getAttribute('aria-expanded') === 'true', 3000);
    await sleep(200);
    const target = fnOptions().find((o) => o.getAttribute('data-value') === functionName);
    if (target) press(target);
    await waitFor(() => selectedFn() === functionName, 3000);
  }
  if (selectedFn() !== functionName) {
    return { status: 'error', message: `Could not select "${functionName}" in the toolbar` };
  }

  // 3. Run and watch the execution log
  const before = readLogs();
  const dialogsBefore = new Set(dialogs());
  const announced = new Set();
  press(runButton());
  progress('started');

  const start = Date.now();
  let enabledSince = null;
  while (Date.now() - start < timeoutMs) {
    await sleep(500);

    // Authorization / permission dialogs need the user: tell the app, then keep waiting
    for (const dialog of dialogs()) {
      if (dialogsBefore.has(dialog) || announced.has(dialog)) continue;
      announced.add(dialog);
      progress('needs_attention', { message: dialog.innerText.trim().replace(/\s+/g, ' ').slice(0, 300) });
    }

    const rows = readLogs();
    // If the panel kept the previous run, only look at what was added
    const kept = rows.length >= before.length && before.every((b, i) => JSON.stringify(b) === JSON.stringify(rows[i]));
    const fresh = kept ? rows.slice(before.length) : rows;

    // The run ends with a notice at the same level as the "Execution started" notice
    if (fresh.length >= 2 && fresh[fresh.length - 1].level === fresh[0].level) {
      await sleep(300);
      const finalRows = kept ? readLogs().slice(before.length) : readLogs();
      return { status: finalRows.some(isError) ? 'error' : 'completed', logs: finalRows };
    }

    // Fallback (e.g. an error with no closing notice): Run stays enabled after logs appeared
    enabledSince = runButton() && !runButton().disabled ? (enabledSince ?? Date.now()) : null;
    if (fresh.length && enabledSince && Date.now() - enabledSince > 8000 && !dialogs().some((d) => !dialogsBefore.has(d))) {
      return { status: fresh.some(isError) ? 'error' : 'finished', logs: fresh };
    }
  }
  return { status: 'timeout', logs: readLogs() };
}
