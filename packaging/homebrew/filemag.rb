# Homebrew formula for the tap repo github.com/thebunnyweb/homebrew-tap (Formula/filemag.rb).
# Builds from source: no prebuilt binary, no signing account needed.
# See docs/RELEASING.md for how to fill in url and sha256 for a new version.
class Filemag < Formula
  desc "See which app touches which file on your Mac"
  homepage "https://github.com/thebunnyweb/filemag"
  url "https://github.com/thebunnyweb/filemag/archive/refs/tags/v0.1.0.tar.gz"
  sha256 "REPLACE_WITH_THE_TARBALL_SHA256"
  license "MIT"
  head "https://github.com/thebunnyweb/filemag.git", branch: "main"

  depends_on "rust" => :build
  depends_on :macos

  def install
    system "cargo", "install", *std_cargo_args
  end

  def caveats
    <<~EOS
      Watch live (needs Full Disk Access for your terminal app):
        sudo filemag

      Or install the background recorder once, then run filemag without sudo:
        sudo filemag install
      Run that again after each `brew upgrade filemag`, so the recorder is updated.
    EOS
  end

  test do
    assert_match "see which app touches which file", shell_output("#{bin}/filemag --help")
    assert_match "no history yet", shell_output("#{bin}/filemag top --db #{testpath}/none.db 2>&1", 1)
  end
end
