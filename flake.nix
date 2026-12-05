{
  description = "Terminal code review for AI coding agents";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      version = "0.25.0";
      base = "https://github.com/matheusfillipe/diffler/releases/download/v0.25.0";
      targets = {
        x86_64-linux = { triple = "x86_64-unknown-linux-musl"; sha256 = "47d697cb216ef7eb09f6f599aaafd80ba12931e41ed448c3a7e090b486dbeedb"; };
        aarch64-linux = { triple = "aarch64-unknown-linux-musl"; sha256 = "b6775333de048cf98d892c3c17835c1e133c9b12f0bbbb43a2681af0de529424"; };
        x86_64-darwin = { triple = "x86_64-apple-darwin"; sha256 = "0ffb038089c795f7ef46fa64a16f6d8cc98b976449be1ec9171e49eebbcdb241"; };
        aarch64-darwin = { triple = "aarch64-apple-darwin"; sha256 = "a672dc13a3ae8822464dee44188c2f9ca652f3d673e45b10c5ef3d05a0033ee5"; };
      };
      forAllSystems = nixpkgs.lib.genAttrs (builtins.attrNames targets);
    in {
      packages = forAllSystems (system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          t = targets.${system};
        in {
          default = pkgs.stdenvNoCC.mkDerivation {
            pname = "diffler";
            inherit version;
            src = pkgs.fetchurl {
              url = "${base}/diffler-v${version}-${t.triple}.tar.gz";
              sha256 = t.sha256;
            };
            sourceRoot = ".";
            dontStrip = true;
            installPhase = ''
              install -Dm755 diffler-v${version}-${t.triple}/diffler $out/bin/diffler
            '';
          };
        });
      apps = forAllSystems (system: {
        default = {
          type = "app";
          program = "${self.packages.${system}.default}/bin/diffler";
        };
      });
    };
}
