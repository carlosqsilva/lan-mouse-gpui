{
  rustPlatform,
  lib,
  stdenv,
  pkg-config,
  fontconfig,
  libgit2,
  libGL,
  libxkbcommon,
  vulkan-loader,
  wayland,
}:
let
  # loaded at runtime
  runtimeLibs = [
    libGL
    vulkan-loader
    wayland
  ];
  cargoToml = fromTOML (builtins.readFile ../Cargo.toml);
  pname = cargoToml.package.name;
  version = cargoToml.package.version;
in
rustPlatform.buildRustPackage {
  inherit pname;
  inherit version;

  nativeBuildInputs = [
    pkg-config
  ];

  buildInputs = [
    libgit2
  ]
  ++ lib.optionals stdenv.hostPlatform.isLinux [
    fontconfig
    libxkbcommon
  ];

  src = builtins.path {
    name = pname;
    path = lib.cleanSource ../.;
  };

  cargoLock.lockFile = ../Cargo.lock;

  postInstall = ''
    install -Dm444 *.desktop -t $out/share/applications
    install -Dm444 resources/*.svg -t $out/share/icons/hicolor/scalable/apps
  '';

  # after the default fixup, which removes unused library paths
  postFixup = lib.optionalString stdenv.hostPlatform.isLinux ''
    patchelf --add-rpath ${lib.makeLibraryPath runtimeLibs} $out/bin/lan-mouse
  '';

  meta = with lib; {
    description = "Lan Mouse is a mouse and keyboard sharing software";
    longDescription = ''
      Lan Mouse is a mouse and keyboard sharing software similar to universal-control on Apple devices. It allows for using multiple pcs with a single set of mouse and keyboard. This is also known as a Software KVM switch.
      It supports MacOS and KDE Plasma on Wayland.
    '';
    mainProgram = pname;
    platforms = platforms.linux ++ platforms.darwin;
  };
}
