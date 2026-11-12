# Security policy

Tridim's current build is a headless reference core plus an M1 Wayland
bootstrap. Do not expose its Unix sockets to other users or run it as root. The
3D layer socket is created with mode 0600; the Wayland socket is also restricted
to 0600 under a user-owned runtime directory. The headless layer broker checks
peer credentials; the Wayland host relies on filesystem permissions and does not
yet have xdg-activation/portal-mediated permissions.

## Reporting

Report vulnerabilities privately to the maintainers listed in the repository
metadata. Please include the protocol/version, a minimal reproducer, and whether
the issue affects the headless server or the (not yet shipped) Wayland backend.
Do not include window pixels, clipboard contents or session secrets in reports.

## Trust model

- Layer clients are separate processes with a capability set. Overlay,
  fullscreen and pointer lock are deny-by-default.
- Client content is untrusted: scene sizes are capped, JSON is size/depth
  limited, DMA-BUF formats are allow-listed, and no client shader/SPIR-V is
  loaded.
- Model assets are resolved through an allow-list; `..`, absolute paths and
  symlink escapes are rejected.
- Configuration/scripts are trusted local configuration. Rhai has operation and
  allocation limits but runs in-process in M0; process isolation is TD-021/M3.
- The lock screen, when it exists, is a separate `ext-session-lock-v1` client
  with no other content rendered while locked.

## Out of scope for 0.1.0

There is a real xdg-shell/wl_shm Wayland host, but no DRM/KMS session, dmabuf
import, portal, lock screen or session manager yet. Claims about those surfaces
are design-only unless stated in `docs/00-overview.md`. See
`KNOWN_LIMITATIONS.md`.
