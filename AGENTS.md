# Agent notes for Sensei

## Secrets live in the encrypted catalog

The catalog (`sensei.db`) is encrypted with SQLCipher, so it is the place to
keep secrets such as API tokens and integration credentials. Store them as
connection settings in the catalog (see `src/catalog/connections.rs`), not in
the system credential store.

The credential store holds exactly one entry: the catalog key.

- Service `com.iwonderdesigns.sensei`, account `catalog-key`
  (`src/catalog/encryption.rs`).
- macOS: the login Keychain. Windows: Credential Manager. Linux: the Secret
  Service. A headless Linux session may supply the key with
  `SENSEI_CATALOG_KEY` instead.

Do not add another keyring entry for a new feature. If an older version left
a secret in the credential store (for example the Notion token under
`notes:{id}`), read it only to move it into the catalog, then delete the entry
once the catalog has saved it.

Never print, log, or show secrets from the catalog. Redact them in `Debug`
output, as `notes::config::Connection` does for its token.
