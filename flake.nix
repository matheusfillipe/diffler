{
  description = "Terminal code review for AI coding agents";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      version = "0.24.1";
      base = "https://github.com/matheusfillipe/diffler/releases/download/v0.24.1";
      targets = {
        x86_64-linux = { triple = "x86_64-unknown-linux-musl"; sha256 = "4514a7f2ed57959477e90d43093a4512bc2cfb9d0374945b8bbdceba302b42d5"; };
        aarch64-linux = { triple = "aarch64-unknown-linux-musl"; sha256 = "1183ba2e8003bc884ec90154c29d9a8b1bb3adc1e8bf11659fb9fbdc84a87521"; };
        x86_64-darwin = { triple = "x86_64-apple-darwin"; sha256 = "c26e4a30c474bf73e9e65c447f31ba5f3b0537cc94f0c81403be0e63a2b2ab49"; };
        aarch64-darwin = { triple = "aarch64-apple-darwin"; sha256 = "917f420465762eca92453b9a73da5707f6de389a5fd6e294179250ec5de5aa8d"; };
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
