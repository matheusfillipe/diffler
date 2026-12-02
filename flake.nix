{
  description = "Terminal code review for AI coding agents";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      version = "0.24.0";
      base = "https://github.com/matheusfillipe/diffler/releases/download/v0.24.0";
      targets = {
        x86_64-linux = { triple = "x86_64-unknown-linux-musl"; sha256 = "6c99c381a9891102af11aa93a62fdfe5a34bdde5c8339c78364b00fac2ba28cc"; };
        aarch64-linux = { triple = "aarch64-unknown-linux-musl"; sha256 = "6246da455b92a80786ba2f376fe2ec670894b59450a7772cd5c69a6314a09185"; };
        x86_64-darwin = { triple = "x86_64-apple-darwin"; sha256 = "52029e9c43a796bab4f5843dd523a822da39bb65ed6f9025305411373d98de12"; };
        aarch64-darwin = { triple = "aarch64-apple-darwin"; sha256 = "2cb02104d743587eb3b16f44b28ba0ca5fbf81fec7200d856277b588f04472da"; };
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
