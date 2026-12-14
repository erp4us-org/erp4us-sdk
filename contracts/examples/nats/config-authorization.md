# Scoped configuration messages: conformance example

Test fixtures for configuration messages on the shared NATS envelope. The `messaging-test` routes
and principals are synthetic; nothing here is a deployed route or provider.

## Rules

- Validate subject, envelope, single-valued headers and both wire versions (exactly `1.0.0`
  protocol and schema) before acting. The example uses a Core `get` and a JetStream `changed`
  notification.
- Deny unless trusted ingress policy authorizes the principal for the exact operation, tenant or
  `system` scope, and organization. `system` is never a tenant wildcard; a grant without an
  organization does not cover all organizations. `sourceService`, `actor`, headers, message IDs and
  the deduplication key are not proof of the publisher.
- `get` carries no revision. `changed` carries one positive integer revision (up to `i64::MAX`)
  and no values. Lower or equal to the confirmed revision is a no-op; newer, or no snapshot yet,
  triggers an authorized snapshot fetch. Only a validated newer snapshot in the same scope advances
  the confirmed state, and only to its own revision. Readers also reconcile on startup and
  periodically. Replay follows the same rules.

## Fixtures

- `config-authorization-cases.json`: each case starts from the named `query` or `changed` base,
  optionally overrides `subject`, shallow-overlays `headers`, `envelope` and `trusted` (headers set
  to `null` are removed). `payloadJson` replaces the payload bytes verbatim. `expected` is an
  offline decision; `snapshotRevision` is the pre-existing local state.
- `config-reconciliation-steps.json`: a sequence reusing the `changed` cases. `snapshot` absent
  means no query expected, `null` means unavailable, `[revision, value]` is a result;
  `snapshotScope` overrides the result scope. `restart` keeps only the confirmed state.

```sh
cargo test --locked -p erp4us-messaging --test wire shared_config
python3 -B tests/contracts/test_config_authorization.py -v
```
