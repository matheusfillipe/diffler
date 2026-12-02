class Diffler < Formula
  desc "Terminal code review for AI coding agents"
  homepage "https://github.com/matheusfillipe/diffler"
  version "0.24.0"
  license "MIT OR Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/matheusfillipe/diffler/releases/download/v0.24.0/diffler-v0.24.0-aarch64-apple-darwin.tar.gz"
      sha256 "2cb02104d743587eb3b16f44b28ba0ca5fbf81fec7200d856277b588f04472da"
    end
    on_intel do
      url "https://github.com/matheusfillipe/diffler/releases/download/v0.24.0/diffler-v0.24.0-x86_64-apple-darwin.tar.gz"
      sha256 "52029e9c43a796bab4f5843dd523a822da39bb65ed6f9025305411373d98de12"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/matheusfillipe/diffler/releases/download/v0.24.0/diffler-v0.24.0-aarch64-unknown-linux-musl.tar.gz"
      sha256 "6246da455b92a80786ba2f376fe2ec670894b59450a7772cd5c69a6314a09185"
    end
    on_intel do
      url "https://github.com/matheusfillipe/diffler/releases/download/v0.24.0/diffler-v0.24.0-x86_64-unknown-linux-musl.tar.gz"
      sha256 "6c99c381a9891102af11aa93a62fdfe5a34bdde5c8339c78364b00fac2ba28cc"
    end
  end

  def install
    bin.install Dir["**/diffler"].first => "diffler"
  end

  test do
    assert_match "diffler #{version}", shell_output("#{bin}/diffler --version")
  end
end
