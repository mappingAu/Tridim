Name:           tridim
Version:        0.1.0
Release:        1
Summary:        A spatial, touch-first 3D window manager for Linux/Wayland (reference core)
License:        MIT OR Apache-2.0
URL:            https://github.com/mappingAu/Tridim
BuildArch:      x86_64
Requires:       glibc
Requires:       libxkbcommon
AutoReqProv:    no

%description
Tridim treats the desktop as a 3D scene. This package contains the headless
reference compositor, 3D layer API, deterministic renderer, configuration
tooling and documentation. The Wayland session backend is not included in
this 0.1.0 development package.

%install
rm -rf %{buildroot}
mkdir -p %{buildroot}
cp -a %{_sourcedir}/stage/. %{buildroot}/

%files
%{_bindir}/tridim
%{_bindir}/tridim-nested
%{_datadir}/tridim
%{_docdir}/tridim
%{_mandir}/man1/tridim.1.gz
%{_mandir}/man1/tridim-nested.1.gz
%{_prefix}/lib/systemd/user/tridim-headless.service

%changelog
* Thu Nov 12 2026 Tridim <mappinghq@outlook.com> - 0.1.0-1
- Initial M0 reference core package
