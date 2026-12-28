{
  description = "Terminal code review for AI coding agents";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      version = "0.26.0";
      base = "https://github.com/matheusfillipe/diffler/releases/download/v0.26.0";
      targets = {
        x86_64-linux = { triple = "x86_64-unknown-linux-musl"; sha256 = "8df3d0703ccfe47a40224ab450607b9f5c7d0d6a6f18f2215b86066c1338b163"; };
        aarch64-linux = { triple = "aarch64-unknown-linux-musl"; sha256 = "8da60f0712e812d54ac913d1f710ed78e67b5113dc273d128a04d2eda5fb1404"; };
        x86_64-darwin = { triple = "x86_64-apple-darwin"; sha256 = "857ee90a0a2fb399e7a025cea5740a6c0563aa995648bc2dd861e8d26712aff5"; };
        aarch64-darwin = { triple = "aarch64-apple-darwin"; sha256 = "44918eaa0fe2f391e310270747ad4bc6da82a67059d5a7c97e2fc071af6431a5"; };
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
