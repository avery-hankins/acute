{ lib, rustPlatform, fetchzip }:

let webrtc = fetchzip {
  url = "https://github.com/livekit/rust-sdks/releases/download/webrtc-a6e4448/webrtc-mac-arm64-release.zip";
  hash = "sha256-pwnEMCz08306w3S/ZcxWdjF9opxIfUIE6TGv3qr8bjA=";
}; in

rustPlatform.buildRustPackage {
  pname = "acute";
  version = "0.1.0";
  meta.mainProgram = "acute";

  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./Cargo.toml
      ./Cargo.lock
      ./crates
    ];
  };
  env.LK_CUSTOM_WEBRTC = webrtc;
  cargoLock.lockFile = ./Cargo.lock;
} 
