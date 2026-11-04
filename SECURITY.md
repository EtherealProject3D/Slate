# Security development policy

Do not store real private media in this scaffold. No cryptography is implemented.
No plaintext cloud media is permitted, including previews, thumbnails and metadata.

Before enabling import/upload, require reviewed authenticated encryption and envelope
parsing; wrong-key/tampering/truncation/reordering tests; key generation, wrapping,
rotation and recovery; platform secret-store integration; bounded memory/media
handling; lock lifecycle and logging review; cloud authorization isolation tests.

Secrets, keystores, signing keys, personal media and cloud credentials must never
be committed. Use synthetic fixtures. Release signing and distribution are deferred.
Report security problems privately to the repository owner; do not post secrets or
private media in issues. A dedicated private disclosure channel is not configured yet.
