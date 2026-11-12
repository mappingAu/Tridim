# 09 — Build artifacts and packaging

The 0.1.0 packages contain the **working headless reference core**: the
`tridim` CLI, configuration/scripts/shaders, protocol docs, deterministic
renderer and documentation. They do **not** replace a Wayland login session.
Shipping a package that advertises a session while TD-001/TD-002 are open would
be misleading; the session `.desktop` entry and display-manager integration are
intentionally deferred to M1.

## 1. Artifacts

`packaging/build-packages.sh` produces:

| Artifact | Format | Architecture | Built by |
| --- | --- | --- | --- |
| `dist/tridim_0.1.0_amd64.deb` | Debian binary package | amd64 | `ar` + control/data tarballs, no `dpkg-deb` required; Depends includes libxkbcommon0 |
| `dist/tridim-0.1.0-1.x86_64.rpm` | RPM binary package | x86_64 | `rpmbuild -bb` with a private topdir |
| `dist/tridim-0.1.0-1-x86_64.pkg.tar.zst` | Arch package | x86_64 | staged `.PKGINFO` + zstd tar (`.MTREE` when bsdtar exists) |
| `dist/SHA256SUMS` | checksums | — | `sha256sum` |
| `dist/tridim-0.1.0-source.tar.gz` | source tarball for Arch/CI | — | tar of workspace (no target/toolchain) |
| `dist/stage/` | staged rootfs | — | reuse for inspection |

The three package formats contain the same staged tree.

## 2. Package contents

```text
/usr/bin/tridim
/usr/bin/tridim-nested
/usr/share/tridim/tridim.kdl
/usr/share/tridim/scripts/{video-pin,arc-wall,camera-inertia}.rhai
/usr/share/tridim/shaders/sky.wgsl
/usr/share/doc/tridim/README.md
/usr/share/doc/tridim/KNOWN_LIMITATIONS.md
/usr/share/doc/tridim/CHANGELOG.md
/usr/share/doc/tridim/SECURITY.md
/usr/share/doc/tridim/LICENSE-MIT
/usr/share/doc/tridim/LICENSE-APACHE
/usr/share/doc/tridim/preview.png
/usr/share/doc/tridim/wayland-preview.png
/usr/share/doc/tridim/docs/*.md
/usr/share/man/man1/tridim.1.gz
/usr/share/man/man1/tridim-nested.1.gz
/usr/lib/systemd/user/tridim-headless.service   # optional API dev unit
```

No config is written to `/etc` by the package: the CLI reads
`~/.config/tridim/tridim.kdl`, `/etc/tridim/tridim.kdl`, or built-ins.
`tridim init` writes the example and bundled scripts to the user config.

The sample systemd unit starts the headless API server. It is not a
`graphical-session`/login unit and does not claim to be one. `tridim-nested` is
installed for VM experiments; it still needs the VM checklist and is not a
display-manager session.

## 3. Build

```sh
# Rust stable 1.85+; no Wayland/Vulkan development headers are needed for M0.
cargo test --workspace
packaging/build-packages.sh
```

The script:

1. reads the workspace version and builds `target/release/tridim` with
   `--locked` (committed `Cargo.lock`),
2. installs the binary/docs/config/scripts into `dist/stage` with explicit modes,
3. builds a Deb control archive (0600-independent, md5sums, Installed-Size) and
   data archive (`tar --zstd`; dpkg ≥ 1.21 supports zstd),
4. builds an RPM in `dist/rpmbuild` using the prebuilt binary (no network, no
   root, `AutoReqProv: no` plus explicit `glibc` dependency),
5. builds an Arch package with `.PKGINFO`, optional `.MTREE`, and zstd tar,
6. writes SHA256SUMS.

Validation commands:

```sh
ar t dist/tridim_0.1.0_amd64.deb
rpm -qpl dist/tridim-0.1.0-1.x86_64.rpm
tar -tf dist/tridim-0.1.0-1-x86_64.pkg.tar.zst | sed -n '1,20p'
sha256sum -c dist/SHA256SUMS
```

Install (VM/container or disposable test user only for this M0 build):

```sh
sudo apt install ./dist/tridim_0.1.0_amd64.deb          # Debian/Ubuntu
sudo dnf install ./dist/tridim-0.1.0-1.x86_64.rpm       # Fedora
sudo pacman -U ./dist/tridim-0.1.0-1-x86_64.pkg.tar.zst # Arch
tridim --config /usr/share/tridim/tridim.kdl check-config
tridim --config /usr/share/tridim/tridim.kdl render --out /tmp/tridim.png
```

Uninstall:

```sh
sudo apt remove tridim
sudo dnf remove tridim
sudo pacman -R tridim
```

Uninstalling does not remove a user's `~/.config/tridim` or session state.

## 4. Metadata and dependencies

- License: `MIT OR Apache-2.0`; both texts installed; Arch package lists both.
- Runtime dependency: glibc, libgcc and `libxkbcommon` (the Smithay seat keymap).
  No libwayland headers/libraries are linked: the pure-Rust Wayland backend is
  used. `tridim-nested` adds winit/softbuffer; on Linux they use x11rb/wayland
  client libraries already present on desktop systems. The DRM/GPU session will
  add libdrm, libinput, libseat, Mesa/Vulkan and their -devel packages.
- The binary is stripped via the release profile and dynamically linked; `ldd`
  should show only libc/libgcc/libm.
- Current artifacts are ~3.2 MiB (deb/pkg), ~2.1 MiB (rpm), plus the source tarball; the nested presenter adds ~1.5 MiB of binary. Exact hashes are generated in `dist/SHA256SUMS` on every build.

## 5. Why this packaging shape

- **Headless-only package:** honest status. The M1 package will add
  `/usr/share/wayland-sessions/tridim.desktop`, a session wrapper, PAM/logind
  integration and GPU dependencies.
- **Manual Deb:** keeps the builder independent of `dpkg-deb`, which is absent
  on Fedora test hosts. The format is standard; lintian can be run externally.
- **Prebuilt RPM:** rpmbuild in a private `_topdir` works rootless; using the
  release binary avoids rebuilding/dup of dependency metadata. Production OBS/
  Copr builds should rebuild from the source SRPM instead.
- **Arch package:** generated from the same stage for artifact parity; the
  committed `PKGBUILD` is the proper source recipe for AUR/Arch builds.
- **No post-install scripts:** the package never starts a session or touches
  the user's config. This is deliberate.

## 6. Signing, reproducibility and future work (TD-021)

Missing in M0:

- GPG signing of packages/repos; CI provenance (SLSA).
- `SOURCE_DATE_EPOCH` and bit-reproducible archives; the current build embeds
  timestamps in gzip/zstd and RPM headers.
- Debian `debian/` source package, RPM `%files` license audit, Arch `.SRCINFO`.
- SBOM and vulnerability scanning.
- Multi-arch builds (arm64) and cross-compilation.

M3 adds signed artifacts, a source tarball, `SOURCE_DATE_EPOCH`, an SBOM and a
reproducibility check (`diffoscope` clean or documented differences). Until
then, treat `dist/` as local development artifacts, not distribution packages.

## 7. Current build output

The `dist/` artifacts in the delivered workspace are generated by the command
above and verified with `ar t`, `rpm -qpl`, `tar -tf`, extraction smoke tests and
`sha256sum -c`. `.gitignore` excludes `dist/`; release pipelines attach artifacts
instead of committing binaries.
