class Ibex < Formula
  desc "Minimalist agentic coding CLI & TUI written in Rust"
  homepage "https://github.com/Arhan-w/ibex"
  url "https://github.com/Arhan-w/ibex.git", branch: "main"
  version "3.6.0"
  license "MIT"
  head "https://github.com/Arhan-w/ibex.git", branch: "main"

  depends_on "rust" => :build

  def install
    system "cargo", "install", *std_cargo_args(path: "rust")
  end

  test do
    assert_match "ibex", shell_output("#{bin}/ibex --version")
  end
end
