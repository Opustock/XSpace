# Security

XSpace keeps the passwords of your agency accounts in your system's credential store (Keychain on macOS,
Credential Manager on Windows, Secret Service on Linux) and sends them only to the agency they belong
to.

To report a security problem, use GitHub's [private vulnerability
reporting](https://github.com/Opustock/XSpace/security/advisories/new), or email debi@elysiumx.org. Please don't open
a public issue for it. You'll get an answer within a week.

Releases are built by GitHub Actions from this repository, and each file carries an attestation of where it was built:
`gh attestation verify <file> -R Opustock/XSpace` checks it.
