class Diffler < Formula
  desc "Terminal code review for AI coding agents"
  homepage "https://github.com/matheusfillipe/diffler"
  version "0.26.0"
  license "MIT OR Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/matheusfillipe/diffler/releases/download/v0.26.0/diffler-v0.26.0-aarch64-apple-darwin.tar.gz"
      sha256 "44918eaa0fe2f391e310270747ad4bc6da82a67059d5a7c97e2fc071af6431a5"
    end
    on_intel do
      url "https://github.com/matheusfillipe/diffler/releases/download/v0.26.0/diffler-v0.26.0-x86_64-apple-darwin.tar.gz"
      sha256 "857ee90a0a2fb399e7a025cea5740a6c0563aa995648bc2dd861e8d26712aff5"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/matheusfillipe/diffler/releases/download/v0.26.0/diffler-v0.26.0-aarch64-unknown-linux-musl.tar.gz"
      sha256 "8da60f0712e812d54ac913d1f710ed78e67b5113dc273d128a04d2eda5fb1404"
    end
    on_intel do
      url "https://github.com/matheusfillipe/diffler/releases/download/v0.26.0/diffler-v0.26.0-x86_64-unknown-linux-musl.tar.gz"
      sha256 "8df3d0703ccfe47a40224ab450607b9f5c7d0d6a6f18f2215b86066c1338b163"
    end
  end

  def install
    bin.install Dir["**/diffler"].first => "diffler"
  end

  test do
    assert_match "diffler #{version}", shell_output("#{bin}/diffler --version")
  end
end
