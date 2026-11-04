# Roadmap

1. Foundation: private repository, Rust workspace, native platform shells and CI.
2. Local encrypted-photo milestone: core envelopes and passphrase/recovery slots,
   DPAPI/Keystore device factors, create/import/lock/unlock/view flows, lifecycle
   protection, JNI packaging and synthetic integration tests. Current implementation.
3. Hardening and vault UX: device testing, security review, password confirmation,
   recovery export/restore, authenticated manifest, master-key rotation, album/list
   UX, orientation handling, secure thumbnails, deletion and explicit exports.
4. Cloud: choose provider, user-scoped authorization, ciphertext-only transfer,
   encrypted retries, isolation tests, backup/restore and interrupted-transfer handling.
5. Later: authenticated streaming/video, multi-device synchronization and conflicts.

Use GitHub branches, pull requests and CI for development. Branch protection and
release signing remain unconfigured. A passing build is not production security approval.
