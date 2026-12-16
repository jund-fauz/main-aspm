# ASPM Privacy Policy

Last updated: December 17, 2026

This policy covers **ASPM (Apps Script Project Manager)**, a Windows app published by JundFauz.

## Summary

ASPM works on your computer. It has no analytics, telemetry or advertising, and it does not send your
data to the developer. The developer does not operate any server that receives data from the app.

## Data the app uses

- **Project list and settings.** Script IDs, local folder paths, versions, timestamps and preferences are
  stored in `%USERPROFILE%\.clasp_automator_config.json` and `%USERPROFILE%\.clasp_automator_settings.json`.
- **Apps Script project files.** ASPM reads, writes and deletes files in the project folders you add, in
  order to clone, clean and push them.
- **Activity log.** The log in the app window can contain project names, script IDs, command output and
  function results. It is shown on your screen.

## Google services

ASPM runs [clasp](https://github.com/google/clasp), Google's command-line tool, which you install separately.
When you list, clone or push projects, clasp sends and receives your Apps Script project data directly
between your computer and Google. Sign-in happens in your browser, and clasp stores the resulting
credentials on your computer. Google handles this data under the
[Google Privacy Policy](https://policies.google.com/privacy).

## Optional integrations on your computer

- **ASPM Bridge (Chrome extension).** To run a function, ASPM exchanges the request, progress and results
  with the extension over a connection that only accepts programs on the same computer (`127.0.0.1`).
  The extension also tells ASPM which Apps Script projects are open in Chrome tabs.
- **WebStorm plugin.** The plugin can exchange project information and commands with ASPM over the same
  local connection.

## Sharing

The developer does not collect, sell or share your personal data. Data leaves your computer only through
the Google services described above, when you use those features.

## Deleting your data

Delete the two JSON files listed above to remove ASPM's project list and settings. Uninstalling the app may
not remove these files or your project folders. To remove clasp's credentials, run `clasp logout`. You can also
revoke clasp's access in your [Google Account](https://myaccount.google.com/permissions).

## Microsoft Store

If you install ASPM from the Microsoft Store, Microsoft may process data such as installs and crash reports
under the [Microsoft Privacy Statement](https://privacy.microsoft.com/privacystatement), and may give the
developer reports about them.

## Changes and contact

Changes to this policy are published on this page with a new date. For questions, open an issue at
<https://github.com/jund-fauz/main-aspm/issues>. Issues are public, so do not include personal information.
