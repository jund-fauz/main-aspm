async function refresh() {
  const { connected, port } = await chrome.runtime.sendMessage({ type: 'status' });
  document.getElementById('status').className = connected ? 'on' : '';
  document.getElementById('text').textContent = connected
    ? `Connected to the app (port ${port})`
    : `App not running (looking on port ${port})`;
}

document.getElementById('reconnect').addEventListener('click', async () => {
  await chrome.runtime.sendMessage({ type: 'reconnect' });
  setTimeout(refresh, 800);
});

refresh();
