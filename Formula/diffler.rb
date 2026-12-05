class Diffler < Formula
  desc "Terminal code review for AI coding agents"
  homepage "https://github.com/matheusfillipe/diffler"
  version "0.25.0"
  license "MIT OR Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/matheusfillipe/diffler/releases/download/v0.25.0/diffler-v0.25.0-aarch64-apple-darwin.tar.gz"
      sha256 "a672dc13a3ae8822464dee44188c2f9ca652f3d673e45b10c5ef3d05a0033ee5"
    end
    on_intel do
      url "https://github.com/matheusfillipe/diffler/releases/download/v0.25.0/diffler-v0.25.0-x86_64-apple-darwin.tar.gz"
      sha256 "0ffb038089c795f7ef46fa64a16f6d8cc98b976449be1ec9171e49eebbcdb241"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/matheusfillipe/diffler/releases/download/v0.25.0/diffler-v0.25.0-aarch64-unknown-linux-musl.tar.gz"
      sha256 "b6775333de048cf98d892c3c17835c1e133c9b12f0bbbb43a2681af0de529424"
    end
    on_intel do
      url "https://github.com/matheusfillipe/diffler/releases/download/v0.25.0/diffler-v0.25.0-x86_64-unknown-linux-musl.tar.gz"
      sha256 "47d697cb216ef7eb09f6f599aaafd80ba12931e41ed448c3a7e090b486dbeedb"
    end
  end

  def install
    bin.install Dir["**/diffler"].first => "diffler"
  end

  test do
    assert_match "diffler #{version}", shell_output("#{bin}/diffler --version")
  end
end
