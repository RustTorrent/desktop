# Security reports

Use [private vulnerability reporting](https://github.com/RustTorrent/desktop/security/advisories/new) for security concerns in the latest Windows release. Include the version, Windows build, expected behavior and a minimal reproduction with synthetic data. Leave out real magnet links, private tracker URLs, keys, local paths, IP addresses and personal files.

For ordinary bugs, use the [issue forms](https://github.com/RustTorrent/desktop/issues/new/choose). Check screenshots and log excerpts for identifying information before posting.

## Release checks

Compare the SHA-256 digest of the downloaded Windows installer to the release checksum file. The built-in updater also checks a detached signature against the public key shipped with the client. The Windows installer is distributed without an Authenticode certificate.
