# 11 — Traceability from the original brief to the current design

The original brief ([10-original-brief](10-original-brief.md), attachment
sha256 `d5d213dd…`) is the source of the project's goals. This document maps
each concept to its current design or implementation, flags intentional
deviations, and records the gaps that were not yet in the TD list. The
normative status remains [00-overview](00-overview.md),
[07-milestones](07-milestones.md) and [KNOWN_LIMITATIONS](../KNOWN_LIMITATIONS.md);
the brief itself is advisory.

Legend: **✅** implemented and tested; **◐** partial (core exists, integration
missing); **○** design only; **⚠** intentional deviation with a recorded
decision.

## 1. Positioning and core principles

| Brief requirement | State | Where / gap |
| --- | --- | --- |
| True 3D scene; Blender-like orbit/pan/zoom/focus/overview | ✅ | `tridim-core` scene/camera/layouts, tests; docs/00 |
| Rust, Linux/Wayland | ✅ | workspace, Smithay, CPU reference |
| Complete, not a demo; every gap explicit with a path | ◐ | TD-001…TD-028; `KNOWN_LIMITATIONS.md` |
| Touch first-class, same semantics as mouse/keyboard | ✅ core / ◐ hardware | gesture engine + tests; host touchscreen + 1.25x scaling validated with a synthetic device (docs/08 §6.3); physical-finger matrix still open |
| Highly customisable (layouts, camera, gestures, rules, shaders), hot reload | ✅/◐ | KDL + Rhai, TD-013 for remaining wiring |
| Existing 2D apps as planes, unmodified | ✅/◐ | xdg-shell/wl_shm, popups, subsurfaces; DRM/GPU/config-resize in TD-001/002 |
| DE suite in 3D (panel, launcher, notifications, lock) | ◐ | models/hit tests only; TD-012/TD-023 |
| Typed, versioned 3D layer API | ✅ v1 / ◐ content modes | `tridim-api` protocol 1.0; glTF TD-015, DMA-BUF TD-002 |

## 2. Technical baseline and niri comparison

| Brief requirement | State | Where / gap |
| --- | --- | --- |
| Smithay-based Wayland compositor | ✅ | `tridim-wayland`, real-client tests |
| Renderer uses **wgpu** with switchable backend | ⚠ | Production target is **Vulkan primary + GLES fallback**, CPU for tests; rationale in [01-architecture §3.5](01-architecture.md). wgpu hides modifier/direct-scanout control. Revisit only if the wgpu constraint is non-negotiable |
| Single event loop + render thread + per-output rendering; scene updates by message passing | ◐ | Architecture documented (docs/00 §2, docs/01 §2) but code shares `Arc<Mutex<Runtime>>` and renders on the frontend/bench thread; **TD-028** |
| Workspace = 3D bounding box, windows = objects inside | ◐ | Workspaces are numeric tags; layouts place windows in 3D. No per-workspace bounds/culling semantics yet (design follow-up, not scheduled) |
| KDL config, hot reload, diagnostics | ✅ | `tridim-config`, tests, CLI watcher |
| niri-`msg`-style IPC: query/action/subscribe | ○ | Not implemented; only the 3D layer socket exists; **TD-027** |
| IPC relation to the 3D API (same protocol, different namespace?) | ◐ | Documented boundary: 3D layer protocol is content/input, not WM control. A unified namespace is a design decision for TD-027 |
| Crate layout `tridim-scene`/`input`/`ipc`/`compositor`/`config`/`api`/`de` | ◐ | Current split: `core` (scene/input/picking), `compositor`, `wayland`, `api`, `config`, `de`, `cli`, `nested`. Boundaries documented in docs/05; extraction is optional refactoring, not a behaviour gap |
| Ownership maps to scene/client lifetime; small `unsafe` surface; thiserror/anyhow split | ✅/◐ | Runtime single-writer intent documented; code uses a mutex; unsafe confined to fd/dmabuf/ffi; errors split by layer |
| Unit, scene-invariant, headless integration, touch replay tests | ✅/◐ | 100 tests incl. proptest/insta, socket e2e, real clients; fuzz and criterion benches are not present (test-infrastructure follow-up) |

## 3. Required deliverables

| Brief section | State | Where / gap |
| --- | --- | --- |
| 3.1 Process model, render pipeline, platform backends, availability checklist | ✅ design / ◐ code | docs/00–01; code covers the reference subset; DRM/GPU in TD-001/002 |
| 3.2 Unified input, gesture table, 3D picking, direct manipulation, touch+2D/DE, palm rejection | ✅ core / ◐ hardware | docs/03; core engine and tests; libinput/DRM and on-device tuning pending |
| 3.3 3D API: declarative layer, content submission (glTF / DMA-BUF / client render), input routing | ✅ v1 / ◐ | docs/02; scene-description + fd transport; glTF TD-015, DMA-BUF TD-002 |
| 2.8 QA: scenario/headless/contract/fuzz/perf/QA matrix | ◐ | docs/08; no cargo-fuzz/criterion yet; VM/app matrix partial (TD-019) |

## 4. Gaps added by this audit

- **TD-027** — no general control IPC (`tridim msg` query/action/subscribe);
  the only socket is the 3D layer protocol.
- **TD-028** — no render thread/immutable snapshot; runtime is shared behind a
  mutex and rendering runs on the caller/frontend thread.

Not promoted to a TD yet (need a design decision): workspace-as-3D-bounding-box
semantics, crate extraction, fuzz/criterion infrastructure.

## 5. Recommended order

1. Finish the P0 DRM/KMS + libinput/seat slice (TD-001) so the session is real.
2. Implement TD-028 (single-writer snapshot + render thread) before the GPU
   renderer; otherwise the Vulkan path inherits the mutex/render coupling.
3. Implement TD-027 (control IPC) before the shell process (TD-012), which needs
   a stable query/action/subscribe surface.
4. Then GPU/dmabuf (TD-002), IME/DnD/session (TD-003/004/005/008), and the QA
   matrix.

The wgpu deviation should be confirmed explicitly by the project owner; the
current documents justify Vulkan/GLES for modifier and scanout control, but the
original brief names wgpu.
