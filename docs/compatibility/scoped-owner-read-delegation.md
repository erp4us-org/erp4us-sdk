# Scoped Inventory owner read — proposed ADR

**Status:** Non-normative Stage 01 experiment for [SDK #115](https://github.com/erp4us-org/erp4us-sdk/issues/115)
and [erp4us #39](https://github.com/erp4us-org/erp4us/issues/39). The reviewer
decision is whether to rehearse standards-based delegation on the pinned
Keycloak deployment. This proposal grants no permissions and defines no public
SDK API, route, or token issuance contract.

## Context

[Backend #382](https://github.com/erp4us-org/erp4us/issues/382) keeps immutable
buy allocations with Inventory. In
[Backend #420](https://github.com/erp4us-org/erp4us/pull/420) at
[`8dc4d743`](https://github.com/erp4us-org/erp4us/commit/8dc4d743fcf29251cc959edebd7b1e4d8f70f897),
Procurement sends a caller bearer and a separate Procurement bearer on a
test-only loopback channel. Inventory checks two grants against the same
scope, requires a specific, distinct Procurement actor, and looks up the
exact saved allocation. Procurement checks the bounded, `no-store` owner reply
and its frozen demand pins before the internal claim. This establishes the
owner behavior under fixture identity. It leaves the original caller bearer
reusable at its existing audience and does not bind both actors and the
target in one issuer-verified proof. The second fixture header has no place
in a public contract.

The Backend revision
[pins](https://github.com/erp4us-org/erp4us/blob/8dc4d743fcf29251cc959edebd7b1e4d8f70f897/Cargo.toml)
`erp4us-identity` at `b726c8774d8e596ab289e45ea41fd1f0a001bdbb`; Inventory and
Procurement consume that API. The SDK's `Auth` verifies an issuer RS256
signature, issuer, configured audience membership, access-token kind and
validity, then resolves the issuer subject via operator policy. `authorize`
checks tenant, organization and permission and returns `Scope`. Its public
fields are useful as a result, but passing a `Scope` between services does
not prove provenance. Neither an ordinary token's matching `aud` nor an
`azp` client identifier proves delegation.

## Proposed proof for this one read

Procurement presents one exchanged access token to Inventory. Use
[OAuth token exchange (RFC 8693)](https://www.rfc-editor.org/rfc/rfc8693)
for caller and current actor, a single dedicated Inventory peer audience, and
[OAuth mTLS certificate binding (RFC 8705)](https://www.rfc-editor.org/rfc/rfc8705)
to prevent another presenter from reusing a copied token. TLS must also
authenticate the Inventory endpoint; no redirects, onward token forwarding,
or fallback to an ordinary route. The synthetic profile uses the following
claims; their local identifiers and field shape are provisional.

| Proof input | Owner check |
|---|---|
| Signed access token with `iss`, `aud`, `iat`, `exp` | Pinned issuer/key policy; `aud` contains only `inventory-buy-allocation-owner` (JWT string or singleton array); `iat <= now < exp` and lifetime at most 60 seconds. Honor `nbf` when present. |
| `sub` and `act.sub` | Same-issuer caller and current Procurement service account, resolved separately through operator policy. Require the exact configured Procurement subject and distinct, non-nil actor IDs. If given, `act.client_id` must match Procurement. No cross-issuer actor or actor chain in this slice. |
| `cnf["x5t#S256"]` | Must match the certificate thumbprint from the authenticated Procurement channel, never a request-supplied identity header. |
| One `authorization_details` entry ([RFC 9396](https://www.rfc-editor.org/rfc/rfc9396) shape) | `type` is `inventory.buy-allocation.read`; `target` contains the required, non-nil UUIDs `tenant`, `organization`, `order`, `line` and `allocation`. They match the exact owner request. These details are signed by the issuer; the HTTP selectors alone carry no authority. |
| Owner grant policy | Caller requires `inventory.material-plan.read`; Procurement independently requires `inventory.material-plan.buy-allocation.peer-read` in the exact same tenant and organization. No hierarchy-derived grant. |

Inventory rejects absent, invalid or expired proof before any lookup and
denies mismatched actors, scope, target or operation, or either missing grant.
The owner still resolves the immutable, scoped buy allocation; Procurement
still verifies the returned plan and frozen demand pins. A retry of the same
read by the same certificate holder is allowed while the proof and grants
remain valid. This is sender constraint, not single-use replay tracking.
Tokens, claims and sensitive headers never enter logs, traces, errors or
business data. Denials can carry a fixed reason category without proof contents.

## Alternatives and decision evidence

| Approach | Tradeoff |
|---|---|
| Existing Keycloak-compatible access tokens and two scoped grants | Reuses the existing verifier and the joined #420 owner evidence. Independent bearers do not establish delegated intent or block reuse of the caller credential. Keep this in the fixture. |
| Keycloak token exchange with explicit delegation and narrow audience | Reuses OAuth, the trusted issuer and JWT verification. [Standard exchange](https://www.keycloak.org/securing-apps/token-exchange#_standard-token-exchange) supports audience downscoping; audience alone is insufficient. Current [Keycloak documentation](https://www.keycloak.org/securing-apps/token-exchange#_token-exchange-delegation) describes `may_act`/`act` and service-account delegation as a preview. The [Backend rehearsal pins Keycloak 26.8.2 with a Guava patch](https://github.com/erp4us-org/erp4us/blob/8dc4d743fcf29251cc959edebd7b1e4d8f70f897/compose.preview-identity.yaml). Neither that documentation nor #420 establishes support on that pin for delegation, the required signed details and certificate binding together. |
| Ordinary caller bearer over Procurement mTLS | Removes the second bearer and proves the live peer's identity. It still cannot show that the issuer authorized this caller for this delegate and exact target, and the original bearer remains reusable at its existing audience. |
| Procurement client credentials or direct caller read | Client credentials authenticate Procurement but give Inventory no verified caller or delegated intent. A direct caller read removes delegation entirely if owners can redesign the flow, but cannot prove Procurement's peer authority for this internal handoff. |
| Application-signed assertion or opaque handle | Could bind the exact target, but adds a trust relationship and issuance lifecycle or shared online state. Defer while the standard exchange route is viable; do not make Procurement its own delegation authority. |

Proposed decision: keep this proof opt-in and test-only; rehearse a standards-based
exchange only after Identity/Platform and the owners agree on issuance and
trust. For Keycloak, the source caller token must be intended for Procurement
as the exchange requester; do not broaden the audience of ordinary API tokens.
The issuer must derive or validate caller consent/authority and downscope
the request, authenticate Procurement, cap proof expiry at the earlier of
the source token bounds and the short lifetime, and deny re-exchange. RFC 9396
supplies the authorization-details shape; how the issuer authorizes and includes
those details in this exchanged JWT still needs evidence. It must not merely
sign client-supplied details. Before adoption,
prove those properties on the exact Keycloak revision with real authenticated
channels and Inventory/Procurement owners. If it cannot issue this bound proof
without an unsupported or disproportionate extension, bring that evidence
back to #39 for a decision. Removing the prototype needs no migration; the
current bearer APIs, grants, backend pin and payload contracts are unchanged.

## Executable evidence

```sh
cargo test --locked -p erp4us-identity scoped_owner_read
```

The test module uses the SDK's JWT verification and scoped grant matcher, with
a synthetic issuer/key and a supplied stand-in for verified TLS state. It
exercises a bound read, retry, audience isolation and fail-closed authorization
before lookup. It does not issue through Keycloak, terminate TLS, or read an
allocation from Inventory. The owner audience is reserved for exchanged proofs
and must stay disjoint from every ordinary API audience.
