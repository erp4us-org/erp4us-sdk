---
name: erp4us-engineering
description: Apply the erp4us engineering workflow before any non-trivial code, configuration or architecture change.
---

Required reading: [standards and precedence](https://github.com/erp4us-org/erp4us/blob/main/docs/engineering/README.md), [principles](https://github.com/erp4us-org/erp4us/blob/main/docs/engineering/principles.md), [contributor workflow](https://github.com/erp4us-org/erp4us/blob/main/docs/engineering/agent-workflow.md).

1. Identify the actor, desired outcome, authoritative requirement, and accepted decisions.
2. Check GitHub issues, active PRs and comparable code. Select the skills for every touched boundary.
3. Deliver the smallest complete change. Follow the [SDK check guidance](../../../README.md#standalone-development-and-checks) for focused local checks and hosted candidate CI; consult the upstream [checks](https://github.com/erp4us-org/erp4us/blob/main/docs/engineering/quality-gates.md) and review the diff. Prefer the pinned development image for applicable checks and report any use of the native fallback.

Never infer acceptance from a draft or bypass a failing gate.

**Done:** the Definition of Done is satisfied; the handoff differentiates passing, blocked and not-run checks.
