# Development roadmap

1. Foundation (this scaffold): workspace, platform shells, ABI shape, storage design,
   fail-closed policy tests and CI. GitHub repository is private.
2. Encryption and unlock: reviewed format, key lifecycle, OS key stores, recovery,
   tests for tampering/wrong keys and locking. JNI packaging and native integration.
3. Vault UX: secure picker/import, encrypted thumbnails/metadata, albums, viewer,
   video streaming, explicit export and deletion controls.
4. Cloud: choose provider and authorization service, ciphertext-only upload/download,
   private object storage, encrypted local retry queue, integration/security tests.
5. Later: multi-device synchronization, key distribution, conflicts and background work.

Use GitHub issues and pull requests for subsequent work. CI is defined in
`.github/workflows/ci.yml`; branch protection and required-check rules remain to be
configured after the first successful run. Do not treat a scaffold build as release readiness.
