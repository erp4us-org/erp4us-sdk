# Python Article observer

This example supports the independent service journey in
[erp4us#20](https://github.com/erp4us-org/erp4us/issues/20). It consumes Master
Data's Article Registered event using the SDK's existing independent reader.

## Manifest handoff

The backend's public revision
[`54c17254677c7159e20c502fc682baeb0cc23194`](https://github.com/erp4us-org/erp4us/commit/54c17254677c7159e20c502fc682baeb0cc23194)
contains the [service manifest schema](https://github.com/erp4us-org/erp4us/blob/54c17254677c7159e20c502fc682baeb0cc23194/contracts/schemas/service-manifest-v1.json),
the [Master Data reference manifest](https://github.com/erp4us-org/erp4us/blob/54c17254677c7159e20c502fc682baeb0cc23194/contracts/manifests/master-data-v1.json),
and the [draft protocol](https://github.com/erp4us-org/erp4us/blob/54c17254677c7159e20c502fc682baeb0cc23194/docs/specifications/business-service-protocol.md#service-manifests).
The schema requires OpenAPI and live/ready paths. The protocol requires
references to resolve within a vetted immutable bundle without external
fetching. Publisher text and messaging declarations confer no authority.

For the future backend/Platform slice, review and package a manifest with
OpenAPI for `/health/live` and `/health/ready`, empty business capabilities and
entities, and a `consume` declaration for
`v1.business.{tenantId}.master-data.event.article.registered.v1`: business
layer, JetStream, at-least-once, `=1.0.0` independently on both wire axes.
Resolve its contract reference to the unchanged Master Data Article schema
and its relative envelope dependency within the vetted bundle. Bind that
bundle's digest to reviewed publisher and deployment identities, grant only
the assigned scope and pull/ack permissions, and verify discovery and removal
under operator activation and deactivation. This checkout supplies the runtime
handoff; registry validation, grants and operator lifecycle remain with
backend/Platform.
