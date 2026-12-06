# Tridim documentation

| Document | Contents |
| --- | --- |
| [00-overview](00-overview.md) | one-page architecture, process model, full availability matrix |
| [01-architecture](01-architecture.md) | Smithay/Wayland, renderer, outputs, session, security, Windows/macOS |
| [02-api-spec](02-api-spec.md) | 3D layer protocol 1.0, types, messages, errors, Rust/Python clients |
| [03-input-touch](03-input-touch.md) | unified input, gesture table, picking/depth ambiguity, IME/touch mapping |
| [04-config-scripting](04-config-scripting.md) | KDL schema, hot reload, four worked examples, Rhai hooks |
| [05-implementation](05-implementation.md) | module notes, DMA-BUF, IME, performance, risks |
| [06-de-suite](06-de-suite.md) | panel/launcher/notifications/lock, touch, process boundaries |
| [07-milestones](07-milestones.md) | M0–M3, exit criteria, issue map |
| [08-qa](08-qa.md) | automated/manual tests, VM rule, defect severity, release checklist |
| [09-packaging](09-packaging.md) | deb/rpm/Arch artifacts, contents, install/verify |
| [10-original-brief](10-original-brief.md) | the original project brief (source, advisory) |
| [11-brief-traceability](11-brief-traceability.md) | brief → design/TD traceability, deviations and gap audit |
| [HANDOVER](HANDOVER.md) | next-maintainer guide: environment, git workflow, known traps, backup/restore |
| [KNOWN_LIMITATIONS](../KNOWN_LIMITATIONS.md) | authoritative user-visible gap list (TD-*) |

Normative code: `crates/tridim-api` for the protocol, `crates/tridim-config` for
the schema, `crates/tridim-core` for geometry/input invariants.
