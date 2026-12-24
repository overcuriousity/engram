# Security

Report vulnerabilities privately through GitHub: **Security → Report a vulnerability** on this repository. Do not open public issues for security problems.

Supported: the latest release.

## Nextcloud reminders

Only if a person sets it up in Settings, engram connects to the Nextcloud server entered there,
about once a minute, and writes to it.

- The app password is stored in the control database (`control.db`) in plain text, as the Gotify
  token is, and is therefore in every backup. Create a separate app password for engram, so it can
  be revoked in Nextcloud on its own. After **Remove** it is erased once the ten minutes for Undo
  are over; older backups still hold it.
- With an `http://` address the password and the entries travel unencrypted. An address without a
  scheme means `https://`.
- Only the entered server is contacted; a redirect to another one is refused, and so are
  `localhost` and loopback, link-local or unspecified addresses. A host name that resolves to
  engram's own machine is not caught. Private network addresses are allowed.
- The text of synced to-dos becomes notes and reaches the models engram is configured with.
  Titles, openings and links of engram's reminders are sent to Nextcloud.
- Errors and logs carry no entry titles or text, server address, user name or password.
