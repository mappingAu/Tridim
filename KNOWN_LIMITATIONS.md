# Known limitations and gaps (v0.1.0 / M0)

Tridim v0.1.0 is a **headless reference core**, not a complete desktop session.
The design documents cover the missing production surfaces; this file is the
authoritative, user-visible gap list. Every `◐`/`○` row in
[`docs/00-overview.md`](docs/00-overview.md) maps to an issue below.

Severity: **S1** blocks daily use, **S2** blocks a major feature, **S3**
polish/edge case. All S1/S2 items have a milestone and acceptance test.

| ID | Severity | Limitation | Current behavior / workaround | Completion path |
| --- | --- | --- | --- | --- |
| TD-001 | S1 | No DRM/KMS session, real outputs, configure/resize or popup hosting | `tridim drm-demo` proves direct DRM/KMS dumb-buffer scan-out on the VM's VMSVGA output (4096×2160, dirty-FB) and can host a real `foot` client through `WaylandHost` (windows=1, textures=9), but there is no seat/session manager or libinput path yet; real xdg-shell/wl_shm clients connect to a Smithay socket with one static 1920×1080 wl_output, map into CPU scene planes, and receive keyboard/pointer/touch (verified by a real client test); there is no DRM presenter, multi-output manager, xdg-activation, configure-resize policy, decorations or popups | M1: DRM/KMS + outputs + configure/decorations + activation; nested presenter validation TD-025 |
| TD-002 | S1 | No GPU renderer or DMA-BUF import; software renderer and wl_shm only | `render` produces deterministic PNGs at low performance; the Wayland host advertises wl_shm and does not advertise linux-dmabuf; API descriptors are not sampled | M1: Vulkan renderer, `zwp_linux_dmabuf_v1`, EGLImage/VkImage import, explicit modifiers, fence handling; GLES fallback M3 |
| TD-003 | S2 | IME/text-input in 3D not integrated | API text-input event type and `caret_uv` exist; no candidate window placement | M2: text-input-v3/input-method-v2, caret plane projection, candidate billboard clamping; test with fcitx5/ibus |
| TD-004 | S2 | Clipboard/primary bridged only for Wayland data-device clients; no portal/data-control fallback, MIME allow-list or 3D API bridging | `wl_data_device_manager` v3 and `zwp_primary_selection_device_manager_v1` are advertised; selection follows keyboard focus and Smithay relays bytes client-to-client. A two-client real-client test copies `text/plain` end to end, and foot 1.28 now starts and receives input. The compositor neither inspects nor stores clipboard contents; there is no data-control/portal fallback, no MIME allow-list, and 3D layer `clipboard` offers are not wired to the data device | M2: data-control + portal fallback, MIME allow-list, bridge API clipboard offers to a data source, Flatpak/browser paste matrix |
| TD-005 | S2 | Drag and drop not implemented | API DnD types, ray/UV mapping design | M2: DnD state machine, 3D target hit testing, drag icon, tests |
| TD-006 | S2 | No notification daemon or desktop notification integration | DE notification models and placement only | M2: `org.freedesktop.Notifications` service, history/DND, action activation, touch |
| TD-007 | S1 | Multi-monitor/mixed-DPI/VRR not implemented | viewport abstraction is single-output; all math is scale-aware | M1/M3: per-output cameras/viewports, fractional-scale protocol, VRR policy; two-screen VM tests |
| TD-008 | S2 | Session save/restore absent | `instance_key` and snapshot type exist | M2: versioned journal, systemd scopes, client re-handshake/activation tokens |
| TD-009 | S2 | Crash recovery absent | server cleans up layers when a client disconnects; no compositor watchdog | M2: supervisor, journal, backoff/relaunch, client reconnect protocol |
| TD-010 | S2 | Lock screen and power integration absent | `de.lock-on-suspend` config flag and models only | M2: ext-session-lock-v1, logind, PAM helper, idle/suspend policy |
| TD-011 | S2 | No AT-SPI bridge | `tridim a11y` prints a practical flat tree with screen rects/depth | M3: AT-SPI2 registry bridge, roles/names, spatial navigation announcements |
| TD-012 | S2 | DE shell is models, not a running shell | panel/launcher/notification geometry, hit tests; no GTK/Qt process | M2: `tridim-shell` process, layer API/Wayland shell surfaces, settings app |
| TD-013 | S3 | Script hooks not all wired into the runtime | Rhai host validates rule/curve/gesture/layout hooks; runtime currently uses KDL gesture map and glob rules | M3: script predicate evaluation, gesture mapper, camera curve, custom layout registry |
| TD-014 | S3 | WM-level gesture forwarding to clients is incomplete | App-owned 3D touch streams emit non-consuming Tap/Pan/Pinch/Rotate observer events; gestures that start on WM chrome are not mirrored to a client | M2: optional mirror of WM gestures for clients that opt in; acceptance: pinch/rotate reach a 3D layer |
| TD-015 | S3 | glTF/GLB/OBJ importer absent | model protocol and asset allow-list only | M2: gltf crate + texture upload + bounds/animations |
| TD-016 | S2 | HDR/VRR/direct scanout absent | renderer contract documented | M3: wp-color-management, 10-bit, VRR, direct scanout policy |
| TD-017 | S3 | Observability limited to bench output and debug `--probe-layers` | frame timings p50/p99, e2e logs | M3: tracing spans, frame ring buffer, touch/API trace, `tridim debug` |
| TD-018 | S2 | Performance is unproven on GPU; CPU p99 gate is generous | bench gate runs the CPU renderer | M1/M3: GPU frame budgets, latency histograms, CI hardware profile |
| TD-019 | S2 | Real-application smoke matrix not executed | `weston-terminal` and `foot` run in the nested VM; browser/IDE/video apps and the clipboard/DnD matrix are still pending | M1/M2: terminal/browser/IDE/video/IME/DnD/clipboard matrix in VM |
| TD-020 | S3 | Windows/macOS backends and VR/SpaceMouse mappings absent | core is platform-independent; mapping design in touch spec | M3: capture backends, HID mappings, manual VR checklist |
| TD-021 | S3 | Packages are unsigned and not bit-reproducible | real deb/rpm/Arch artifacts built locally | M3: signing, `SOURCE_DATE_EPOCH`, provenance/SBOM |
| TD-022 | S3 | Pick masks are bounding-box based | alpha-shaped content is pickable in its box | M2: per-surface alpha hit mask / client-provided pick region |
| TD-023 | S3 | DE panel is rendered by the reference renderer but is not a live shell surface | visual model and hit-test math | M2/TD-012 |
| TD-024 | S3 | Some layout/camera script examples are validated, not applied | `camera-inertia.rhai` demonstrates the hook | M3/TD-013 |
| TD-025 | S2 | Nested presenter validated only under Xvfb; touch and a real-app matrix are not yet exercised | `tridim-nested` runs in the Fedora 45 VM under Xvfb: it hosts weston-terminal, renders it in the 3D scene, routes pointer and keyboard input (letters, Shift/uppercase, punctuation, Enter), survives resize and exits cleanly on `WM_DELETE_WINDOW`; foot 1.28 now starts and receives input with clipboard/primary advertised; the browser/IDE matrix and touch remain | M1/M2: run the full VM checklist in docs/08-qa.md with touch and foot/Firefox/IDE once TD-004/TD-026 land; record results |
| TD-026 | S2 | No server-side decorations or xdg-decoration negotiation | `xdg_popup` and `wl_subsurface` are now composited as scene children of their parent window (correct offsets, depth, input routing and `popup_done` dismissal, verified with a real `wayland-client` popup + subsurface test); popup positioner `constraint_adjustment` is not applied (popups stay glued to the window plane even near its edge); no `zxdg_decoration_manager_v1` global and no decoration rendering, so GTK/Qt clients use CSD shadows/title bars and non-CSD clients run undecorated | M2: advertise `zxdg_decoration_manager_v1` and draw server-side title bars/frames, or move window chrome into the shell (TD-012) |

| TD-027 | S2 | No general control IPC (niri-msg-style query/action/subscribe) | The only socket is the 3D layer protocol; there is no `tridim msg` client, window-management action channel or event subscription | M2: control socket + versioned JSON protocol, query windows/workspaces/focus, actions, subscriptions; decide its namespace relation to the 3D layer API |
| TD-028 | S2 | No render thread or immutable frame snapshot; the runtime is mutex-shared | Frontends/bench call the renderer on their own thread while holding the runtime lock; the target design is a single-writer scene, a snapshot channel, a render thread and per-output pacing | M1/M2: command queue + snapshot + render thread + frame pacing; prerequisite for the GPU path |

## Scope notes

- **Not a demo.** The implemented parts are exercised by unit, property,
  snapshot, socket e2e, pixel-regression and performance tests. The missing
  parts are integration surfaces that require hardware/Wayland, not mock logic.
- **Do not run Tridim on a host display** while evaluating this build. Use
  headless commands or a VM/container as described in the QA plan.
- The package contains the `tridim` headless tool, not a login-session
  replacement, until TD-001/TD-002 close.

## Adding a gap

If a limitation is discovered, add a row here, an entry in the availability
matrix, and a milestone acceptance test in the same change. A limitation
without a path is not accepted for release.
