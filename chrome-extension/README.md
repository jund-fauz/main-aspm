# ASPM Bridge (Chrome extension)

Lets **Apps Script Project Manager** run an Apps Script function in Chrome by driving the
script editor (open the file, pick the function, press Run, read the Execution log).

## Install

1. Open `chrome://extensions` and turn on **Developer mode**.
2. Click **Load unpacked** and choose this `chrome-extension` folder.
3. Do this in every Chrome profile whose Google account owns scripts you want to run.

## Use

1. Start the app. Within ~30 s the extension connects (badge shows **ON**, the app shows
   "Chrome: connected").
2. Click a project's **Run** button, pick a function, then **Run in Chrome**.
3. The run goes to the Chrome profile that already has that project's editor open; otherwise to
   the profile you used last, which opens the editor tab itself.
4. If Google asks for authorization, the tab is brought to the front and the app shows a
   notice. Confirm in Chrome; the run continues and the result appears in the app log.

## Notes

- The app listens on `127.0.0.1:47821` and only accepts connections from Chrome extensions.
  To change the port, edit `PORT` in `src/bridge.rs` and in `background.js`.
- After a successful **Push**, the app tells the extension to reload every open editor tab of
  that project, so the editor shows the pushed code. Tabs in the middle of a run are skipped.
- If the editor can't be switched to the file that defines the function, the tab is brought to
  the front and the run waits up to 2 minutes for you to open that file yourself.
- "Reload the editor tab first" is on by default: an open editor shows old code after a Push,
  and pressing Run there would save that old code back over the push.
- The extension relies on the editor's internal element IDs (`jsname`). If Google changes the
  editor and runs start failing with "editor didn't load" or "function not found", these
  selectors in `background.js` need updating.
