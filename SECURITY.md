# Security

Report a vulnerability privately through GitHub: on this repository, open **Security → Report a
vulnerability**. Please don't open a public issue for it.

Supported: the latest release. Fixes ship as a new release; re-run the install command to get it.

Each release's binaries carry a GitHub build attestation. To check that a binary was built by this
repository's release workflow:

```bash
gh attestation verify <downloaded-archive> --repo techguysServers/the-librarian
```
