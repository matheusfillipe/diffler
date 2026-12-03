class Diffler < Formula
  desc "Terminal code review for AI coding agents"
  homepage "https://github.com/matheusfillipe/diffler"
  version "0.24.1"
  license "MIT OR Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/matheusfillipe/diffler/releases/download/v0.24.1/diffler-v0.24.1-aarch64-apple-darwin.tar.gz"
      sha256 "917f420465762eca92453b9a73da5707f6de389a5fd6e294179250ec5de5aa8d"
    end
    on_intel do
      url "https://github.com/matheusfillipe/diffler/releases/download/v0.24.1/diffler-v0.24.1-x86_64-apple-darwin.tar.gz"
      sha256 "c26e4a30c474bf73e9e65c447f31ba5f3b0537cc94f0c81403be0e63a2b2ab49"
    end
  end

  on_linux do
    on_arm do
      url "https://github.com/matheusfillipe/diffler/releases/download/v0.24.1/diffler-v0.24.1-aarch64-unknown-linux-musl.tar.gz"
      sha256 "1183ba2e8003bc884ec90154c29d9a8b1bb3adc1e8bf11659fb9fbdc84a87521"
    end
    on_intel do
      url "https://github.com/matheusfillipe/diffler/releases/download/v0.24.1/diffler-v0.24.1-x86_64-unknown-linux-musl.tar.gz"
      sha256 "4514a7f2ed57959477e90d43093a4512bc2cfb9d0374945b8bbdceba302b42d5"
    end
  end

  def install
    bin.install Dir["**/diffler"].first => "diffler"
  end

  test do
    assert_match "diffler #{version}", shell_output("#{bin}/diffler --version")
  end
end
